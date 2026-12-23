//! Homeserver client (behind Cloudflare Access) and the background sync queue.
//!
//! Map data comes from `/data/...` and is cached on disk; match sessions are written to the local
//! cache first and uploaded to `/api/v2/matches/<id>` by a background thread, which retries until
//! the connection is back. A dropped connection mid-match loses nothing.

use crate::store::{
    atomic_write, delete_scenario_local, list_scenarios_local, save_scenario_local, wall_ms, Paths, SyncState, Token,
};
use parking_lot::{Mutex, RwLock};
use squadprob_core::scenario::Scenario;
use squadprob_core::session::Session;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

#[derive(Clone)]
pub struct Remote {
    pub base: String,
    pub token: Token,
    pub local_data: Option<PathBuf>,
    pub cache_dir: PathBuf,
    agent: ureq::Agent,
}

fn make_agent() -> ureq::Agent {
    let cfg = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(30)))
        .http_status_as_error(true)
        // say who we are instead of the library default (#135)
        .user_agent(concat!("squadprob/", env!("CARGO_PKG_VERSION"), " (+https://github.com/adriandelicdesouza/squadprob)"));
    // Windows: schannel with the Windows certificate store (ureq's default would replace it with
    // bundled roots, which schannel rejects as "user-specified roots")
    #[cfg(windows)]
    let cfg = cfg.tls_config(
        ureq::tls::TlsConfig::builder()
            .provider(ureq::tls::TlsProvider::NativeTls)
            .root_certs(ureq::tls::RootCerts::PlatformVerifier)
            .build(),
    );
    cfg.build().into()
}

const MAX_BODY: u64 = 256 * 1024 * 1024;

impl Remote {
    pub fn new(base: &str, token: Token, local_data: Option<PathBuf>, paths: &Paths) -> Remote {
        Remote {
            base: base.trim_end_matches('/').to_string(),
            token,
            local_data,
            cache_dir: paths.cache(),
            agent: make_agent(),
        }
    }

    fn url(&self, path: &str) -> String {
        format!("{}/{}", self.base, path.trim_start_matches('/'))
    }

    fn auth<B>(&self, r: ureq::RequestBuilder<B>) -> ureq::RequestBuilder<B> {
        if self.token.is_set() {
            r.header("CF-Access-Client-Id", &self.token.client_id)
                .header("CF-Access-Client-Secret", &self.token.client_secret)
        } else {
            r
        }
    }

    fn http_get(&self, path: &str) -> Result<Vec<u8>, String> {
        let mut resp = self.auth(self.agent.get(&self.url(path))).call().map_err(|e| describe(&e))?;
        let ctype = resp.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
        let body = resp.body_mut().with_config().limit(MAX_BODY).read_to_vec().map_err(|e| describe(&e))?;
        // Cloudflare Access answers an unauthenticated request with its HTML login page
        if ctype.starts_with("text/html") && !path.ends_with(".html") {
            return Err("Cloudflare Access refused the request (check the service token in Settings)".into());
        }
        Ok(body)
    }

    /// GET a file under /data. `immutable` files are served from the disk cache when present.
    pub fn data(&self, rel: &str, immutable: bool) -> Result<Vec<u8>, String> {
        if let Some(dir) = &self.local_data {
            return std::fs::read(dir.join(rel)).map_err(|e| format!("{rel}: {e}"));
        }
        let cached = self.cache_dir.join("data").join(rel);
        if immutable {
            if let Ok(b) = std::fs::read(&cached) {
                return Ok(b);
            }
        }
        match self.http_get(&format!("data/{rel}")) {
            Ok(b) => {
                let _ = atomic_write(&cached, &b);
                Ok(b)
            }
            Err(e) => std::fs::read(&cached).map_err(|_| e),
        }
    }

    pub fn api_get(&self, path: &str) -> Result<Vec<u8>, String> {
        if self.local_data.is_some() && self.base.is_empty() {
            return Err("offline".into());
        }
        self.http_get(&format!("api/v2/{path}"))
    }

    pub fn api_put(&self, path: &str, body: &[u8]) -> Result<(), String> {
        if self.base.is_empty() {
            return Err("no server configured".into());
        }
        self.auth(self.agent.put(&self.url(&format!("api/v2/{path}"))))
            .content_type("application/json")
            .send(body)
            .map(|_| ())
            .map_err(|e| describe(&e))
    }

    pub fn api_delete(&self, path: &str) -> Result<(), String> {
        if self.base.is_empty() {
            return Err("no server configured".into());
        }
        self.auth(self.agent.delete(&self.url(&format!("api/v2/{path}"))))
            .call()
            .map(|_| ())
            .map_err(|e| describe(&e))
    }

    /// Save a scenario to the local cache first, then upload to the homeserver.
    /// Returns `Ok(true)` if synced to server, `Ok(false)` if saved to local cache only.
    pub fn save_scenario(&self, paths: &Paths, s: &Scenario) -> Result<bool, String> {
        save_scenario_local(paths, s).map_err(|e| e.to_string())?;
        let bytes = serde_json::to_vec(s).map_err(|e| e.to_string())?;
        match self.api_put(&format!("scenarios/{}", s.id), &bytes) {
            Ok(()) => Ok(true),
            Err(_) => Ok(false),
        }
    }

    /// List scenarios from the homeserver, merged with the local cache as fallback.
    pub fn list_scenarios(&self, paths: &Paths) -> Vec<Scenario> {
        let mut by_id: HashMap<String, Scenario> = HashMap::new();
        for s in list_scenarios_local(paths) {
            by_id.insert(s.id.clone(), s);
        }
        if let Ok(b) = self.api_get("scenarios") {
            if let Ok(remote_list) = serde_json::from_slice::<Vec<Scenario>>(&b) {
                for s in remote_list {
                    let take = by_id
                        .get(&s.id)
                        .is_none_or(|cur| (s.revision, s.updated) > (cur.revision, cur.updated));
                    if take {
                        let _ = save_scenario_local(paths, &s);
                        by_id.insert(s.id.clone(), s);
                    }
                }
            }
        }
        let mut out: Vec<Scenario> = by_id.into_values().collect();
        out.sort_by_key(|s| -s.updated);
        out
    }

    pub fn delete_scenario(&self, paths: &Paths, id: &str) {
        delete_scenario_local(paths, id);
        let _ = self.api_delete(&format!("scenarios/{id}"));
    }

    pub fn health(&self) -> Result<(), String> {
        let b = self.api_get("health")?;
        let v: serde_json::Value = serde_json::from_slice(&b).map_err(|_| "health: not JSON (is this the squadprob server?)".to_string())?;
        if v.get("ok").and_then(|x| x.as_bool()) == Some(true) {
            Ok(())
        } else {
            Err("health check failed".into())
        }
    }
}

fn describe(e: &ureq::Error) -> String {
    match e {
        ureq::Error::StatusCode(401) | ureq::Error::StatusCode(403) => "not authorised (check the service token in Settings)".into(),
        ureq::Error::StatusCode(c) => format!("server answered {c}"),
        ureq::Error::Timeout(_) => "timed out".into(),
        ureq::Error::HostNotFound => "host not found".into(),
        ureq::Error::Io(io) => format!("network: {io}"),
        other => other.to_string(),
    }
}

#[derive(Debug, Clone, Default)]
pub struct SyncStatus {
    /// None until the first attempt.
    pub online: Option<bool>,
    pub pending: usize,
    pub last_error: Option<String>,
    pub last_ok_ms: Option<i64>,
}

pub struct Sync {
    pending: Arc<Mutex<HashMap<String, Arc<Session>>>>,
    pub status: Arc<Mutex<SyncStatus>>,
    wake: crossbeam_channel::Sender<()>,
}

impl Sync {
    pub fn start(remote: Arc<RwLock<Remote>>, paths: Paths, repaint: impl Fn() + Send + 'static) -> Sync {
        let pending: Arc<Mutex<HashMap<String, Arc<Session>>>> = Arc::new(Mutex::new(HashMap::new()));
        let status = Arc::new(Mutex::new(SyncStatus::default()));
        let (tx, rx) = crossbeam_channel::unbounded::<()>();
        // queue local sessions that never made it to the server
        {
            let synced = SyncState::load(&paths);
            let mut p = pending.lock();
            for s in crate::store::list_sessions_local(&paths) {
                if synced.synced.get(&s.id).copied().unwrap_or(0) < s.revision.max(1) {
                    p.insert(s.id.clone(), Arc::new(s));
                }
            }
            status.lock().pending = p.len();
        }
        let (pend, stat) = (pending.clone(), status.clone());
        std::thread::Builder::new()
            .name("sync".into())
            .spawn(move || {
                let mut backoff = Duration::from_secs(2);
                let mut synced = SyncState::load(&paths);
                loop {
                    let batch: Vec<Arc<Session>> = pend.lock().values().cloned().collect();
                    if batch.is_empty() {
                        let _ = rx.recv();
                        // debounce bursts of edits
                        std::thread::sleep(Duration::from_millis(400));
                        while rx.try_recv().is_ok() {}
                        continue;
                    }
                    let r = remote.read().clone();
                    let mut failed = None;
                    for s in batch {
                        let body = match serde_json::to_vec(&*s) {
                            Ok(b) => b,
                            Err(_) => continue,
                        };
                        match r.api_put(&format!("matches/{}", s.id), &body) {
                            Ok(()) => {
                                synced.synced.insert(s.id.clone(), s.revision.max(1));
                                let mut p = pend.lock();
                                if p.get(&s.id).is_some_and(|q| q.revision == s.revision) {
                                    p.remove(&s.id);
                                }
                            }
                            Err(e) => {
                                failed = Some(e);
                                break;
                            }
                        }
                    }
                    synced.save(&paths);
                    {
                        let mut st = stat.lock();
                        st.pending = pend.lock().len();
                        match &failed {
                            None => {
                                st.online = Some(true);
                                st.last_error = None;
                                st.last_ok_ms = Some(wall_ms());
                            }
                            Some(e) => {
                                st.online = Some(false);
                                st.last_error = Some(e.clone());
                            }
                        }
                    }
                    repaint();
                    if failed.is_some() {
                        let _ = rx.recv_timeout(backoff);
                        backoff = (backoff * 2).min(Duration::from_secs(30));
                    } else {
                        backoff = Duration::from_secs(2);
                    }
                }
            })
            .expect("spawn sync thread");
        Sync { pending, status, wake: tx }
    }

    /// Queue the latest state of a session for upload (older queued revisions are replaced).
    pub fn push(&self, s: &Session) {
        let mut p = self.pending.lock();
        p.insert(s.id.clone(), Arc::new(s.clone()));
        self.status.lock().pending = p.len();
        drop(p);
        let _ = self.wake.send(());
    }

    pub fn kick(&self) {
        let _ = self.wake.send(());
    }
}

//! Saved scenarios: the copies on this PC are what the Scenario Builder shows and edits, and a
//! background thread trades them with the homeserver (#245). Uploads and deletes wait in a queue on
//! disk until the server has taken them, so nothing waits on the network and nothing done offline is
//! lost or comes back.

use crate::net::Remote;
use crate::store::{atomic_write, delete_scenario_local, list_scenarios_local, load_scenario_local, save_scenario_local, Paths};
use parking_lot::{Mutex, RwLock};
use serde::{Deserialize, Serialize};
use squadprob_core::scenario::Scenario;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

/// The homeserver's side of the scenarios.
pub trait Api {
    fn list(&self) -> Result<Vec<Scenario>, String>;
    fn put(&self, s: &Scenario) -> Result<(), String>;
    fn delete(&self, id: &str) -> Result<(), String>;
}

impl Api for Remote {
    fn list(&self) -> Result<Vec<Scenario>, String> {
        serde_json::from_slice(&self.api_get("scenarios")?).map_err(|e| e.to_string())
    }
    fn put(&self, s: &Scenario) -> Result<(), String> {
        self.api_put(&format!("scenarios/{}", s.id), &serde_json::to_vec(s).map_err(|e| e.to_string())?)
    }
    fn delete(&self, id: &str) -> Result<(), String> {
        self.api_delete(&format!("scenarios/{id}"))
    }
}

/// What the homeserver has not been told yet.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Queue {
    /// Scenario id and the revision to upload.
    uploads: BTreeMap<String, u64>,
    deletes: BTreeSet<String>,
}

impl Queue {
    fn len(&self) -> usize {
        self.uploads.len() + self.deletes.len()
    }
    fn save(&self, p: &Paths) {
        if let Ok(b) = serde_json::to_vec(self) {
            let _ = atomic_write(&p.scenario_queue(), &b);
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Status {
    /// Talking to the homeserver now.
    pub busy: bool,
    /// Why the last try failed.
    pub error: Option<String>,
    /// Uploads and deletes still to do.
    pub waiting: usize,
    /// Moves when the scenarios on this PC changed because of the homeserver.
    pub rev: u64,
}

pub struct Scenarios {
    paths: Paths,
    /// Also held while scenario files are written, never during a request.
    queue: Arc<Mutex<Queue>>,
    status: Arc<Mutex<Status>>,
    wake: crossbeam_channel::Sender<()>,
}

impl Scenarios {
    pub fn start(remote: Arc<RwLock<Remote>>, paths: Paths, repaint: impl Fn() + Send + 'static) -> Scenarios {
        Self::with_api(move || remote.read().clone(), paths, repaint)
    }

    fn with_api<A: Api>(api: impl Fn() -> A + Send + 'static, paths: Paths, repaint: impl Fn() + Send + 'static) -> Scenarios {
        let queue: Queue = std::fs::read(paths.scenario_queue()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        let status = Arc::new(Mutex::new(Status { waiting: queue.len(), ..Status::default() }));
        let (tx, rx) = crossbeam_channel::unbounded::<()>();
        if queue.len() > 0 {
            let _ = tx.send(());
        }
        let queue = Arc::new(Mutex::new(queue));
        let (q, st, p) = (queue.clone(), status.clone(), paths.clone());
        std::thread::Builder::new()
            .name("scenario-sync".into())
            .spawn(move || {
                let mut backoff = Duration::from_secs(2);
                loop {
                    // after a failure try again by itself, as long as something is waiting
                    let again = q.lock().len() > 0 && st.lock().error.is_some();
                    let woken = if again { rx.recv_timeout(backoff) } else { rx.recv().map_err(Into::into) };
                    if matches!(woken, Err(crossbeam_channel::RecvTimeoutError::Disconnected)) {
                        return;
                    }
                    while rx.try_recv().is_ok() {}
                    st.lock().busy = true;
                    repaint();
                    let r = sync_once(&api(), &p, &q);
                    backoff = if r.is_ok() { Duration::from_secs(2) } else { (backoff * 2).min(Duration::from_secs(300)) };
                    {
                        let waiting = q.lock().len();
                        let mut s = st.lock();
                        s.busy = false;
                        s.waiting = waiting;
                        s.rev += u64::from(matches!(r, Ok(true)));
                        s.error = r.err();
                    }
                    repaint();
                }
            })
            .expect("spawn scenario sync thread");
        Scenarios { paths, queue, status, wake: tx }
    }

    pub fn status(&self) -> Status {
        self.status.lock().clone()
    }

    /// Ask the homeserver for its scenarios. `status().rev` moves when that brought something new.
    pub fn refresh(&self) {
        let _ = self.wake.send(());
    }

    /// The scenarios on this PC, newest first.
    pub fn list(&self) -> Vec<Scenario> {
        list_scenarios_local(&self.paths)
    }

    pub fn save(&self, s: &Scenario) -> std::io::Result<()> {
        self.change(|q, p| {
            save_scenario_local(p, s)?;
            q.deletes.remove(&s.id);
            q.uploads.insert(s.id.clone(), s.revision);
            Ok(())
        })
    }

    pub fn delete(&self, id: &str) {
        let _ = self.change(|q, p| {
            delete_scenario_local(p, id);
            q.uploads.remove(id);
            q.deletes.insert(id.to_string());
            Ok(())
        });
    }

    fn change(&self, f: impl FnOnce(&mut Queue, &Paths) -> std::io::Result<()>) -> std::io::Result<()> {
        let mut q = self.queue.lock();
        f(&mut q, &self.paths)?;
        q.save(&self.paths);
        let waiting = q.len();
        drop(q);
        self.status.lock().waiting = waiting;
        self.refresh();
        Ok(())
    }
}

/// Send what is queued, then take over what is newer on the homeserver. Returns whether that changed
/// the scenarios on this PC.
fn sync_once(api: &impl Api, paths: &Paths, queue: &Mutex<Queue>) -> Result<bool, String> {
    let todo = queue.lock().clone();
    for id in &todo.deletes {
        api.delete(id)?;
        let mut q = queue.lock();
        q.deletes.remove(id);
        q.save(paths);
    }
    for id in todo.uploads.keys() {
        let s = load_scenario_local(paths, id);
        if let Some(s) = &s {
            api.put(s)?;
        }
        let mut q = queue.lock();
        // saved again meanwhile: that revision still has to go
        if q.uploads.get(id).is_some_and(|r| s.as_ref().is_none_or(|s| s.revision >= *r)) {
            q.uploads.remove(id);
            q.save(paths);
        }
    }
    let theirs = api.list()?;
    let q = queue.lock();
    let mut changed = false;
    // a scenario deleted during this pass must not come back with the list
    for s in theirs.iter().filter(|s| !q.deletes.contains(&s.id) && !todo.deletes.contains(&s.id)) {
        if load_scenario_local(paths, &s.id).is_none_or(|mine| (s.revision, s.updated) > (mine.revision, mine.updated)) {
            changed |= save_scenario_local(paths, s).is_ok();
        }
    }
    Ok(changed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    /// A homeserver in memory, which can be down, or hang until it is let go.
    #[derive(Clone, Default)]
    struct Fake {
        has: Arc<Mutex<BTreeMap<String, Scenario>>>,
        down: Arc<AtomicBool>,
        hang: Arc<Mutex<()>>,
    }

    impl Fake {
        fn up(&self) -> Result<(), String> {
            let _wait = self.hang.lock();
            if self.down.load(Ordering::SeqCst) { Err("timed out".into()) } else { Ok(()) }
        }
    }

    impl Api for Fake {
        fn list(&self) -> Result<Vec<Scenario>, String> {
            self.up().map(|()| self.has.lock().values().cloned().collect())
        }
        fn put(&self, s: &Scenario) -> Result<(), String> {
            self.up().map(|()| {
                self.has.lock().insert(s.id.clone(), s.clone());
            })
        }
        fn delete(&self, id: &str) -> Result<(), String> {
            self.up().map(|()| {
                self.has.lock().remove(id);
            })
        }
    }

    fn paths(name: &str) -> Paths {
        let root = std::env::temp_dir().join(format!("squadprob_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let p = Paths { root };
        std::fs::create_dir_all(p.scenarios()).unwrap();
        p
    }

    fn start(f: &Fake, p: &Paths) -> Scenarios {
        let f = f.clone();
        Scenarios::with_api(move || f.clone(), p.clone(), || {})
    }

    fn wait(what: &str, f: impl Fn() -> bool) {
        let t0 = std::time::Instant::now();
        while !f() {
            assert!(t0.elapsed().as_secs() < 30, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn sc(id: &str) -> Scenario {
        Scenario { revision: 1, ..Scenario::new(id.into(), id, 1) }
    }

    fn ids(s: &Scenarios) -> Vec<String> {
        s.list().into_iter().map(|s| s.id).collect()
    }

    #[test]
    fn a_scenario_deleted_offline_stays_deleted() {
        let (f, p) = (Fake::default(), paths("offline"));
        let s = start(&f, &p);
        s.save(&sc("a")).unwrap();
        s.save(&sc("b")).unwrap();
        wait("the uploads", || f.has.lock().len() == 2 && s.status().waiting == 0);
        f.down.store(true, Ordering::SeqCst);
        s.delete("a");
        wait("the failed try", || s.status().error.is_some());
        assert_eq!((ids(&s), s.status().waiting), (vec!["b".to_string()], 1));
        drop(s);
        // closed before the homeserver was back, then opened again
        f.down.store(false, Ordering::SeqCst);
        let s = start(&f, &p);
        s.refresh();
        wait("the delete", || !f.has.lock().contains_key("a") && !s.status().busy && s.status().waiting == 0);
        assert_eq!(ids(&s), ["b"]);
        let _ = std::fs::remove_dir_all(&p.root);
    }

    #[test]
    fn a_server_that_does_not_answer_holds_nothing_up() {
        let (f, p) = (Fake::default(), paths("hang"));
        f.has.lock().insert("theirs".into(), sc("theirs"));
        f.has.lock().insert("gone".into(), sc("gone"));
        let s = start(&f, &p);
        let stuck = f.hang.lock();
        s.refresh();
        wait("a request", || s.status().busy);
        // all of this happens while the request hangs
        s.save(&sc("mine")).unwrap();
        s.save(&Scenario { revision: 2, ..sc("mine") }).unwrap();
        s.delete("gone");
        assert_eq!(ids(&s), ["mine"]);
        drop(stuck);
        wait("the sync", || !s.status().busy && s.status().waiting == 0);
        let mut got = ids(&s);
        got.sort();
        assert_eq!(got, ["mine", "theirs"]);
        assert!(s.status().rev > 0);
        assert_eq!(f.has.lock().get("mine").map(|s| s.revision), Some(2));
        assert!(!f.has.lock().contains_key("gone"));
        let _ = std::fs::remove_dir_all(&p.root);
    }
}

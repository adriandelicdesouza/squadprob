//! Standalone Stat Tracker sync: local-first persistence in `stats/`, drop-in CSV/TSV seeding
//! from `stats-import/`, and a background sync queue that trades entries with `/api/v2/stats`.

use crate::net::Remote;
use crate::store::{
    atomic_write, delete_stat_local, ingest_import_dir, list_stats_local, load_stat_local, save_stat_local, wall_ms,
    ImportReport, Paths,
};
use parking_lot::{Mutex, RwLock};
use serde::{Deserialize, Serialize};
use squadprob_core::stats::StatEntry;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

pub trait StatApi {
    fn list(&self) -> Result<Vec<StatEntry>, String>;
    fn put(&self, s: &StatEntry) -> Result<(), String>;
    fn put_batch(&self, list: &[StatEntry]) -> Result<(), String>;
    fn delete(&self, id: &str) -> Result<(), String>;
}

impl StatApi for Remote {
    fn list(&self) -> Result<Vec<StatEntry>, String> {
        serde_json::from_slice(&self.api_get("stats")?).map_err(|e| e.to_string())
    }
    fn put(&self, s: &StatEntry) -> Result<(), String> {
        self.api_put(&format!("stats/{}", s.id), &serde_json::to_vec(s).map_err(|e| e.to_string())?)
    }
    fn put_batch(&self, list: &[StatEntry]) -> Result<(), String> {
        if list.is_empty() {
            return Ok(());
        }
        self.api_post("stats/batch", &serde_json::to_vec(list).map_err(|e| e.to_string())?)
    }
    fn delete(&self, id: &str) -> Result<(), String> {
        self.api_delete(&format!("stats/{id}"))
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct StatQueue {
    uploads: BTreeMap<String, u64>,
    deletes: BTreeSet<String>,
}

impl StatQueue {
    fn len(&self) -> usize {
        self.uploads.len() + self.deletes.len()
    }
    fn save(&self, p: &Paths) {
        if let Ok(b) = serde_json::to_vec(self) {
            let _ = atomic_write(&p.stat_queue(), &b);
        }
    }
    fn load(p: &Paths) -> Self {
        std::fs::read(p.stat_queue())
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }
}

#[derive(Debug, Clone, Default)]
pub struct StatSyncStatus {
    pub busy: bool,
    pub error: Option<String>,
    pub pending: usize,
    pub last_ok_ms: Option<i64>,
}

pub struct StatSync {
    paths: Paths,
    queue: Arc<Mutex<StatQueue>>,
    pub entries: Arc<RwLock<Vec<StatEntry>>>,
    pub status: Arc<Mutex<StatSyncStatus>>,
    wake: crossbeam_channel::Sender<()>,
}

impl StatSync {
    pub fn start(remote: Arc<RwLock<Remote>>, paths: Paths, repaint: impl Fn() + Send + 'static) -> StatSync {
        // Seed any dropped spreadsheets on startup before loading local cache.
        let imported = ingest_import_dir(&paths);
        let mut q = StatQueue::load(&paths);
        for s in &imported.added {
            q.uploads.insert(s.id.clone(), s.revision.max(1));
        }
        q.save(&paths);

        let local = list_stats_local(&paths);
        let entries = Arc::new(RwLock::new(local));
        let queue = Arc::new(Mutex::new(q));
        let status = Arc::new(Mutex::new(StatSyncStatus {
            pending: queue.lock().len(),
            ..Default::default()
        }));
        let (tx, rx) = crossbeam_channel::unbounded::<()>();

        let (q_bg, e_bg, st_bg, p_bg) = (queue.clone(), entries.clone(), status.clone(), paths.clone());
        std::thread::Builder::new()
            .name("stat-sync".into())
            .spawn(move || {
                let mut backoff = Duration::from_secs(2);
                let mut pulled_once = false;
                loop {
                    let pending_now = q_bg.lock().len();
                    if pending_now == 0 && pulled_once {
                        let _ = rx.recv();
                        std::thread::sleep(Duration::from_millis(250));
                        while rx.try_recv().is_ok() {}
                        continue;
                    }
                    st_bg.lock().busy = true;
                    let r = remote.read().clone();
                    let res = sync_once(&r, &p_bg, &q_bg, &e_bg);
                    {
                        let mut st = st_bg.lock();
                        st.busy = false;
                        st.pending = q_bg.lock().len();
                        match &res {
                            Ok(()) => {
                                st.error = None;
                                st.last_ok_ms = Some(wall_ms());
                                pulled_once = true;
                            }
                            Err(e) => {
                                st.error = Some(e.clone());
                            }
                        }
                    }
                    repaint();
                    if res.is_err() {
                        let _ = rx.recv_timeout(backoff);
                        backoff = (backoff * 2).min(Duration::from_secs(30));
                    } else {
                        backoff = Duration::from_secs(2);
                    }
                }
            })
            .expect("spawn stat-sync thread");

        StatSync {
            paths,
            queue,
            entries,
            status,
            wake: tx,
        }
    }

    pub fn snapshot(&self) -> Vec<StatEntry> {
        self.entries.read().clone()
    }

    pub fn save_entry(&self, mut entry: StatEntry) -> Result<(), String> {
        entry.ensure_id();
        entry.updated_ms = wall_ms();
        if let Some(prev) = load_stat_local(&self.paths, &entry.id) {
            entry.revision = prev.revision.max(entry.revision) + 1;
        } else {
            entry.revision = entry.revision.max(1);
        }
        save_stat_local(&self.paths, &entry).map_err(|e| e.to_string())?;
        {
            let mut q = self.queue.lock();
            q.deletes.remove(&entry.id);
            q.uploads.insert(entry.id.clone(), entry.revision);
            q.save(&self.paths);
            self.status.lock().pending = q.len();
        }
        *self.entries.write() = list_stats_local(&self.paths);
        let _ = self.wake.send(());
        Ok(())
    }

    pub fn delete_entry(&self, id: &str) {
        delete_stat_local(&self.paths, id);
        {
            let mut q = self.queue.lock();
            q.uploads.remove(id);
            q.deletes.insert(id.to_string());
            q.save(&self.paths);
            self.status.lock().pending = q.len();
        }
        *self.entries.write() = list_stats_local(&self.paths);
        let _ = self.wake.send(());
    }

    pub fn import_folder(&self) -> ImportReport {
        let report = ingest_import_dir(&self.paths);
        if !report.added.is_empty() {
            {
                let mut q = self.queue.lock();
                for s in &report.added {
                    q.deletes.remove(&s.id);
                    q.uploads.insert(s.id.clone(), s.revision.max(1));
                }
                q.save(&self.paths);
                self.status.lock().pending = q.len();
            }
            *self.entries.write() = list_stats_local(&self.paths);
            let _ = self.wake.send(());
        }
        report
    }

    pub fn kick(&self) {
        let _ = self.wake.send(());
    }
}

fn sync_once(api: &dyn StatApi, paths: &Paths, queue: &Mutex<StatQueue>, entries: &RwLock<Vec<StatEntry>>) -> Result<(), String> {
    let snap = queue.lock().clone();
    if !snap.uploads.is_empty() {
        let mut batch = Vec::new();
        for id in snap.uploads.keys() {
            if let Some(s) = load_stat_local(paths, id) {
                batch.push(s);
            }
        }
        api.put_batch(&batch)?;
        let mut q = queue.lock();
        for (id, rev) in &snap.uploads {
            if q.uploads.get(id).copied() == Some(*rev) {
                q.uploads.remove(id);
            }
        }
        q.save(paths);
    }

    for id in &snap.deletes {
        api.delete(id)?;
        let mut q = queue.lock();
        q.deletes.remove(id);
        q.save(paths);
    }

    // Pull remote entries and merge newer revisions into local cache.
    let remote_list = api.list()?;
    let pending_deletes = queue.lock().deletes.clone();
    let mut changed = false;
    for r in remote_list {
        if pending_deletes.contains(&r.id) {
            continue;
        }
        let keep_local = load_stat_local(paths, &r.id).is_some_and(|l| l.revision >= r.revision);
        if !keep_local && save_stat_local(paths, &r).is_ok() {
            changed = true;
        }
    }
    if changed {
        *entries.write() = list_stats_local(paths);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use squadprob_core::stats::KitRole;

    struct MemApi {
        rows: Mutex<BTreeMap<String, StatEntry>>,
    }

    impl StatApi for MemApi {
        fn list(&self) -> Result<Vec<StatEntry>, String> {
            Ok(self.rows.lock().values().cloned().collect())
        }
        fn put(&self, s: &StatEntry) -> Result<(), String> {
            self.rows.lock().insert(s.id.clone(), s.clone());
            Ok(())
        }
        fn put_batch(&self, list: &[StatEntry]) -> Result<(), String> {
            let mut m = self.rows.lock();
            for s in list {
                let keep = m.get(&s.id).is_some_and(|cur| cur.revision > s.revision);
                if !keep {
                    m.insert(s.id.clone(), s.clone());
                }
            }
            Ok(())
        }
        fn delete(&self, id: &str) -> Result<(), String> {
            self.rows.lock().remove(id);
            Ok(())
        }
    }

    #[test]
    fn sync_pushes_batch_and_pulls_remote_without_duplicates() {
        let dir = std::env::temp_dir().join(format!("squadprob_stat_sync_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let paths = Paths { root: dir.clone() };
        std::fs::create_dir_all(paths.stats()).unwrap();
        std::fs::create_dir_all(paths.stats_import()).unwrap();

        let mut local = StatEntry {
            played_at: "2026-12-24".into(),
            layer: "Narva_RAAS_v1".into(),
            kit: KitRole::Medic,
            kills: 5,
            revives: 14,
            total_score: 1200,
            ..Default::default()
        };
        local.ensure_id();
        save_stat_local(&paths, &local).unwrap();

        let mut q = StatQueue::default();
        q.uploads.insert(local.id.clone(), 1);
        let q_mtx = Mutex::new(q);
        let entries = RwLock::new(vec![local.clone()]);

        let mut remote_only = StatEntry {
            played_at: "2026-12-23".into(),
            layer: "Gorodok_AAS_v1".into(),
            kit: KitRole::Rifleman,
            kills: 9,
            total_score: 900,
            ..Default::default()
        };
        remote_only.ensure_id();

        let api = MemApi {
            rows: Mutex::new(BTreeMap::from([(remote_only.id.clone(), remote_only.clone())])),
        };

        sync_once(&api, &paths, &q_mtx, &entries).unwrap();
        assert_eq!(q_mtx.lock().len(), 0);
        assert_eq!(api.rows.lock().len(), 2);
        assert_eq!(entries.read().len(), 2);

        let _ = std::fs::remove_dir_all(&dir);
    }
}

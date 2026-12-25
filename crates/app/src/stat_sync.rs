//! Standalone Stat Tracker sync: local-first persistence in `stats/`, drop-in CSV/TSV seeding
//! from `stats-import/`, and a background sync queue that trades entries with `/api/v2/stats`.

use crate::net::Remote;
use crate::store::{
    atomic_write, delete_stat_local, ingest_import_dir, list_stats_local, load_stat_local, save_stat_local, sort_stats, wall_ms,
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
        Self::with_api(move || remote.read().clone(), paths, repaint)
    }

    fn with_api<A: StatApi>(api: impl Fn() -> A + Send + 'static, paths: Paths, repaint: impl Fn() + Send + 'static) -> StatSync {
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
                        match rx.recv() {
                            Ok(()) => {}
                            Err(_) => return,
                        }
                        std::thread::sleep(Duration::from_millis(250));
                        while rx.try_recv().is_ok() {}
                        continue;
                    }
                    st_bg.lock().busy = true;
                    let r = api();
                    let res = sync_once(&r, &p_bg, &q_bg, &e_bg);
                    let pending_after = q_bg.lock().len();
                    {
                        let mut st = st_bg.lock();
                        st.busy = false;
                        st.pending = pending_after;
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
                        match rx.recv_timeout(backoff) {
                            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => return,
                            _ => {}
                        }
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
        let pending = {
            let mut q = self.queue.lock();
            if let Some(prev) = load_stat_local(&self.paths, &entry.id) {
                entry.revision = prev.revision.max(entry.revision) + 1;
            } else {
                entry.revision = entry.revision.max(1);
            }
            save_stat_local(&self.paths, &entry).map_err(|e| e.to_string())?;
            q.deletes.remove(&entry.id);
            q.uploads.insert(entry.id.clone(), entry.revision);
            q.save(&self.paths);
            let mut e = self.entries.write();
            if let Some(existing) = e.iter_mut().find(|x| x.id == entry.id) {
                *existing = entry;
            } else {
                e.push(entry);
            }
            sort_stats(&mut e);
            q.len()
        };
        self.status.lock().pending = pending;
        let _ = self.wake.send(());
        Ok(())
    }

    pub fn delete_entry(&self, id: &str) {
        let pending = {
            let mut q = self.queue.lock();
            delete_stat_local(&self.paths, id);
            q.uploads.remove(id);
            q.deletes.insert(id.to_string());
            q.save(&self.paths);
            self.entries.write().retain(|e| e.id != id);
            q.len()
        };
        self.status.lock().pending = pending;
        let _ = self.wake.send(());
    }

    pub fn import_folder(&self) -> ImportReport {
        let (report, pending) = {
            let mut q = self.queue.lock();
            let report = ingest_import_dir(&self.paths);
            if !report.added.is_empty() {
                for s in &report.added {
                    q.deletes.remove(&s.id);
                    q.uploads.insert(s.id.clone(), s.revision.max(1));
                }
                q.save(&self.paths);
                *self.entries.write() = list_stats_local(&self.paths);
            }
            (report, q.len())
        };
        self.status.lock().pending = pending;
        if !report.added.is_empty() {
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
        let batch: Vec<StatEntry> = {
            let _q = queue.lock();
            snap.uploads.keys().filter_map(|id| load_stat_local(paths, id)).collect()
        };
        api.put_batch(&batch)?;
        let mut q = queue.lock();
        let mut dirty = false;
        for (id, rev) in &snap.uploads {
            if q.uploads.get(id).copied() == Some(*rev) {
                q.uploads.remove(id);
                dirty = true;
            }
        }
        if dirty {
            q.save(paths);
        }
    }

    for id in &snap.deletes {
        api.delete(id)?;
        let mut q = queue.lock();
        if q.deletes.remove(id) {
            q.save(paths);
        }
    }

    // Pull remote entries and merge newer revisions into local cache without resurrecting pending deletes.
    let remote_list = api.list()?;
    let q = queue.lock();
    let mut changed = false;
    for r in remote_list {
        if q.deletes.contains(&r.id) || snap.deletes.contains(&r.id) {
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

    #[test]
    fn rapid_deletes_do_not_deadlock_or_resurrect_during_sync() {
        let dir = std::env::temp_dir().join(format!("squadprob_stat_rapid_del_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let paths = Paths { root: dir.clone() };
        std::fs::create_dir_all(paths.stats()).unwrap();
        std::fs::create_dir_all(paths.stats_import()).unwrap();

        #[derive(Clone, Default)]
        struct HangingApi {
            rows: Arc<Mutex<BTreeMap<String, StatEntry>>>,
            gate: Arc<Mutex<()>>,
        }
        impl StatApi for HangingApi {
            fn list(&self) -> Result<Vec<StatEntry>, String> {
                let _g = self.gate.lock();
                Ok(self.rows.lock().values().cloned().collect())
            }
            fn put(&self, s: &StatEntry) -> Result<(), String> {
                let _g = self.gate.lock();
                self.rows.lock().insert(s.id.clone(), s.clone());
                Ok(())
            }
            fn put_batch(&self, list: &[StatEntry]) -> Result<(), String> {
                let _g = self.gate.lock();
                let mut m = self.rows.lock();
                for s in list {
                    m.insert(s.id.clone(), s.clone());
                }
                Ok(())
            }
            fn delete(&self, id: &str) -> Result<(), String> {
                let _g = self.gate.lock();
                self.rows.lock().remove(id);
                Ok(())
            }
        }

        let api = HangingApi::default();
        let mut ids = Vec::new();
        for i in 0..30 {
            let mut e = StatEntry {
                played_at: "2026-12-24".into(),
                ext_match_id: format!("#{i:03}"),
                kills: i,
                ..Default::default()
            };
            e.ensure_id();
            save_stat_local(&paths, &e).unwrap();
            api.rows.lock().insert(e.id.clone(), e.clone());
            ids.push(e.id);
        }

        let hold = api.gate.lock();
        let sync = StatSync::with_api({
            let api = api.clone();
            move || api.clone()
        }, paths.clone(), || {});

        // Rapidly delete all 30 entries while background sync is blocked on network I/O.
        for id in &ids {
            sync.delete_entry(id);
        }
        assert!(sync.snapshot().is_empty());
        drop(hold);

        let t0 = std::time::Instant::now();
        while sync.status.lock().pending > 0 || sync.status.lock().busy {
            assert!(t0.elapsed().as_secs() < 10, "timed out waiting for stat-sync");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(sync.snapshot().is_empty());
        assert!(api.rows.lock().is_empty());

        drop(sync);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

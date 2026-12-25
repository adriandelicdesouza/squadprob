//! Panic / crash handler: writes a scrubbed JSON crash report locally under
//! `<SQUADPROB_HOME>/crashes/` and uploads pending reports to the homeserver on the next launch
//! (`POST /api/v2/crashes`, #435).

use crate::net::Remote;
use crate::store::{atomic_write, wall_ms, Paths};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Keep at most this many crash files locally so a crash loop cannot fill the disk.
const MAX_LOCAL_CRASHES: usize = 20;
/// Cap uploaded/stored report bodies to stay well under the homeserver's 256 KB limit.
const MAX_REPORT_BYTES: usize = 240 * 1024;
const MAX_MESSAGE_CHARS: usize = 4096;
const MAX_BACKTRACE_CHARS: usize = 64 * 1024;

/// Non-sensitive runtime context included in crash reports.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CrashContext {
    pub screen: String,
    pub layer: Option<String>,
    pub view_3d: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CrashReport {
    pub id: String,
    pub version: String,
    pub os: String,
    pub arch: String,
    pub timestamp_ms: i64,
    pub thread: String,
    pub message: String,
    pub location: Option<String>,
    pub backtrace: String,
    pub context: CrashContext,
}

static CONTEXT: Mutex<CrashContext> = Mutex::new(CrashContext { screen: String::new(), layer: None, view_3d: false });

/// Update the active screen/layer metadata attached to any crash report.
pub fn set_context(screen: &str, layer: Option<&str>, view_3d: bool) {
    let mut ctx = CONTEXT.lock();
    if ctx.screen == screen && ctx.layer.as_deref() == layer && ctx.view_3d == view_3d {
        return;
    }
    ctx.screen.clear();
    ctx.screen.push_str(screen);
    ctx.layer = layer.map(str::to_string);
    ctx.view_3d = view_3d;
}

fn snapshot_context() -> CrashContext {
    CONTEXT.try_lock().map(|c| c.clone()).unwrap_or_default()
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max_chars).collect();
        out.push_str("\n...[truncated]");
        out
    }
}

/// Remove local home directory paths and obvious token strings before writing or uploading a crash.
pub fn scrub(text: &str) -> String {
    let prefixes: Vec<String> = ["SQUADPROB_HOME", "USERPROFILE", "LOCALAPPDATA", "HOME"]
        .into_iter()
        .filter_map(|v| std::env::var(v).ok())
        .collect();
    scrub_with(text, &prefixes)
}

fn scrub_with(text: &str, prefixes: &[String]) -> String {
    let mut out = text.to_string();
    for val in prefixes {
        let trimmed = val.trim_end_matches(['/', '\\']);
        if trimmed.len() >= 3 {
            out = out.replace(trimmed, "<HOME>");
            let alt = trimmed.replace('\\', "/");
            if alt != trimmed {
                out = out.replace(&alt, "<HOME>");
            }
        }
    }
    // Redact Cloudflare Access client secrets and Authorization headers if present.
    let mut cleaned = String::with_capacity(out.len());
    for line in out.split_inclusive('\n') {
        let low = line.to_ascii_lowercase();
        if low.contains("cf-access-client-secret") || low.contains("client_secret") || low.contains("authorization:") {
            cleaned.push_str("<REDACTED>\n");
        } else {
            cleaned.push_str(line);
        }
    }
    cleaned
}

fn panic_payload(info: &std::panic::PanicHookInfo<'_>) -> String {
    if let Some(s) = info.payload().downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = info.payload().downcast_ref::<String>() {
        s.clone()
    } else {
        "non-string panic payload".to_string()
    }
}

/// Write a crash report JSON file into `dir` and prune old files beyond `MAX_LOCAL_CRASHES`.
pub fn write_report(dir: &Path, report: &CrashReport) -> Result<PathBuf, String> {
    let bytes = serde_json::to_vec_pretty(report).map_err(|e| e.to_string())?;
    let bytes = if bytes.len() > MAX_REPORT_BYTES {
        let mut slim = report.clone();
        slim.backtrace = truncate_chars(&slim.backtrace, 8 * 1024);
        serde_json::to_vec_pretty(&slim).map_err(|e| e.to_string())?
    } else {
        bytes
    };
    let path = dir.join(format!("{}.json", report.id));
    atomic_write(&path, &bytes).map_err(|e| e.to_string())?;
    prune_crashes(dir, MAX_LOCAL_CRASHES);
    Ok(path)
}

fn crash_files(dir: &Path) -> Vec<PathBuf> {
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut files: Vec<PathBuf> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file() && p.extension().and_then(|e| e.to_str()) == Some("json"))
        .collect();
    files.sort();
    files
}

fn is_sent(path: &Path) -> bool {
    path.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.ends_with(".sent.json"))
}

fn prune_crashes(dir: &Path, keep: usize) {
    let files = crash_files(dir);
    if files.len() <= keep {
        return;
    }
    for p in files.iter().take(files.len() - keep) {
        let _ = std::fs::remove_file(p);
    }
}

/// Install a process-wide panic hook that writes a crash report to `<SQUADPROB_HOME>/crashes/`
/// before forwarding to the previous hook. Safe to call once at startup.
pub fn install(paths: Paths) {
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let ts = wall_ms();
            let pid = std::process::id();
            let id = format!("crash-{ts}-{pid}");
            let thread = std::thread::current().name().unwrap_or("unnamed").to_string();
            let message = truncate_chars(&scrub(&panic_payload(info)), MAX_MESSAGE_CHARS);
            let location = info.location().map(|l| scrub(&format!("{}:{}:{}", l.file(), l.line(), l.column())));
            let bt = std::backtrace::Backtrace::force_capture().to_string();
            let backtrace = truncate_chars(&scrub(&bt), MAX_BACKTRACE_CHARS);
            let report = CrashReport {
                id,
                version: env!("CARGO_PKG_VERSION").to_string(),
                os: std::env::consts::OS.to_string(),
                arch: std::env::consts::ARCH.to_string(),
                timestamp_ms: ts,
                thread,
                message,
                location,
                backtrace,
                context: snapshot_context(),
            };
            let _ = write_report(&paths.crashes(), &report);
        }));
        prev(info);
    }));
}

/// Upload every unsent `*.json` report in `dir` via `send`, marking each uploaded file as
/// `*.sent.json`. Stops at the first send error (e.g. offline) so remaining reports retry next run.
pub fn upload_pending_with(dir: &Path, mut send: impl FnMut(&[u8]) -> Result<(), String>) -> usize {
    let mut uploaded = 0usize;
    for path in crash_files(dir) {
        if is_sent(&path) {
            continue;
        }
        let Ok(bytes) = std::fs::read(&path) else { continue };
        if bytes.is_empty() || bytes.len() > MAX_REPORT_BYTES || serde_json::from_slice::<serde_json::Value>(&bytes).is_err() {
            continue;
        }
        match send(&bytes) {
            Ok(()) => {
                uploaded += 1;
                if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                    let sent = path.with_file_name(format!("{stem}.sent.json"));
                    let _ = std::fs::rename(&path, sent);
                }
            }
            Err(_) => break,
        }
    }
    uploaded
}

/// Spawn a single background thread to upload any unsent local crash reports to the homeserver.
pub fn upload_pending(paths: Paths, remote: Remote, enabled: bool) {
    if !enabled || remote.base.is_empty() {
        return;
    }
    let dir = paths.crashes();
    if pending_count(&paths) == 0 {
        return;
    }
    let _ = std::thread::Builder::new().name("crash-upload".into()).spawn(move || {
        let _ = upload_pending_with(&dir, |bytes| remote.api_post("crashes", bytes));
    });
}

/// Number of local crash reports waiting to be uploaded.
pub fn pending_count(paths: &Paths) -> usize {
    crash_files(&paths.crashes()).into_iter().filter(|p| !is_sent(p)).count()
}

/// Total number of local crash reports stored in the crashes folder.
pub fn total_count(paths: &Paths) -> usize {
    crash_files(&paths.crashes()).len()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_report(id: &str) -> CrashReport {
        CrashReport {
            id: id.into(),
            version: "6.1.0-rc3".into(),
            os: "linux".into(),
            arch: "x86_64".into(),
            timestamp_ms: 1_700_000_000_000,
            thread: "main".into(),
            message: "index out of bounds".into(),
            location: Some("crates/app/src/live.rs:42:5".into()),
            backtrace: "0: squadprob::live::draw\n".into(),
            context: CrashContext { screen: "Live".into(), layer: Some("Narva_RAAS_v1".into()), view_3d: true },
        }
    }

    #[test]
    fn scrub_strips_home_paths_and_secret_lines() {
        let prefixes = vec![r"C:\Users\Tester".to_string(), "/home/tester".to_string()];
        let raw = "panic at C:\\Users\\Tester\\squadprob\\foo.rs and /home/tester/squadprob/bar.rs\nCF-Access-Client-Secret: supersecret\nok line\n";
        let clean = scrub_with(raw, &prefixes);
        assert!(!clean.contains("Tester"), "windows home path leaked: {clean}");
        assert!(!clean.contains("/home/tester"), "unix home path leaked: {clean}");
        assert!(clean.contains(r"<HOME>\squadprob\foo.rs"), "{clean}");
        assert!(clean.contains("<HOME>/squadprob/bar.rs"), "{clean}");
        assert!(!clean.contains("supersecret"), "secret leaked: {clean}");
        assert!(clean.contains("<REDACTED>"), "{clean}");
        assert!(clean.contains("ok line"), "{clean}");

        if let Some(env_home) = ["HOME", "USERPROFILE"].into_iter().find_map(|v| std::env::var(v).ok()) {
            let trimmed = env_home.trim_end_matches(['/', '\\']);
            if trimmed.len() >= 3 {
                let env_clean = scrub(&format!("path={trimmed}/file.rs"));
                assert!(!env_clean.contains(trimmed), "env home leaked: {env_clean}");
                assert!(env_clean.contains("<HOME>/file.rs"), "{env_clean}");
            }
        }
    }

    #[test]
    fn write_report_persists_json_and_prunes_oldest() {
        let dir = std::env::temp_dir().join(format!("squadprob_crash_prune_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for i in 0..25 {
            let id = format!("crash-{:04}-1", i);
            write_report(&dir, &sample_report(&id)).unwrap();
        }
        let kept = crash_files(&dir);
        assert_eq!(kept.len(), MAX_LOCAL_CRASHES);
        // Oldest 5 (0000..0004) were pruned; newest (0024) stays.
        assert!(kept.first().unwrap().file_name().unwrap().to_str().unwrap().contains("0005"));
        assert!(kept.last().unwrap().file_name().unwrap().to_str().unwrap().contains("0024"));
        let parsed: CrashReport = serde_json::from_slice(&std::fs::read(kept.last().unwrap()).unwrap()).unwrap();
        assert_eq!(parsed.id, "crash-0024-1");
        assert_eq!(parsed.context.layer.as_deref(), Some("Narva_RAAS_v1"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn upload_pending_marks_sent_and_stops_on_offline_error() {
        let dir = std::env::temp_dir().join(format!("squadprob_crash_upload_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        write_report(&dir, &sample_report("crash-0001-1")).unwrap();
        write_report(&dir, &sample_report("crash-0002-1")).unwrap();
        write_report(&dir, &sample_report("crash-0003-1")).unwrap();

        // First call succeeds on #1, then fails offline on #2 -> #1 marked sent, #2 & #3 stay pending.
        let mut calls = 0usize;
        let sent = upload_pending_with(&dir, |_b| {
            calls += 1;
            if calls == 1 { Ok(()) } else { Err("offline".into()) }
        });
        assert_eq!(sent, 1);
        assert!(dir.join("crash-0001-1.sent.json").exists());
        assert!(dir.join("crash-0002-1.json").exists());
        assert!(dir.join("crash-0003-1.json").exists());

        // Second call uploads only the remaining 2 (does not re-upload #1).
        let mut ids = Vec::new();
        let sent2 = upload_pending_with(&dir, |b| {
            let r: CrashReport = serde_json::from_slice(b).unwrap();
            ids.push(r.id);
            Ok(())
        });
        assert_eq!(sent2, 2);
        assert_eq!(ids, vec!["crash-0002-1", "crash-0003-1"]);
        // Third call sends nothing.
        assert_eq!(upload_pending_with(&dir, |_| Ok(())), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

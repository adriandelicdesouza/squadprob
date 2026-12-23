//! Windows resources for squadprob.exe: version info, application manifest and icon (#135).
//! An exe without them looks like a dropper to Windows Defender's behaviour model.

/// Embeds every docs/releases/*.md so the Settings changelog (#280) needs no files at run time.
fn embed_release_notes() {
    let dir = std::path::Path::new(&std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("../../docs/releases");
    println!("cargo:rerun-if-changed={}", dir.display());
    let mut out = String::from("pub static RELEASE_NOTES: &[(&str, &str)] = &[\n");
    let mut files: Vec<_> = std::fs::read_dir(&dir).into_iter().flatten().flatten().map(|e| e.path()).collect();
    files.sort();
    for f in files {
        if f.extension().and_then(|e| e.to_str()) != Some("md") {
            continue;
        }
        let Some(stem) = f.file_stem().and_then(|s| s.to_str()) else { continue };
        let abs = std::fs::canonicalize(&f).unwrap_or(f.clone());
        out.push_str(&format!("    ({:?}, include_str!({:?})),\n", stem, abs.to_string_lossy()));
    }
    out.push_str("];\n");
    let dest = std::path::Path::new(&std::env::var("OUT_DIR").unwrap()).join("release_notes.rs");
    std::fs::write(dest, out).unwrap();
}

fn main() {
    embed_release_notes();
    println!("cargo:rerun-if-changed=assets/windows/squadprob.manifest");
    println!("cargo:rerun-if-changed=assets/windows/squadprob.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let version = std::env::var("CARGO_PKG_VERSION").unwrap();
    let mut res = winresource::WindowsResource::new();
    res.set_icon("assets/windows/squadprob.ico")
        .set_manifest_file("assets/windows/squadprob.manifest")
        .set("ProductName", "squadprob")
        .set("FileDescription", "squadprob - Squad match planner")
        .set("CompanyName", "adriandelicdesouza")
        .set("LegalCopyright", "Copyright (c) 2026 adriandelicdesouza")
        .set("OriginalFilename", "squadprob.exe")
        .set("InternalName", "squadprob")
        .set("Comments", "https://github.com/adriandelicdesouza/squadprob")
        .set("FileVersion", &version)
        .set("ProductVersion", &version);
    if let Err(e) = res.compile() {
        panic!("couldn't embed the Windows resources: {e}");
    }
}

//! Windows resources for squadprob.exe: version info, application manifest and icon (#135).
//! An exe without them looks like a dropper to Windows Defender's behaviour model.

fn main() {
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

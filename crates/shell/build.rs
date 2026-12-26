//! Gives the program its icon, its manifest and what Explorer says about it.
use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=res");
    let mut r = winresource::WindowsResource::new();
    r.set_icon("res/smooth.ico")
        .set_manifest_file("res/smooth.manifest")
        .set("ProductName", "Smooth")
        .set("FileDescription", "Smooth")
        .set("LegalCopyright", "Smooth contributors, GPL-3.0");
    if r.compile().is_ok() {
        return;
    }
    // GNU windres fails when OUT_DIR contains spaces; compile icon + manifest in a space-free temp dir.
    let tmp = std::env::temp_dir().join("smooth-res-build");
    let _ = std::fs::create_dir_all(&tmp);
    let _ = std::fs::copy("res/smooth.ico", tmp.join("smooth.ico"));
    let _ = std::fs::copy("res/smooth.manifest", tmp.join("smooth.manifest"));
    let rc = tmp.join("smooth.rc");
    let obj = PathBuf::from(std::env::var_os("OUT_DIR").unwrap_or_else(|| tmp.clone().into())).join("smooth-res.o");
    let _ = std::fs::write(&rc, "1 ICON \"smooth.ico\"\n1 24 \"smooth.manifest\"\n");
    let ok = Command::new("windres")
        .current_dir(&tmp)
        .args(["--use-temp-file", "-O", "coff", "-i", "smooth.rc", "-o"])
        .arg(&obj)
        .status()
        .is_ok_and(|s| s.success());
    if ok {
        println!("cargo:rustc-link-arg={}", obj.display());
    } else {
        println!("cargo:warning=no icon: windres fallback failed");
    }
}

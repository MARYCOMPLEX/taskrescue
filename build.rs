use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=app.rc");
    println!("cargo:rerun-if-changed=app.manifest");
    println!("cargo:rerun-if-changed=assets/taskrescue.ico");

    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let target_env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();

    if target_env == "gnu" {
        let rc_path = manifest_dir.join("app.rc");
        let res_obj = out_dir.join("taskrescue_res.o");
        let status = Command::new("windres")
            .current_dir(&manifest_dir)
            .args([
                rc_path.to_str().unwrap(),
                "-O",
                "coff",
                "-o",
                res_obj.to_str().unwrap(),
            ])
            .status()
            .expect("failed to execute windres for Windows icon & manifest resource");
        assert!(status.success(), "windres failed with status {status}");
        println!("cargo:rustc-link-arg-bin=taskrescue={}", res_obj.display());
    } else if target_env == "msvc" {
        let rc_path = manifest_dir.join("app.rc");
        let res_file = out_dir.join("taskrescue.res");
        let ok = Command::new("rc.exe")
            .current_dir(&manifest_dir)
            .args([
                "/nologo",
                "/fo",
                res_file.to_str().unwrap(),
                rc_path.to_str().unwrap(),
            ])
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if ok {
            println!("cargo:rustc-link-arg-bin=taskrescue={}", res_file.display());
        } else {
            let manifest_path = manifest_dir.join("app.manifest");
            println!("cargo:rustc-link-arg-bin=taskrescue=/MANIFEST:EMBED");
            println!(
                "cargo:rustc-link-arg-bin=taskrescue=/MANIFESTINPUT:{}",
                manifest_path.display()
            );
        }
    }
}

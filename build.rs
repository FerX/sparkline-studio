use std::{env, path::PathBuf, process::Command};

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    if env::var("TARGET").as_deref() != Ok("x86_64-pc-windows-gnu") {
        return;
    }

    let resource = "native/windows/sparkline.rc";
    println!("cargo::rerun-if-changed={resource}");
    println!("cargo::rerun-if-changed=assets/icons/SparkLine.ico");

    let object =
        PathBuf::from(env::var_os("OUT_DIR").expect("Cargo sets OUT_DIR")).join("sparkline-icon.o");
    let status = Command::new("x86_64-w64-mingw32-windres")
        .args(["--output-format=coff", "--input", resource, "--output"])
        .arg(&object)
        .status()
        .expect("Install MinGW-w64 with x86_64-w64-mingw32-windres in PATH");
    assert!(status.success(), "Windows icon resource compilation failed");

    println!(
        "cargo::rustc-link-arg-bin=sparkline-studio={}",
        object.display()
    );
}

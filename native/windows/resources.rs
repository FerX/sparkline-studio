use std::{env, fs, path::PathBuf, process::Command};

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-changed={}", file!());
    if env::var("TARGET").as_deref() != Ok("x86_64-pc-windows-gnu") {
        return;
    }
    let bin = env!("CARGO_PKG_NAME");
    let (root, description) = match bin {
        "sparkline-studio" => (".", "SparkLine Studio"),
        "sparkline-python-worker" => ("..", "SparkLine Studio Python worker"),
        "sparkline-pdf-worker" => ("..", "SparkLine Studio PDF worker"),
        _ => panic!("Unknown Windows binary"),
    };
    for file in [
        "native/windows/sparkline.rc",
        "assets/icons/SparkLine.ico",
        "Cargo.toml",
        "BUILD_REVISION",
    ] {
        println!("cargo::rerun-if-changed={root}/{file}");
    }
    let root = PathBuf::from(root);
    let manifest = fs::read_to_string(root.join("Cargo.toml")).unwrap();
    let version = manifest
        .lines()
        .find_map(|s| s.strip_prefix("version = \""))
        .and_then(|s| s.strip_suffix('"'))
        .expect("Missing product version");
    let revision = fs::read_to_string(root.join("BUILD_REVISION")).unwrap();
    let version = format!("{version}.{}", revision.trim());
    assert_eq!(version.split('.').count(), 4);
    for field in version.split('.') {
        assert_eq!(field.parse::<u16>().unwrap().to_string(), field);
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let object = out.join("sparkline-resources.o");
    let input = out.join("product.rc");
    let template = fs::read_to_string(root.join("native/windows/sparkline.rc")).unwrap();
    let icon = if root.to_str() == Some(".") {
        "1 ICON \"assets/icons/SparkLine.ico\""
    } else {
        ""
    };
    fs::write(
        &input,
        template
            .replace("@ICON@", icon)
            .replace("@PRODUCT@", &version)
            .replace("@FIELDS@", &version.replace('.', ","))
            .replace("@DESCRIPTION@", description)
            .replace("@BINARY@", bin),
    )
    .unwrap();
    let status = Command::new("x86_64-w64-mingw32-windres")
        .current_dir(root)
        .args(["--output-format=coff", "--input"])
        .arg(input)
        .arg("--output")
        .arg(&object)
        .status()
        .expect("Install MinGW-w64 with x86_64-w64-mingw32-windres in PATH");
    assert!(status.success(), "Windows resource compilation failed");
    println!("cargo::rustc-link-arg-bin={bin}={}", object.display());
}

mod resources {
    include!("native/windows/resources.rs");
    pub fn link() {
        main()
    }
}

fn main() {
    resources::link();
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux") {
        println!("cargo:rerun-if-changed=native/camera/v4l.c");
        cc::Build::new()
            .file("native/camera/v4l.c")
            .compile("spark_v4l");
        return;
    }
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }
    println!("cargo:rerun-if-changed=native/camera/still.m");
    let arch = match std::env::var("CARGO_CFG_TARGET_ARCH").unwrap().as_str() {
        "aarch64" => "arm64",
        "x86_64" => "x86_64",
        _ => panic!("Unknown Darwin architecture"),
    };
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    let object = out.join("still.o");
    assert!(std::process::Command::new("xcrun")
        .args([
            "--sdk",
            "macosx",
            "clang",
            "-arch",
            arch,
            "-fobjc-arc",
            "-fblocks",
            "-c",
            "native/camera/still.m",
            "-o"
        ])
        .arg(&object)
        .status()
        .unwrap()
        .success());
    println!("cargo:rustc-link-arg={}", object.display());
    for name in ["AVFoundation", "Foundation", "CoreMedia", "CoreVideo"] {
        println!("cargo:rustc-link-lib=framework={name}")
    }
}

use std::{
    env, fs,
    path::{Path, PathBuf},
};

fn main() {
    let out = PathBuf::from(env::var("OUT_DIR").unwrap());
    println!("cargo:rerun-if-env-changed=TARGET");
    let include = if env::var("HOST") == env::var("TARGET") {
        installed()
    } else {
        bundled()
    };
    println!(
        "cargo:rerun-if-changed={}",
        include.join("iio/iio.h").display()
    );
    bindgen::Builder::default()
        .header(include.join("iio/iio.h").to_str().unwrap())
        .clang_arg(format!("-I{}", include.display()))
        .allowlist_function("iio_.*")
        .use_core()
        .generate()
        .expect("bindgen failed on iio.h")
        .write_to_file(out.join("bindings.rs"))
        .unwrap();
}

/// Link this computer's library. Returns where its headers are.
fn installed() -> PathBuf {
    let lib = pkg_config::Config::new()
        .range_version("1.0".."2.0")
        .env_metadata(true)
        .probe("libiio")
        .expect("libiio 1.x is needed, see README.md");
    lib.include_paths
        .into_iter()
        .chain([PathBuf::from("/usr/include")])
        .find(|p| p.join("iio/iio.h").exists())
        .expect("iio/iio.h is missing")
}

/// Build a library for the boards, whose firmware has an older one, and link it
/// into the program. It only does `local:`, the radio on the board itself.
fn bundled() -> PathBuf {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("libiio");
    println!("cargo:rerun-if-changed={}", source.display());
    assert!(
        fs::exists(source.join("CMakeLists.txt")).unwrap_or(false),
        "run `git submodule update --init`"
    );
    let mut config = cmake::Config::new(&source);
    config
        .build_target("iio")
        .define("WITH_LOCAL_BACKEND", "ON")
        // It cannot find this by itself for another processor.
        .define("PTHREAD_LIBRARIES", "pthread");
    for unwanted in [
        "BUILD_SHARED_LIBS",
        "ENABLE_PACKAGING",
        "HAVE_DNS_SD",
        "LIBIIO_COMPAT",
        "WITH_DOC",
        "WITH_IIOD",
        "WITH_LOCAL_CONFIG",
        "WITH_NETWORK_BACKEND",
        "WITH_SERIAL_BACKEND",
        "WITH_USB_BACKEND",
        "WITH_UTILS",
        "WITH_XML_BACKEND",
        "WITH_ZSTD",
    ] {
        config.define(unwanted, "OFF");
    }
    let built = config.build().join("build");
    println!("cargo:rustc-link-search=native={}", built.display());
    println!("cargo:rustc-link-lib=static=iio");
    source.join("include")
}

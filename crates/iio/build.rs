use std::{
    env,
    fmt::Write,
    fs,
    path::{Path, PathBuf},
};

fn main() {
    let out = PathBuf::from(env::var("OUT_DIR").unwrap());
    let cross = env::var("HOST") != env::var("TARGET");
    println!("cargo:rerun-if-env-changed=TARGET");
    // The 1.x API is different, so refuse it here rather than fail to link.
    // The header is the same for all processors, so this computer's will do.
    let lib = pkg_config::Config::new()
        .range_version("0.21".."1.0")
        .env_metadata(true)
        .cargo_metadata(!cross)
        .probe("libiio")
        .expect("libiio 0.x development files are needed (libiio-dev)");
    let header = lib
        .include_paths
        .iter()
        .map(|p| p.join("iio.h"))
        .chain([PathBuf::from("/usr/include/iio.h")])
        .find(|p| p.exists())
        .expect("iio.h is missing");
    let bindings = bindgen::Builder::default()
        .header(header.to_str().unwrap())
        .allowlist_function("iio_.*")
        .use_core()
        .generate()
        .expect("bindgen failed on iio.h")
        .to_string();
    fs::write(out.join("bindings.rs"), &bindings).unwrap();
    if cross {
        stub(&out, &bindings);
    }
}

/// The boards have their own libiio, and only the linker needs to see one here.
/// An empty library with the same names and soname satisfies it.
fn stub(out: &Path, bindings: &str) {
    let mut source = String::new();
    for line in bindings.lines() {
        if let Some(rest) = line.trim().strip_prefix("pub fn iio_")
            && let Some((name, _)) = rest.split_once('(')
        {
            writeln!(source, "void iio_{name}(void) {{}}").unwrap();
        }
    }
    let file = out.join("stub.c");
    fs::write(&file, source).unwrap();
    let status = cc::Build::new()
        .get_compiler()
        .to_command()
        .args(["-shared", "-Wl,-soname,libiio.so.0", "-o"])
        .arg(out.join("libiio.so"))
        .arg(&file)
        .status()
        .expect("no C compiler for the target");
    assert!(status.success(), "cannot build the libiio stub");
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=dylib=iio");
}

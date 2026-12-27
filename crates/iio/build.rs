use std::{env, path::PathBuf};

fn main() {
    // The 1.x API is different, so refuse it here rather than fail to link.
    let lib = pkg_config::Config::new()
        .range_version("0.21".."1.0")
        .probe("libiio")
        .expect("libiio 0.x development files are needed (libiio-dev)");
    bindgen::Builder::default()
        .header_contents("wrapper.h", "#include <iio.h>")
        .clang_args(
            lib.include_paths
                .iter()
                .map(|p| format!("-I{}", p.display())),
        )
        .allowlist_function("iio_.*")
        .use_core()
        .generate()
        .expect("bindgen failed on iio.h")
        .write_to_file(PathBuf::from(env::var("OUT_DIR").unwrap()).join("bindings.rs"))
        .unwrap();
}

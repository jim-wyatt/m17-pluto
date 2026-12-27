use std::{env, path::PathBuf};

const SOURCES: &[&str] = &[
    "encode/convol.c",
    "encode/symbols.c",
    "decode/viterbi.c",
    "decode/symbols.c",
    "phy/sync.c",
    "phy/slice.c",
    "phy/interleave.c",
    "phy/randomize.c",
    "math/rrc.c",
    "math/math.c",
    "math/golay.c",
    "payload/lich.c",
    "payload/call.c",
    "payload/crc.c",
    "payload/lsf.c",
    "m17.c",
];

fn main() {
    let root = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap()).join("libm17");
    let header = root.join("m17.h");
    assert!(
        header.exists(),
        "libm17 is missing: run `git submodule update --init`"
    );
    println!("cargo:rerun-if-changed={}", root.display());

    cc::Build::new()
        .std("c11")
        .include(&root)
        .files(SOURCES.iter().map(|s| root.join(s)))
        .compile("m17");
    println!("cargo:rustc-link-lib=m");

    bindgen::Builder::default()
        .header(header.to_str().unwrap())
        .allowlist_file(".*/libm17/m17\\.h")
        .use_core()
        .generate()
        .expect("bindgen failed on m17.h")
        .write_to_file(PathBuf::from(env::var("OUT_DIR").unwrap()).join("bindings.rs"))
        .unwrap();
}

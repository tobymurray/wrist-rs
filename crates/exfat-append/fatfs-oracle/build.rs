//! Builds `FatFs` from the vendored release with the oracle's configuration.

use std::path::Path;

fn main() {
    let vendor = Path::new("../../../vendor/fatfs-r0.15");
    for f in ["ff.c", "ff.h", "ffunicode.c", "diskio.h"] {
        println!("cargo:rerun-if-changed={}", vendor.join(f).display());
    }
    println!("cargo:rerun-if-changed=csrc/ffconf.h");
    println!("cargo:rerun-if-changed=csrc/oracle.c");
    cc::Build::new()
        .include("csrc")
        .include(vendor)
        .file(vendor.join("ff.c"))
        .file(vendor.join("ffunicode.c"))
        .file("csrc/oracle.c")
        .warnings(false)
        .compile("fatfs");
}

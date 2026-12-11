// SPDX-License-Identifier: GPL-3.0-or-later
//! Builds the C++ shim over the vendored Signalsmith headers. No bindgen, no
//! network: the headers live in `vendor/` at the digests in `vendor/SHA256SUMS`.
fn main() {
    let mut build = cc::Build::new();
    build
        .cpp(true)
        .std("c++14")
        .file("src/shim.cpp")
        .include("vendor")
        // One optimisation level for every Cargo profile so debug test builds
        // and release builds run the same floating-point code.
        .opt_level(2)
        .warnings(true)
        // Output bits must not depend on contraction or fast-math flags that a
        // developer's CXXFLAGS might add; these are appended last and win.
        .flag_if_supported("-fno-fast-math")
        .flag_if_supported("-ffp-contract=off");
    if std::env::var_os("CARGO_FEATURE_ALLOC_PROBE").is_some() {
        build.define("SS_ALLOC_PROBE", None);
    }
    build.compile("rusty_stretch_shim");
    println!("cargo:rerun-if-changed=src/shim.cpp");
    println!("cargo:rerun-if-changed=vendor");
    println!("cargo:rerun-if-env-changed=CXXFLAGS");
}

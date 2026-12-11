// SPDX-License-Identifier: GPL-3.0-or-later
//! Builds the C++ shim over the vendored Signalsmith headers. No bindgen, no
//! network: the headers live in `vendor/` at the digests in `vendor/SHA256SUMS`.
fn main() {
    for var in [
        "CXXFLAGS",
        "CXXFLAGS_x86_64_unknown_linux_gnu",
        "CXXFLAGS_x86_64-unknown-linux-gnu",
    ] {
        if let Ok(flags) = std::env::var(var) {
            for flag in flags.split_whitespace() {
                let bad = matches!(flag, "-ffast-math" | "-Ofast" | "-ffp-contract=fast")
                    || flag == "-funsafe-math-optimizations";
                assert!(
                    !bad,
                    "daw-stretch: {var} contains `{flag}`; output must stay bit-identical \
                     across hosts, so fast-math and fused contraction are refused"
                );
            }
        }
    }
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
        // Defaults only: `cc` appends the environment's CXXFLAGS after these, so
        // a developer's flags can override them. The check below therefore
        // refuses to build with flags that change the output bits.
        .flag_if_supported("-fno-fast-math")
        .flag_if_supported("-ffp-contract=off");
    if std::env::var_os("CARGO_FEATURE_ALLOC_PROBE").is_some() {
        build.define("SS_ALLOC_PROBE", None);
    }
    build.compile("rusty_stretch_shim");
    println!("cargo:rerun-if-changed=src/shim.cpp");
    println!("cargo:rerun-if-changed=vendor");
    println!("cargo:rerun-if-env-changed=CXXFLAGS");
    println!("cargo:rerun-if-env-changed=CXXFLAGS_x86_64_unknown_linux_gnu");
    println!("cargo:rerun-if-env-changed=CXXFLAGS_x86_64-unknown-linux-gnu");
}

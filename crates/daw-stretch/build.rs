// SPDX-License-Identifier: GPL-3.0-or-later
//! Builds the C++ shim over the vendored Signalsmith headers. No bindgen, no
//! network: the headers live in `vendor/` at the digests in `vendor/SHA256SUMS`.
fn main() {
    // Best effort: refuse flags that change floating-point results. `cc` also
    // reads other variables (and `CXX` itself can carry flags), so this list
    // covers the documented names, not every possible route.
    let target = std::env::var("TARGET").unwrap_or_default();
    let mut vars = vec![
        "CXXFLAGS".to_string(),
        "TARGET_CXXFLAGS".to_string(),
        "HOST_CXXFLAGS".to_string(),
        "CXX".to_string(),
        format!("CXXFLAGS_{target}"),
        format!("CXXFLAGS_{}", target.replace('-', "_")),
        format!("CXX_{target}"),
        format!("CXX_{}", target.replace('-', "_")),
    ];
    vars.sort();
    vars.dedup();
    for var in &vars {
        println!("cargo:rerun-if-env-changed={var}");
        if let Ok(flags) = std::env::var(var) {
            for flag in flags.split_whitespace() {
                let bad = matches!(
                    flag,
                    "-ffast-math" | "-Ofast" | "-ffp-contract=fast" | "-funsafe-math-optimizations"
                );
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
        .flag_if_supported("-ffp-contract=off")
        // Link libstdc++ statically so shipped binaries need no system
        // libstdc++ at run time (GPL-3.0-or-later with the GCC Runtime Library
        // Exception; see THIRD_PARTY_NOTICES.md). Build-time consequence: the
        // build machine needs libstdc++.a (GCC static runtime package). This is
        // a release decision, owner-vetoable; see the PR description.
        .cpp_link_stdlib_static(true);
    if std::env::var_os("CARGO_FEATURE_ALLOC_PROBE").is_some() {
        build.define("SS_ALLOC_PROBE", None);
    }
    build.compile("rusty_stretch_shim");
    println!("cargo:rerun-if-changed=src/shim.cpp");
    println!("cargo:rerun-if-changed=vendor");
}

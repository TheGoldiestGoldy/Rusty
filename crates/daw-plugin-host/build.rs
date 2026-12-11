// SPDX-License-Identifier: GPL-3.0-or-later
fn main() {
    cc::Build::new()
        .file("src/lv2_log_shim.c")
        .file("src/lv2_worker_shim.c")
        .warnings(true)
        .compile("rusty_lv2_shims");
    println!("cargo:rerun-if-changed=src/lv2_log_shim.c");
    println!("cargo:rerun-if-changed=src/lv2_worker_shim.c");
}

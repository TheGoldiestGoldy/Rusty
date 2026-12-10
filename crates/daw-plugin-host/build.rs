// SPDX-License-Identifier: GPL-3.0-or-later
fn main() {
    cc::Build::new()
        .file("src/lv2_log_shim.c")
        .warnings(true)
        .compile("rusty_lv2_log_shim");
    println!("cargo:rerun-if-changed=src/lv2_log_shim.c");
}

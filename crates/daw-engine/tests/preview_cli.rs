// SPDX-License-Identifier: GPL-3.0-or-later
use std::process::Command;

use daw_core::preview::PreviewManifest;
use daw_engine::preview_render::encode_ogg;

#[test]
fn check_rejects_a_silent_ogg_even_when_the_manifest_claims_it_is_audible() {
    let root = std::env::temp_dir().join(format!("rusty-preview-silence-{}", std::process::id()));
    let run = |check: bool| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_render-previews"));
        command
            .arg("--root")
            .arg(&root)
            .args(["--set", "native", "--limit", "1"]);
        if check {
            command.arg("--check");
        }
        command.output().unwrap()
    };
    let render = run(false);
    assert!(
        render.status.success(),
        "{}",
        String::from_utf8_lossy(&render.stderr)
    );
    assert!(run(true).status.success());
    let manifest = PreviewManifest::load(&root).unwrap();
    let path = manifest.item_path(&root, &manifest.items[0]).unwrap();
    std::fs::write(path, encode_ogg(&vec![0.0; 96_000], 48_000).unwrap()).unwrap();
    let check = run(true);
    std::fs::remove_dir_all(&root).unwrap();
    assert!(!check.status.success());
    assert!(String::from_utf8_lossy(&check.stdout).contains("preview decodes to silence"));
}

#[test]
fn invalid_pack_fails_instead_of_skipping_its_previews() {
    let root = std::env::temp_dir().join(format!("rusty-preview-invalid-{}", std::process::id()));
    let pack = root.join("broken-pack");
    std::fs::create_dir_all(&pack).unwrap();
    std::fs::write(pack.join("pack.json"), "not valid JSON").unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_render-previews"))
        .args(["--root", root.to_str().unwrap(), "--set", "all", "--yes"])
        .output()
        .unwrap();
    std::fs::remove_dir_all(&root).unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("Invalid content pack"));
}

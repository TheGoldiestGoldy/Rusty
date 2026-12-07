// SPDX-License-Identifier: GPL-3.0-or-later
//! Verify existing native metadata types remain accessible to downstream crates.

#[test]
fn native_metadata_formatter_remains_a_public_engine_type() {
    let formatter: daw_engine::native::ParamFormatter = |value| format!("{value:.1}");
    assert_eq!(formatter(0.5), "0.5");
    let spec: &daw_engine::native::NativeParamSpec = &daw_engine::NativeKind::Piano.specs()[0];
    assert!(!(spec.format)(0.5).is_empty());
}

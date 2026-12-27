// SPDX-License-Identifier: GPL-3.0-or-later
use super::assert_no_alloc;
#[test]
fn native_devices_render_play_and_take_parameter_updates_without_allocating() {
    use daw_engine::{NativeKind, NativeParamStore, build_native_instrument};
    for kind in NativeKind::ALL {
        let values = kind.default_values();
        let store = NativeParamStore::new(&values);
        // Construction decodes sample tables and may allocate; render may not.
        let mut device = build_native_instrument(kind, 48_000, store.clone());
        let mut changed = values.clone();
        changed[0] = 1.0 - changed[0];
        let mut left = [0.0_f32; 1];
        let mut right = [0.0_f32; 1];
        let mut peak = 0.0_f32;
        assert_no_alloc(|| {
            device.note_on(60, 110);
            device.note_on(67, 90);
            device.control_change(64, 127);
            device.pitch_bend(10_000);
            for frame in 0..9_600 {
                if frame == 4_000 {
                    store.set_values(&changed);
                    device.note_off(60);
                    device.program_change(1);
                    device.control_change(64, 0);
                }
                device.render(&mut left, &mut right);
                peak = peak.max(left[0].abs()).max(right[0].abs());
            }
            device.all_notes_off();
        });
        assert!(peak > 0.0001, "{kind:?} stayed silent");
    }
}

#[test]
fn ladder_chord_changes_and_fx_never_allocate() {
    use daw_engine::{NativeKind, NativeParamStore, build_native_instrument};
    let mut values = NativeKind::Ladder.default_values();
    let store = NativeParamStore::new(&values);
    let mut device = build_native_instrument(NativeKind::Ladder, 96000, store.clone());
    let mut left = [0.; 257];
    let mut right = [0.; 257];
    assert_no_alloc(|| {
        for mode in [0., 0.25, 0.5, 0.75, 1.] {
            values[37] = mode;
            values[38..].fill(1.);
            store.set_values(&values);
            device.render(&mut left, &mut right);
            for note in 0..128 {
                device.note_on(note, 110);
            }
            for _ in 0..32 {
                device.render(&mut left, &mut right);
            }
            device.control_change(64, 127);
            for note in 0..128 {
                device.note_off(note);
            }
            device.control_change(64, 0);
            device.all_notes_off();
            device.reset();
        }
    });
}

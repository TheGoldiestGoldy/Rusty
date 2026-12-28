// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;
use midir::os::unix::VirtualOutput;

/// A private ALSA virtual controller: a source port with no hardware
/// connection whose events travel only to ports that subscribe to it.
struct VirtualController {
    client: String,
    connection: midir::MidiOutputConnection,
}

impl VirtualController {
    fn new(client: &str) -> Option<Self> {
        let output = midir::MidiOutput::new(client).ok()?;
        let connection = output.create_virtual("Keys").ok()?;
        Some(Self {
            client: client.to_owned(),
            connection,
        })
    }

    fn stable(&self) -> String {
        format!("{}:Keys", self.client)
    }

    fn send(&mut self, bytes: &[u8]) -> bool {
        self.connection.send(bytes).is_ok()
    }
}

fn listed(stable: &str) -> Vec<MidiPortEntry> {
    Studio::midi_input_ports()
        .into_iter()
        .filter(|entry| entry.stable == stable)
        .collect()
}

/// Pump the UI input poll until `done` holds. Rescans are allowed each
/// pass so a test does not wait out the one-second hotplug interval.
fn pump_until(studio: &mut Studio, done: impl Fn(&Studio) -> bool) -> bool {
    let started = Instant::now();
    while started.elapsed() < Duration::from_millis(1200) {
        studio.midi_last_scan = None;
        studio.poll_midi_events();
        if done(studio) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(4));
    }
    done(studio)
}

#[test]
fn virtual_controller_connects_by_live_address_reports_activity_and_routes_to_the_selected_track() {
    let client = format!("UX18 test {} selected", std::process::id());
    let Some(mut controller) = VirtualController::new(&client) else {
        return; // No ALSA sequencer in this environment.
    };
    let stable = controller.stable();
    let entries = listed(&stable);
    assert_eq!(
        entries.len(),
        1,
        "virtual controller is OS-visible: {entries:?}"
    );
    let entry = entries[0].clone();
    assert!(entry.live.starts_with(&stable));
    assert_ne!(
        entry.live, stable,
        "midir appended the transient client:port address"
    );

    let mut studio = Studio::with_sample_rate(48_000);
    studio.playing = true; // keep this input test away from audio devices
    studio.midi_ports.insert(
        stable.clone(),
        MidiPortSetting {
            track: true,
            ..Default::default()
        },
    );
    studio.midi_last_scan = None;
    studio.midi_sync_connections();
    assert!(
        studio.midi_connections.contains_key(&entry.live),
        "opened by live address"
    );
    assert_eq!(
        studio.midi_port_setting(&entry.live),
        MidiPortSetting {
            track: true,
            remote: false,
            sync: false
        }
    );

    // The selected MIDI track's node is this live port's only target.
    studio.sync_live_midi();
    let target = studio
        .midi_port_targets
        .get(&entry.live)
        .unwrap()
        .lock()
        .unwrap()[0];
    let selected = studio.selected_track.expect("demo selects a MIDI track");
    assert_eq!(target.0, Studio::track_midi_node(selected).unwrap());

    assert!(
        controller.send(&[0x90, 60, 100]),
        "note-on C4 reaches the input subscription"
    );
    assert!(
        pump_until(&mut studio, |studio| {
            studio
                .midi_port_last
                .get(&entry.live)
                .is_some_and(|(_, last)| last == "note C4 · 100")
        }),
        "activity is reported for the live port"
    );
    // Without a remote flag the control does not touch mappings.
    assert!(studio.midi_map.global().is_empty());
    assert!(studio.project.midi_mappings.is_empty());
}

#[test]
fn appearing_or_reconnecting_controller_never_enables_remote_sync_or_recording_by_itself() {
    let client = format!("UX18 test {} optin", std::process::id());
    let Some(mut controller) = VirtualController::new(&client) else {
        return;
    };
    let stable = controller.stable();
    let mut studio = Studio::with_sample_rate(48_000);
    studio.playing = true;
    // A device appeared; nobody enabled it. No connection, no clock, no recording.
    studio.midi_last_scan = None;
    studio.midi_sync_connections();
    assert!(
        studio.midi_connections.is_empty(),
        "appearance alone never connects"
    );
    assert!(!studio.midi_ports.contains_key(&stable));
    assert!(!studio.midi_take_present());
    assert!(controller.send(&[0xfa]));
    let _ = controller.send(&[0xf8]);
    let _ = controller.send(&[0x90, 60, 100]);
    let _ = pump_until(&mut studio, |studio| {
        studio.midi_take_present() || studio.clock_transport_running || studio.audio_take_present()
    });
    assert!(!studio.midi_take_present());
    assert!(!studio.clock_transport_running);
    assert!(studio.midi_port_last.is_empty());

    // An explicit opt-out stays saved and keeps the port closed across reconnect.
    studio.midi_set_port_flag(&stable, false, false, false);
    studio.midi_last_scan = None;
    studio.midi_sync_connections();
    assert!(studio.midi_connections.is_empty());
    drop(controller);
    let Some(_again) = VirtualController::new(&client) else {
        return;
    };
    studio.midi_last_scan = None;
    studio.midi_sync_connections();
    assert!(
        studio.midi_connections.is_empty(),
        "saved opt-out survives reconnection"
    );
    assert_eq!(
        studio.midi_port_setting(&stable),
        MidiPortSetting::default()
    );
}

#[test]
fn duplicate_connected_names_stay_quiet_until_one_remains_and_reconnect_keeps_only_saved_track() {
    let client = format!("UX18 test {} dup", std::process::id());
    let Some(_first) = VirtualController::new(&client) else {
        return;
    };
    let Some(second) = VirtualController::new(&client) else {
        return;
    };
    let stable = format!("{client}:Keys");
    let entries = listed(&stable);
    assert_eq!(
        entries.len(),
        2,
        "two live ports share one stable identity: {entries:?}"
    );
    assert_ne!(entries[0].live, entries[1].live);

    let mut studio = Studio::with_sample_rate(48_000);
    studio.playing = true;
    studio.midi_ports.insert(
        stable.clone(),
        MidiPortSetting {
            track: true,
            ..Default::default()
        },
    );
    studio.midi_last_scan = None;
    studio.midi_sync_connections();
    assert!(
        studio.midi_connections.is_empty(),
        "ambiguous duplicates stay quiet"
    );
    assert!(
        studio
            .midi_port_reason(&entries[0], true)
            .unwrap()
            .contains("same name")
    );

    // One identical device disappears: the remaining live address opens
    // with only the saved Track flag, never Remote or Sync.
    drop(second);
    studio.midi_last_scan = None;
    studio.midi_sync_connections();
    let remaining = listed(&stable);
    assert_eq!(remaining.len(), 1);
    assert!(studio.midi_connections.contains_key(&remaining[0].live));
    assert_eq!(
        studio.midi_port_setting(&remaining[0].live),
        MidiPortSetting {
            track: true,
            remote: false,
            sync: false
        }
    );
    let track_flag = studio
        .midi_port_track_flags
        .get(&remaining[0].live)
        .unwrap();
    assert!(track_flag.load(Ordering::Acquire));
    let clock_flag = studio.clock_flags.get(&remaining[0].live).unwrap();
    assert!(
        !clock_flag.load(Ordering::Acquire),
        "no clock follow without opt-in"
    );

    // The last port vanishes and the name comes back with a new address.
    drop(_first);
    studio.midi_last_scan = None;
    studio.midi_sync_connections();
    assert!(
        studio.midi_connections.is_empty(),
        "disconnect closes the live connection"
    );
    let Some(mut again) = VirtualController::new(&client) else {
        return;
    };
    studio.midi_last_scan = None;
    studio.midi_sync_connections();
    let back = listed(&stable);
    assert_eq!(back.len(), 1, "reconnected port is visible");
    assert!(studio.midi_connections.contains_key(&back[0].live));
    assert_eq!(
        studio.midi_port_setting(&back[0].live),
        MidiPortSetting {
            track: true,
            remote: false,
            sync: false
        }
    );
    // The fresh router has no held notes; a lone NoteOff cannot reach the engine.
    let mut fresh = LiveMidiRouter::with_port(
        studio.midi_live.clone(),
        Arc::from(back[0].live.as_str()),
        studio.midi_port_targets.get(&back[0].live).unwrap().clone(),
        studio
            .midi_port_track_flags
            .get(&back[0].live)
            .unwrap()
            .clone(),
    );
    let off = fresh.route(
        MidiInputEvent::NoteOff {
            channel: 0,
            note: 60,
        },
        1,
    );
    assert_eq!(
        off.node, None,
        "held state does not transfer across identities"
    );
    // The reconnected port is live and reaches the activity display.
    assert!(again.send(&[0x90, 64, 77]));
    assert!(pump_until(&mut studio, |studio| {
        studio
            .midi_port_last
            .get(&back[0].live)
            .is_some_and(|(_, last)| last == "note E4 · 77")
    }));
}

#[test]
fn two_named_controllers_keep_independent_opt_ins_and_port_channel_filters() {
    let client_a = format!("UX18 test {} A", std::process::id());
    let client_b = format!("UX18 test {} B", std::process::id());
    let Some(mut first) = VirtualController::new(&client_a) else {
        return;
    };
    let Some(mut second) = VirtualController::new(&client_b) else {
        return;
    };
    let stable_a = first.stable();
    let stable_b = second.stable();
    let mut studio = Studio::with_sample_rate(48_000);
    studio.playing = true;
    studio.midi_ports.insert(
        stable_a.clone(),
        MidiPortSetting {
            track: true,
            ..Default::default()
        },
    );
    studio.midi_last_scan = None;
    studio.midi_sync_connections();
    let entry_a = listed(&stable_a).into_iter().next().unwrap();
    let entry_b = listed(&stable_b).into_iter().next().unwrap();
    assert!(
        studio.midi_connections.contains_key(&entry_a.live),
        "opted-in controller opens"
    );
    assert!(
        !studio.midi_connections.contains_key(&entry_b.live),
        "other controller stays closed"
    );

    // The track's input filter follows stable identities and channels.
    let track_id = studio.midi_selected_track_id().unwrap();
    studio.project.track_mut(track_id).unwrap().midi_input =
        Some(daw_core::midi_map::TrackMidiInput {
            port: Some(stable_a.clone()),
            channel: Some(0),
        });
    studio.sync_live_midi();
    let targets_a = studio.midi_port_targets.get(&entry_a.live).unwrap();
    let targets_a = targets_a.lock().unwrap();
    assert_ne!(targets_a[0].0, NO_MIDI_NODE, "channel 1 passes the filter");
    assert_eq!(targets_a[1].0, NO_MIDI_NODE, "channel 2 is filtered out");
    drop(targets_a);

    assert!(first.send(&[0x90, 60, 100]));
    assert!(pump_until(&mut studio, |studio| {
        studio
            .midi_port_last
            .get(&entry_a.live)
            .is_some_and(|(_, last)| last == "note C4 · 100")
    }));
    // The other controller's identical note is not connected and leaves no activity.
    let _ = second.send(&[0x90, 60, 100]);
    studio.midi_last_scan = None;
    studio.poll_midi_events();
    std::thread::sleep(Duration::from_millis(20));
    studio.midi_last_scan = None;
    studio.poll_midi_events();
    assert!(!studio.midi_port_last.contains_key(&entry_b.live));
    // Opting it in now opens its own live connection without touching A.
    studio.midi_ports.insert(
        stable_b.clone(),
        MidiPortSetting {
            track: true,
            ..Default::default()
        },
    );
    studio.midi_last_scan = None;
    studio.midi_sync_connections();
    assert!(studio.midi_connections.contains_key(&entry_b.live));
    assert!(studio.midi_connections.contains_key(&entry_a.live));
    studio.sync_live_midi();
    assert!(second.send(&[0x90, 67, 90]));
    assert!(pump_until(&mut studio, |studio| {
        studio
            .midi_port_last
            .get(&entry_b.live)
            .is_some_and(|(_, last)| last == "note G4 · 90")
    }));
}

#[test]
fn virtual_clock_messages_are_ignored_without_sync_and_follow_with_sync() {
    let client = format!("UX18 test {} clock", std::process::id());
    let Some(mut controller) = VirtualController::new(&client) else {
        return;
    };
    let stable = controller.stable();
    let entry = listed(&stable).into_iter().next().unwrap();
    let mut studio = Studio::with_sample_rate(48_000);
    studio.playing = true; // keep the test off audio devices
    studio.midi_ports.insert(
        stable.clone(),
        MidiPortSetting {
            track: true,
            ..Default::default()
        },
    );
    studio.midi_last_scan = None;
    studio.midi_sync_connections();
    assert!(studio.midi_connections.contains_key(&entry.live));
    assert!(controller.send(&[0xfa]));
    for _ in 0..3 {
        let _ = controller.send(&[0xf8]);
    }
    studio.midi_last_scan = None;
    studio.poll_midi_events();
    assert!(
        studio.clock_input_bpm.is_none(),
        "clock bytes are ignored without sync"
    );
    assert!(!studio.clock_transport_running);
    assert!(
        !studio.midi_port_last.contains_key(&entry.live),
        "clock bytes are not note activity"
    );

    studio.midi_set_port_flag(&stable, false, false, true);
    studio.midi_last_scan = None;
    studio.poll_midi_events();
    let live = listed(&stable).into_iter().next().unwrap().live;
    assert!(
        studio.midi_connections.contains_key(&live),
        "clock-only port opens when sync is on"
    );
    for _ in 0..26 {
        let _ = controller.send(&[0xf8]);
        std::thread::sleep(Duration::from_millis(5));
    }
    let _ = controller.send(&[0xfa]);
    studio.midi_last_scan = None;
    studio.poll_midi_events();
    assert!(
        studio.clock_input_bpm.is_some(),
        "pulses follow into a tempo estimate"
    );
    assert!(studio.clock_transport_running);
    // Turning clock off resets the follow state and does not enable track notes.
    studio.midi_set_port_flag(&stable, false, false, false);
    assert!(studio.clock_input_bpm.is_none());
    assert_eq!(
        studio.midi_port_setting(&stable),
        MidiPortSetting::default()
    );
}

#[test]
fn a_key_press_wakes_a_window_that_looks_only_once_a_second() {
    let client = format!("UX18 test {} wake", std::process::id());
    let Some(mut controller) = VirtualController::new(&client) else {
        return;
    };
    let mut studio = Studio::with_sample_rate(48_000);
    studio.playing = true; // keep this input test away from audio devices
    studio.midi_ports.insert(
        controller.stable(),
        MidiPortSetting {
            track: true,
            ..Default::default()
        },
    );
    let ctx = egui::Context::default();
    let (asked, wakes) = mpsc::channel();
    ctx.set_request_repaint_callback(move |info| {
        let _ = asked.send(info.delay);
    });
    let mut due = Duration::ZERO;
    for _ in 0..5 {
        let output = ctx.run(egui::RawInput::default(), |ctx| {
            studio.poll_midi_events();
            studio.schedule_midi_polls(ctx);
        });
        due = output.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
    }
    assert_eq!(studio.midi_connections.len(), 1);
    assert_eq!(due, Duration::from_secs(1));
    while wakes.try_recv().is_ok() {}
    assert!(controller.send(&[0x90, 60, 100]));
    let wait = Duration::from_secs(20);
    assert_eq!(wakes.recv_timeout(wait), Ok(Duration::ZERO));
}

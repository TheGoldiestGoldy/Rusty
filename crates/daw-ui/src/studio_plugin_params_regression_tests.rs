// SPDX-License-Identifier: GPL-3.0-or-later
// Regression tests for plug-in parameter wheel persistence (310-wheel).

use super::plugin_param_tests::{fixture_insert, with_fixture};
use super::*;

fn param(
    id: u32,
    name: &str,
    default: f64,
    flags: u32,
    steps: u32,
    value: f64,
) -> daw_engine::plugin_params::PluginParam {
    daw_engine::plugin_params::PluginParam {
        info: daw_engine::plugin_params::PluginParamInfo {
            id,
            name: name.into(),
            module: "Test".into(),
            min: -1.0,
            max: 1.0,
            default,
            flags,
            steps,
        },
        value,
        text: format!("{value:.2}"),
    }
}

fn wheel_event(notches: f32) -> egui::Event {
    egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Line,
        delta: Vec2::new(0.0, notches),
        modifiers: egui::Modifiers::NONE,
    }
}

fn button(pos: Pos2, pressed: bool) -> egui::Event {
    egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    }
}

fn row_frame(
    ctx: &egui::Context,
    param: &daw_engine::plugin_params::PluginParam,
    time: f64,
    pointer: Pos2,
    events: Vec<egui::Event>,
) -> Option<ParamGesture> {
    let mut input = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(600.0, 80.0))),
        time: Some(time),
        ..Default::default()
    };
    input.events.push(egui::Event::PointerMoved(pointer));
    input.events.extend(events);
    let mut gesture = None;
    let _ = ctx.run(input, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.scope_builder(
                egui::UiBuilder::new().max_rect(Rect::from_min_size(
                    Pos2::new(20.0, 20.0),
                    Vec2::new(600.0, 60.0),
                )),
                |ui| {
                    gesture = plugin_param_row(ui, 1, 0, param);
                },
            );
        });
    });
    gesture
}

#[test]
fn row_gestures_separate_wheel_bursts_from_drag_and_reset_boundaries() {
    let ctx = eg_test_context();
    let continuous = param(7, "Level", 0.0, 1, 0, 0.5);
    let knob = Pos2::new(33.0, 33.0);
    // Warm up the layout without input.
    assert_eq!(row_frame(&ctx, &continuous, 0.0, knob, vec![]), None);

    // A wheel notch is a wheel move, not a commit: the Studio owns the burst.
    let Some(ParamGesture::Wheel(7, after_wheel)) =
        row_frame(&ctx, &continuous, 0.1, knob, vec![wheel_event(3.0)])
    else {
        panic!("a continuous knob wheel notch must report ParamGesture::Wheel");
    };
    assert!(
        (after_wheel - (0.5 + 3.0 * 0.02)).abs() < 1e-4,
        "{after_wheel}"
    );
    assert_eq!(row_frame(&ctx, &continuous, 0.2, knob, vec![]), None);

    // Drag changes emit Move while held and one End on release.
    let up = knob - Vec2::new(0.0, 20.0);
    assert_eq!(
        row_frame(&ctx, &continuous, 0.3, knob, vec![button(knob, true)]),
        None
    );
    let Some(ParamGesture::Move(7, dragged)) = row_frame(&ctx, &continuous, 0.4, up, vec![]) else {
        panic!("a held drag must report ParamGesture::Move");
    };
    assert!(dragged > 0.5, "{dragged}");
    let Some(ParamGesture::End(7)) = row_frame(&ctx, &continuous, 0.5, up, vec![button(up, false)])
    else {
        panic!("a drag release must report one End");
    };
    assert_eq!(row_frame(&ctx, &continuous, 0.6, up, vec![]), None);

    // Double-click is a single reset Commit with the default normalized value.
    assert_eq!(
        row_frame(&ctx, &continuous, 1.0, knob, vec![button(knob, true)]),
        None
    );
    assert_eq!(
        row_frame(&ctx, &continuous, 1.05, knob, vec![button(knob, false)]),
        None
    );
    assert_eq!(
        row_frame(&ctx, &continuous, 1.10, knob, vec![button(knob, true)]),
        None
    );
    let Some(ParamGesture::Commit(7, reset)) =
        row_frame(&ctx, &continuous, 1.15, knob, vec![button(knob, false)])
    else {
        panic!("double-click must report one reset Commit");
    };
    assert!((reset - 0.5).abs() < 1e-6, "{reset}");

    // The stepped fader uses the same wheel burst and drag boundaries.
    let stepped = param(21, "Mode", 0.0, 2, 3, 0.0);
    let fader = Pos2::new(52.0, 32.0);
    assert_eq!(row_frame(&ctx, &stepped, 2.0, fader, vec![]), None);
    let Some(ParamGesture::Wheel(21, step)) =
        row_frame(&ctx, &stepped, 2.1, fader, vec![wheel_event(1.0)])
    else {
        panic!("a stepped fader wheel notch must report ParamGesture::Wheel");
    };
    assert!((step - 1.0 / 3.0).abs() < 1e-4, "{step}");
    assert_eq!(
        row_frame(&ctx, &stepped, 2.2, fader, vec![button(fader, true)]),
        None
    );
    let Some(ParamGesture::Move(21, _)) =
        row_frame(&ctx, &stepped, 2.3, fader + Vec2::new(10.0, 0.0), vec![])
    else {
        panic!("a held stepped drag must report ParamGesture::Move");
    };
    let end = fader + Vec2::new(10.0, 0.0);
    let Some(ParamGesture::End(21)) = row_frame(&ctx, &stepped, 2.4, end, vec![button(end, false)])
    else {
        panic!("a stepped drag release must report one End");
    };
}

fn next_time(ctx: &egui::Context, time: f64) {
    let _ = ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(600.0, 80.0))),
            time: Some(time),
            ..Default::default()
        },
        |_| {},
    );
}

fn saved_values(insert: &ClapLiveInsert) -> (f64, f64, f64) {
    let bytes = insert
        .state
        .as_ref()
        .expect("saved native state")
        .decode(daw_core::plugin_state::FORMAT_CLAP)
        .expect("decoded native state");
    assert!(bytes.len() >= 24, "fixture state is 3 f64 values");
    (
        f64::from_le_bytes(bytes[0..8].try_into().unwrap()),
        f64::from_le_bytes(bytes[8..16].try_into().unwrap()),
        f64::from_le_bytes(bytes[16..24].try_into().unwrap()),
    )
}

fn wait_param_text(control: &LivePluginControl, id: u32, text: &str) {
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        if control
            .with_params(|table| table.get(id).is_some_and(|param| param.text == text))
            .unwrap_or(false)
        {
            return;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    panic!("parameter {id} never echoed {text:?}");
}

struct EngineSpinner {
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl EngineSpinner {
    fn start(mut engine: daw_engine::RenderEngine) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        let handle = std::thread::spawn(move || {
            let mut buffer = vec![0.0_f32; 256];
            while !flag.load(Ordering::Acquire) {
                engine.process_interleaved(&mut buffer, 2);
                std::thread::sleep(Duration::from_millis(1));
            }
        });
        Self {
            stop,
            handle: Some(handle),
        }
    }
}

impl Drop for EngineSpinner {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn live_param_studio(clap: PathBuf) -> (Studio, LivePluginControl, EngineSpinner, egui::Context) {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.view = View::Arrangement;
    studio.project = Project::new("wheel state", Tempo::default());
    studio.project.tracks.clear();
    studio.project.metronome_enabled = false;
    let mut track = Track::new(1, "Wheel", TrackKind::Audio);
    track.live_inserts.push(fixture_insert(clap));
    studio.project.tracks.push(track);
    studio.selected_track = Some(1);
    let graph = studio
        .compiled_graph_with_plugins(PluginGraphMode::Realtime, true)
        .unwrap();
    let (mut controller, engine) = daw_engine::create_engine(graph);
    controller.immediate(EngineCommand::Play).unwrap();
    let spinner = EngineSpinner::start(engine);
    let control = studio.plugin_control(1, 0).expect("live insert worker");
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        if control
            .with_params(|table| table.loaded && table.params.len() == 4)
            .unwrap_or(false)
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(
        control
            .with_params(|table| table.loaded && table.params.len() == 4)
            .unwrap_or(false),
        "fixture parameter list loaded"
    );
    (studio, control, spinner, eg_test_context())
}

#[test]
fn wheel_burst_captures_native_state_once_and_reopens_in_the_plugin() {
    with_fixture(|clap| {
        let (mut studio, control, _spinner, ctx) = live_param_studio(clap);
        let none = EditorSelection::default();
        studio
            .history
            .observe(&mut studio.project, none.clone(), false);
        let undo_before = studio.history.undo_len();
        assert!(
            studio.driver.is_none(),
            "capture must not depend on an active driver"
        );

        next_time(&ctx, 1.0);
        studio.apply_param_gesture(&ctx, 1, 0, &control, ParamGesture::Wheel(7, 0.75));
        wait_param_text(&control, 7, "0.50 V");
        assert!(
            studio.project.tracks[0].live_inserts[0].state.is_none(),
            "a wheel move must not capture before its burst ends"
        );
        assert_eq!(studio.project.tracks[0].live_inserts[0].last_touched, None);
        assert_eq!(studio.history.undo_len(), undo_before);

        // A second notch before the idle deadline extends the same burst.
        next_time(&ctx, 1.10);
        studio.apply_param_gesture(&ctx, 1, 0, &control, ParamGesture::Wheel(7, 0.9));
        wait_param_text(&control, 7, "0.80 V");
        next_time(&ctx, 1.20);
        studio.flush_wheel_gesture(&ctx, false);
        assert!(
            studio.project.tracks[0].live_inserts[0].state.is_none(),
            "the burst stays open until its idle deadline"
        );

        next_time(&ctx, 1.30);
        studio.flush_wheel_gesture(&ctx, false);
        let insert = &studio.project.tracks[0].live_inserts[0];
        assert_eq!(insert.last_touched, Some(7));
        let (level, follower, mode) = saved_values(insert);
        assert!((level - 0.8).abs() < 0.01, "level {level}");
        assert!((follower + 0.8).abs() < 0.01, "follower {follower}");
        assert_eq!(mode, 0.0);
        assert!(studio.dirty, "the burst marks the project dirty");
        let captured = insert.state.clone();

        // The entire two-notch burst is one undo step.
        studio
            .history
            .observe(&mut studio.project, none.clone(), false);
        assert_eq!(studio.history.undo_len(), undo_before + 1);
        next_time(&ctx, 1.6);
        studio.flush_wheel_gesture(&ctx, false);
        studio.history.observe(&mut studio.project, none, false);
        assert_eq!(studio.project.tracks[0].live_inserts[0].state, captured);
        assert_eq!(
            studio.history.undo_len(),
            undo_before + 1,
            "no repeated End or undo"
        );

        // Save/reopen JSON and load the blob into a fresh real worker.
        let json = serde_json::to_string(&studio.project).unwrap();
        let back: Project = serde_json::from_str(&json).unwrap();
        let saved = back.tracks[0].live_inserts[0].clone();
        let (effect, restored_control, runtime) =
            prepare_offline_plugin(&saved, 48_000, false).unwrap();
        let restored = restored_control
            .with_params(|table| table.get(7).cloned())
            .unwrap()
            .expect("fixture Level parameter");
        assert!(
            (restored.value - 0.9).abs() < 0.02,
            "reopened value {}",
            restored.value
        );
        assert_eq!(restored.text, "0.80 V");
        drop(effect);
        runtime.bridge.join().unwrap();
    });
}

#[test]
fn drag_reset_and_stepped_wheel_capture_once_without_repeated_gestures() {
    with_fixture(|clap| {
        let (mut studio, control, _spinner, ctx) = live_param_studio(clap);
        let none = EditorSelection::default();
        studio
            .history
            .observe(&mut studio.project, none.clone(), false);
        let undo_before = studio.history.undo_len();

        // A held drag reports Move only; its release captures once.
        next_time(&ctx, 1.0);
        studio.apply_param_gesture(&ctx, 1, 0, &control, ParamGesture::Move(7, 0.25));
        wait_param_text(&control, 7, "-0.50 V");
        studio
            .history
            .observe(&mut studio.project, none.clone(), true);
        assert!(studio.project.tracks[0].live_inserts[0].state.is_none());
        assert_eq!(studio.history.undo_len(), undo_before);
        studio.apply_param_gesture(&ctx, 1, 0, &control, ParamGesture::End(7));
        let (level, _, _) = saved_values(&studio.project.tracks[0].live_inserts[0]);
        assert!((level + 0.5).abs() < 0.01, "dragged level {level}");
        studio
            .history
            .observe(&mut studio.project, none.clone(), false);
        assert_eq!(studio.history.undo_len(), undo_before + 1, "one drag undo");

        // Double-click reset is a Commit with the same single capture.
        studio.apply_param_gesture(&ctx, 1, 0, &control, ParamGesture::Commit(7, 0.5));
        let (level, _, _) = saved_values(&studio.project.tracks[0].live_inserts[0]);
        assert!(level.abs() < 0.01, "reset level {level}");
        studio
            .history
            .observe(&mut studio.project, none.clone(), false);
        assert_eq!(studio.history.undo_len(), undo_before + 2, "one reset undo");

        // Stepped wheel bursts persist through the same idle commit.
        next_time(&ctx, 2.0);
        studio.apply_param_gesture(&ctx, 1, 0, &control, ParamGesture::Wheel(21, 0.2));
        wait_param_text(&control, 21, "Mode 1");
        next_time(&ctx, 2.25);
        studio.flush_wheel_gesture(&ctx, false);
        let (_, _, mode) = saved_values(&studio.project.tracks[0].live_inserts[0]);
        assert_eq!(mode, 1.0, "stepped wheel state");
        studio.history.observe(&mut studio.project, none, false);
        assert_eq!(
            studio.history.undo_len(),
            undo_before + 3,
            "one stepped wheel undo"
        );
    });
}

#[test]
fn wheel_on_another_parameter_finishes_the_previous_burst_first() {
    with_fixture(|clap| {
        let (mut studio, control, _spinner, ctx) = live_param_studio(clap);
        let none = EditorSelection::default();
        studio
            .history
            .observe(&mut studio.project, none.clone(), false);
        let undo_before = studio.history.undo_len();

        next_time(&ctx, 1.0);
        studio.apply_param_gesture(&ctx, 1, 0, &control, ParamGesture::Wheel(7, 0.75));
        wait_param_text(&control, 7, "0.50 V");
        // A different parameter before the first deadline commits the first burst.
        next_time(&ctx, 1.05);
        studio.apply_param_gesture(&ctx, 1, 0, &control, ParamGesture::Wheel(21, 0.2));
        wait_param_text(&control, 21, "Mode 1");
        let (level, _, mode) = saved_values(&studio.project.tracks[0].live_inserts[0]);
        assert!((level - 0.5).abs() < 0.01, "first burst level {level}");
        assert_eq!(mode, 0.0, "second burst is still pending");
        studio
            .history
            .observe(&mut studio.project, none.clone(), false);
        assert_eq!(studio.history.undo_len(), undo_before + 1);

        next_time(&ctx, 1.30);
        studio.flush_wheel_gesture(&ctx, false);
        let (_, _, mode) = saved_values(&studio.project.tracks[0].live_inserts[0]);
        assert_eq!(mode, 1.0, "second burst mode");
        studio.history.observe(&mut studio.project, none, false);
        assert_eq!(studio.history.undo_len(), undo_before + 2);
    });
}

// SPDX-License-Identifier: GPL-3.0-or-later
// Regression tests for plug-in parameter wheel persistence (310-wheel) and
// for each card's own parameter search (Queue 12).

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

/// Parameter cards over stand-in workers: only the parameter tables are real,
/// so these tests need neither the test CLAP nor the worker binary.
struct SearchCards {
    studio: Studio,
    ctx: egui::Context,
    /// Dropping these ends the stand-in bridge threads.
    bridges: Vec<std::sync::mpsc::Sender<()>>,
    next_key: u64,
}

impl SearchCards {
    fn new(tracks: &[(u64, &[u64])]) -> Self {
        let mut cards = Self {
            studio: Studio::with_sample_rate(48_000),
            ctx: eg_test_context(),
            bridges: Vec::new(),
            next_key: 1,
        };
        cards.studio.project = search_project("search", tracks);
        cards.connect();
        cards
    }

    /// Give every insert a running stand-in worker, as a graph rebuild does.
    /// A rebuild also gives every insert its own uid first.
    fn connect(&mut self) {
        self.studio.project.ensure_insert_uids();
        self.studio.live_plugin_runtimes.clear();
        self.studio.live_plugin_controls.clear();
        self.bridges.clear();
        let slots: Vec<(u64, usize, ClapLiveInsert)> = self
            .studio
            .project
            .tracks
            .iter()
            .flat_map(|track| {
                track
                    .live_inserts
                    .iter()
                    .enumerate()
                    .map(|(index, insert)| (track.id, index, insert.clone()))
            })
            .collect();
        for (track, index, insert) in slots {
            let (effect, _worker) = live_plugin_pair();
            let control = effect.control();
            control.load_params(
                [(1, "Threshold"), (2, "Balance"), (3, "Balance Fine")]
                    .into_iter()
                    .map(|(id, name)| {
                        let param = param(id, name, 0.0, 1, 0, 0.5);
                        let value = daw_engine::plugin_params::PluginParamValue {
                            id,
                            value: param.value,
                            text: param.text,
                        };
                        (param.info, value)
                    })
                    .collect(),
            );
            let (stop, stopped) = std::sync::mpsc::channel::<()>();
            self.bridges.push(stop);
            let runtime = LivePluginRuntime {
                bridge: std::thread::spawn(move || {
                    let _ = stopped.recv();
                }),
                missed_blocks: effect.missed_counter(),
                class_id: insert.class_id.clone(),
                uid: insert.uid,
                asked_class: insert.class_id,
                continues: Default::default(),
                hand_set: std::cell::RefCell::new(HandSet::new(&control)),
                control,
                adoption_key: self.next_key,
                identity: 0,
                bridge_delay_blocks: 1,
                pid: Arc::default(),
                bundle: insert.bundle,
                failure: Arc::default(),
                failure_reported: false,
                limited: false,
                track,
                slot: index,
                rack_uid: None,
                rack_worker: 0,
                instrument: false,
            };
            self.next_key += 1;
            Studio::register_live_insert(
                &mut self.studio.live_plugin_runtimes,
                &mut self.studio.live_plugin_controls,
                track,
                index,
                runtime,
                true,
            );
        }
    }

    /// Draw the cards at these (track, index) places and return the
    /// "shown / total PARAMS" count of each, in order.
    fn frame(&mut self, cards: &[(u64, usize)], events: Vec<egui::Event>) -> Vec<String> {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(600.0, 1_000.0))),
            events,
            ..Default::default()
        };
        let studio = &mut self.studio;
        let output = self.ctx.run(input, |ctx| {
            studio.poll_native_plugin_edits();
            egui::CentralPanel::default().show(ctx, |ui| {
                for &(track, index) in cards {
                    // The position is in the parent id on purpose, as it is
                    // for an instrument card.
                    ui.push_id(("card", index), |ui| {
                        studio.plugin_param_section(ui, track, index, true);
                    });
                }
            });
        });
        output
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                egui::Shape::Text(text) => text
                    .galley
                    .text()
                    .strip_suffix(" PARAMS")
                    .map(str::to_owned),
                _ => None,
            })
            .collect()
    }

    /// Focus one card's field and type into it, as the user does.
    fn type_into(&mut self, cards: &[(u64, usize)], at: (u64, usize), text: &str) {
        self.frame(cards, Vec::new());
        let id = param_search_id(at.0, self.uid(at));
        self.ctx.memory_mut(|memory| memory.request_focus(id));
        self.frame(cards, Vec::new());
        self.frame(cards, vec![egui::Event::Text(text.into())]);
    }

    fn uid(&self, (track, index): (u64, usize)) -> u64 {
        self.inserts(track)[index].uid
    }

    fn inserts(&self, track: u64) -> &Vec<ClapLiveInsert> {
        &self
            .studio
            .project
            .tracks
            .iter()
            .find(|model| model.id == track)
            .unwrap()
            .live_inserts
    }

    fn inserts_mut(&mut self, track: u64) -> &mut Vec<ClapLiveInsert> {
        &mut self.studio.project.track_mut(track).unwrap().live_inserts
    }

    fn text(&self, track: u64, uid: u64) -> &str {
        self.studio
            .plugin_params
            .search
            .get(&(track, uid))
            .map_or("", |search| search.text.as_str())
    }

    fn focused(&self) -> Option<egui::Id> {
        self.ctx.memory(|memory| memory.focused())
    }
}

fn search_insert(uid: u64) -> ClapLiveInsert {
    let mut insert = fixture_insert(PathBuf::from("/nowhere/search.clap"));
    insert.uid = uid;
    insert
}

fn search_project(name: &str, tracks: &[(u64, &[u64])]) -> Project {
    let mut project = Project::new(name, Tempo::default());
    project.tracks.clear();
    for &(id, uids) in tracks {
        let mut track = Track::new(id, "Search", TrackKind::Audio);
        track.live_inserts = uids.iter().map(|&uid| search_insert(uid)).collect();
        project.tracks.push(track);
    }
    project
}

#[test]
fn param_search_on_one_card_leaves_the_other_card_unfiltered() {
    let mut cards = SearchCards::new(&[(1, &[11, 22])]);
    let both = [(1, 0), (1, 1)];
    assert_eq!(cards.frame(&both, Vec::new()), ["3 / 3", "3 / 3"]);

    cards.type_into(&both, (1, 0), "thresh");
    assert_eq!(cards.frame(&both, Vec::new()), ["1 / 3", "3 / 3"]);
    cards.type_into(&both, (1, 1), "balance");
    assert_eq!(cards.frame(&both, Vec::new()), ["1 / 3", "2 / 3"]);
    assert_eq!(cards.text(1, 11), "thresh");
    assert_eq!(cards.text(1, 22), "balance");
}

#[test]
fn param_search_separates_equal_uids_on_different_tracks() {
    let mut cards = SearchCards::new(&[(1, &[11]), (2, &[11])]);
    let both = [(1, 0), (2, 0)];
    cards.type_into(&both, (1, 0), "thresh");
    assert_eq!(cards.frame(&both, Vec::new()), ["1 / 3", "3 / 3"]);
    assert_eq!(cards.text(1, 11), "thresh");
    assert_eq!(cards.text(2, 11), "");
}

#[test]
fn param_search_normalizes_missing_and_duplicate_uids_before_keying() {
    let mut cards = SearchCards::new(&[(1, &[11])]);
    let all = [(1, 0), (1, 1), (1, 2), (1, 3)];
    // Without a rebuild in between, the search key itself must be unique.
    cards.studio.project = search_project("search", &[(1, &[0, 0, 33, 33])]);
    let keys: Vec<u64> = all
        .iter()
        .map(|&(track, index)| cards.studio.param_search_uid(track, index).unwrap())
        .collect();
    assert_eq!(keys.iter().collect::<HashSet<_>>().len(), 4, "{keys:?}");
    assert!(!keys.contains(&0));
    cards.connect();
    cards.type_into(&all, (1, 0), "thresh");
    assert_eq!(
        cards.frame(&all, Vec::new()),
        ["1 / 3", "3 / 3", "3 / 3", "3 / 3"]
    );
    cards.type_into(&all, (1, 3), "balance");
    assert_eq!(
        cards.frame(&all, Vec::new()),
        ["1 / 3", "3 / 3", "3 / 3", "2 / 3"]
    );
    let uids: HashSet<u64> = cards.inserts(1).iter().map(|insert| insert.uid).collect();
    assert_eq!(uids.len(), 4, "every device has its own uid");
    assert!(!uids.contains(&0));
    assert!(
        cards
            .studio
            .plugin_params
            .search
            .keys()
            .all(|key| key.1 != 0)
    );
}

#[test]
fn param_search_text_and_focus_follow_a_reordered_device() {
    let mut cards = SearchCards::new(&[(1, &[11, 22])]);
    let both = [(1, 0), (1, 1)];
    cards.type_into(&both, (1, 0), "thresh");
    let field = param_search_id(1, 11);
    assert_eq!(cards.focused(), Some(field));

    cards.inserts_mut(1).swap(0, 1);
    cards.connect();
    assert_eq!(cards.frame(&both, Vec::new()), ["3 / 3", "1 / 3"]);
    assert_eq!(cards.focused(), Some(field));
    cards.frame(&both, vec![egui::Event::Text("old".into())]);
    assert_eq!(cards.text(1, 11), "threshold", "typing goes on in place");
    assert_eq!(cards.text(1, 22), "");
}

#[test]
fn param_search_scroll_offset_follows_a_reordered_device() {
    let mut cards = SearchCards::new(&[(1, &[11, 22])]);
    let both = [(1, 0), (1, 1)];
    // Enough rows to overflow the list.
    let control = cards.studio.plugin_control(1, 0).unwrap();
    let many = |control: &LivePluginControl| {
        control.update_params(|table| {
            let row = table.params[0].clone();
            table.params = (0..40)
                .map(|id| {
                    let mut row = row.clone();
                    row.info.id = id;
                    row
                })
                .collect();
        });
    };
    many(&control);
    cards.frame(&both, Vec::new());
    // UiBuilder::id hashes its argument even when given an Id. ScrollArea
    // then derives its persistent state from that child UI's id.
    let scroll_id = |uid| egui::Id::new(param_list_id(1, uid)).with(egui::Id::new("rows"));
    let scroll = scroll_id(11);
    let mut state = egui::scroll_area::State::load(&cards.ctx, scroll)
        .expect("the list keeps its scroll under the device id");
    state.offset.y = 120.0;
    state.store(&cards.ctx, scroll);
    cards.inserts_mut(1).swap(0, 1);
    cards.connect();
    many(&cards.studio.plugin_control(1, 1).unwrap());
    cards.frame(&both, Vec::new());
    let offset = |uid| {
        let id = scroll_id(uid);
        egui::scroll_area::State::load(&cards.ctx, id)
            .unwrap()
            .offset
            .y
    };
    assert_eq!(offset(11), 120.0);
    assert_eq!(offset(22), 0.0);
}

#[test]
fn param_search_is_not_inherited_after_removal_or_replacement() {
    let mut cards = SearchCards::new(&[(1, &[11, 22])]);
    let both = [(1, 0), (1, 1)];
    cards.type_into(&both, (1, 0), "thresh");

    // The neighbour moves into the removed device's place.
    cards.inserts_mut(1).remove(0);
    cards.connect();
    assert_eq!(cards.frame(&[(1, 0)], Vec::new()), ["3 / 3"]);
    assert!(!cards.studio.plugin_params.search.contains_key(&(1, 11)));

    // A new device replaces the neighbour in the same place.
    cards.type_into(&[(1, 0)], (1, 0), "balance");
    cards.inserts_mut(1)[0] = search_insert(0);
    cards.connect();
    assert_eq!(cards.frame(&[(1, 0)], Vec::new()), ["3 / 3"]);
    assert_eq!(cards.text(1, cards.uid((1, 0))), "");
    assert!(!cards.studio.plugin_params.search.contains_key(&(1, 22)));

    // The app's frame poll forgets a removed device with no card drawn.
    cards.type_into(&[(1, 0)], (1, 0), "thresh");
    cards.inserts_mut(1).clear();
    cards.connect();
    cards.studio.poll_native_plugin_edits();
    assert!(cards.studio.plugin_params.search.is_empty());
}

#[test]
fn param_search_text_and_focus_return_when_the_card_reopens() {
    let mut cards = SearchCards::new(&[(1, &[11, 22])]);
    let both = [(1, 0), (1, 1)];
    cards.type_into(&both, (1, 0), "thresh");
    let field = param_search_id(1, 11);
    for _ in 0..3 {
        cards.frame(&[], Vec::new());
    }
    assert_ne!(cards.focused(), Some(field), "a hidden field cannot type");
    cards.frame(&both, Vec::new());
    assert_eq!(cards.focused(), Some(field));
    cards.frame(&both, vec![egui::Event::Text("old".into())]);
    assert_eq!(cards.text(1, 11), "threshold");

    // Focus given up while the card is open stays given up.
    cards.ctx.memory_mut(|memory| memory.surrender_focus(field));
    cards.frame(&both, Vec::new());
    cards.frame(&[], Vec::new());
    cards.frame(&[], Vec::new());
    cards.frame(&both, Vec::new());
    assert_eq!(cards.focused(), None);
    assert_eq!(cards.text(1, 11), "threshold");

    // A reopened card does not take the keyboard from another field.
    cards.type_into(&both, (1, 0), "!");
    for _ in 0..3 {
        cards.frame(&[(1, 1)], Vec::new());
    }
    let other = param_search_id(1, 22);
    cards.ctx.memory_mut(|memory| memory.request_focus(other));
    cards.frame(&[(1, 1)], Vec::new());
    cards.frame(&both, Vec::new());
    assert_eq!(cards.focused(), Some(other));
}

#[test]
fn param_search_is_cleared_for_a_project_with_the_same_ids() {
    let mut cards = SearchCards::new(&[(1, &[11])]);
    let card = [(1, 0)];
    cards.type_into(&card, (1, 0), "thresh");
    let field = param_search_id(1, 11);
    assert!(
        !serde_json::to_string(&cards.studio.project)
            .unwrap()
            .contains("thresh"),
        "the search is never saved"
    );

    assert!(cards.studio.install_project_at(
        None,
        search_project("other", &[(1, &[11])]),
        HashMap::new(),
        Vec::new(),
    ));
    assert!(cards.studio.plugin_params.search.is_empty());
    cards.connect();
    assert_eq!(cards.frame(&card, Vec::new()), ["3 / 3"]);
    assert_eq!(cards.text(1, 11), "");
    assert_ne!(cards.focused(), Some(field), "focus is not inherited");

    // Undo in the new project's field must not bring the old text back.
    cards.ctx.memory_mut(|memory| memory.request_focus(field));
    cards.frame(&card, Vec::new());
    cards.frame(
        &card,
        vec![egui::Event::Key {
            key: egui::Key::Z,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::COMMAND,
        }],
    );
    assert_eq!(cards.text(1, 11), "");
}

#[test]
fn param_search_stays_local_with_two_real_worker_cards() {
    assert!(with_fixture(|clap| {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.view = View::Arrangement;
        studio.project = Project::new("two real parameter cards", Tempo::default());
        studio.project.metronome_enabled = false;
        let mut track = Track::new(1, "Search", TrackKind::Audio);
        for uid in [11, 22] {
            let mut insert = fixture_insert(clap.clone());
            insert.uid = uid;
            track.live_inserts.push(insert);
        }
        studio.project.tracks = vec![track];
        studio.selected_track = Some(1);
        let graph = studio
            .compiled_graph_with_plugins(PluginGraphMode::Realtime, true)
            .unwrap();
        let (mut controller, engine) = daw_engine::create_engine(graph);
        controller.immediate(EngineCommand::Play).unwrap();
        let _spinner = EngineSpinner::start(engine);
        let loaded = |studio: &Studio| {
            (0..2).all(|index| {
                studio.plugin_control(1, index).is_some_and(|control| {
                    control
                        .with_params(|table| table.loaded && table.params.len() == 4)
                        .unwrap_or(false)
                })
            })
        };
        let deadline = Instant::now() + Duration::from_secs(2);
        while !loaded(&studio) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(loaded(&studio), "both real worker parameter tables loaded");
        let pid = |studio: &Studio, uid| {
            let key = studio.live_plugin_controls[&(1, uid)];
            studio.live_plugin_runtimes[&key]
                .pid
                .load(Ordering::Relaxed)
        };
        let pids = [pid(&studio, 11), pid(&studio, 22)];
        assert!(pids.into_iter().all(|pid| pid != 0));
        assert_ne!(pids[0], pids[1], "two distinct real child workers");

        let ctx = eg_test_context();
        let frame = |studio: &mut Studio, visible: &[u64], events| {
            let cards = channel_cards(&studio.project.tracks[0]);
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(600.0, 1000.0))),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    studio.poll_native_plugin_edits();
                    egui::CentralPanel::default().show(ctx, |ui| {
                        for (position, card) in cards.iter().enumerate() {
                            if let ChannelCard::Plugin(index) = *card {
                                let uid = studio.project.tracks[0].live_inserts[index].uid;
                                if visible.contains(&uid) {
                                    ui.push_id(("card", position), |ui| {
                                        studio.plugin_param_section(ui, 1, index, true);
                                    });
                                }
                            }
                        }
                    });
                },
            );
            output
                .shapes
                .iter()
                .filter_map(|clipped| match &clipped.shape {
                    egui::Shape::Text(text) => text
                        .galley
                        .text()
                        .strip_suffix(" PARAMS")
                        .map(str::to_owned),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let both = [11, 22];
        let focus = |uid| {
            ctx.memory_mut(|memory| memory.request_focus(param_search_id(1, uid)));
        };
        assert_eq!(frame(&mut studio, &both, vec![]), ["4 / 4", "4 / 4"]);
        focus(11);
        frame(&mut studio, &both, vec![]);
        frame(&mut studio, &both, vec![egui::Event::Text("lev".into())]);
        assert_eq!(frame(&mut studio, &both, vec![]), ["1 / 4", "4 / 4"]);
        focus(22);
        frame(&mut studio, &both, vec![]);
        frame(
            &mut studio,
            &both,
            vec![egui::Event::Text("missing".into())],
        );
        assert_eq!(frame(&mut studio, &both, vec![]), ["1 / 4", "0 / 4"]);

        // The channel strip's actual reorder operation, not a replacement of
        // the synthetic worker registry. Recompile/adopt the graph as playback does.
        assert!(studio.move_channel_effect(
            1,
            TrackEffectRef::Plugin(22),
            Some(TrackEffectRef::Plugin(11)),
        ));
        let graph = studio
            .compiled_graph_with_plugins(PluginGraphMode::Realtime, true)
            .unwrap();
        assert!(controller.replace_graph_live(graph, 1).is_ok());
        let adopted = || {
            controller
                .telemetry()
                .arrangement_seek_revision
                .load(Ordering::Acquire)
                == 1
        };
        let deadline = Instant::now() + Duration::from_secs(2);
        while !adopted() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(adopted(), "the callback adopted the reordered graph");
        assert_eq!(frame(&mut studio, &both, vec![]), ["0 / 4", "1 / 4"]);
        assert_eq!(
            ctx.memory(|memory| memory.focused()),
            Some(param_search_id(1, 22))
        );
        assert_eq!([pid(&studio, 11), pid(&studio, 22)], pids);

        for _ in 0..3 {
            assert_eq!(frame(&mut studio, &[11], vec![]), ["1 / 4"]);
        }
        assert_ne!(
            ctx.memory(|memory| memory.focused()),
            Some(param_search_id(1, 22))
        );
        assert_eq!(frame(&mut studio, &both, vec![]), ["0 / 4", "1 / 4"]);
        assert_eq!(
            ctx.memory(|memory| memory.focused()),
            Some(param_search_id(1, 22))
        );
        assert_eq!(studio.plugin_params.search[&(1, 11)].text, "lev");
        assert_eq!(studio.plugin_params.search[&(1, 22)].text, "missing");
        frame(&mut studio, &both, vec![egui::Event::Text("!".into())]);
        assert_eq!(studio.plugin_params.search[&(1, 22)].text, "missing!");
        assert_eq!(studio.plugin_params.search[&(1, 11)].text, "lev");
        eprintln!("two worker PIDs {pids:?}; independent search, actual reorder, reopen verified");
    }));
}

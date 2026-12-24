// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;

fn segment(start: i64, end: i64, take: u64) -> CompSegment {
    CompSegment { start, end, take }
}

#[test]
fn selecting_a_range_splits_and_merges_comp_segments() {
    let comp = [segment(0, 100, 3)];
    let comp = select_into_comp(&comp, 1, 0, 25);
    assert_eq!(comp, [segment(0, 25, 1), segment(25, 100, 3)]);
    let comp = select_into_comp(&comp, 2, 25, 50);
    assert_eq!(
        comp,
        [segment(0, 25, 1), segment(25, 50, 2), segment(50, 100, 3)]
    );
    // Re-selecting take 1 over take 2 merges with the equal neighbour.
    let comp = select_into_comp(&comp, 1, 20, 50);
    assert_eq!(comp, [segment(0, 50, 1), segment(50, 100, 3)]);
}

/// The hardware-input path pads the late first buffer with silence and
/// writes through the same pass rotation: padding counts toward pass 1,
/// a stop mid-pass leaves a shorter last pass, and an occupied name is
/// never replaced.
#[test]
fn writer_splits_padded_input_into_passes_without_replacing_files() {
    let dir = std::env::temp_dir().join(format!("rusty-pass-writer-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let base = dir.join("Take.wav");
    fs::write(dir.join("Take-pass2.wav"), b"someone else's file").unwrap();
    let passes = LoopPasses::new(4, base.clone());
    let clock = Arc::new(CaptureClock::default());
    clock.timed_first_offset.store(3, Ordering::Release);
    let (mut producer, consumer) = rtrb::RingBuffer::new(64);
    for value in 1..=10 {
        producer
            .push(StereoFrame {
                left: value as f32,
                right: -(value as f32),
            })
            .unwrap();
    }
    let stop = Arc::new(AtomicBool::new(true));
    let writer_stop = Arc::clone(&stop);
    let last = spawn_wav_writer_until(
        partial_path(&base),
        consumer,
        move || writer_stop.load(Ordering::Acquire),
        48_000,
        2,
        Arc::new(CapturePreview::new()),
        Some(clock),
        Some(Arc::clone(&passes)),
    )
    .unwrap()
    .join()
    .unwrap()
    .unwrap();
    let completed = std::mem::take(&mut *passes.completed.lock().unwrap());
    let current = passes.current.lock().unwrap().clone();
    let names: Vec<_> = completed
        .iter()
        .map(|(path, _)| path.file_name().unwrap().to_owned())
        .collect();
    assert_eq!(names, ["Take.wav", "Take-pass2-1.wav", "Take-pass3.wav"]);
    assert_eq!(current.file_name().unwrap(), "Take-pass4.wav");
    assert_eq!(
        completed
            .iter()
            .map(|(_, take)| take.frames())
            .collect::<Vec<_>>(),
        [4, 4, 4]
    );
    assert_eq!(last.frames(), 1, "the stopped pass is kept");
    let left = |path: &Path| {
        read_wav(&partial_path(path))
            .chunks(2)
            .map(|frame| frame[0])
            .collect::<Vec<_>>()
    };
    assert_eq!(left(&completed[0].0), [0.0, 0.0, 0.0, 1.0]);
    assert_eq!(left(&completed[1].0), [2.0, 3.0, 4.0, 5.0]);
    assert_eq!(left(&current), [10.0]);
    assert_eq!(
        fs::read(dir.join("Take-pass2.wav")).unwrap(),
        b"someone else's file"
    );
    fs::remove_dir_all(dir).unwrap();
}

fn read_wav(path: &Path) -> Vec<f32> {
    hound::WavReader::open(path)
        .unwrap()
        .into_samples::<f32>()
        .collect::<Result<_, _>>()
        .unwrap()
}

fn wait_for_render(studio: &mut Studio) {
    let until = Instant::now() + Duration::from_secs(20);
    while studio.track_print_job.is_some() {
        assert!(Instant::now() < until, "flatten render timed out");
        studio.poll_track_print();
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(studio.error.is_none(), "{:?}", studio.error);
}

fn comp_view(studio: &Studio) -> Vec<(i64, i64, Option<u64>, Option<u32>)> {
    studio.project.tracks[1]
        .clips
        .iter()
        .map(|clip| {
            let ClipKind::Audio(audio) = &clip.kind else {
                panic!("audio comp")
            };
            (
                clip.start.ticks(),
                clip.duration.ticks(),
                clip.take_id,
                audio.crossfade_in_ms,
            )
        })
        .collect()
}

/// Brief 210 acceptance, through the real tap-take path: a 1-bar
/// count-in, three distinguishable loop passes and a partial fourth,
/// an A/B/C comp with 5 ms edge crossfades checked sample by sample,
/// one undo step per gesture, save/cold reopen, replay and flatten.
#[test]
fn three_loop_passes_comp_with_exact_fades_undo_reopen_and_flatten() {
    // A debug Studio plus this scenario exceeds the default test stack.
    std::thread::Builder::new()
        .stack_size(64 << 20)
        .spawn(loop_takes_scenario)
        .unwrap()
        .join()
        .unwrap();
}

fn loop_takes_scenario() {
    let dir = std::env::temp_dir().join(format!("rusty-loop-takes-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let rate = 48_000;
    let source_path = dir.join("source.wav");
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: rate,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut wav = hound::WavWriter::create(&source_path, spec).unwrap();
    for index in 0..100_000 {
        wav.write_sample((index as f32 * 0.021).sin() * 0.4)
            .unwrap();
        wav.write_sample((index as f32 * 0.013).cos() * 0.3)
            .unwrap();
    }
    wav.finalize().unwrap();

    let mut studio = Studio::with_sample_rate(rate);
    studio.project = Project::new("Loop takes", Tempo::from_bpm(120.0).unwrap());
    studio.project.metronome_enabled = false;
    studio.project.count_in_bars = 1;
    studio.project_path = Some(dir.join("Song.rusty"));
    studio.view = View::Arrangement;
    studio.next_id = 100;
    studio.decode_cached(&source_path).unwrap();
    let mut source = Track::new(1, "Source", TrackKind::Audio);
    source.clips.push(Clip {
        id: 20,
        start: MusicalTime::ZERO,
        duration: MusicalTime::from_ticks(4 * PPQ),
        kind: ClipKind::Audio(AudioClip::new(source_path.clone())),
        scale_override: None,
        envelopes: Vec::new(),
        session_capture: None,
        take_id: None,
        groove: None,
        color: None,
    });
    let mut target = Track::new(2, "Loop take", TrackKind::Audio);
    let tap = AudioInputTap::Track {
        track_id: 1,
        stage: TrackTapStage::PostMixer,
    };
    target.input_tap = Some(tap);
    target.muted = true;
    target.armed = true;
    studio.project.tracks = vec![source, target];
    // Loop beats 2-3: project frames 24 000..72 000, one 48 000-frame pass.
    studio.project.arrangement_loop = Some(ArrangementLoop {
        start: MusicalTime::from_ticks(PPQ),
        end: MusicalTime::from_ticks(3 * PPQ),
        enabled: true,
    });
    let (loop_start, pass) = (24_000_u64, 48_000_u64);
    let plan = studio.audio_recording_plan().unwrap();
    assert_eq!(
        (plan.start, plan.end, plan.loop_pass),
        (loop_start, None, Some((loop_start, loop_start + pass)))
    );
    let count_in = plan.count_in.expect("one bar of count-in");
    assert_eq!((count_in.frames(), plan.play_from), (96_000, 0));

    // Drive the engine with the commands `start_playback_with_capture`
    // queues for this plan.
    let graph = studio.compiled_graph_with_live(false).unwrap();
    assert_eq!(
        graph.node_output_latency(Studio::tap_input_node(2).unwrap()),
        Some(0)
    );
    let (mut controller, mut engine) = daw_engine::create_engine(graph);
    let take_path = dir.join("take.wav");
    let (recording, capture) = studio
        .prepare_track_take(take_path.clone(), 2, tap, Some(plan))
        .unwrap();
    studio.recorder = Some(recording);
    controller
        .immediate(EngineCommand::SetArrangementLoop {
            start: loop_start,
            end: loop_start + pass,
            enabled: true,
        })
        .unwrap();
    controller
        .immediate(EngineCommand::Seek {
            project_frame: plan.play_from,
        })
        .unwrap();
    controller.start_track_capture(capture).unwrap();
    controller
        .immediate(EngineCommand::BeginRecording {
            start_frame: plan.start,
            count_in: plan.count_in,
        })
        .unwrap();
    let fader = Studio::track_audio_node(1).unwrap();
    let run = |controller: &mut daw_engine::engine::Controller,
               engine: &mut daw_engine::engine::RenderEngine,
               gain: f32,
               frames: u64| {
        controller
            .immediate(EngineCommand::SetGain { node: fader, gain })
            .unwrap();
        for _ in 0..frames / 500 {
            engine.process_interleaved(&mut [0.0; 1000], 2);
        }
    };
    // Count-in plus pre-roll, then three passes at distinct fader gains
    // and a fourth pass stopped after 10 000 frames.
    run(&mut controller, &mut engine, 0.25, 96_000);
    assert_eq!(
        studio
            .recorder
            .as_ref()
            .unwrap()
            .tap
            .as_ref()
            .unwrap()
            .frames(),
        0,
        "nothing is written during the count-in"
    );
    for gain in [0.25, 0.6, 1.0] {
        run(&mut controller, &mut engine, gain, pass);
    }
    run(&mut controller, &mut engine, 0.4, 10_000);
    assert_eq!(
        studio
            .recorder
            .as_ref()
            .unwrap()
            .tap
            .as_ref()
            .unwrap()
            .first_frame(),
        Some(loop_start)
    );
    studio.finish_recording();
    assert!(studio.error.is_none(), "{:?}", studio.error);

    let lanes = studio.project.tracks[1].take_lanes.clone();
    assert_eq!(lanes.len(), 4);
    assert_eq!(
        lanes.iter().map(|lane| lane.partial).collect::<Vec<_>>(),
        [false, false, false, true]
    );
    let paths: Vec<PathBuf> = lanes
        .iter()
        .map(|lane| match &lane.take.kind {
            ClipKind::Audio(audio) => audio.source.clone(),
            ClipKind::Midi(_) => unreachable!(),
        })
        .collect();
    assert_eq!(
        paths.iter().collect::<HashSet<_>>().len(),
        4,
        "every pass is its own asset"
    );
    assert_eq!(
        lanes
            .iter()
            .map(|lane| lane.id)
            .collect::<HashSet<_>>()
            .len(),
        4
    );
    let takes: Vec<Vec<f32>> = paths.iter().map(|path| read_wav(path)).collect();
    assert_eq!(
        takes
            .iter()
            .map(|take| take.len() as u64 / 2)
            .collect::<Vec<_>>(),
        [pass, pass, pass, 10_000]
    );
    assert!(paths.iter().all(|path| !partial_path(path).exists()));
    for lane in &lanes {
        let ClipKind::Audio(audio) = &lane.take.kind else {
            unreachable!()
        };
        assert_eq!(
            studio
                .arrangement_audio_placement(&lane.take, audio)
                .unwrap()
                .start_frame,
            loop_start,
            "each pass starts exactly at the loop start"
        );
    }
    // Each pass is the same loop at its own fader gain: distinguishable.
    for (take, gain) in takes.iter().zip([0.25_f32, 0.6, 1.0, 0.4]) {
        let worst = take
            .iter()
            .zip(&takes[2])
            .map(|(a, full)| (a - full * gain).abs())
            .fold(0.0, f32::max);
        assert!(worst < 1e-5, "pass at gain {gain} differs by {worst}");
    }
    assert!(takes[2].iter().any(|sample| sample.abs() > 0.2));
    // The newest complete pass is active over the whole loop.
    assert_eq!(
        comp_view(&studio),
        [(PPQ, 2 * PPQ, Some(lanes[2].id), None)]
    );

    // A/B/C comp: take 1 for the first half-beat, take 2 for the next,
    // take 3 (already active) for the second beat. One undo per gesture.
    // Disarm, so edits never reopen a live input monitor in this test.
    studio.project.tracks[1].armed = false;
    studio.project.tracks[1].input_tap = None;
    studio.project.tracks[1].muted = false;
    studio.project.tracks[0].muted = true;
    // The recording is its own history entry.
    let selection = studio.editor_selection();
    studio
        .history
        .observe(&mut studio.project, selection, false);
    let undo_before = studio.history.undo_len();
    studio
        .comp_select(2, lanes[0].id, PPQ, PPQ + PPQ / 2)
        .unwrap();
    assert_eq!(studio.history.undo_len(), undo_before + 1);
    studio
        .comp_select(2, lanes[1].id, PPQ + PPQ / 2, 2 * PPQ)
        .unwrap();
    assert_eq!(studio.history.undo_len(), undo_before + 2);
    let comp = comp_view(&studio);
    assert_eq!(
        comp.iter()
            .map(|segment| (segment.0, segment.2, segment.3))
            .collect::<Vec<_>>(),
        [
            (PPQ, Some(lanes[0].id), None),
            (PPQ + PPQ / 2, Some(lanes[1].id), Some(5)),
            (2 * PPQ, Some(lanes[2].id), Some(5)),
        ]
    );
    // A and B run 5 ms (rounded up to the next tick) past their boundary.
    let fade = 240_u64;
    let boundaries = [36_000_u64, 48_000];
    let ends: Vec<u64> = studio.project.tracks[1]
        .clips
        .iter()
        .take(2)
        .map(|clip| studio.tick_to_frame(clip.start.ticks() + clip.duration.ticks()))
        .collect();
    for (end, boundary) in ends.iter().zip(boundaries) {
        assert!(
            *end >= boundary + fade && *end < boundary + fade + 25,
            "overlap {}",
            end - boundary
        );
    }
    let comped = studio.project.clone();

    // Undo/redo step one gesture at a time.
    studio.history_step(false);
    assert_eq!(comp_view(&studio).len(), 2);
    studio.history_step(false);
    assert_eq!(
        comp_view(&studio),
        [(PPQ, 2 * PPQ, Some(lanes[2].id), None)]
    );
    studio.history_step(true);
    studio.history_step(true);
    assert_eq!(studio.project, comped);
    assert_eq!(
        studio.sample_rate, rate,
        "no edit touched the output device"
    );

    // Save and cold reopen.
    let saved = daw_core::project_to_json(&studio.project, true).unwrap();
    let reopened = load_project_bytes(&saved).unwrap();
    assert_eq!(
        reopened.file_version,
        daw_core::migrate::CURRENT_SCHEMA_VERSION
    );
    assert_eq!(reopened.project, comped);
    studio.project = reopened.project;
    studio.media.clear();
    studio.history = ProjectHistory::new(&studio.project);

    // Expected comp PCM, sample by sample, from the take files.
    let mut expected = Vec::with_capacity(2 * pass as usize);
    let window = |end: u64, frame: u64| {
        (frame + fade >= end && frame < end).then(|| (frame + fade - end) as f32 / fade as f32)
    };
    for frame in loop_start..loop_start + pass {
        let at =
            |take: usize, channel: usize| takes[take][2 * (frame - loop_start) as usize + channel];
        for channel in 0..2 {
            let sample = if frame < boundaries[0] {
                at(0, channel)
            } else if let Some(x) = window(ends[0], frame) {
                let x = x.clamp(0.0, 1.0);
                at(0, channel) * ((1.0 - x) * std::f32::consts::FRAC_PI_2).sin()
                    + at(1, channel) * (x * std::f32::consts::FRAC_PI_2).sin()
            } else if frame < ends[0] {
                at(0, channel)
            } else if frame < boundaries[1] {
                at(1, channel)
            } else if let Some(x) = window(ends[1], frame) {
                at(1, channel) * ((1.0 - x) * std::f32::consts::FRAC_PI_2).sin()
                    + at(2, channel) * (x * std::f32::consts::FRAC_PI_2).sin()
            } else if frame < ends[1] {
                at(1, channel)
            } else {
                at(2, channel)
            };
            expected.push(sample);
        }
    }
    let compare = |label: &str, actual: &[f32]| {
        assert_eq!(actual.len(), expected.len(), "{label} length");
        let (worst, at) = actual
            .iter()
            .zip(&expected)
            .enumerate()
            .map(|(index, (a, b))| ((a - b).abs(), index))
            .fold(
                (0.0, 0),
                |best, item| if item.0 > best.0 { item } else { best },
            );
        assert!(
            worst < 1e-5,
            "{label} differs by {worst} at frame {}",
            loop_start + at as u64 / 2
        );
    };

    // Replay the reopened comp through the Arrangement graph.
    for path in &paths {
        studio.decode_cached(path).unwrap();
    }
    let graph = studio.compiled_graph_with_live(false).unwrap();
    let delay = graph.node_output_latency(MASTER_ID).unwrap() as usize;
    let (mut control, mut replay) = daw_engine::create_engine(graph);
    control.immediate(EngineCommand::Play).unwrap();
    let mut played = vec![0.0; 2 * (loop_start as usize + pass as usize + delay)];
    replay.process_interleaved(&mut played, 2);
    compare(
        "replayed comp",
        &played[2 * (loop_start as usize + delay)..],
    );

    // The same comp from streamed (not resident) take media.
    let mut streamed = Studio::with_sample_rate(rate);
    streamed.media_loader = MediaLoader::new(dir.join("cache"), true).with_resident_threshold(0);
    streamed.project = studio.project.clone();
    streamed.view = View::Arrangement;
    for path in &paths {
        streamed.decode_cached(path).unwrap();
        assert!(matches!(
            streamed.media[path].asset.as_ref(),
            AudioAsset::Streamed(_)
        ));
    }
    let mut graph = streamed.compiled_graph().unwrap();
    assert_eq!(graph.node_output_latency(MASTER_ID), Some(0));
    let streamed_pcm: Vec<f32> = (loop_start..loop_start + pass)
        .flat_map(|frame| {
            let sample = graph.render_frame(frame);
            [sample.left, sample.right]
        })
        .collect();
    compare("streamed comp", &streamed_pcm);
    drop(graph);
    drop(streamed);

    // Flatten: a new asset with the same PCM, one undo step, takes kept.
    let undo_before = studio.history.undo_len();
    studio.flatten_comp(2).unwrap();
    wait_for_render(&mut studio);
    assert_eq!(studio.history.undo_len(), undo_before + 1);
    let track = &studio.project.tracks[1];
    assert_eq!(track.clips.len(), 1);
    assert_eq!(track.clips[0].take_id, None);
    assert_eq!(
        (
            track.clips[0].start.ticks(),
            track.clips[0].duration.ticks()
        ),
        (PPQ, 2 * PPQ)
    );
    assert_eq!(track.take_lanes, comped.tracks[1].take_lanes);
    let ClipKind::Audio(flat) = &track.clips[0].kind else {
        panic!("audio flatten")
    };
    assert!(!paths.contains(&flat.source));
    compare(
        "flattened comp",
        &read_wav(&flat.source)[..2 * pass as usize],
    );
    for (path, take) in paths.iter().zip(&takes) {
        assert_eq!(&read_wav(path), take, "flatten keeps every original take");
    }
    studio.history_step(false);
    assert_eq!(studio.project.tracks[1].clips, comped.tracks[1].clips);
    fs::remove_dir_all(dir).unwrap();
}

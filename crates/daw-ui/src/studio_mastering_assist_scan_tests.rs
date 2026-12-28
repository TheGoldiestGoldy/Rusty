// SPDX-License-Identifier: GPL-3.0-or-later

use super::super::super::studio_mastering_scan::bar_edges;
use super::super::*;

#[test]
fn mix_mf02_dead_assist_worker_drops_a_finished_scan() {
    let mut studio = super::super::Studio::with_sample_rate(48_000);
    studio.view = super::super::View::Arrangement;
    studio.start_mastering_assist_range(0, 192_000, 48_000, true, 192_000);
    // A whole scan arrives, then the worker dies before the render is done.
    let key =
        super::super::super::studio_mix_bindings::master_scan_key(1, None, 48_000).expect("key");
    let cancel = std::sync::atomic::AtomicBool::new(false);
    let scan =
        daw_engine::mix_scan::measure(&[0, 4_800], key, &cancel, |sink| sink(&[0.25; 9_600], true));
    assert!(scan.is_ok());
    let (sender, receiver) = std::sync::mpsc::channel();
    assert!(sender.send(super::super::AssistMessage::Scan(scan)).is_ok());
    drop(sender);
    studio.mastering.assist.receiver = Some(receiver);
    studio.poll_mastering_assist();
    assert!(studio.mastering.assist.receiver.is_none());
    assert!(studio.mastering.assist.bar_scan.is_none());
}

#[test]
fn mix_mf02_ready_line_never_calls_a_partial_scan_whole() {
    let mut studio = super::super::Studio::with_sample_rate(48_000);
    let pass = |samples: &[f32]| {
        let key = super::super::super::studio_mix_bindings::master_scan_key(1, None, 48_000)
            .expect("key");
        let cancel = std::sync::atomic::AtomicBool::new(false);
        daw_engine::mix_scan::measure(&[0, 4_800], key, &cancel, |sink| sink(samples, true))
    };
    let assist = &mut studio.mastering.assist;
    assert_eq!(assist.ready_status(), "ready · no bar scan; rescan");
    assist.bar_scan = Some(Err(daw_engine::mix_scan::Stopped::Render("lost".into())));
    assert_eq!(assist.ready_status(), "ready · no bar scan; rescan");
    // Half the bar never arrives.
    assist.bar_scan = Some(pass(&[0.25; 4_800]));
    assert_eq!(assist.ready_status(), "ready · bar scan incomplete; rescan");
    assist.bar_scan = Some(pass(&[0.25; 9_600]));
    assert_eq!(assist.ready_status(), "ready · nothing applied");
}

#[test]
fn mix_mf02_dead_assist_worker_delivers_no_scan() {
    let mut studio = super::super::Studio::with_sample_rate(48_000);
    studio.view = super::super::View::Arrangement;
    studio.start_mastering_assist_range(0, 192_000, 48_000, true, 192_000);
    // The worker sends its scan, then dies before the render is accepted.
    let (sender, receiver) = std::sync::mpsc::channel();
    let why = daw_engine::mix_scan::Stopped::Render("lost".into());
    assert!(
        sender
            .send(super::super::AssistMessage::Scan(Err(why)))
            .is_ok()
    );
    drop(sender);
    studio.mastering.assist.receiver = Some(receiver);
    studio.poll_mastering_assist();
    assert!(studio.mastering.assist.receiver.is_none());
    assert!(studio.mastering.assist.bar_scan.is_none());
}

#[test]
fn mix_mf02_same_path_replacement_refuses_delivery() {
    // Two assets with one length and rate. Only identity and digest differ.
    let prepared = |digest: u8| {
        super::super::Studio::prepare_audio_asset(std::sync::Arc::new(
            super::super::AudioAsset::Resident(std::sync::Arc::new(
                daw_engine::media::ResidentAsset {
                    id: daw_engine::media::AssetId {
                        content_digest: [digest; 32],
                        sample_rate: std::num::NonZeroU32::new(48_000).expect("rate"),
                    },
                    frames: vec![super::super::StereoFrame::default(); 24_000].into(),
                },
            )),
        ))
    };
    // The unchanged run is the positive control for the replaced run.
    for replace in [false, true] {
        let mut studio = super::super::Studio::with_sample_rate(48_000);
        studio.view = super::super::View::Arrangement;
        let path = std::path::PathBuf::from("/take.wav");
        let mut track =
            daw_core::model::Track::new(9_000, "replaced take", daw_core::model::TrackKind::Audio);
        track.clips.push(daw_core::Clip {
            id: 9_001,
            start: daw_core::MusicalTime::ZERO,
            duration: daw_core::MusicalTime::from_ticks(daw_core::PPQ),
            kind: daw_core::ClipKind::Audio(daw_core::AudioClip::new("/take.wav".into())),
            scale_override: None,
            groove: None,
            color: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
        });
        studio.project.tracks.push(track);
        studio.media.insert(path.clone(), prepared(1));
        studio.history.sync(&mut studio.project);
        studio.start_mastering_assist_range(0, 192_000, 48_000, true, 192_000);
        assert!(
            studio.mastering.assist.receiver.is_some(),
            "capture started"
        );
        let captured = studio.mastering_assist_fingerprint(Some((0, 192_000)), 48_000);
        if replace {
            studio.media.insert(path, prepared(2));
        }
        // The source check must catch what the project fingerprint cannot.
        assert!(captured == studio.mastering_assist_fingerprint(Some((0, 192_000)), 48_000));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while studio.mastering.assist.receiver.is_some() {
            assert!(
                std::time::Instant::now() < deadline,
                "analysis did not finish"
            );
            studio.poll_mastering_assist();
            std::thread::yield_now();
        }
        if replace {
            assert!(studio.mastering.assist.result.is_none());
            assert!(studio.mastering.assist.bar_scan.is_none());
            assert_eq!(studio.status, "the mix sources changed. analyse again.");
        } else {
            assert!(studio.mastering.assist.result.is_some());
            assert!(matches!(studio.mastering.assist.bar_scan, Some(Ok(_))));
        }
    }
}

#[test]
fn mix_mf02_tempo_edit_refuses_finished_scan() {
    let mut studio = super::super::Studio::with_sample_rate(48_000);
    studio.view = super::super::View::Arrangement;
    studio.start_mastering_assist_range(0, 192_000, 48_000, true, 192_000);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while studio.mastering.assist.receiver.is_some() {
        assert!(
            std::time::Instant::now() < deadline,
            "analysis did not finish"
        );
        studio.poll_mastering_assist();
        std::thread::yield_now();
    }
    let observe = |studio: &mut super::super::Studio| {
        studio.history.sync(&mut studio.project);
        studio.poll_mastering_assist();
        let current = studio.mastering_assist_fingerprint(Some((0, 192_000)), 48_000);
        studio.mastering.assist.observe(current);
    };
    // Positive control: nothing changed, so the finished scan stays.
    observe(&mut studio);
    assert!(matches!(
        studio.mastering.assist.phase,
        super::super::AssistPhase::Ready
    ));
    assert!(matches!(studio.mastering.assist.bar_scan, Some(Ok(_))));
    // A slower tempo from beat 4 moves every later onset.
    studio
        .project
        .tempo_map
        .insert(
            daw_core::MusicalTime::from_quarters(4).expect("time"),
            daw_core::Tempo::from_bpm(90.0).expect("tempo"),
        )
        .expect("tempo edit");
    observe(&mut studio);
    assert!(!matches!(
        studio.mastering.assist.phase,
        super::super::AssistPhase::Ready
    ));
    assert!(studio.mastering.assist.bar_scan.is_none());
}

#[test]
fn mix_mf02_real_tempo_map_sets_bar_edges() {
    let mut studio = super::super::Studio::with_sample_rate(48_000);
    let edges = |studio: &super::super::Studio| {
        let project = &studio.project;
        bar_edges(&project.tempo_map, 48_000, 48_000, 288_000, |bar| {
            Some(daw_core::MusicalTime::from_ticks(
                daw_core::meter::bar_start_tick(
                    &project.meter_changes,
                    project.time_signature,
                    bar,
                ),
            ))
        })
    };
    // Control: the unedited map is 4/4 at 120 BPM, 96_000 frames a bar.
    assert_eq!(
        edges(&studio),
        Some(vec![48_000, 96_000, 192_000, 288_000, 336_000])
    );
    // 90 BPM from quarter 6, in the middle of the second bar.
    studio
        .project
        .tempo_map
        .insert(
            daw_core::MusicalTime::from_quarters(6).expect("time"),
            daw_core::Tempo::from_bpm(90.0).expect("tempo"),
        )
        .expect("tempo edit");
    assert_eq!(edges(&studio), Some(vec![48_000, 96_000, 208_000, 336_000]));
}

#[test]
fn mix_mf02_spawned_worker_delivers_bar_scan() {
    let mut studio = super::super::Studio::with_sample_rate(48_000);
    studio.history.sync(&mut studio.project);
    let Ok(captured) = studio.capture_scan_inputs(48_000) else {
        panic!("capture");
    };
    let key = |content| {
        super::super::super::studio_mix_bindings::master_scan_key(content, None, 48_000)
            .expect("key")
    };
    let receiver = super::super::spawn_detached_assist_worker(
        std::sync::Arc::new(captured),
        ScanPassage {
            generation: 1,
            start: 4_800,
            frames: 9_600,
            rate: 48_000,
            region: true,
            song_frames: 48_000,
        },
        std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        (vec![4_800, 9_600, 14_400], key(1)),
    );
    let mut scanned = false;
    loop {
        let message = receiver
            .recv_timeout(std::time::Duration::from_secs(30))
            .expect("worker message");
        match message {
            super::super::AssistMessage::Progress(_) => {}
            super::super::AssistMessage::Scan(outcome) => {
                let Ok(report) = outcome else {
                    panic!("scan stopped");
                };
                assert!(report.windows(&key(1)).is_some());
                assert!(report.windows(&key(2)).is_none());
                scanned = true;
            }
            super::super::AssistMessage::Done(outcome) => {
                assert!(outcome.is_ok());
                break;
            }
        }
    }
    assert!(scanned, "no scan before done");
}

#[test]
fn mix_mf02_mid_scan_cancel_delivers_no_report() {
    let mut studio = super::super::Studio::with_sample_rate(48_000);
    studio.history.sync(&mut studio.project);
    let Ok(captured) = studio.capture_scan_inputs(48_000) else {
        panic!("capture");
    };
    let key =
        super::super::super::studio_mix_bindings::master_scan_key(1, None, 48_000).expect("key");
    // A minute of two-second windows, so the render is still busy when the flag is set.
    let edges: Vec<u64> = (0..=30_u64).map(|bar| 4_800 + bar * 96_000).collect();
    let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let receiver = super::super::spawn_detached_assist_worker(
        std::sync::Arc::new(captured),
        ScanPassage {
            generation: 1,
            start: 4_800,
            frames: 2_880_000,
            rate: 48_000,
            region: true,
            song_frames: 2_884_800,
        },
        std::sync::Arc::clone(&cancel),
        (edges, key),
    );
    let mut cancelled_at = None;
    loop {
        let message = receiver
            .recv_timeout(std::time::Duration::from_secs(30))
            .expect("worker message");
        match message {
            super::super::AssistMessage::Progress(done) => {
                if cancelled_at.is_none() && done > 0.0 {
                    cancel.store(true, std::sync::atomic::Ordering::Relaxed);
                    cancelled_at = Some(done);
                }
            }
            super::super::AssistMessage::Scan(outcome) => {
                assert!(outcome.is_err(), "cancelled pass delivered a report");
            }
            super::super::AssistMessage::Done(outcome) => {
                assert!(outcome.is_err(), "cancelled pass finished");
                break;
            }
        }
    }
    assert!(
        cancelled_at.is_some_and(|done| done < 1.0),
        "never cancelled mid-render"
    );
}

#[test]
fn mix_mf02_cancelled_worker_delivers_no_scan() {
    let mut studio = super::super::Studio::with_sample_rate(48_000);
    studio.history.sync(&mut studio.project);
    let Ok(captured) = studio.capture_scan_inputs(48_000) else {
        panic!("capture");
    };
    let key =
        super::super::super::studio_mix_bindings::master_scan_key(1, None, 48_000).expect("key");
    let receiver = super::super::spawn_detached_assist_worker(
        std::sync::Arc::new(captured),
        ScanPassage {
            generation: 1,
            start: 4_800,
            frames: 9_600,
            rate: 48_000,
            region: true,
            song_frames: 48_000,
        },
        std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true)),
        (vec![4_800, 9_600, 14_400], key),
    );
    loop {
        let message = receiver
            .recv_timeout(std::time::Duration::from_secs(30))
            .expect("worker message");
        match message {
            super::super::AssistMessage::Progress(_) => {}
            super::super::AssistMessage::Scan(outcome) => {
                assert!(outcome.is_err(), "cancelled pass delivered a report");
            }
            super::super::AssistMessage::Done(outcome) => {
                assert!(outcome.is_err(), "cancelled pass finished");
                break;
            }
        }
    }
}

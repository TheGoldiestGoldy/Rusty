// SPDX-License-Identifier: GPL-3.0-or-later
// What the instrument handles share with the audio graph, and when they go.

use super::*;
use daw_core::device_rack::{DeviceRack, RackChain, RackInstrument, RackKind};
use std::sync::Arc;

const BANK: &str = "qa-two-programs.sf2";
const RACK_CHILD: u64 = 90;

/// Every keyed store, LNF-1, native, drum rack, sampler, multi-sampler, with
/// only its identity kept, so that two builds can be compared.
fn stores(studio: &Studio) -> [Vec<(InstrumentKey, *const u8)>; 5] {
    fn ids<T>(map: &HashMap<InstrumentKey, Arc<T>>) -> Vec<(InstrumentKey, *const u8)> {
        let mut ids: Vec<_> = map
            .iter()
            .map(|(key, handle)| (*key, Arc::as_ptr(handle).cast::<u8>()))
            .collect();
        ids.sort();
        ids
    }
    [
        ids(&studio.instrument_handles.keyed.lnf1),
        ids(&studio.instrument_handles.keyed.native),
        ids(&studio.instrument_handles.keyed.drum_rack),
        ids(&studio.instrument_handles.keyed.sampler),
        ids(&studio.instrument_handles.keyed.multi),
    ]
}

fn soundfont_nodes(studio: &Studio) -> usize {
    studio.instrument_handles.soundfont.len()
}

fn tones(studio: &Studio) -> usize {
    studio.instrument_handles.tones.len()
}

fn set_tone(studio: &mut Studio, track: u64) {
    studio
        .instrument_handles
        .set_tone(track, SoundFontTone::default());
}

fn counts(studio: &Studio) -> [usize; 5] {
    stores(studio).map(|store| store.len())
}

/// One track for each keyed store, one SoundFont track and one rack holding a
/// native instrument.
fn studio() -> Studio {
    let mut studio = Studio::with_sample_rate(48_000);
    let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../daw-engine/tests/fixtures")
        .join(BANK);
    let bank = daw_engine::instruments::load_sound_font(&fixture).unwrap();
    studio.soundfont_library.insert_loaded(BANK, bank);
    let sfz = SampleRef::File {
        path: "handles-fixture.sfz".into(),
    };
    studio.multi_samples.slots.insert(
        sfz.clone(),
        MultiSlot::Ready(Arc::new(MultiSampleSet::default())),
    );
    let piano = daw_engine::NativeKind::Piano;
    let native = || BuiltinInstrument::native(piano.bank(), "Piano", piano.default_values());
    let instruments = [
        BuiltinInstrument::lnf1(*daw_engine::Lnf1Params::default().values()),
        native(),
        BuiltinInstrument::drum_rack(daw_core::DrumRackState::default()),
        BuiltinInstrument::sampler(SamplerState::default()),
        BuiltinInstrument::multisampler(MultiSamplerState {
            sfz: Some(sfz),
            ..Default::default()
        }),
        BuiltinInstrument::new(BANK, "Acoustic Grand Piano"),
    ];
    studio.project = Project::new("Handles", Tempo::default());
    for (index, instrument) in instruments.into_iter().enumerate() {
        let mut track = Track::new(index as u64 + 1, "Keys", TrackKind::Midi);
        track.instrument = Some(instrument);
        studio.project.tracks.push(track);
    }
    let mut chain = RackChain::new(3);
    let mut child = native();
    child.uid = RACK_CHILD;
    chain.instrument = Some(RackInstrument::Native(Box::new(child)));
    let mut track = Track::new(7, "Rack", TrackKind::Midi);
    track.racks.push(DeviceRack {
        uid: 2,
        kind: RackKind::Instrument,
        selector: 0,
        chains: vec![chain],
        macros: Default::default(),
    });
    track.device_chain = Some(daw_core::TrackDeviceChain {
        instrument_rack: Some(2),
        ..Default::default()
    });
    studio.project.tracks.push(track);
    studio
}

#[test]
fn a_rebuild_keeps_the_stores_the_audio_graph_reads() {
    let mut studio = studio();
    let graph = studio.compiled_graph_with_live(true).unwrap();
    assert_eq!(counts(&studio), [1, 2, 1, 1, 1]);
    assert_eq!(soundfont_nodes(&studio), 1);
    let held: Vec<_> = stores(&studio).into_iter().flatten().collect();
    let piano = studio.instrument_handles.keyed.native[&studio.instrument_key(2).unwrap()].clone();
    // The map, this clone and the node of the graph.
    assert!(Arc::strong_count(&piano) >= 3);
    drop(graph);
    let _next = studio.compiled_graph_with_live(true).unwrap();
    assert_eq!(
        stores(&studio).into_iter().flatten().collect::<Vec<_>>(),
        held
    );
}

#[test]
fn only_a_live_build_drops_what_the_song_no_longer_names() {
    let mut studio = studio();
    let _graph = studio.compiled_graph_with_live(true).unwrap();
    let before = stores(&studio);
    for track in &mut studio.project.tracks[..6] {
        track.instrument = None;
    }
    let _offline = studio.compiled_graph_with_live(false).unwrap();
    assert_eq!(stores(&studio), before);
    assert_eq!(soundfont_nodes(&studio), 1);

    let _live = studio.compiled_graph_with_live(true).unwrap();
    // The instrument inside the rack is still named.
    assert_eq!(counts(&studio), [0, 1, 0, 0, 0]);
    assert!(studio.instrument_handles.native(&(7, RACK_CHILD)).is_some());
    assert_eq!(soundfont_nodes(&studio), 0);
}

#[test]
fn an_offline_build_makes_no_live_store() {
    let mut studio = studio();
    let _offline = studio.compiled_graph_with_live(false).unwrap();
    assert_eq!(counts(&studio), [0; 5]);
    assert_eq!(soundfont_nodes(&studio), 0);
}

#[test]
fn a_new_project_keeps_only_the_soundfont_nodes() {
    let mut studio = studio();
    let _graph = studio.compiled_graph_with_live(true).unwrap();
    set_tone(&mut studio, 6);
    assert!(studio.install_project_at(
        None,
        Project::new("Next", Tempo::default()),
        HashMap::new(),
        Vec::new(),
    ));
    assert_eq!(counts(&studio), [0; 5]);
    assert_eq!(tones(&studio), 0);
    // These go at the next live build, not here.
    assert_eq!(soundfont_nodes(&studio), 1);
}

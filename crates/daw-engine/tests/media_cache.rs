// SPDX-License-Identifier: GPL-3.0-or-later

use std::fs::{self, File, OpenOptions};
use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Barrier};

use daw_engine::audio_file::AudioLoadError;
use daw_engine::media::{AudioAsset, MediaLoader, Peak, ResidentMemory, StreamedAsset};
use daw_engine::{Source, StereoFrame, decode_to_source};

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "rusty-media-cache-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn cache(&self) -> PathBuf {
        self.0.join("cache")
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn wave(path: &Path, sample_rate: u32, channels: u16, frames: usize) {
    let spec = hound::WavSpec {
        channels,
        sample_rate,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut wav = hound::WavWriter::create(path, spec).unwrap();
    for frame in 0..frames {
        for channel in 0..channels {
            wav.write_sample((frame * 71 + usize::from(channel) * 13_577) as i16)
                .unwrap();
        }
    }
    wav.finalize().unwrap();
}

fn legacy(path: &Path, rate: u32) -> Arc<[StereoFrame]> {
    let Source::Samples { frames, .. } = decode_to_source(path, rate, 0).unwrap() else {
        panic!("expected a resident source");
    };
    frames
}

fn stream(asset: &AudioAsset) -> &StreamedAsset {
    let AudioAsset::Streamed(streamed) = asset else {
        panic!("expected a streamed asset");
    };
    streamed
}

fn assert_pcm_eq(left: &[StereoFrame], right: &[StereoFrame]) {
    assert_eq!(left.len(), right.len());
    for (index, (a, b)) in left.iter().zip(right).enumerate() {
        assert_eq!(
            (a.left.to_bits(), a.right.to_bits()),
            (b.left.to_bits(), b.right.to_bits()),
            "frame {index}"
        );
    }
}

fn cache_file(cache: &Path, extension: &str) -> PathBuf {
    fs::read_dir(cache)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.extension().is_some_and(|ext| ext == extension))
        .unwrap()
}

#[test]
fn cached_pcm_matches_legacy_in_both_rate_directions_and_at_original_rate() {
    let fixture = Fixture::new();
    let mut loader = MediaLoader::new(fixture.cache(), true).with_resident_threshold(0);
    let source = fixture.0.join("source.wav");
    for (input, output, channels) in [
        (48_000, 48_000, 1),
        (48_000, 48_000, 2),
        (44_100, 48_000, 2),
        (48_000, 44_100, 2),
    ] {
        // Rubato rounds nominal 4096-frame blocks to a whole rate-ratio unit.
        use rubato::Resampler;
        let block = rubato::FftFixedInOut::<f32>::new(input as usize, output as usize, 4096, 2)
            .unwrap()
            .input_frames_next();
        for frames in [1, 4096, 4097, 12_345]
            .into_iter()
            .chain((input != output).then_some(block))
        {
            wave(&source, input, channels, frames);
            let expected = legacy(&source, output);
            let asset = loader.load(&source, output).unwrap();
            assert_eq!(asset.frame_count(), expected.len() as u64);
            let mut reader = stream(&asset).blocking_reader().unwrap();
            let mut actual = vec![StereoFrame::ZERO; expected.len()];
            assert_eq!(reader.read_at(0, &mut actual).unwrap(), actual.len());
            assert_pcm_eq(&actual, &expected);
        }
    }
}

#[test]
fn extreme_resampling_ratio_is_rejected_before_fft_allocation() {
    let fixture = Fixture::new();
    let source = fixture.0.join("extreme-rate.wav");
    wave(&source, 1, 2, 4);
    let mut loader = MediaLoader::new(fixture.cache(), true).with_resident_threshold(0);
    assert!(matches!(
        loader.load(&source, 48_000),
        Err(AudioLoadError::InvalidSampleRate)
    ));
}

#[test]
fn short_assets_and_disabled_streaming_use_resident_frames() {
    let fixture = Fixture::new();
    let source = fixture.0.join("short.wav");
    wave(&source, 8_000, 2, 7_999);
    let mut loader = MediaLoader::new(fixture.cache(), true).with_resident_threshold(1);
    let short = loader.load(&source, 8_000).unwrap();
    let AudioAsset::Resident(short) = short.as_ref() else {
        panic!("short file streamed")
    };
    assert_pcm_eq(&short.frames, &legacy(&source, 8_000));
    let another = MediaLoader::new(fixture.cache(), true)
        .with_resident_threshold(1)
        .load(&source, 8_000)
        .unwrap();
    let AudioAsset::Resident(another) = another.as_ref() else {
        panic!("short file streamed")
    };
    assert!(Arc::ptr_eq(&short.frames, &another.frames));
    wave(&source, 8_000, 2, 8_000);
    let boundary = loader.load(&source, 8_000).unwrap();
    assert_eq!(stream(&boundary).head().len(), 8_000);
    let disabled_root = fixture.0.join("disabled");
    let mut disabled = MediaLoader::new(disabled_root.clone(), false).with_resident_threshold(0);
    let asset = disabled.load(&source, 8_000).unwrap();
    let AudioAsset::Resident(asset) = asset.as_ref() else {
        panic!("disabled loader streamed")
    };
    assert_pcm_eq(&asset.frames, &legacy(&source, 8_000));
    assert!(!disabled_root.exists());
}

#[test]
fn repair_registered_resident_frames_survive_wrapper_drop() {
    let fixture = Fixture::new();
    let source = fixture.0.join("registered.wav");
    wave(&source, 8_000, 2, 1_003);
    let load = || {
        MediaLoader::new(fixture.cache(), true)
            .load(&source, 8_000)
            .unwrap()
    };
    let mut memory = ResidentMemory::new();
    let original = {
        let asset = load();
        let AudioAsset::Resident(resident) = asset.as_ref() else {
            unreachable!()
        };
        memory.register(resident).unwrap();
        Arc::downgrade(&resident.frames)
    };
    let asset = load();
    let AudioAsset::Resident(resident) = asset.as_ref() else {
        unreachable!()
    };
    memory.register(resident).unwrap();
    assert!(Arc::ptr_eq(&original.upgrade().unwrap(), &resident.frames));
    assert_eq!(memory.bytes(), 1_003 * 8);
    assert!(memory.remove(&resident.id));
    drop(asset);
    assert!(original.upgrade().is_none());
}

#[test]
fn repair_live_windows_survive_stream_drop() {
    let fixture = Fixture::new();
    let source = fixture.0.join("held-window.wav");
    wave(&source, 8_000, 2, 22_003);
    let load = || {
        MediaLoader::new(fixture.cache(), true)
            .with_resident_threshold(0)
            .load(&source, 8_000)
            .unwrap()
    };
    let first = load();
    let old_head = Arc::downgrade(stream(&first).head());
    let tail = stream(&first).prepare_window(20_000).unwrap().unwrap();
    drop(first);
    assert!(old_head.upgrade().is_none());
    let second = load();
    assert_eq!(second.retained_pcm_bytes().unwrap(), (16_000 + 2_003) * 8);
    assert!(Arc::ptr_eq(
        &tail,
        &stream(&second).prepare_window(20_000).unwrap().unwrap()
    ));
    let head = Arc::clone(stream(&second).head());
    let weak_tail = Arc::downgrade(&tail);
    drop((tail, second));
    assert!(weak_tail.upgrade().is_none());
    let third = load();
    assert!(Arc::ptr_eq(&head, stream(&third).head()));
    assert_eq!(third.retained_pcm_bytes().unwrap(), 16_000 * 8);
}

#[test]
fn repair_truncated_wave_after_complete_packets_never_publishes() {
    let fixture = Fixture::new();
    let source = fixture.0.join("short-data.wav");
    wave(&source, 8_000, 1, 24_000);
    let file = OpenOptions::new().write(true).open(&source).unwrap();
    file.set_len(file.metadata().unwrap().len() - 3_000)
        .unwrap();
    // Complete packets still cross the one-second threshold in the legacy decoder.
    let prefix = legacy(&source, 8_000);
    assert!((8_000..24_000).contains(&prefix.len()));
    let fallback = MediaLoader::new(fixture.cache(), false)
        .load(&source, 8_000)
        .unwrap();
    let AudioAsset::Resident(resident) = fallback.as_ref() else {
        unreachable!()
    };
    assert_pcm_eq(&resident.frames, &prefix);
    for _ in 0..2 {
        let mut loader = MediaLoader::new(fixture.cache(), true).with_resident_threshold(1);
        assert!(loader.load(&source, 8_000).is_err());
        assert_eq!(loader.decoder_calls(), 1);
        assert!(fs::read_dir(fixture.cache()).unwrap().all(|e| {
            e.unwrap()
                .path()
                .extension()
                .is_some_and(|ext| ext == "lock")
        }));
    }
}

#[test]
fn repair_pre_length_check_manifest_requires_a_new_decode() {
    let fixture = Fixture::new();
    let source = fixture.0.join("older-format.wav");
    wave(&source, 8_000, 2, 1_007);
    let load = || {
        let mut loader = MediaLoader::new(fixture.cache(), true).with_resident_threshold(0);
        let asset = loader.load(&source, 8_000).unwrap();
        assert_pcm_eq(stream(&asset).head(), &legacy(&source, 8_000));
        loader.decoder_calls()
    };
    assert_eq!(load(), 1);
    OpenOptions::new()
        .write(true)
        .open(cache_file(&fixture.cache(), "meta"))
        .unwrap()
        .write_all(b"RMC2")
        .unwrap();
    assert_eq!(load(), 1);
    assert_eq!(load(), 0);
}

#[test]
fn repair_flac_uses_declared_sample_count_when_available() {
    let fixture = Fixture::new();
    let source = fixture.0.join("unknown.flac");
    // STREAMINFO for 8 kHz mono 16-bit audio. Zero total samples means unknown.
    let mut bytes = b"fLaC".to_vec();
    bytes.extend_from_slice(&[0x80, 0, 0, 34, 0x10, 0, 0x10, 0, 0, 0, 0, 0, 0, 0]);
    bytes.extend_from_slice(&[0x01, 0xf4, 0x00, 0xf0, 0, 0, 0, 0]);
    bytes.extend_from_slice(&[0; 16]); // optional MD5
    // A single constant subframe with 4096 samples of digital silence.
    bytes.extend_from_slice(&[0xff, 0xf8, 0xc4, 8, 0, 4, 0, 0, 0, 0xf8, 0x54]);
    fs::write(&source, &bytes).unwrap();
    let mut loader = MediaLoader::new(fixture.cache(), true).with_resident_threshold(0);
    let asset = loader.load(&source, 8_000).unwrap();
    assert_eq!(asset.frame_count(), 4096);
    assert_pcm_eq(stream(&asset).head(), &legacy(&source, 8_000));
    // Declare twice the physical sample count in STREAMINFO.
    bytes[22..26].copy_from_slice(&8192_u32.to_be_bytes());
    fs::write(&source, bytes).unwrap();
    let err = loader.load(&source, 8_000).unwrap_err();
    assert!(
        err.to_string()
            .contains("declared 8192 frames but decoded 4096")
    );
}

#[test]
fn environment_switch_is_captured_without_mutating_the_parent() {
    const CHILD: &str = "RUSTY_MEDIA_SWITCH_TEST_FIXTURE";
    if let Some(path) = std::env::var_os(CHILD) {
        let path = PathBuf::from(path);
        let mut loader = MediaLoader::for_session(true)
            .unwrap()
            .with_resident_threshold(0);
        let loaded = loader.load(&path, 8_000).unwrap();
        let AudioAsset::Resident(asset) = loaded.as_ref() else {
            panic!("kill switch was ignored")
        };
        assert_pcm_eq(&asset.frames, &legacy(&path, 8_000));
        return;
    }
    let fixture = Fixture::new();
    let source = fixture.0.join("switch.wav");
    wave(&source, 8_000, 2, 8_000);
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "environment_switch_is_captured_without_mutating_the_parent",
        ])
        .env(CHILD, &source)
        .env("RUSTIE_STREAMING", "0")
        .env("XDG_CACHE_HOME", fixture.cache())
        .output()
        .unwrap();
    assert!(
        child.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&child.stdout),
        String::from_utf8_lossy(&child.stderr)
    );
    assert!(!fixture.cache().exists());
}

#[test]
fn budget_demotion_keeps_the_current_alias_until_accepted() {
    let fixture = Fixture::new();
    let source = fixture.0.join("source.wav");
    let alias = fixture.0.join("alias.wav");
    wave(&source, 8_000, 2, 24_000);
    fs::hard_link(&source, &alias).unwrap();
    let mut loader = MediaLoader::new(fixture.cache(), true);
    let original = loader.load(&source, 8_000).unwrap();
    let AudioAsset::Resident(resident) = original.as_ref() else {
        panic!("the short fixture starts resident");
    };

    let rejected = loader.demote(&source, resident).unwrap();
    drop(rejected);
    assert!(Arc::ptr_eq(&original, &loader.load(&alias, 8_000).unwrap()));

    let accepted = loader.demote(&source, resident).unwrap();
    assert!(matches!(accepted.as_ref(), AudioAsset::Streamed(_)));
    loader.remember_demotion(&accepted);
    assert!(Arc::ptr_eq(&accepted, &loader.load(&alias, 8_000).unwrap()));
    assert_eq!(loader.decoder_calls(), 2);
}

#[test]
fn fresh_loader_reuses_by_content_and_rate_without_decoding() {
    let fixture = Fixture::new();
    let source = fixture.0.join("a.wav");
    let alias = fixture.0.join("b.wav");
    wave(&source, 48_000, 2, 10_000);
    fs::copy(&source, &alias).unwrap();
    let mut cold = MediaLoader::new(fixture.cache(), true).with_resident_threshold(0);
    let first = cold.load(&source, 48_000).unwrap();
    let duplicate = cold.load(&alias, 48_000).unwrap();
    assert!(Arc::ptr_eq(&first, &duplicate));
    assert_eq!(cold.decoder_calls(), 1);
    let mut warm = MediaLoader::new(fixture.cache(), true).with_resident_threshold(0);
    assert_eq!(first.id(), warm.load(&alias, 48_000).unwrap().id());
    assert_eq!(warm.decoder_calls(), 0);
    assert_ne!(first.id(), warm.load(&alias, 44_100).unwrap().id());
    wave(&alias, 48_000, 2, 10_001);
    assert_ne!(
        first.id().content_digest,
        warm.load(&alias, 48_000).unwrap().id().content_digest
    );
    assert_eq!(warm.decoder_calls(), 2);
}

#[test]
fn damaged_and_interrupted_publications_regenerate_without_touching_unrelated_files() {
    let fixture = Fixture::new();
    let source = fixture.0.join("recover.wav");
    wave(&source, 8_000, 2, 1_001);
    let load = || {
        let mut loader = MediaLoader::new(fixture.cache(), true).with_resident_threshold(0);
        let asset = loader.load(&source, 8_000).unwrap();
        assert_pcm_eq(stream(&asset).head(), &legacy(&source, 8_000));
        loader.decoder_calls()
    };
    assert_eq!(load(), 1);
    let raw = cache_file(&fixture.cache(), "f32");
    let peaks = cache_file(&fixture.cache(), "peaks");
    let marker = cache_file(&fixture.cache(), "meta");
    let unrelated = fixture.cache().join("other.tmp-older-attempt");
    fs::write(&unrelated, b"other writer").unwrap();

    fs::remove_file(&marker).unwrap();
    assert_eq!(load(), 1);
    let mut file = OpenOptions::new().write(true).open(&marker).unwrap();
    file.write_all(b"RMC9").unwrap();
    assert_eq!(load(), 1);
    OpenOptions::new()
        .write(true)
        .open(&raw)
        .unwrap()
        .set_len(64)
        .unwrap();
    assert_eq!(load(), 1);
    let mut file = OpenOptions::new().write(true).open(&raw).unwrap();
    file.seek(SeekFrom::Start(4)).unwrap();
    file.write_all(&[0xAA]).unwrap();
    assert_eq!(load(), 1);
    let mut file = OpenOptions::new().write(true).open(&peaks).unwrap();
    file.seek(SeekFrom::Start(4)).unwrap();
    file.write_all(&u64::MAX.to_le_bytes()).unwrap();
    assert_eq!(load(), 1);
    assert_eq!(load(), 0);
    assert_eq!(fs::read(&unrelated).unwrap(), b"other writer");

    fs::write(&source, b"invalid sound file").unwrap();
    let mut loader = MediaLoader::new(fixture.cache(), true).with_resident_threshold(0);
    assert!(loader.load(&source, 8_000).is_err());
    let cache_paths: Vec<_> = fs::read_dir(fixture.cache())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    assert_eq!(
        cache_paths
            .iter()
            .filter(|path| path.extension().is_some_and(|ext| ext == "meta"))
            .count(),
        1
    );
    assert_eq!(
        cache_paths
            .iter()
            .filter(|path| path.to_string_lossy().contains(".tmp-"))
            .count(),
        1
    );
}

#[test]
fn simultaneous_loaders_publish_one_complete_cache() {
    let fixture = Fixture::new();
    let source = fixture.0.join("race.wav");
    wave(&source, 8_000, 2, 60_000);
    let ready = Barrier::new(2);
    let ((first_decodes, first_asset), (second_decodes, second_asset)) =
        std::thread::scope(|scope| {
            let start = || {
                let mut loader = MediaLoader::new(fixture.cache(), true).with_resident_threshold(0);
                ready.wait();
                let asset = loader.load(&source, 8_000).unwrap();
                assert_eq!(asset.frame_count(), 60_000);
                assert_pcm_eq(stream(&asset).head(), &legacy(&source, 8_000)[..16_000]);
                (loader.decoder_calls(), asset)
            };
            let first = scope.spawn(start);
            let second = scope.spawn(start);
            (first.join().unwrap(), second.join().unwrap())
        });
    assert_eq!(first_decodes + second_decodes, 1);
    let first = stream(&first_asset);
    let second = stream(&second_asset);
    assert!(Arc::ptr_eq(first.head(), second.head()));
    let first_window = first.prepare_window(10_000).unwrap().unwrap();
    let second_window = second.prepare_window(10_000).unwrap().unwrap();
    assert!(Arc::ptr_eq(&first_window, &second_window));
    assert_eq!(
        first_asset.retained_pcm_bytes().unwrap(),
        (16_000 + 16_000) * 8
    );
    assert_eq!(
        second_asset.retained_pcm_bytes().unwrap(),
        first_asset.retained_pcm_bytes().unwrap()
    );
}

#[test]
fn open_reader_rejects_same_length_corruption_in_cached_and_unread_blocks() {
    let fixture = Fixture::new();
    let source = fixture.0.join("same-length.wav");
    wave(&source, 8_000, 2, 20_001);
    let mut loader = MediaLoader::new(fixture.cache(), true).with_resident_threshold(0);
    let asset = loader.load(&source, 8_000).unwrap();
    let opened = stream(&asset);
    let mut reader = opened.blocking_reader().unwrap();
    let mut sample = [StereoFrame::ZERO];
    assert_eq!(reader.read_at(0, &mut sample).unwrap(), 1);
    let mut raw = OpenOptions::new()
        .write(true)
        .open(cache_file(&fixture.cache(), "f32"))
        .unwrap();
    raw.seek(SeekFrom::Start(18_000 * 8)).unwrap();
    raw.write_all(&[0xAA]).unwrap();
    raw.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1))
        .unwrap();
    for offset in [0, 18_000] {
        assert_eq!(
            reader.read_at(offset, &mut sample).unwrap_err().kind(),
            std::io::ErrorKind::InvalidData
        );
        assert_eq!(
            opened.prepare_window(offset).unwrap_err().kind(),
            std::io::ErrorKind::InvalidData
        );
    }
    let mut rebuilt = MediaLoader::new(fixture.cache(), true).with_resident_threshold(0);
    let refreshed = rebuilt.load(&source, 8_000).unwrap();
    assert_eq!(rebuilt.decoder_calls(), 1);
    assert_pcm_eq(stream(&refreshed).head(), &legacy(&source, 8_000)[..16_000]);
}

#[test]
fn same_loader_recovers_damaged_publication_while_old_asset_is_live() {
    let fixture = Fixture::new();
    let source = fixture.0.join("reload.wav");
    wave(&source, 8_000, 2, 20_001);
    let expected = legacy(&source, 8_000);
    let mut loader = MediaLoader::new(fixture.cache(), true).with_resident_threshold(0);
    let mut asset = loader.load(&source, 8_000).unwrap();
    for extension in ["f32", "blocks", "peaks", "meta"] {
        let path = cache_file(&fixture.cache(), extension);
        let mut old_reader = stream(&asset).blocking_reader().unwrap();
        match extension {
            "f32" => {
                let mut file = OpenOptions::new().write(true).open(path).unwrap();
                file.seek(SeekFrom::Start(18_000 * 8)).unwrap();
                file.write_all(&[0xAA]).unwrap();
            }
            "blocks" => OpenOptions::new()
                .write(true)
                .open(path)
                .unwrap()
                .set_len(0)
                .unwrap(),
            "peaks" => {
                let replacement = fixture.0.join("bad-peaks");
                fs::write(&replacement, b"broken").unwrap();
                fs::rename(replacement, path).unwrap();
            }
            _ => fs::remove_file(path).unwrap(),
        }

        let decodes = loader.decoder_calls();
        let refreshed = loader.load(&source, 8_000).unwrap();
        assert_eq!(loader.decoder_calls(), decodes + 1, "{extension}");
        assert!(!Arc::ptr_eq(&asset, &refreshed));
        let mut output = vec![StereoFrame::ZERO; expected.len()];
        let mut reader = stream(&refreshed).blocking_reader().unwrap();
        assert_eq!(reader.read_at(0, &mut output).unwrap(), expected.len());
        assert_pcm_eq(&output, &expected);
        if matches!(extension, "f32" | "blocks") {
            assert!(old_reader.read_at(18_000, &mut output[..1]).is_err());
        }
        let reused = loader.load(&source, 8_000).unwrap();
        assert!(Arc::ptr_eq(&refreshed, &reused));
        assert_eq!(loader.decoder_calls(), decodes + 1);
        asset = refreshed;
    }
}

#[test]
fn replacing_complete_files_keeps_existing_reader_on_its_valid_inode() {
    let fixture = Fixture::new();
    let source = fixture.0.join("replace.wav");
    wave(&source, 8_000, 2, 20_001);
    let mut first = MediaLoader::new(fixture.cache(), true).with_resident_threshold(0);
    let old = first.load(&source, 8_000).unwrap();
    let mut reader = stream(&old).blocking_reader().unwrap();
    fs::remove_file(cache_file(&fixture.cache(), "meta")).unwrap();
    let mut second = MediaLoader::new(fixture.cache(), true).with_resident_threshold(0);
    let replaced = second.load(&source, 8_000).unwrap();
    assert_eq!(second.decoder_calls(), 1);
    assert!(Arc::ptr_eq(stream(&old).head(), stream(&replaced).head()));
    let mut sample = [StereoFrame::ZERO];
    assert_eq!(reader.read_at(20_000, &mut sample).unwrap(), 1);
    assert_pcm_eq(&sample, &legacy(&source, 8_000)[20_000..]);
}

#[test]
fn windows_are_shared_and_tail_reads_account_for_exact_live_pcm() {
    let fixture = Fixture::new();
    let source = fixture.0.join("windows.wav");
    wave(&source, 8_000, 2, 20_001);
    let mut loader = MediaLoader::new(fixture.cache(), true).with_resident_threshold(0);
    let asset = loader.load(&source, 8_000).unwrap();
    let streamed = stream(&asset);
    let expected = legacy(&source, 8_000);
    let head = streamed.prepare_window(0).unwrap().unwrap();
    assert!(Arc::ptr_eq(&head, streamed.head()));
    assert_pcm_eq(&head, &expected[..16_000]);
    let tail = streamed.prepare_window(18_000).unwrap().unwrap();
    let shared = streamed.prepare_window(18_000).unwrap().unwrap();
    assert!(Arc::ptr_eq(&tail, &shared));
    assert_pcm_eq(&tail, &expected[18_000..]);
    assert_eq!(asset.retained_pcm_bytes().unwrap(), (16_000 + 2_001) * 8);
    drop((tail, shared));
    assert_eq!(asset.retained_pcm_bytes().unwrap(), 16_000 * 8);
    assert!(streamed.prepare_window(u64::MAX).unwrap().is_none());

    let mut reader = streamed.blocking_reader().unwrap();
    let mut last = [StereoFrame::ZERO; 2];
    assert_eq!(reader.read_at(20_000, &mut last).unwrap(), 1);
    assert_pcm_eq(&last[..1], &expected[20_000..]);
    assert_eq!(reader.read_at(20_001, &mut last).unwrap(), 0);
    OpenOptions::new()
        .write(true)
        .open(cache_file(&fixture.cache(), "f32"))
        .unwrap()
        .set_len(2)
        .unwrap();
    assert_eq!(
        reader.read_at(20_000, &mut last).unwrap_err().kind(),
        std::io::ErrorKind::UnexpectedEof
    );
}

#[test]
fn peak_mips_preserve_channel_extrema_and_partial_tail() {
    let fixture = Fixture::new();
    let source = fixture.0.join("peaks.wav");
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: 8_000,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut wav = hound::WavWriter::create(&source, spec).unwrap();
    for frame in 0..1025 {
        let level = (frame / 256 + 1) as f32 * 0.125;
        wav.write_sample(level).unwrap();
        wav.write_sample(-level).unwrap();
    }
    wav.finalize().unwrap();
    let mut loader = MediaLoader::new(fixture.cache(), true).with_resident_threshold(0);
    let asset = loader.load(&source, 8_000).unwrap();
    let peaks = stream(&asset).peaks();
    let mut values = [Peak::default(); 5];
    assert_eq!(peaks.level_count(), 3);
    assert_eq!(peaks.read(0, 0, &mut values).unwrap(), 5);
    assert_eq!(
        values[4],
        Peak {
            left_min: 0.625,
            left_max: 0.625,
            right_min: -0.625,
            right_max: -0.625
        }
    );
    assert_eq!(peaks.peak_count(1), Some(2));
    assert_eq!(peaks.read(1, 0, &mut values).unwrap(), 2);
    assert_eq!(
        values[0],
        Peak {
            left_min: 0.125,
            left_max: 0.5,
            right_min: -0.5,
            right_max: -0.125
        }
    );
    assert_eq!(values[1].left_min, 0.625);
    assert_eq!(peaks.read(2, 0, &mut values).unwrap(), 1);
    assert_eq!(
        values[0],
        Peak {
            left_min: 0.125,
            left_max: 0.625,
            right_min: -0.625,
            right_max: -0.125
        }
    );
    assert_eq!(peaks.read(2, u64::MAX, &mut values).unwrap(), 0);
}

#[test]
#[ignore = "20-minute media fixture, run explicitly in release"]
fn twenty_minute_stream_retains_under_fifty_mb_beyond_heads() {
    let fixture = Fixture::new();
    let source = fixture.0.join("twenty-minutes.wav");
    let sample_rate = 48_000_u32;
    let frames = 20 * 60 * sample_rate;
    let bytes = frames * 4;
    let mut wav = File::create(&source).unwrap();
    wav.write_all(b"RIFF").unwrap();
    wav.write_all(&(36 + bytes).to_le_bytes()).unwrap();
    wav.write_all(b"WAVEfmt ").unwrap();
    wav.write_all(&16_u32.to_le_bytes()).unwrap();
    wav.write_all(&1_u16.to_le_bytes()).unwrap();
    wav.write_all(&2_u16.to_le_bytes()).unwrap();
    wav.write_all(&sample_rate.to_le_bytes()).unwrap();
    wav.write_all(&(sample_rate * 4).to_le_bytes()).unwrap();
    wav.write_all(&4_u16.to_le_bytes()).unwrap();
    wav.write_all(&16_u16.to_le_bytes()).unwrap();
    wav.write_all(b"data").unwrap();
    wav.write_all(&bytes.to_le_bytes()).unwrap();
    wav.set_len(44 + u64::from(bytes)).unwrap();
    drop(wav);

    let mut loader = MediaLoader::new(fixture.cache(), true);
    let asset = loader.load(&source, sample_rate).unwrap();
    let stream = stream(&asset);
    let midpoint = stream
        .prepare_window(u64::from(frames / 2))
        .unwrap()
        .unwrap();
    let head_bytes = std::mem::size_of_val(stream.head().frames());
    let retained = asset.retained_pcm_bytes().unwrap();
    let candidate = loader.largest_candidate_pcm();
    assert_eq!(asset.frame_count(), u64::from(frames));
    assert_eq!(
        retained - head_bytes,
        std::mem::size_of_val(midpoint.frames())
    );
    assert!(retained - head_bytes < 50_000_000);
    assert!(candidate < 50_000_000);
    println!(
        "frames={frames}, head_bytes={head_bytes}, retained_pcm={retained}, candidate_pcm_high_water={candidate}, peak_file_bytes={}",
        fs::metadata(cache_file(&fixture.cache(), "peaks"))
            .unwrap()
            .len()
    );
}

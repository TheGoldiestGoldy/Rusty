// SPDX-License-Identifier: GPL-3.0-or-later
//! Offline native VST2/VST3 rendering worker. The entire plugin runs OUTSIDE the GUI/audio
//! engine process: a buggy plugin may abort this worker, but not Rustie.
//! This is deliberately not advertised as live in-chain VST3 hosting.
use daw_engine::plugin_sandbox;
use serde::Deserialize;
use std::{fs, path::Path, process::ExitCode};
use vst3_host::{
    Vst3Host,
    audio::AudioBuffers,
    midi::{MidiChannel, MidiEvent},
};

mod clap_feedback;
mod clap_host;
mod clap_render;
mod clap_stream;
mod editor_window;
#[cfg(test)]
#[path = "../../daw-core/tests/support/hostile.rs"]
mod hostile;
mod idle_block;
mod lv2_host;
mod lv2_render;
mod lv2_state;
mod lv2_stream;
mod lv2_sys;
mod stream_params;
mod vst2;
mod vst3_editor;
mod vst3_stream;
mod worker_link;

#[cfg(test)]
#[global_allocator]
static TEST_ALLOCATOR: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;

const RATE: u32 = 48_000;
const BLOCK: usize = 512;
const MAX_RENDER_FRAMES: u64 = 48_000 * 60 * 10;

#[derive(Debug, Clone, Copy, Deserialize)]
struct MidiRenderEvent {
    frame: u64,
    note: u8,
    velocity: u8,
    on: bool,
}

#[derive(Debug, Deserialize)]
struct MidiRenderRequest {
    length_frames: u64,
    bpm: f64,
    events: Vec<MidiRenderEvent>,
}

fn write_stereo<W: std::io::Write + std::io::Seek>(
    wav: &mut hound::WavWriter<W>,
    buffers: &AudioBuffers,
    n: usize,
) -> Result<f32, String> {
    let mut peak = 0.0_f32;
    for i in 0..n {
        let left = buffers
            .outputs
            .first()
            .and_then(|c| c.get(i))
            .copied()
            .unwrap_or(0.0);
        let right = buffers
            .outputs
            .get(1)
            .and_then(|c| c.get(i))
            .copied()
            .unwrap_or(left);
        peak = peak.max(left.abs()).max(right.abs());
        wav.write_sample(left.clamp(-1.0, 1.0))
            .map_err(|e| format!("Write audio: {e}"))?;
        wav.write_sample(right.clamp(-1.0, 1.0))
            .map_err(|e| format!("Write audio: {e}"))?;
    }
    Ok(peak)
}

fn render_midi(
    plugin_path: &Path,
    request_path: &Path,
    out: &Path,
    class_id: Option<&str>,
) -> Result<(), String> {
    let bytes = fs::read(request_path).map_err(|e| e.to_string())?;
    let mut request: MidiRenderRequest =
        serde_json::from_slice(&bytes).map_err(|e| format!("Invalid note-event JSON: {e}"))?;
    if request.length_frames == 0
        || request.length_frames > MAX_RENDER_FRAMES
        || request.events.len() > 50_000
        || !(20.0..=300.0).contains(&request.bpm)
    {
        return Err("Out-of-range VST3 MIDI render length, note count or tempo".into());
    }
    request.events.sort_by_key(|event| (event.frame, event.on));
    let mut host = Vst3Host::builder()
        .sample_rate(RATE as f64)
        .block_size(BLOCK)
        .input_channels(0)
        .output_channels(2)
        .tempo(request.bpm)
        .build()
        .map_err(|e| e.to_string())?;
    let mut plugin = vst3_stream::load_live_plugin(&mut host, plugin_path, class_id)?;
    plugin
        .start_processing()
        .map_err(|e| format!("Start VST3: {e}"))?;
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: RATE,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut wav = hound::WavWriter::create(out, spec).map_err(|e| e.to_string())?;
    let mut buffers = AudioBuffers::new(0, 2, BLOCK, RATE as f64);
    let mut next = 0_usize;
    let mut frame = 0_u64;
    let mut peak = 0.0_f32;
    // One second for reverb/release tails, capped independently from note length.
    let end = request.length_frames.saturating_add(RATE as u64);
    while frame < end {
        buffers.clear();
        let block_end = frame + BLOCK as u64;
        while let Some(event) = request.events.get(next) {
            if event.frame >= block_end {
                break;
            }
            next += 1;
            if event.frame < frame {
                continue;
            }
            let event_type = if event.on {
                MidiEvent::NoteOn {
                    channel: MidiChannel::Ch1,
                    note: event.note,
                    velocity: event.velocity,
                }
            } else {
                MidiEvent::NoteOff {
                    channel: MidiChannel::Ch1,
                    note: event.note,
                    velocity: 0,
                }
            };
            plugin
                .send_midi_event_at(event_type, (event.frame - frame) as i32)
                .map_err(|e| format!("VST3 note event: {e}"))?;
        }
        plugin
            .process_audio(&mut buffers)
            .map_err(|e| format!("VST3 audio processing: {e}"))?;
        let count = (end - frame).min(BLOCK as u64) as usize;
        peak = peak.max(write_stereo(&mut wav, &buffers, count)?);
        frame += count as u64;
    }
    plugin.stop_processing().map_err(|e| e.to_string())?;
    wav.finalize().map_err(|e| e.to_string())?;
    println!("Rendered {} samples at {} Hz; peak {:.5}", end, RATE, peak);
    if peak < 0.000_001 {
        return Err(
            "VST3 rendered silence: check whether this plugin accepts MIDI or needs a preset"
                .into(),
        );
    }
    Ok(())
}

fn render_effect(
    plugin_path: &Path,
    input: &Path,
    out: &Path,
    class_id: Option<&str>,
) -> Result<(), String> {
    let source = daw_engine::decode_to_source(input, RATE, 0)
        .map_err(|e| format!("Decode audio input: {e}"))?;
    let daw_engine::Source::Samples { frames, .. } = source else {
        return Err("Expected decoded stereo audio".into());
    };
    if frames.is_empty() || frames.len() as u64 > MAX_RENDER_FRAMES {
        return Err("VST3 effect input must be 1 frame to 10 minutes".into());
    }
    let mut host = Vst3Host::builder()
        .sample_rate(RATE as f64)
        .block_size(BLOCK)
        .input_channels(2)
        .output_channels(2)
        .build()
        .map_err(|e| e.to_string())?;
    let mut plugin = vst3_stream::load_live_plugin(&mut host, plugin_path, class_id)?;
    plugin
        .start_processing()
        .map_err(|e| format!("Start VST3: {e}"))?;
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: RATE,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut wav = hound::WavWriter::create(out, spec).map_err(|e| e.to_string())?;
    let mut buffers = AudioBuffers::new(2, 2, BLOCK, RATE as f64);
    let mut peak = 0.0_f32;
    let mut position = 0;
    while position < frames.len() {
        buffers.clear();
        let count = (frames.len() - position).min(BLOCK);
        for i in 0..count {
            buffers.inputs[0][i] = frames[position + i].left;
            buffers.inputs[1][i] = frames[position + i].right;
        }
        plugin
            .process_audio(&mut buffers)
            .map_err(|e| format!("VST3 process effect: {e}"))?;
        peak = peak.max(write_stereo(&mut wav, &buffers, count)?);
        position += count;
    }
    plugin.stop_processing().map_err(|e| e.to_string())?;
    wav.finalize().map_err(|e| e.to_string())?;
    println!(
        "Processed {} frames through VST3; peak {:.5}",
        position, peak
    );
    if peak < 0.000_001 {
        return Err("VST3 output was silent; file saved but not imported".into());
    }
    Ok(())
}

pub(crate) fn read_native_state(path: &Path) -> Result<Vec<u8>, String> {
    use daw_engine::live_plugin::MAX_PLUGIN_STATE_BYTES;
    use std::io::Read;

    let read = || -> std::io::Result<Vec<u8>> {
        let mut bytes = Vec::new();
        std::fs::File::open(path)?
            .take((MAX_PLUGIN_STATE_BYTES + 1) as u64)
            .read_to_end(&mut bytes)?;
        Ok(bytes)
    };
    let bytes = read().map_err(|e| format!("Read native plugin state {}: {e}", path.display()))?;
    if bytes.len() > MAX_PLUGIN_STATE_BYTES {
        return Err(format!(
            "Native plugin state exceeds the {MAX_PLUGIN_STATE_BYTES}-byte limit"
        ));
    }
    Ok(bytes)
}

/// Best-effort stderr write for the worker's fatal error path.
///
/// Regular files use the inherited descriptor to preserve its current offset and `O_APPEND`
/// semantics. Unix sockets also use the inherited descriptor with
/// `send(MSG_DONTWAIT | MSG_NOSIGNAL)`: reopening a socket through `/proc/self/fd/2` fails with
/// `ENXIO`, while a full socket must not block fatal exit, shared status flags must stay
/// untouched, and a closed peer must not raise `SIGPIPE`. Pipes and ttys are reopened with
/// `O_NONBLOCK` so a full/stalled stderr pipe (for example while the detached diagnostic reporter
/// is blocked writing) returns `EAGAIN` and the worker exits promptly. Normal writable stderr
/// receives the unchanged diagnostic line.
fn write_worker_error_best_effort(message: &str) {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

    let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
    // SAFETY: `fstat` initializes `stat` on success, and `assume_init` runs only in that branch.
    let file_type = unsafe {
        if libc::fstat(libc::STDERR_FILENO, stat.as_mut_ptr()) == 0 {
            Some(stat.assume_init().st_mode & libc::S_IFMT)
        } else {
            None
        }
    };
    let is_regular_file = file_type == Some(libc::S_IFREG);
    let is_socket = file_type == Some(libc::S_IFSOCK);

    // Regular files preserve the inherited offset/O_APPEND; sockets cannot be reopened through
    // procfs and use the inherited descriptor via nonblocking `send` below instead.
    let reopened_fd = if is_regular_file || is_socket {
        None
    } else {
        // SAFETY: `/proc/self/fd/2` is a valid static NUL-terminated path string and no O_CREAT
        // mode is required.
        let raw = unsafe {
            libc::open(
                c"/proc/self/fd/2".as_ptr(),
                libc::O_WRONLY | libc::O_NONBLOCK | libc::O_CLOEXEC,
            )
        };
        if raw < 0 {
            return;
        }
        // SAFETY: `raw` is a freshly opened descriptor we exclusively own.
        Some(unsafe { OwnedFd::from_raw_fd(raw) })
    };
    let fd = reopened_fd
        .as_ref()
        .map_or(libc::STDERR_FILENO, |owned| owned.as_raw_fd());

    let mut written = 0;
    while written < message.len() {
        // SAFETY: the pointer/length cover the remaining valid bytes of `message`; `fd` is open
        // for writing for the duration of the loop.
        let result = unsafe {
            let buffer = message[written..].as_ptr().cast();
            let remaining = message.len() - written;
            if is_socket {
                libc::send(
                    fd,
                    buffer,
                    remaining,
                    libc::MSG_DONTWAIT | libc::MSG_NOSIGNAL,
                )
            } else {
                libc::write(fd, buffer, remaining)
            }
        };
        if result > 0 {
            written += result as usize;
            continue;
        }
        let error = std::io::Error::last_os_error();
        if error.kind() == std::io::ErrorKind::Interrupted {
            continue;
        }
        // EAGAIN/full pipe/socket or a closed stderr: diagnostics are best-effort, exit is not.
        break;
    }
}

/// The file that a render or a state save was asked to write.
fn output_argument(args: &[std::ffi::OsString]) -> Option<&Path> {
    let mode = args.get(1)?.to_str()?;
    if mode.starts_with("render-") {
        args.get(4).map(Path::new)
    } else if mode.starts_with("save-state-") {
        args.last().map(Path::new)
    } else {
        None
    }
}

fn main() -> ExitCode {
    let args = std::env::args_os().collect::<Vec<_>>();
    // Before anything else, so no mode can load a plug-in without its limits.
    if std::env::var_os(plugin_sandbox::LIMITS_ENV).is_some()
        && plugin_sandbox::limit_this_process(output_argument(&args)).is_err()
    {
        write_worker_error_best_effort(
            "Plugin worker error: plug-in limits could not be applied, so nothing was loaded\n",
        );
        return ExitCode::FAILURE;
    }
    let mode = args.get(1).and_then(|s| s.to_str());
    // These are the modes that can show the plug-in's own window.
    if mode.is_some_and(|mode| mode.starts_with("stream-clap") || mode.starts_with("stream-vst3")) {
        editor_window::outlive_x_errors();
    }
    let status = match mode {
        Some("scan-clap") if args.len() == 3 =>
            clap_render::scan(Path::new(&args[2])),
        Some("save-state-clap") if args.len() == 6 =>
            args[4].to_str().and_then(|raw| raw.parse::<u32>().ok())
                .ok_or_else(|| "Invalid live CLAP sample rate".to_string())
                .and_then(|rate| {
                    clap_stream::save_state(
                        Path::new(&args[2]),
                        args[3].to_str().unwrap_or(""),
                        rate,
                        None,
                        Path::new(&args[5]),
                    )
                }),
        Some("save-state-clap-instrument") if args.len() == 7 =>
            args[4].to_str().and_then(|raw| raw.parse::<u32>().ok())
                .ok_or_else(|| "Invalid live CLAP instrument rate".to_string())
                .and_then(|rate| {
                    clap_stream::save_state_instrument(
                        Path::new(&args[2]),
                        args[3].to_str().unwrap_or(""),
                        rate,
                        clap_stream::parse_state_path(args.get(5).map(|path| path.as_os_str()))
                            .as_deref(),
                        Path::new(&args[6]),
                    )
                }),
        Some("save-state-vst3") if args.len() == 5 =>
            args[3].to_str().and_then(|raw| raw.parse::<u32>().ok())
                .ok_or_else(|| "Invalid VST3 state sample rate".to_string())
                .and_then(|rate| vst3_stream::save_state(Path::new(&args[2]), rate, None, Path::new(&args[4]))),
        Some("save-state-vst3-instrument") if args.len() == 6 =>
            args[3].to_str().and_then(|raw| raw.parse::<u32>().ok())
                .ok_or_else(|| "Invalid VST3 instrument state sample rate".to_string())
                .and_then(|rate| vst3_stream::save_state_instrument(Path::new(&args[2]), rate, clap_stream::parse_state_path(args.get(4).map(|path| path.as_os_str())).as_deref(), Path::new(&args[5]))),
        Some("inspect-clap") if args.len() == 3 =>
            clap_render::inspect(Path::new(&args[2])),
        Some("inspect-vst3") if args.len() == 3 =>
            vst3_stream::inspect(Path::new(&args[2])),
        Some("inspect-lv2") if args.len() == 3 =>
            lv2_host::inspect_bundle(Path::new(&args[2])),
        Some("scan-lv2") if args.len() == 3 =>
            lv2_host::scan_root(Path::new(&args[2])),
        Some(mode @ ("stream-lv2-effect" | "stream-lv2-instrument"))
            if args.len() == 5 || args.len() == 6 =>
            args[4].to_str().and_then(|raw| raw.parse::<u32>().ok())
                .ok_or_else(|| "Invalid live LV2 sample rate".to_string())
                .and_then(|rate| {
                    let state = lv2_stream::parse_state_path(
                        args.get(5).map(|path| path.as_os_str()),
                    );
                    if mode == "stream-lv2-instrument" {
                        lv2_stream::run_instrument(
                            Path::new(&args[2]),
                            args[3].to_str().unwrap_or(""),
                            rate,
                            state.as_deref(),
                        )
                    } else {
                        lv2_stream::run_effect(
                            Path::new(&args[2]),
                            args[3].to_str().unwrap_or(""),
                            rate,
                            state.as_deref(),
                        )
                    }
                }),
        Some(mode @ ("stream-clap-shm-effect" | "stream-clap-shm-instrument"))
            if args.len() == 5 || args.len() == 6 =>
            args[4].to_str().and_then(|raw| raw.parse::<u32>().ok())
                .ok_or_else(|| "Invalid shared live CLAP sample rate".to_string())
                .and_then(|rate| clap_stream::run_shared(
                    Path::new(&args[2]),
                    args[3].to_str().unwrap_or(""),
                    rate,
                    mode == "stream-clap-shm-instrument",
                    clap_stream::parse_state_path(args.get(5).map(|path| path.as_os_str())).as_deref(),
                )),
        Some("stream-clap-effect") if args.len() == 5 || args.len() == 6 =>
            args[4].to_str().and_then(|raw| raw.parse::<u32>().ok())
                .ok_or_else(|| "Invalid live CLAP sample rate".to_string())
                .and_then(|rate| clap_stream::run(
                    Path::new(&args[2]),
                    args[3].to_str().unwrap_or(""),
                    rate,
                    clap_stream::parse_state_path(args.get(5).map(|path| path.as_os_str())).as_deref(),
                )),
        Some("stream-clap-instrument") if args.len() == 5 || args.len() == 6 =>
            args[4].to_str().and_then(|raw| raw.parse::<u32>().ok())
                .ok_or_else(|| "Invalid live CLAP instrument rate".to_string())
                .and_then(|rate| clap_stream::run_instrument(
                    Path::new(&args[2]),
                    args[3].to_str().unwrap_or(""),
                    rate,
                    clap_stream::parse_state_path(args.get(5).map(|path| path.as_os_str())).as_deref(),
                )),
        Some(mode @ ("stream-vst3-shm-effect" | "stream-vst3-shm-instrument")) if (4..=6).contains(&args.len()) =>
            args[3].to_str().and_then(|s| s.parse::<u32>().ok()).ok_or_else(|| "Invalid shared VST3 rate".to_string()).and_then(|rate| vst3_stream::run_shared(Path::new(&args[2]), rate, clap_stream::parse_state_path(args.get(4).map(|p| p.as_os_str())).as_deref(), args.get(5).and_then(|s| s.to_str()).filter(|s| !s.is_empty()), mode == "stream-vst3-shm-instrument")),
        Some("stream-vst3-instrument") if (4..=6).contains(&args.len()) =>
            args[3].to_str().and_then(|raw| raw.parse::<u32>().ok())
                .ok_or_else(|| "Invalid live VST3 instrument rate".to_string())
                .and_then(|rate| vst3_stream::run_instrument(
                    Path::new(&args[2]),
                    rate,
                    clap_stream::parse_state_path(args.get(4).map(|path| path.as_os_str())).as_deref(),
                    args.get(5).and_then(|class| class.to_str()).filter(|class| !class.is_empty()),
                )),
        Some("stream-vst3-effect") if (4..=6).contains(&args.len()) =>
            args[3].to_str().and_then(|raw| raw.parse::<u32>().ok())
                .ok_or_else(|| "Invalid live VST3 sample rate".to_string())
                .and_then(|rate| vst3_stream::run(
                    Path::new(&args[2]),
                    rate,
                    clap_stream::parse_state_path(args.get(4).map(|path| path.as_os_str())).as_deref(),
                    args.get(5).and_then(|class| class.to_str()).filter(|class| !class.is_empty()),
                )),
        Some("render-clap-midi") if args.len() == 5 || args.len() == 6 => clap_render::render_midi(
            Path::new(&args[2]), Path::new(&args[3]), Path::new(&args[4]),
            args.get(5).and_then(|id| id.to_str())),
        Some("render-clap-effect") if args.len() == 5 || args.len() == 6 =>
            clap_render::render_effect(
                Path::new(&args[2]), Path::new(&args[3]), Path::new(&args[4]),
                args.get(5).and_then(|id| id.to_str())),
        Some("render-lv2-effect") if args.len() == 6 || args.len() == 7 => {
            // The optional seventh argument is the project tempo (default 120).
            let bpm = match args.get(6) {
                None => Ok(120.0),
                Some(raw) => raw
                    .to_str()
                    .and_then(|text| text.parse::<f64>().ok())
                    .filter(|bpm| (20.0..=300.0).contains(bpm))
                    .ok_or_else(|| "Invalid LV2 render tempo".to_string()),
            };
            match (args[5].to_str(), bpm) {
                (Some(uri), Ok(bpm)) => lv2_render::render_effect(
                    Path::new(&args[2]), Path::new(&args[3]), Path::new(&args[4]), uri, bpm),
                (_, Err(error)) => Err(error),
                (None, _) => Err("LV2 URI is not UTF-8".to_string()),
            }
        }
        Some("render-lv2-midi") if args.len() == 6 => match args[5].to_str() {
            Some(uri) => lv2_render::render_midi(
                Path::new(&args[2]), Path::new(&args[3]), Path::new(&args[4]), uri),
            None => Err("LV2 URI is not UTF-8".to_string()),
        },
        Some("render-midi") if args.len() == 5 || args.len() == 6 => render_midi(
            Path::new(&args[2]), Path::new(&args[3]), Path::new(&args[4]),
            args.get(5).and_then(|id| id.to_str()).filter(|id| !id.is_empty())),
        Some("render-effect") if args.len() == 5 || args.len() == 6 => render_effect(
            Path::new(&args[2]), Path::new(&args[3]), Path::new(&args[4]),
            args.get(5).and_then(|id| id.to_str()).filter(|id| !id.is_empty())),
        Some("render-vst2-effect") if args.len() == 5 => vst2::render_effect(
            Path::new(&args[2]), Path::new(&args[3]), Path::new(&args[4])),
        Some("render-vst2-midi") if args.len() == 5 => vst2::render_midi(
            Path::new(&args[2]), Path::new(&args[3]), Path::new(&args[4])),
        _ => Err(
            "Usage: daw-plugin-host stream-clap-effect BUNDLE CLASS RATE | stream-clap-instrument BUNDLE CLASS RATE | stream-clap-shm-effect BUNDLE CLASS RATE | stream-clap-shm-instrument BUNDLE CLASS RATE | stream-vst3-effect BUNDLE RATE | stream-vst3-instrument BUNDLE RATE | save-state-clap BUNDLE CLASS RATE STATE | save-state-clap-instrument BUNDLE CLASS RATE STATE-IN STATE-OUT | save-state-vst3 BUNDLE RATE STATE | save-state-vst3-instrument BUNDLE RATE STATE-IN STATE-OUT | render-lv2-effect BUNDLE.lv2 AUDIO.wav OUT.wav URI [BPM] | render-lv2-midi BUNDLE.lv2 EVENTS.json OUT.wav URI | render-midi PLUGIN.vst3 EVENTS.json OUT.wav [CLASS] | render-effect PLUGIN.vst3 AUDIO.wav OUT.wav [CLASS]"
                .into(),
        ),
    };
    match status {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            // Errors can contain plug-in paths and URIs. The diagnostic branch
            // prints only a whitelisted category, never the raw error.
            let diagnostic = if err.starts_with("Unsupported LV2 port shape") {
                "Unsupported LV2 port shape"
            } else if err.starts_with("LV2 instantiate failed") {
                "LV2 instantiate failed"
            } else if err.starts_with("Unknown LV2 plug-in") {
                "Unknown LV2 plug-in"
            } else if err.starts_with("VST3 MIDI capacity exceeded") {
                "VST3 MIDI capacity exceeded"
            } else {
                "the plug-in could not be processed (details withheld)"
            };
            let message = if std::env::var_os("RUSTY_DEBUG_WORKER").is_some() {
                format!("Plugin worker error: {diagnostic}\n")
            } else {
                "Plugin worker error: the plug-in could not be processed (details withheld)\n"
                    .to_string()
            };
            write_worker_error_best_effort(&message);
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn midi_render_event_parses_and_sorts() {
        let input = br#"{"length_frames":4800,"bpm":120,"events":[{"frame":50,"note":60,"velocity":0,"on":false},{"frame":0,"note":60,"velocity":110,"on":true}]}"#;
        let mut req: MidiRenderRequest = serde_json::from_slice(input).unwrap();
        req.events.sort_by_key(|e| (e.frame, e.on));
        assert_eq!(req.events[0].frame, 0);
        assert!(req.events[0].on);
        assert!(!req.events[1].on);
    }
}

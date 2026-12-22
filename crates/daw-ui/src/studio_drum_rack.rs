// SPDX-License-Identifier: GPL-3.0-or-later
// DRUM RACK device panel, the shared native-sample cache, and the chassis
// widgets the DRUM RACK and SAMPLER panels share.
//
// Samples are decoded (files) or synthesized (factory voices) on worker
// threads and kept here as `Arc<[StereoFrame]>` at the project rate. A graph
// build takes whatever is ready; a finished load asks for one rebuild. Pad
// knob edits go straight to the running rack through `DrumRackHandle`
// atomics, so they never rebuild the graph.

use daw_core::drum_rack::{DRUM_LAYER_OFFSET_RATE, DrumBank, DrumLayer, DrumLayerMode, DrumLayers};

fn drum_bank_picker(ui: &mut egui::Ui, id: impl std::hash::Hash, bank: &mut DrumBank) -> bool {
    let mut picked = false;
    let response = egui::ComboBox::from_id_salt(id)
        .selected_text(format!("bank {bank:?}"))
        .show_ui(ui, |ui| {
            for choice in DrumBank::ALL {
                if ui
                    .selectable_value(bank, choice, format!("bank {choice:?}"))
                    .clicked()
                {
                    picked = true;
                }
            }
        });
    let _ = response
        .response
        .help("PAD BANK", "choose which group of sixteen pads to edit.");
    picked
}

fn editable_bank(rack: &DrumRackState, bank: DrumBank) -> [DrumPad; DRUM_PADS] {
    std::array::from_fn(|slot| {
        let note = bank.note(slot).expect("slot is within the bank");
        let mut pad = rack.pad(bank, slot).cloned().unwrap_or_else(|| DrumPad::empty(note));
        if bank != DrumBank::A {
            pad.note = note;
        }
        pad
    })
}

fn pad_display_name(pad: &DrumPad, slot: usize) -> String {
    pad.audible_sample()
        .map(SampleRef::label)
        .unwrap_or_else(|| format!("pad {:02}", slot + 1))
}

// ------------------------------------------------------------ sample cache

/// One decoded sample plus a coarse peak envelope for waveform drawing.
#[derive(Clone)]
struct NativeSample {
    frames: Arc<[StereoFrame]>,
    peaks: Arc<[f32]>,
}

enum NativeSampleSlot {
    Loading(mpsc::Receiver<Result<NativeSample, String>>),
    Ready(NativeSample),
    Failed(String),
}

/// What the UI shows for one sample reference.
#[derive(Clone, Debug, PartialEq)]
enum NativeSampleStatus {
    Loading,
    Ready,
    Failed(String),
}

#[derive(Default)]
struct NativeSampleCache {
    rate: u32,
    slots: HashMap<SampleRef, NativeSampleSlot>,
}

const NATIVE_PEAK_BINS: usize = 384;

fn native_sample_peaks(frames: &[StereoFrame]) -> Arc<[f32]> {
    if frames.is_empty() {
        return Arc::from(Vec::new());
    }
    let bins = NATIVE_PEAK_BINS.min(frames.len());
    (0..bins)
        .map(|bin| {
            let from = bin * frames.len() / bins;
            let to = ((bin + 1) * frames.len() / bins).max(from + 1);
            frames[from..to]
                .iter()
                .fold(0.0_f32, |peak, f| peak.max(f.left.abs()).max(f.right.abs()))
        })
        .collect::<Vec<_>>()
        .into()
}

/// Decode a file or render a factory voice. Runs on a worker thread.
fn load_native_sample(sample: &SampleRef, rate: u32) -> Result<NativeSample, String> {
    let frames: Arc<[StereoFrame]> = match sample {
        SampleRef::File { path } => match decode_to_source(path, rate, 0) {
            Ok(Source::Samples { frames, .. }) => frames,
            Ok(_) => return Err("decoder returned no sample data".into()),
            Err(daw_engine::AudioLoadError::Io(error))
                if error.kind() == std::io::ErrorKind::NotFound =>
            {
                return Err(format!("file missing: {}", path.display()));
            }
            Err(error) => return Err(format!("{}: {error}", path.display())),
        },
        SampleRef::Content { pack, path } => {
            let Some(file) = sample.file_path() else {
                return Err(format!("unsafe factory path: {pack}/{path}"));
            };
            match decode_to_source(&file, rate, 0) {
                Ok(Source::Samples { frames, .. }) => frames,
                Ok(_) => return Err("decoder returned no sample data".into()),
                Err(daw_engine::AudioLoadError::Io(error))
                    if error.kind() == std::io::ErrorKind::NotFound =>
                {
                    return Err(format!("factory pack missing: {pack} ({path}). install the pack to restore it."));
                }
                Err(error) => return Err(format!("{pack}/{path}: {error}")),
            }
        }
        SampleRef::Factory { kit, voice } => {
            daw_engine::drum_synth::render_factory_voice(kit, voice, rate)
                .ok_or_else(|| format!("factory voice not found: {kit} / {voice}"))?
                .into()
        }
    };
    let peaks = native_sample_peaks(&frames);
    Ok(NativeSample { frames, peaks })
}

impl NativeSampleCache {
    /// Drop every buffer when the project sample rate changes.
    fn set_rate(&mut self, rate: u32) {
        if rate != self.rate {
            self.slots.clear();
            self.rate = rate;
        }
    }

    /// Start loading `sample` in the background if it is not known yet.
    fn request(&mut self, sample: &SampleRef) {
        if self.slots.contains_key(sample) || self.rate == 0 {
            return;
        }
        let (sender, receiver) = mpsc::channel();
        let job = sample.clone();
        let rate = self.rate;
        let spawned = std::thread::Builder::new()
            .name("rusty-sample-load".into())
            .spawn(move || {
                let _ = sender.send(load_native_sample(&job, rate));
            });
        let slot = match spawned {
            Ok(_) => NativeSampleSlot::Loading(receiver),
            Err(error) => NativeSampleSlot::Failed(format!("sample loader: {error}")),
        };
        self.slots.insert(sample.clone(), slot);
    }

    /// The buffer for `sample`, starting a load if needed. With `wait`, a
    /// pending load is finished first (offline export only).
    fn frames(&mut self, sample: &SampleRef, wait: bool) -> Option<Arc<[StereoFrame]>> {
        self.request(sample);
        if wait
            && let Some(NativeSampleSlot::Loading(receiver)) = self.slots.get(sample)
        {
            let result = receiver
                .recv()
                .unwrap_or_else(|_| Err("sample loader stopped".into()));
            self.slots.insert(sample.clone(), match result {
                Ok(ready) => NativeSampleSlot::Ready(ready),
                Err(error) => NativeSampleSlot::Failed(error),
            });
        }
        match self.slots.get(sample)? {
            NativeSampleSlot::Ready(ready) => Some(Arc::clone(&ready.frames)),
            _ => None,
        }
    }

    fn ready(&self, sample: &SampleRef) -> Option<&NativeSample> {
        match self.slots.get(sample)? {
            NativeSampleSlot::Ready(ready) => Some(ready),
            _ => None,
        }
    }

    fn status(&self, sample: &SampleRef) -> NativeSampleStatus {
        match self.slots.get(sample) {
            Some(NativeSampleSlot::Ready(_)) => NativeSampleStatus::Ready,
            Some(NativeSampleSlot::Failed(error)) => NativeSampleStatus::Failed(error.clone()),
            Some(NativeSampleSlot::Loading(_)) | None => NativeSampleStatus::Loading,
        }
    }

    fn is_loading(&self) -> bool {
        self.slots
            .values()
            .any(|slot| matches!(slot, NativeSampleSlot::Loading(_)))
    }

    /// Collect finished loads. Returns true when a sample became ready, so
    /// the caller can rebuild the graph once.
    fn poll(&mut self) -> bool {
        let mut loaded = false;
        for slot in self.slots.values_mut() {
            let NativeSampleSlot::Loading(receiver) = slot else { continue };
            match receiver.try_recv() {
                Ok(Ok(ready)) => {
                    *slot = NativeSampleSlot::Ready(ready);
                    loaded = true;
                }
                Ok(Err(error)) => *slot = NativeSampleSlot::Failed(error),
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => {
                    *slot = NativeSampleSlot::Failed("sample loader stopped".into());
                }
            }
        }
        loaded
    }

    /// Forget a failed load so the next request retries (e.g. after the
    /// user restores a missing file).
    fn retry_failed(&mut self) {
        self.slots
            .retain(|_, slot| !matches!(slot, NativeSampleSlot::Failed(_)));
    }
}

/// The span of a pad's decoded sample it plays: a sliced pad copies just its
/// region of the shared buffer; an unsliced pad shares the whole buffer.
fn pad_region_frames(
    frames: Arc<[StereoFrame]>,
    region: Option<daw_core::PadRegion>,
    rate: u32,
) -> Arc<[StereoFrame]> {
    match region {
        Some(region) => Arc::from(&frames[region.frame_range(rate, frames.len())]),
        None => frames,
    }
}

/// Every sample a project's native devices reference.
fn project_native_samples(project: &Project) -> Vec<SampleRef> {
    let mut samples = Vec::new();
    let mut collect = |instrument: &BuiltinInstrument| {
        if let Some(rack) = &instrument.drum_rack {
            samples.extend(rack.all_pads().flat_map(DrumPad::samples).cloned());
        }
        if let Some(sampler) = instrument.sampler.as_ref() {
            samples.extend(sampler.sample.clone());
            samples.extend(sampler.zones.iter().map(|zone| zone.sample.clone()));
        }
    };
    for track in &project.tracks {
        track.instrument.iter().for_each(&mut collect);
        for rack in &track.racks {
            rack.visit_native_instruments(&mut collect);
        }
    }
    samples
}

// ---------------------------------------------------------------- kits

/// A rack loaded with a factory kit. Each voice goes to the pad whose note
/// matches its General MIDI note (so GM drum parts play the right sound);
/// voices outside the 16 pads fill the first free pad. Hi-hats share choke
/// group 1 so an open hat is cut by a closed one.
fn drum_rack_from_kit(kit: &daw_engine::drum_synth::FactoryKit) -> DrumRackState {
    let mut rack = DrumRackState {
        kit: Some(kit.name.to_string()),
        ..DrumRackState::default()
    };
    let mut pending = Vec::new();
    for (voice, note) in kit.voices {
        match rack.pad_for_note(*note) {
            Some(pad) if rack.pads[pad].sample.is_none() => {
                rack.pads[pad].sample = Some(SampleRef::Factory {
                    kit: kit.name.to_string(),
                    voice: (*voice).to_string(),
                });
            }
            _ => pending.push(*voice),
        }
    }
    for voice in pending {
        if let Some(pad) = rack.pads.iter_mut().find(|pad| pad.sample.is_none()) {
            pad.sample = Some(SampleRef::Factory {
                kit: kit.name.to_string(),
                voice: voice.to_string(),
            });
        }
    }
    for pad in &mut rack.pads {
        if let Some(SampleRef::Factory { voice, .. }) = &pad.sample {
            pad.choke = default_choke_for_factory_voice(voice);
        }
    }
    rack
}

/// Default choke group for a factory voice: every hi-hat (closed, pedal,
/// open) shares group 1. Swap the body for `drum_synth::factory_voice_is_hat`
/// once that exists.
fn default_choke_for_factory_voice(voice: &str) -> Option<u8> {
    daw_engine::drum_synth::factory_voice_is_hat(voice).then_some(1)
}

/// The rack a new DRUM RACK starts with: the first factory kit, or empty.
fn default_drum_rack() -> DrumRackState {
    daw_engine::drum_synth::factory_kits()
        .first()
        .map(drum_rack_from_kit)
        .unwrap_or_default()
}

fn drum_pad_name(rack: &DrumRackState, pad: usize) -> String {
    rack.pads
        .get(pad)
        .and_then(DrumPad::audible_sample)
        .map(|sample| sample.label())
        .unwrap_or_else(|| format!("pad {:02}", pad + 1))
}

/// Each open editor retains its draft until apply so a drag does not rebuild
/// the graph for every pointer event.
fn edit_pad_layers(
    ui: &mut egui::Ui,
    track: u64,
    bank: DrumBank,
    slot: usize,
    pad: &DrumPad,
) -> Option<Option<Box<DrumLayers>>> {
    let id = ui.make_persistent_id(("drum-layers", track, bank as usize, slot));
    let mut result = None;
    ui.collapsing("layers", |ui| {
        let saved = pad.layers.as_deref().cloned();
        let initial = || {
            let mut layers = DrumLayers::default();
            layers.slots[0] = pad.sample.clone().map(|sample| DrumLayer {
                sample, gain: 1.0, tune_st: 0.0, start_frame: 0,
                min_velocity: 1, max_velocity: 127,
            });
            saved.clone().unwrap_or(layers)
        };
        let mut draft = ui.data_mut(|data| data.get_temp::<DrumLayers>(id)).unwrap_or_else(initial);
        ui.horizontal(|ui| {
            ui.selectable_value(&mut draft.mode, DrumLayerMode::Stack, "stack");
            ui.selectable_value(&mut draft.mode, DrumLayerMode::VelocitySplit, "velocity split");
        });
        for (index, slot) in draft.slots.iter_mut().enumerate() {
            ui.horizontal_wrapped(|ui| {
                let label = slot.as_ref().map_or_else(
                    || format!("layer {} · drop sample", index + 1),
                    |layer| layer.sample.label(),
                );
                let response = ui.label(label).help("LAYER SAMPLE", "drop a sample from the library here.");
                if let Some(sample) = library_sample_drop_on(ui, response.rect.expand(3.0)) {
                    *slot = Some(DrumLayer {
                        sample, gain: 1.0, tune_st: 0.0, start_frame: 0,
                        min_velocity: 1, max_velocity: 127,
                    });
                }
                if let Some(layer) = slot {
                    ui.add(egui::DragValue::new(&mut layer.gain).range(0.0..=2.0).speed(0.01).prefix("gain "));
                    ui.add(egui::DragValue::new(&mut layer.tune_st).range(-24.0..=24.0).speed(0.05).suffix(" st"));
                    let mut ms = layer.start_frame as f64 * 1000.0 / f64::from(DRUM_LAYER_OFFSET_RATE);
                    if ui.add(egui::DragValue::new(&mut ms).range(0.0..=3_600_000.0).suffix(" ms")).changed() {
                        layer.start_frame = (ms * f64::from(DRUM_LAYER_OFFSET_RATE) / 1000.0).round() as u64;
                    }
                    if draft.mode == DrumLayerMode::VelocitySplit {
                        ui.add(egui::DragValue::new(&mut layer.min_velocity).range(1..=layer.max_velocity.max(1)).prefix("velocity "));
                        ui.add(egui::DragValue::new(&mut layer.max_velocity).range(layer.min_velocity.max(1)..=127));
                    }
                    if ui.button("remove").clicked() { *slot = None; }
                }
            });
        }
        ui.horizontal(|ui| {
            if ui.button("apply layers").clicked() {
                result = Some(Some(Box::new(draft.clone())));
            }
            if ui.add_enabled(pad.layers.is_some(), egui::Button::new("use single sample")).clicked() {
                result = Some(None);
            }
        });
        ui.data_mut(|data| {
            if result.is_some() { data.remove::<DrumLayers>(id); }
            else { data.insert_temp(id, draft); }
        });
    });
    result
}

#[test]
fn pad_trim_markers_cannot_cross_or_leave_the_sample() {
    let mut span = 100..400;
    trim_pad_boundary(&mut span, 500, 399, false);
    assert_eq!(span, 100..399);
    trim_pad_boundary(&mut span, 500, 999, true);
    assert_eq!(span, 398..399);
    trim_pad_boundary(&mut span, 500, 0, false);
    assert_eq!(span, 398..399);
    trim_pad_boundary(&mut span, 500, 999, false);
    assert_eq!(span, 398..500);
}

fn trim_pad_boundary(
    span: &mut std::ops::Range<usize>,
    length: usize,
    frame: usize,
    start: bool,
) {
    if length == 0 {
        return;
    }
    if start {
        span.start = frame.min(span.end.saturating_sub(1));
    } else {
        span.end = frame.clamp((span.start + 1).min(length), length);
    }
}

/// Keep temporary values in the editor and commit each completed gesture once.
fn draw_pad_sample_editor(
    ui: &mut egui::Ui,
    identity: impl std::hash::Hash,
    sample: Option<&NativeSample>,
    rate: u32,
    pad: &DrumPad,
) -> Option<DrumPad> {
    let region = pad.region;
    let mut edited = pad.clone();
    let id = ui.make_persistent_id(identity);
    let mut changed = false;
    ui.push_id(id, |ui| {
        ui.collapsing("sample editor", |ui| {
            let [fade_in, fade_out] = ui.horizontal(|ui| {
                changed |= ui.toggle_value(&mut edited.reversed, "reverse").changed();
                [
                    pad_fade_control(ui, id.with("fade in"), "fade in", EG_AMBER, &mut edited.fade_in_ms, &mut changed),
                    pad_fade_control(ui, id.with("fade out"), "fade out", EG_COBALT, &mut edited.fade_out_ms, &mut changed),
                ]
            }).inner;
            let Some(sample) = sample.filter(|sample| !sample.frames.is_empty()) else {
                if pad.layers.is_some() {
                    ui.label("fades and reverse apply to every layer");
                }
                return;
            };
            let len = sample.frames.len();
            let committed = region.map_or(0..len, |span| span.frame_range(rate, len));
            let original = if committed.is_empty() { 0..len } else { committed };
            let mut range = ui.data_mut(|data| data.get_temp::<std::ops::Range<usize>>(id))
                .filter(|range| range.end <= len && range.start < range.end)
                .unwrap_or_else(|| original.clone());
            let (wave, _) = ui.allocate_exact_size(Vec2::new(ui.available_width().clamp(64.0, 318.0), 64.0), Sense::hover());
            let x = |frame: usize| wave.left() + wave.width() * (frame as f32 / len as f32);
            let mut dragging = false;
            let mut released = false;
            for (start, name, frame) in [(true, "start", range.start), (false, "end", range.end)] {
                let half_height = wave.height() * 0.5;
                let handle_y = if start { wave.top() } else { wave.center().y };
                let handle = Rect::from_min_size(
                    Pos2::new(x(frame) - 5.0, handle_y),
                    Vec2::new(10.0, half_height),
                );
                let response = ui.interact(handle, id.with(name), Sense::drag())
                    .on_hover_cursor(egui::CursorIcon::ResizeHorizontal)
                    .help("PAD TRIM", format!("drag the {name} marker to change the playable span."));
                if (response.dragged() || response.drag_stopped())
                    && let Some(pos) = response.interact_pointer_pos()
                {
                    let fraction = ((pos.x - wave.left()) / wave.width()).clamp(0.0, 1.0);
                    trim_pad_boundary(&mut range, len, (fraction * len as f32).round() as usize, start);
                }
                dragging |= response.dragged();
                released |= response.drag_stopped();
            }
            let painter = ui.painter_at(wave);
            painter.rect_filled(wave, 0.0, EG_VOID);
            let peaks = &sample.peaks;
            for (index, &peak) in peaks.iter().enumerate() {
                let frame = index * len / peaks.len();
                let xp = x(frame);
                let height = 0.5 * wave.height() * peak.clamp(0.0, 1.0);
                let ink = if range.contains(&frame) { EG_EMBER } else { EG_SMOKE };
                painter.line_segment(
                    [Pos2::new(xp, wave.center().y - height), Pos2::new(xp, wave.center().y + height)],
                    Stroke::new(1.0_f32, ink),
                );
            }
            for (frame, flag_y) in [(range.start, wave.top() + 3.0), (range.end, wave.bottom() - 3.0)] {
                let xp = x(frame);
                painter.line_segment(
                    [Pos2::new(xp, wave.top()), Pos2::new(xp, wave.bottom())],
                    Stroke::new(1.0_f32, EG_BONE),
                );
                painter.line_segment(
                    [Pos2::new(xp - 3.0, flag_y), Pos2::new(xp + 3.0, flag_y)],
                    Stroke::new(3.0_f32, EG_BONE),
                );
            }
            let mut display = edited.clone();
            display.fade_in_ms = fade_in;
            display.fade_out_ms = fade_out;
            let [fade_in, fade_out] = display.fade_frames(rate, range.len());
            let (entry, exit, direction) = if edited.reversed {
                (x(range.end), x(range.start), -1.0)
            } else {
                (x(range.start), x(range.end), 1.0)
            };
            if edited.reversed {
                painter.arrow(Pos2::new(exit + 14.0, wave.center().y),
                    Vec2::new(-12.0, 0.0), Stroke::new(1.0_f32, EG_BONE));
            }
            let fade_x = wave.width() / len as f32 * direction;
            let floor = wave.bottom() - 3.0;
            let ceiling = wave.top() + 3.0;
            if fade_in != 0 {
                painter.line_segment(
                    [Pos2::new(entry, floor), Pos2::new(entry + fade_x * fade_in as f32, ceiling)],
                    Stroke::new(1.0_f32, EG_AMBER),
                );
            }
            if fade_out != 0 {
                painter.line_segment(
                    [Pos2::new(exit - fade_x * fade_out as f32, ceiling), Pos2::new(exit, floor)],
                    Stroke::new(1.0_f32, EG_COBALT),
                );
            }
            if released && range != original {
                changed = true;
                edited.region = (range != (0..len)).then_some(daw_core::PadRegion {
                    start_frame: range.start as u64,
                    end_frame: range.end as u64,
                    rate,
                });
            }
            if ui.add_enabled(region.is_some(), egui::Button::new("reset trim")).clicked() {
                edited.region = None;
                changed = true;
            }
            ui.data_mut(|data| {
                if dragging {
                    data.insert_temp(id, range);
                } else {
                    data.remove::<std::ops::Range<usize>>(id);
                }
            });
        });
    });
    changed.then_some(edited)
}

/// Show the drag value while it moves. Do not rebuild the sample until release.
fn pad_fade_control(
    ui: &mut egui::Ui,
    id: egui::Id,
    name: &str,
    color: Color32,
    saved: &mut u32,
    changed: &mut bool,
) -> u32 {
    let mut value = ui.data_mut(|data| data.get_temp::<u32>(id)).unwrap_or(*saved);
    let response = ui.push_id(id, |ui| {
        ui.visuals_mut().override_text_color = Some(color);
        ui.add(egui::DragValue::new(&mut value)
            .range(0..=u32::MAX)
            .prefix(format!("{name} "))
            .suffix(" ms")
            .update_while_editing(false))
    }).inner;
    if response.dragged() {
        ui.data_mut(|data| data.insert_temp(id, value));
    } else {
        ui.data_mut(|data| data.remove::<u32>(id));
        if (response.changed() || response.drag_stopped() || response.lost_focus())
            && value != *saved
        {
            *saved = value;
            *changed = true;
        }
    }
    value
}

enum PadOutputChoice {
    Default,
    Track(u64),
    NewTrack,
}

fn midi_note_name(note: u8) -> String {
    format!("{}{}", PIANO_NAMES[usize::from(note % 12)], i32::from(note) / 12 - 1)
}

// ---------------------------------------------------------- chassis widgets

const CHASSIS_KEY: Color32 = Color32::from_rgb(245, 244, 240);
const CHASSIS_EDGE: Color32 = Color32::from_rgb(189, 186, 178);
const CHASSIS_DIM: Color32 = Color32::from_rgb(111, 108, 102);

/// Light-chassis frame shared by the native device panels.
fn chassis_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(EG_CHASSIS)
        .stroke(Stroke::new(1.0_f32, CHASSIS_EDGE))
        .corner_radius(egui::CornerRadius::same(6))
        .inner_margin(egui::Margin::same(10))
}

/// Device title row: LED, display-face name, mono subtitle.
fn chassis_title(ui: &mut egui::Ui, name: &str, subtitle: &str, lit: bool) {
    let (led, _) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
    eg_led(ui.painter(), led.center(), lit, EG_EMBER);
    ui.label(egui::RichText::new(name).font(eg_display(15.0)).color(EG_CHASSIS_INK));
    ui.add_space(6.0);
    ui.label(egui::RichText::new(subtitle).font(eg_mono(9.0)).color(CHASSIS_DIM));
}

const PAD_SWING_HELP: &str = "swing for this pad only: 50% is straight, 66% a triplet feel. other pads keep their own timing. above 50% it replaces the clip or project groove for this pad; at 50% the pad follows it. grid: which notes get delayed.";

const PAD_SWING_GRIDS: [(daw_core::GrooveGrid, &str); 2] = [
    (daw_core::GrooveGrid::Sixteenth, "swing this pad on the 1/16 grid: every second 1/16 note is delayed."),
    (daw_core::GrooveGrid::Eighth, "swing this pad on the 1/8 grid: every second 1/8 note is delayed."),
];

/// Small flat chassis key with an ember LED when `on`.
fn chassis_key(ui: &mut egui::Ui, label: &str, on: bool, width: f32) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, 22.0), Sense::click());
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    if !ui.is_rect_visible(rect) {
        return response;
    }
    let painter = ui.painter_at(rect.expand(6.0));
    let dark_panel = ui.visuals().override_text_color == Some(EG_BONE);
    let pressed = response.is_pointer_button_down_on();
    let body = rect.translate(Vec2::new(0.0, if pressed { 1.0 } else { 0.0 }));
    if !pressed && !dark_panel {
        painter.rect_filled(body.translate(Vec2::new(0.0, 1.5)), 3.0, CHASSIS_EDGE);
    }
    let (fill, edge, ink) = if dark_panel {
        let fill = if pressed { EG_EMBER_LO } else if response.hovered() {
            Color32::from_rgb(17, 17, 19)
        } else { EG_VOID };
        (fill, Stroke::new(1.5_f32, EG_LINE2), EG_BONE)
    } else {
        let fill = if response.hovered() { Color32::WHITE } else { CHASSIS_KEY };
        (fill, Stroke::new(1.0_f32, CHASSIS_EDGE), EG_CHASSIS_INK)
    };
    painter.rect_filled(body, 3.0, fill);
    painter.rect_stroke(body, 3.0, edge, egui::StrokeKind::Inside);
    let led_room = if width >= 34.0 { 8.0 } else { 0.0 };
    painter.text(
        body.center() - Vec2::new(led_room * 0.5, 0.0),
        egui::Align2::CENTER_CENTER,
        label,
        eg_mono(9.5),
        if on { EG_EMBER } else { ink },
    );
    if led_room > 0.0 {
        eg_led(&painter, Pos2::new(body.right() - 7.0, body.center().y), on, EG_EMBER);
    }
    response
}

/// Light knob with value readout and label. Drag to change, Shift for fine,
/// double-click to reset. Returns true when the value changed.
#[allow(clippy::too_many_arguments)]
fn chassis_knob(
    ui: &mut egui::Ui,
    id_salt: impl std::hash::Hash,
    label: &str,
    value: &mut f32,
    range: std::ops::RangeInclusive<f32>,
    default: f32,
    format: impl Fn(f32) -> String,
    hover: &str,
) -> bool {
    let (min, max) = (*range.start(), *range.end());
    let span = (max - min).max(f32::EPSILON);
    let mut changed = false;
    let color = eg_next_control_color(ui);
    ui.push_id(id_salt, |ui| {
        ui.allocate_ui_with_layout(
            Vec2::new(54.0, 70.0),
            egui::Layout::top_down(egui::Align::Center),
            |ui| {
                ui.set_width(54.0);
                ui.spacing_mut().item_spacing.y = 1.0;
                let mut normal = ((*value - min) / span).clamp(0.0, 1.0);
                let before = normal;
                let dark_panel = ui.visuals().override_text_color == Some(EG_BONE);
                let response = eg_knob_wired(ui, &mut normal, 36.0, !dark_panel, color).on_hover_text(hover);
                if response.double_clicked() {
                    *value = default.clamp(min, max);
                    changed = true;
                } else if response.changed() {
                    let fine = ui.input(|input| input.modifiers.shift);
                    let delta = (normal - before) * if fine { 0.1 } else { 1.0 };
                    *value = (min + (before + delta) * span).clamp(min, max);
                    changed = true;
                }
                ui.label(egui::RichText::new(format(*value)).font(eg_mono(9.5))
                    .color(if dark_panel { EG_BONE } else { EG_CHASSIS_INK }));
                ui.label(egui::RichText::new(label).font(eg_mono(8.5))
                    .color(if dark_panel { EG_ASH } else { CHASSIS_DIM }));
            },
        );
    });
    changed
}

/// Drop zone for a Library sample: outlines `rect` in ember while a sample
/// hovers it and returns the path on release.
fn library_sample_drop_on(ui: &egui::Ui, rect: Rect) -> Option<SampleRef> {
    let ctx = ui.ctx();
    let item = egui::DragAndDrop::payload::<LibraryItem>(ctx)?;
    let sample = match &*item {
        LibraryItem::Sample(path) => SampleRef::File { path: path.clone() },
        // Factory sounds are saved by pack and path, not by machine path.
        LibraryItem::FactorySample(pack, path, _) => SampleRef::Content { pack: pack.clone(), path: path.clone() },
        _ => return None,
    };
    let released = library_drop_hit(ui, rect)?;
    ui.painter().rect_stroke(
        rect.expand(1.0),
        4.0,
        Stroke::new(2.0_f32, EG_EMBER),
        egui::StrokeKind::Outside,
    );
    if released {
        egui::DragAndDrop::take_payload::<LibraryItem>(ctx);
        return Some(sample);
    }
    None
}

/// Black LCD with an ember waveform drawn from peak bins.
fn draw_peaks_lcd(painter: &egui::Painter, rect: Rect, peaks: Option<&[f32]>, dim_after: Option<f32>) {
    eg_lcd_backdrop(painter, rect);
    let inner = rect.shrink2(Vec2::new(8.0, 10.0));
    painter.line_segment(
        [Pos2::new(inner.left(), inner.center().y), Pos2::new(inner.right(), inner.center().y)],
        Stroke::new(1.0_f32, EG_LINE),
    );
    let Some(peaks) = peaks.filter(|peaks| !peaks.is_empty()) else { return };
    let loudest = peaks.iter().copied().fold(0.0_f32, f32::max).max(1.0e-3);
    let scale = (0.95 / loudest).min(4.0);
    let half = inner.height() * 0.5;
    let width = inner.width().max(1.0);
    let columns = width as usize;
    for column in 0..columns {
        let fraction = column as f32 / width;
        let bin = ((fraction * peaks.len() as f32) as usize).min(peaks.len() - 1);
        let height = (peaks[bin] * scale).min(1.0) * half;
        let x = inner.left() + column as f32 + 0.5;
        let color = if dim_after.is_some_and(|limit| fraction > limit) {
            EG_EMBER.gamma_multiply(0.3)
        } else {
            EG_EMBER
        };
        painter.line_segment(
            [Pos2::new(x, inner.center().y - height), Pos2::new(x, inner.center().y + height.max(0.5))],
            Stroke::new(1.0_f32, color),
        );
    }
}

// -------------------------------------------------------------- UI state

/// One rendered frame's clipped pad hit geometry. Drop targeting only uses
/// this snapshot while it still matches the immediately preceding rendered
/// frame, live project/track/instrument/bank and detail geometry.
#[derive(Clone, Debug)]
struct PadDropGeometry {
    pass_nr: u64,
    generation: u64,
    track: u64,
    instrument_uid: u64,
    bank: u8,
    content_rect: Rect,
    detail_height: f32,
    detail_rect: Rect,
    clip_rect: Rect,
    layer_id: egui::LayerId,
    visible_pad_rects: [Rect; DRUM_PADS],
    #[cfg(test)]
    test_fixture: bool,
}

struct DrumRackUi {
    track: Option<u64>,
    selected_pad: usize,
    bank: DrumBank,
    seen_hits: [u32; DRUM_PADS],
    lit_until: [f64; DRUM_PADS],
    /// Pad note held by a pointer press, as (graph node, note).
    pressed: Option<(u32, u8)>,
    /// A pad swing edit waits for the pointer to lift before the note
    /// schedule is rebuilt, so a knob drag refreshes playback once.
    swing_refresh: bool,
    /// The pad grid owns the keyboard this frame, so its audition map and
    /// the conflicting global letter shortcuts can be resolved.
    keyboard_focus: bool,
    /// Stable id of the pad grid and where each pad was drawn, for focus and
    /// pointer routing.
    grid_id: Option<egui::Id>,
    pad_rects: [Rect; DRUM_PADS],
    /// Last rendered visible pad drop geometry; cleared on absence/install.
    pad_drop_geometry: Option<PadDropGeometry>,
    /// Pad whose split-frame pointer press already counted navigation; a
    /// later clicked() release on that same press must not double-count.
    pointer_nav_press_pad: Option<usize>,
    /// Where the selected-pad editor was drawn, for the wide/narrow layout.
    editor_rect: Rect,
    /// The pad held by an audition key, so its release stops the note.
    keyboard_audition: Option<(egui::Key, usize)>,
}

impl Default for DrumRackUi {
    fn default() -> Self {
        Self {
            track: None,
            selected_pad: 0,
            bank: DrumBank::default(),
            seen_hits: [0; DRUM_PADS],
            lit_until: [0.0; DRUM_PADS],
            pressed: None,
            swing_refresh: false,
            keyboard_focus: false,
            grid_id: None,
            pad_rects: [Rect::NOTHING; DRUM_PADS],
            pad_drop_geometry: None,
            pointer_nav_press_pad: None,
            editor_rect: Rect::NOTHING,
            keyboard_audition: None,
        }
    }
}

impl DrumRackUi {
    fn clear_pad_drop_geometry(&mut self) {
        self.pad_drop_geometry = None;
    }

    fn expire_pad_drop_geometry(&mut self, current_pass_nr: u64) {
        if self
            .pad_drop_geometry
            .as_ref()
            .is_some_and(|geometry| geometry.pass_nr != current_pass_nr)
        {
            self.pad_drop_geometry = None;
        }
    }

    #[cfg(test)]
    fn set_test_pad_rect(&mut self, pad: usize, rect: Rect) {
        self.pad_rects[pad] = rect;
        self.pad_drop_geometry = Some(PadDropGeometry {
            pass_nr: 0,
            generation: 0,
            track: 0,
            instrument_uid: 0,
            bank: self.bank as u8,
            content_rect: Rect::NOTHING,
            detail_height: 0.0,
            detail_rect: Rect::NOTHING,
            clip_rect: Rect::NOTHING,
            layer_id: egui::LayerId::background(),
            visible_pad_rects: self.pad_rects,
            test_fixture: true,
        });
    }
}

/// The lower-left 3x3 pads, played by the numeric keypad or QWERTY:
/// `7 8 9 / 4 5 6 / 1 2 3` or `Q W E / A S D / Z X C`.
const AUDITION_MAP: [(usize, &str, egui::Key, &str, egui::Key); 9] = [
    (8, "7", egui::Key::Num7, "Q", egui::Key::Q),
    (9, "8", egui::Key::Num8, "W", egui::Key::W),
    (10, "9", egui::Key::Num9, "E", egui::Key::E),
    (4, "4", egui::Key::Num4, "A", egui::Key::A),
    (5, "5", egui::Key::Num5, "S", egui::Key::S),
    (6, "6", egui::Key::Num6, "D", egui::Key::D),
    (0, "1", egui::Key::Num1, "Z", egui::Key::Z),
    (1, "2", egui::Key::Num2, "X", egui::Key::X),
    (2, "3", egui::Key::Num3, "C", egui::Key::C),
];

/// The printed key caps of one pad, e.g. `Z·1`, for the lower-left 3x3.
fn pad_binding(pad: usize) -> Option<String> {
    AUDITION_MAP
        .iter()
        .find(|(mapped, ..)| *mapped == pad)
        .map(|(_, number, _, letter, _)| format!("{letter}·{number}"))
}

/// Which native device the selected MIDI track carries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NativeKind {
    DrumRack,
    Sampler,
    Lnf1,
    Multi,
}

impl Studio {
    fn native_kind(&self, track_id: u64) -> Option<NativeKind> {
        let track = self.project.tracks.iter().find(|track| track.id == track_id)?;
        match track.instrument.as_ref()?.bank.as_str() {
            DRUM_RACK_BANK => Some(NativeKind::DrumRack),
            MULTISAMPLER_BANK => Some(NativeKind::Multi),
            SAMPLER_BANK => Some(NativeKind::Sampler),
            LNF1_INSTRUMENT_BANK => Some(NativeKind::Lnf1),
            _ => None,
        }
    }

    /// Pad names by MIDI note for a drum-rack track (piano-roll labels).
    fn drum_pad_labels(&self, track_id: u64) -> Option<HashMap<u8, String>> {
        let track = self.project.tracks.iter().find(|track| track.id == track_id)?;
        let instrument = track.instrument.as_ref()?;
        if instrument.bank != DRUM_RACK_BANK {
            return None;
        }
        let fallback = DrumRackState::default();
        let rack = instrument.drum_rack.as_ref().unwrap_or(&fallback);
        Some(
            rack.pads
                .iter()
                .enumerate()
                .map(|(index, pad)| (pad.note, drum_pad_name(rack, index)))
                .collect(),
        )
    }

    /// Called once per frame: keep every referenced sample loading and
    /// rebuild once when one finishes.
    fn poll_native_samples(&mut self, ctx: &egui::Context) {
        self.native_samples.set_rate(self.sample_rate);
        for sample in project_native_samples(&self.project) {
            self.native_samples.request(&sample);
        }
        if self.native_samples.poll() {
            self.soundfont_rebuild_pending = true;
        }
        if self.native_samples.is_loading() {
            ctx.request_repaint_after(Duration::from_millis(30));
        }
    }

    /// Push saved DRUM RACK / SAMPLER settings into their live handles, e.g.
    /// after Undo. A stopped monitor graph is rebuilt so sample swaps apply.
    fn sync_native_handles(&mut self) {
        for track in &self.project.tracks {
            let Some(instrument) = track.instrument.as_ref() else { continue };
            if let (Some(rack), Some(handle)) =
                (instrument.drum_rack.as_ref(), self.drum_rack_handles.get(&(track.id, instrument.uid)))
            {
                handle.set_params(daw_engine::DrumRackParams::from_state(rack));
            }
            if let (Some(state), Some(handle)) =
                (instrument.sampler.as_ref(), self.sampler_handles.get(&(track.id, instrument.uid)))
            {
                handle.set_params(daw_engine::SamplerParams::from_state(state));
            }
        }
        if !self.playing && self.driver.is_some() {
            self.soundfont_rebuild_pending = true;
        }
    }

    /// Put a native device on `target` (a MIDI track), or on a new MIDI
    /// track when `target` is `None`, then show it in the DEVICE tab.
    fn load_native_device(&mut self, target: Option<u64>, bank: &str) {
        if self.recorder.is_some() || self.midi_take.is_some() {
            self.status = "finish the take before changing devices".into();
            return;
        }
        if let Some(kind) = daw_engine::NativeKind::from_bank(bank) {
            // PNO-1, EPN-1, SYN-1 and FM-1 have their own loader.
            self.selected_track = target;
            self.assign_native_device(kind, 0);
            return;
        }
        let Some(device) = daw_core::native_device(bank) else { return };
        let track_id = match target.filter(|id| {
            self.project
                .tracks
                .iter()
                .any(|track| track.id == *id && track.kind == TrackKind::Midi)
        }) {
            Some(id) => id,
            None => {
                self.add_midi_track();
                let Some(id) = self.selected_track else { return };
                if let Some(track) = self.project.track_mut(id) {
                    track.name = device.name.to_string();
                }
                id
            }
        };
        let instrument = match bank {
            DRUM_RACK_BANK => BuiltinInstrument::drum_rack(default_drum_rack()),
            SAMPLER_BANK => BuiltinInstrument::sampler(SamplerState::default()),
            MULTISAMPLER_BANK => BuiltinInstrument::multisampler(MultiSamplerState::default()),
            _ => BuiltinInstrument::lnf1(*daw_engine::Lnf1Params::default().values()),
        };
        if !self.can_assign_flat_instrument(track_id) {
            return;
        }
        if let Some(track) = self.project.track_mut(track_id) {
            track.instrument = Some(instrument);
            // A live CLAP/VST3 instrument would silence the native device.
            if let Some(insert) = track.live_clap_mut()
                && insert.enabled
            {
                insert.enabled = false;
            }
        }
        self.selected_track = Some(track_id);
        self.drum_ui = DrumRackUi::default();
        self.detail = Detail::Channel;
        self.dirty = true;
        self.soundfont_rebuild_pending = true;
        self.status = format!("{} loaded on the track", device.name);
    }

    /// Change the selected rack's pads. `rebuild` is needed when a sample
    /// changed; knob edits go through the lock-free handle instead.
    fn edit_drum_rack(&mut self, track_id: u64, rebuild: bool, edit: impl FnOnce(&mut DrumRackState)) {
        let Some(instrument) = self
            .project
            .track_mut(track_id)
            .and_then(|track| track.instrument.as_mut())
            .filter(|instrument| instrument.bank == DRUM_RACK_BANK)
        else {
            return;
        };
        let rack = instrument.drum_rack.get_or_insert_with(DrumRackState::default);
        edit(rack);
        let params = daw_engine::DrumRackParams::from_state(rack);
        if let Some(handle) = self.drum_rack_handles.get(&(track_id, instrument.uid)) {
            handle.set_params(params);
        }
        self.dirty = true;
        if rebuild {
            self.soundfont_rebuild_pending = true;
        }
    }

    fn set_drum_pad_sample_edits(&mut self, track_id: u64, bank: DrumBank, slot: usize, edited: &DrumPad) {
        self.edit_drum_rack(track_id, true, |rack| {
            if let Some(pad) = rack.pad_mut(bank, slot) {
                pad.region = edited.region;
                pad.fade_in_ms = edited.fade_in_ms;
                pad.fade_out_ms = edited.fade_out_ms;
                pad.reversed = edited.reversed;
            }
        });
    }

    fn set_drum_pad_output(&mut self, track_id: u64, bank: DrumBank, slot: usize, choice: PadOutputChoice) {
        if self.recorder.is_some() || self.midi_take.is_some() || self.session_performance.is_some() {
            self.status = "finish the take before changing pad routing".into();
            return;
        }
        let Some(track) = self.project.tracks.iter().find(|track| track.id == track_id) else { return };
        let Some(rack) = track.instrument.as_ref()
            .filter(|device| device.bank == DRUM_RACK_BANK)
            .and_then(|device| device.drum_rack.as_ref()) else { return };
        if bank.note(slot).is_none() {
            return;
        }
        let destination = match choice {
            PadOutputChoice::Default => None,
            PadOutputChoice::Track(id) => {
                if id == track_id || !self.project.tracks.iter().any(|track| {
                    track.id == id && matches!(track.kind, TrackKind::Group | TrackKind::Return)
                }) { return; }
                Some(id)
            }
            PadOutputChoice::NewTrack => {
                if self.project.tracks.len() >= MAX_TRACKS {
                    self.error = Some(format!("maximum {MAX_TRACKS} tracks and groups"));
                    return;
                }
                let pad = editable_bank(rack, bank);
                let name = format!("{} · {}", track.name, pad_display_name(&pad[slot], slot));
                let id = self.take_next_id();
                self.project.tracks.push(Track::new(id, name, TrackKind::Group));
                self.project.keep_returns_last();
                Some(id)
            }
        };
        self.edit_drum_rack(track_id, false, |rack| rack.set_output_track(bank, slot, destination));
        self.restart_for_edit();
    }

    /// Drop pad hit geometry that was not rendered by the current UI pass;
    /// called at the end of a full app frame after the detail panel drew.
    fn finish_drum_rack_frame(&mut self, ctx: &egui::Context) {
        self.drum_ui
            .expire_pad_drop_geometry(ctx.cumulative_pass_nr());
    }

    /// Bottom-editor DEVICE tab: the selected MIDI track's native device.
    fn native_device_panel(&mut self, ui: &mut egui::Ui) {
        let track = self.selected_track.and_then(|id| {
            self.project
                .tracks
                .iter()
                .find(|track| track.id == id)
                .map(|track| (track.id, track.kind))
        });
        let Some((track_id, kind)) = track else {
            self.drum_ui.clear_pad_drop_geometry();
            ui.weak("select a midi track to see its device.");
            return;
        };
        if kind != TrackKind::Midi {
            self.drum_ui.clear_pad_drop_geometry();
            ui.weak("native instruments live on midi tracks. select or add a midi track.");
            return;
        }
        self.native_instrument_automation_menu(ui, track_id);
        if self.native_device_of(track_id).is_some() {
            self.drum_ui.clear_pad_drop_geometry();
            // PNO-1, EPN-1, SYN-1 or FM-1 (studio_native_devices.rs).
            egui::ScrollArea::both()
                .id_salt(("builtin_device_scroll", track_id))
                .auto_shrink([false, false])
                .show(ui, |ui| self.draw_native_device(ui));
            return;
        }
        if self.native_kind(track_id) != Some(NativeKind::DrumRack) {
            self.drum_ui.clear_pad_drop_geometry();
        }
        egui::ScrollArea::both()
            .id_salt(("native_device_scroll", track_id))
            .auto_shrink([false, false])
            .show(ui, |ui| match self.native_kind(track_id) {
                Some(NativeKind::DrumRack) => self.draw_drum_rack_device(ui, track_id),
                Some(NativeKind::Sampler) => self.draw_sampler_device(ui, track_id),
                Some(NativeKind::Lnf1) => self.draw_lnf1_device(ui),
                Some(NativeKind::Multi) => self.draw_multisampler_device(ui, track_id),
                None => {
                    ui.label(
                        egui::RichText::new("NO NATIVE DEVICE ON THIS TRACK")
                            .font(eg_mono(10.0))
                            .color(EG_ASH),
                    );
                    ui.weak("load one here, or drag DRUM RACK or SAMPLER from the library onto the track.");
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        for device in daw_core::NATIVE_DEVICES {
                            if eg_key(ui, ("load-native", device.bank), Vec2::new(96.0, 26.0),
                                device.name, false, EgKeyStyle::Toggle)
                                .on_hover_text(format!("load {} on this track. {}", device.name, device.summary))
                                .clicked()
                            {
                                self.load_native_device(Some(track_id), device.bank);
                            }
                        }
                    });
                }
            });
    }

    fn draw_drum_rack_device(&mut self, ui: &mut egui::Ui, track_id: u64) {
        let instrument_uid = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id)
            .and_then(|track| track.instrument.as_ref())
            .filter(|instrument| instrument.bank == DRUM_RACK_BANK)
            .map(|instrument| instrument.uid);
        self.drum_ui.clear_pad_drop_geometry();
        let fallback = DrumRackState::default();
        let rack = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id)
            .and_then(|track| track.instrument.as_ref())
            .and_then(|instrument| instrument.drum_rack.clone())
            .unwrap_or(fallback);
        if self.drum_ui.track != Some(track_id) {
            self.drum_ui = DrumRackUi {
                track: Some(track_id),
                ..DrumRackUi::default()
            };
            if let Some(handle) = self.instrument_key(track_id).and_then(|key| self.drum_rack_handles.get(&key)) {
                self.drum_ui.seen_hits = core::array::from_fn(|pad| handle.hits(pad));
            }
        }
        let mut bank = self.drum_ui.bank;
        let bank_picked = drum_bank_picker(ui, ("rack-bank", track_id), &mut bank);
        let offset = bank as usize * DRUM_PADS;
        if bank != self.drum_ui.bank {
            self.drum_ui.bank = bank;
            self.drum_ui.lit_until.fill(0.0);
            self.drum_ui.seen_hits = self.instrument_key(track_id)
                .and_then(|key| self.drum_rack_handles.get(&key))
                .map_or([0; DRUM_PADS], |handle| std::array::from_fn(|pad| handle.hits(offset + pad)));
        }
        if bank_picked {
            self.note_pad_selection_navigation();
        }
        let pads = editable_bank(&rack, bank);
        let now = ui.input(|input| input.time);
        if let Some(handle) = self.instrument_key(track_id).and_then(|key| self.drum_rack_handles.get(&key)) {
            for pad in 0..DRUM_PADS {
                let hits = handle.hits(offset + pad);
                if hits != self.drum_ui.seen_hits[pad] {
                    self.drum_ui.seen_hits[pad] = hits;
                    self.drum_ui.lit_until[pad] = now + 0.12;
                }
            }
        }
        if self.driver.is_some() || self.drum_ui.lit_until.iter().any(|until| *until > now) {
            ui.ctx().request_repaint_after(Duration::from_millis(33));
        }
        let selected = self.drum_ui.selected_pad.min(DRUM_PADS - 1);
        let mut press: Option<usize> = None;
        let mut key_press: Option<usize> = None;
        let mut pad_down = false;
        let mut new_sample: Option<(usize, Option<SampleRef>)> = None;
        let mut toggle_mute: Option<usize> = None;
        let mut select: Option<usize> = None;
        let mut select_nav = false;
        let mut press_nav = false;
        let mut click_nav = false;
        let mut visible_pad_rects = [Rect::NOTHING; DRUM_PADS];
        let mut kit_choice: Option<Option<&'static daw_engine::drum_synth::FactoryKit>> = None;
        let mut edited = pads[selected].clone();
        let mut knob_changed = false;
        let loaded = pads.iter().filter(|pad| pad.audible_sample().is_some()).count();
        // A Library drag owns the pointer through release, even if egui also
        // reports a pad click from a second button in that input frame.
        let library_drag_active = egui::DragAndDrop::has_payload_of_type::<LibraryItem>(ui.ctx());

        chassis_frame().fill(EG_VOID).stroke(Stroke::new(1.5_f32, EG_LINE2)).show(ui, |ui| {
            ui.visuals_mut().override_text_color = Some(EG_BONE);
            ui.horizontal(|ui| {
                let (led, _) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
                eg_led(ui.painter(), led.center(), self.drum_ui.lit_until.iter().any(|until| *until > now), EG_EMBER);
                ui.label(egui::RichText::new("DRUM RACK").font(eg_display(15.0)).color(EG_BONE));
                ui.label(egui::RichText::new(format!("16 PADS · {loaded:02} LOADED · NATIVE"))
                    .font(eg_mono(9.0)).color(EG_ASH));
                ui.add_space(14.0);
                ui.label(egui::RichText::new("KIT").font(eg_mono(9.0)).color(EG_ASH));
                egui::ComboBox::from_id_salt(("drum-kit", track_id))
                    .width(150.0)
                    .selected_text(rack.kit.clone().unwrap_or_else(|| "custom".into()))
                    .show_ui(ui, |ui| { eg_menu_body(ui);
                        for kit in daw_engine::drum_synth::factory_kits() {
                            if ui.selectable_label(rack.kit.as_deref() == Some(kit.name), kit.name)
                                .on_hover_text("load this factory kit onto the pads. synthesized in memory, no sample files.")
                                .clicked()
                            {
                                kit_choice = Some(Some(kit));
                            }
                        }
                        if ui.selectable_label(false, "empty")
                            .on_hover_text(format!("clear the 16 pads in bank {bank:?}."))
                            .clicked()
                        {
                            kit_choice = Some(None);
                        }
                    })
                    .response
                    .on_hover_text("choose a factory kit for the pads, or empty.");
                // Owner addendum: the live output scope belongs to the rack
                // header, never to the STEP grid.
                ui.add_space(10.0);
                let (scope_rect, scope_response) =
                    ui.allocate_exact_size(Vec2::new(124.0, 26.0), Sense::hover());
                let painter = ui.painter_at(scope_rect);
                painter.rect_filled(scope_rect, 2.0, EG_VOID);
                painter.rect_stroke(scope_rect, 2.0, Stroke::new(1.5_f32, EG_LINE2),
                    egui::StrokeKind::Inside);
                let live = ui.ctx().style().animation_time > 0.0 && (self.playing || !self.master_meters_idle());
                self.refresh_master_scope(scope_rect.width().round() as usize, live);
                let inner = scope_rect.shrink2(Vec2::new(3.0, 8.0));
                eg_scope(&painter, inner, &self.scope_samples);
                eg_scanlines(&painter, inner);
                painter.text(scope_rect.left_top() + Vec2::new(4.0, 3.0),
                    egui::Align2::LEFT_TOP, "OUT · SCOPE", eg_mono(7.5), EG_ASH);
                scope_response.on_hover_text("master output waveform, live. the step grid has no scope.");
                if live {
                    ui.ctx().request_repaint_after(Duration::from_millis(33));
                }
                if self.native_samples.is_loading() {
                    ui.label(egui::RichText::new("LOADING…").font(eg_mono(9.0)).color(EG_EMBER));
                }
            });
            ui.add_space(8.0);
            // Beside the pads when there is room, stacked when narrow.
            let wide = ui.available_width() >= 700.0;
            let layout = if wide {
                egui::Layout::left_to_right(egui::Align::TOP)
            } else {
                egui::Layout::top_down(egui::Align::Min)
            };
            ui.with_layout(layout, |ui| {
                // ---- 4 x 4 pads, pad 1 bottom-left like a hardware grid.
                let pad_size = Vec2::new(78.0, 38.0);
                let gap = 5.0;
                let (grid, _) = ui.allocate_exact_size(
                    Vec2::new(pad_size.x * 4.0 + gap * 3.0, pad_size.y * 4.0 + gap * 3.0),
                    Sense::hover(),
                );
                let grid_id = ui.id().with(("drum-pad-grid", track_id));
                self.drum_ui.grid_id = Some(grid_id);
                let clip_rect = ui.clip_rect().intersect(ui.ctx().content_rect());
                // A real widget so the grid can own keyboard focus; the pads
                // drawn over it take their own pointer hits first.
                let grid_response = ui.interact(grid, grid_id, Sense::click());
                for (pad, info) in pads.iter().enumerate() {
                    let column = (pad % 4) as f32;
                    let row = 3.0 - (pad / 4) as f32;
                    let rect = Rect::from_min_size(
                        grid.min + Vec2::new(column * (pad_size.x + gap), row * (pad_size.y + gap)),
                        pad_size,
                    );
                    let response = ui.interact(rect, ui.id().with(("drum-pad", track_id, pad)),
                        Sense::click_and_drag());
                    self.drum_ui.pad_rects[pad] = rect;
                    let visible = rect.intersect(clip_rect);
                    visible_pad_rects[pad] = if visible.is_positive() {
                        visible
                    } else {
                        Rect::NOTHING
                    };
                    let pressed = !library_drag_active && response.is_pointer_button_down_on();
                    if pressed {
                        grid_response.request_focus();
                    }
                    // The seven pads outside the 3x3 map still play from the
                    // keyboard once focus reaches them with Tab.
                    if response.has_focus()
                        && ui.input(|input| input.modifiers.is_none() && input.key_pressed(egui::Key::Enter))
                    {
                        key_press = Some(pad);
                    }
                    let status = info.audible_sample().map(|sample| self.native_samples.status(sample));
                    let name = pad_display_name(info, pad);
                    let hover = match &status {
                        Some(NativeSampleStatus::Failed(error)) => format!("pad {} · {name}. {error}. drag a library sample here to replace it.", pad + 1),
                        None => format!("pad {} (note {}) is empty. drag a sample from the library onto it.", pad + 1, info.note),
                        _ => format!("pad {} · {name} · note {}. click to play and edit it. right-click to clear or mute.", pad + 1, info.note),
                    };
                    let response = response.on_hover_text(hover);
                    let pressed_now = pressed
                        && ui.input(|input| {
                            input.pointer.button_pressed(egui::PointerButton::Primary)
                        });
                    if pressed {
                        pad_down = true;
                        press = Some(pad);
                        if pressed_now {
                            press_nav = true;
                        }
                    }
                    if response.clicked()
                        && (!library_drag_active || !response.clicked_by(egui::PointerButton::Primary))
                    {
                        select = Some(pad);
                        if !pressed_now
                            && self.drum_ui.pointer_nav_press_pad.take() != Some(pad)
                        {
                            click_nav = true;
                        }
                    }
                    if !library_drag_active {
                        response.context_menu(|ui| { eg_menu_body(ui);
                            if ui.button("clear pad").on_hover_text("remove this pad's sample.").clicked() {
                                new_sample = Some((pad, None));
                                ui.close();
                            }
                            let mute = if info.muted { "unmute pad" } else { "mute pad" };
                            if ui.button(mute).on_hover_text("silence or restore this pad.").clicked() {
                                toggle_mute = Some(pad);
                                ui.close();
                            }
                        });
                    }
                    if let Some(sample) = library_sample_drop_on(ui, rect) {
                        new_sample = Some((pad, Some(sample)));
                        select = Some(pad);
                        select_nav = true;
                    }
                    let painter = ui.painter_at(rect.expand(4.0));
                    let is_selected = pad == selected;
                    let body = rect.translate(Vec2::new(0.0, if pressed { 1.0 } else { 0.0 }));
                    let fill = if pressed { EG_EMBER_LO } else if response.hovered() {
                        Color32::from_rgb(17, 17, 19)
                    } else { EG_VOID };
                    let ink = if is_selected || pressed { EG_EMBER_HI } else if info.audible_sample().is_some() {
                        EG_BONE
                    } else { EG_ASH };
                    let sub = EG_ASH;
                    painter.rect_filled(body, 4.0, fill);
                    painter.rect_stroke(body, 4.0, Stroke::new(1.5_f32,
                        if is_selected || pressed { EG_EMBER_HI } else { EG_LINE2 }), egui::StrokeKind::Inside);
                    if response.has_focus() {
                        painter.rect_stroke(body.shrink(1.0), 3.0, Stroke::new(1.0_f32, EG_BONE),
                            egui::StrokeKind::Inside);
                    }
                    let lit = self.drum_ui.lit_until[pad] > now;
                    eg_led(&painter, Pos2::new(body.right() - 8.0, body.top() + 8.0), lit,
                        if is_selected { Color32::WHITE } else { EG_EMBER });
                    let label: String = name.to_uppercase().chars().take(10).collect();
                    painter.text(body.left_top() + Vec2::new(6.0, 6.0), egui::Align2::LEFT_TOP,
                        label, eg_mono(9.5), ink);
                    painter.text(body.left_bottom() + Vec2::new(6.0, -5.0), egui::Align2::LEFT_BOTTOM,
                        format!("{:02} {}", pad + 1, midi_note_name(info.note)), eg_mono(8.5), sub);
                    let mut tags = String::new();
                    if let Some(group) = info.choke {
                        tags.push_str(&format!("C{group}"));
                    }
                    if info.muted {
                        tags.push_str(" M");
                    }
                    if info.swing_percent > daw_core::groove::SWING_STRAIGHT {
                        tags.push_str(" S");
                    }
                    match status {
                        Some(NativeSampleStatus::Failed(_)) => {
                            painter.text(body.right_bottom() + Vec2::new(-6.0, -5.0),
                                egui::Align2::RIGHT_BOTTOM, "! MISSING", eg_mono(8.5), EG_REC);
                        }
                        Some(NativeSampleStatus::Loading) => {
                            painter.text(body.right_bottom() + Vec2::new(-6.0, -5.0),
                                egui::Align2::RIGHT_BOTTOM, "···", eg_mono(8.5), sub);
                        }
                        _ => {
                            painter.text(body.right_bottom() + Vec2::new(-6.0, -5.0),
                                egui::Align2::RIGHT_BOTTOM, tags.trim(), eg_mono(8.5),
                                if is_selected { EG_VOID } else { EG_EMBER });
                        }
                    }
                    if let Some(binding) = pad_binding(pad) {
                        painter.text(body.right_center() + Vec2::new(-6.0, 0.0),
                            egui::Align2::RIGHT_CENTER, binding, eg_mono(8.5),
                            if is_selected { EG_VOID } else { EG_BONE.gamma_multiply(0.7) });
                    }
                }
                if let Some(instrument_uid) = instrument_uid {
                    self.drum_ui.pad_drop_geometry = Some(PadDropGeometry {
                        pass_nr: ui.ctx().cumulative_pass_nr(),
                        generation: self.factory.previewer.clear_generation,
                        track: track_id,
                        instrument_uid,
                        bank: bank as u8,
                        content_rect: ui.ctx().content_rect(),
                        detail_height: self.detail_height,
                        detail_rect: self.detail_rect,
                        clip_rect,
                        layer_id: grid_response.layer_id,
                        visible_pad_rects,
                        #[cfg(test)]
                        test_fixture: false,
                    });
                }

                // ---- audition map: the lower-left 3x3 plays from the keyboard
                // while the pad grid owns focus. The explicit computer-keyboard
                // MIDI mode keeps its own A-K map.
                let focused = grid_response.has_focus();
                self.drum_ui.keyboard_focus = focused;
                let mut audition_start: Option<(egui::Key, usize)> = None;
                // Any focused widget makes `wants_keyboard_input` true, the
                // grid itself included, so the map keys off focus alone: a
                // focused text field takes focus away from the grid.
                let typing = self.computer_keyboard;
                if focused && !typing {
                    ui.input(|input| {
                        for (pad, _, number, _, letter) in AUDITION_MAP {
                            for key in [number, letter] {
                                if input.modifiers.is_none() && input.key_pressed(key) {
                                    audition_start = Some((key, pad));
                                }
                            }
                        }
                    });
                }
                if let Some(pad) = key_press {
                    audition_start = Some((egui::Key::Enter, pad));
                }
                if let Some((key, pad)) = audition_start {
                    if let Some(held) = self.drum_ui.pressed.take() {
                        self.stop_audition_note(held);
                    }
                    self.drum_ui.selected_pad = pad;
                    self.note_pad_selection_navigation();
                    self.drum_ui.keyboard_audition = Some((key, pad));
                    self.drum_ui.pressed =
                        self.start_audition_note_velocity(pads[pad].note, 110);
                }
                if let Some((key, _)) = self.drum_ui.keyboard_audition
                    && ui.input(|input| input.key_released(key))
                {
                    if let Some(held) = self.drum_ui.pressed.take() {
                        self.stop_audition_note(held);
                    }
                    self.drum_ui.keyboard_audition = None;
                }
                ui.add_space(14.0);

                // ---- selected pad editor.
                let editor = ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                    let info = &pads[selected];
                    let title = format!("PAD {:02} · {} · NOTE {} {}", selected + 1,
                        pad_display_name(info, selected).to_uppercase(), info.note, midi_note_name(info.note));
                    ui.label(egui::RichText::new(title).font(eg_mono(10.0)).color(EG_BONE));
                    let (lcd, lcd_response) = ui.allocate_exact_size(Vec2::new(318.0, 62.0), Sense::hover());
                    let ready_sample = info.audible_sample()
                        .and_then(|sample| self.native_samples.ready(sample));
                    // A sliced pad shows and measures only its own span.
                    let region = info.region.filter(|_| info.layers.is_none());
                    let span = ready_sample.map(|ready| region.map_or(0..ready.frames.len(),
                        |region| region.frame_range(self.sample_rate, ready.frames.len())));
                    let peaks = match (ready_sample, &span, region) {
                        (Some(ready), Some(span), Some(_)) =>
                            Some(native_sample_peaks(&ready.frames[span.clone()])),
                        (Some(ready), _, None) => Some(Arc::clone(&ready.peaks)),
                        _ => None,
                    };
                    // A decay shorter than the sample dims what it cuts off.
                    let length_s = span.as_ref()
                        .map(|span| span.len() as f32 / self.sample_rate.max(1) as f32
                            / 2.0_f32.powf(info.tune_st / 12.0));
                    let dim_after = length_s
                        .filter(|_| info.decay_s > 0.0)
                        .map(|length| (info.decay_s / length.max(1.0e-3)).min(1.0));
                    let painter = ui.painter_at(lcd);
                    draw_peaks_lcd(&painter, lcd, peaks.as_deref(), dim_after);
                    let caption = match info.audible_sample().map(|s| (s, self.native_samples.status(s))) {
                        None => "EMPTY · DRAG A SAMPLE ONTO A PAD".to_string(),
                        Some((_, NativeSampleStatus::Failed(error))) => error.to_uppercase(),
                        Some((_, NativeSampleStatus::Loading)) => "LOADING".to_string(),
                        Some((sample, NativeSampleStatus::Ready)) => match sample {
                            SampleRef::Factory { kit, .. } => format!("FACTORY · {}", kit.to_uppercase()),
                            SampleRef::File { .. } => format!("{:.2} S", length_s.unwrap_or(0.0)),
                            SampleRef::Content { pack, .. } => format!("{} · {:.2} S", pack.to_uppercase(), length_s.unwrap_or(0.0)),
                        },
                    };
                    let caption: String = caption.chars().take(52).collect();
                    painter.text(lcd.left_top() + Vec2::new(8.0, 5.0), egui::Align2::LEFT_TOP,
                        caption, eg_mono(8.5), EG_BONE.gamma_multiply(0.8));
                    lcd_response.on_hover_text("waveform of the selected pad. a decay shorter than the sample dims what it cuts off.");
                    ui.horizontal(|ui| {
                        knob_changed |= chassis_knob(ui, ("pad-tune", selected), "TUNE", &mut edited.tune_st,
                            -24.0..=24.0, 0.0, |v| format!("{v:+.1} st"),
                            "pitch of this pad in semitones. shift-drag for fine steps, double-click resets.");
                        knob_changed |= chassis_knob(ui, ("pad-decay", selected), "DECAY", &mut edited.decay_s,
                            0.0..=2.0, 0.0, |v| if v <= 0.0 { "FULL".into() } else { format!("{:.0} ms", v * 1000.0) },
                            "how long the pad rings. full plays the whole sample.");
                        knob_changed |= chassis_knob(ui, ("pad-gain", selected), "GAIN", &mut edited.gain,
                            0.0..=2.0, 1.0, |v| if v <= 0.0001 { "-INF".into() } else { format!("{:+.1} dB", 20.0 * v.log10()) },
                            "level of this pad. velocity scales it further.");
                        knob_changed |= chassis_knob(ui, ("pad-pan", selected), "PAN", &mut edited.pan,
                            -1.0..=1.0, 0.0, |v| if v.abs() < 0.01 { "C".into() } else if v < 0.0 { format!("L{:.0}", -v * 100.0) } else { format!("R{:.0}", v * 100.0) },
                            "stereo position of this pad.");
                        let swing = ui.scope(|ui| {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 2.0;
                                let changed = chassis_knob(ui, ("pad-swing", selected), "SWING",
                                    &mut edited.swing_percent, daw_core::groove::SWING_STRAIGHT..=daw_core::groove::SWING_MAX,
                                    daw_core::groove::SWING_STRAIGHT,
                                    |v| if v <= daw_core::groove::SWING_STRAIGHT + 0.05 { "STRAIGHT".into() } else { format!("{v:.0}%") },
                                    PAD_SWING_HELP);
                                ui.vertical(|ui| {
                                    ui.spacing_mut().item_spacing.y = 4.0;
                                    ui.add_space(6.0);
                                    for (grid, help) in PAD_SWING_GRIDS {
                                        if chassis_key(ui, grid.label(), edited.swing_grid == grid, 40.0)
                                            .help("PAD SWING GRID", help)
                                            .clicked()
                                        {
                                            edited.swing_grid = grid;
                                            knob_changed = true;
                                        }
                                    }
                                });
                                changed
                            }).inner
                        });
                        knob_changed |= swing.inner;
                        help_at(ui, swing.response.rect, "PAD SWING", PAD_SWING_HELP);
                    });
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new("CHOKE").font(eg_mono(8.5)).color(EG_ASH));
                        for group in 0..=4_u8 {
                            let on = edited.choke.unwrap_or(0) == group;
                            let label = if group == 0 { "OFF".to_string() } else { group.to_string() };
                            let hover = if group == 0 {
                                "this pad is not in a choke group.".to_string()
                            } else {
                                format!("choke group {group}: pads in the same group cut each other off, like open and closed hats.")
                            };
                            if chassis_key(ui, &label, on, if group == 0 { 34.0 } else { 22.0 })
                                .on_hover_text(hover)
                                .clicked()
                            {
                                edited.choke = (group != 0).then_some(group);
                                knob_changed = true;
                            }
                        }
                        ui.add_space(8.0);
                        if chassis_key(ui, "MUTE", edited.muted, 50.0)
                            .on_hover_text("silence this pad.")
                            .clicked()
                        {
                            edited.muted = !edited.muted;
                            knob_changed = true;
                        }
                        if chassis_key(ui, "CLEAR", false, 52.0)
                            .on_hover_text("remove this pad's sample.")
                            .clicked()
                        {
                            new_sample = Some((selected, None));
                        }
                    });
                });
                self.drum_ui.editor_rect = editor.response.rect;
            });
            ui.add_space(4.0);
            ui.label(egui::RichText::new("CLICK A PAD TO PLAY · DRAG LIBRARY SAMPLES ONTO PADS · RIGHT-CLICK TO CLEAR")
                .font(eg_mono(8.5)).color(EG_ASH));
        });

        // ---- apply edits.
        if let Some(pad) = select {
            self.drum_ui.selected_pad = pad;
            if select_nav || click_nav {
                self.note_pad_selection_navigation();
            }
        }
        if let Some(pad) = press {
            self.drum_ui.selected_pad = pad;
            if press_nav {
                self.drum_ui.pointer_nav_press_pad = Some(pad);
                self.note_pad_selection_navigation();
            }
            if self.drum_ui.pressed.is_none() {
                let note = pads[pad].note;
                self.drum_ui.pressed = self.start_audition_note_velocity(note, 110);
            }
        }
        if !ui.input(|input| input.pointer.button_down(egui::PointerButton::Primary)) {
            self.drum_ui.pointer_nav_press_pad = None;
        }
        if !pad_down
            && self.drum_ui.keyboard_audition.is_none()
            && let Some(held) = self.drum_ui.pressed.take()
        {
            self.stop_audition_note(held);
        }
        let old_pad = &pads[selected];
        if knob_changed
            && (edited.swing_percent != old_pad.swing_percent || edited.swing_grid != old_pad.swing_grid)
        {
            self.drum_ui.swing_refresh = true;
        }
        if knob_changed {
            let pad = selected;
            let pad_before = old_pad.clone();
            self.edit_drum_rack(track_id, false, |rack| {
                if let Some(slot) = rack.pad_mut(bank, pad) {
                    *slot = DrumPad { note: slot.note, sample: slot.sample.clone(), ..edited.clone() };
                }
            });
            // A moved pad knob is a confirmed gesture: write its lane.
            let uid = self.project.tracks.iter()
                .find(|track| track.id == track_id)
                .and_then(|track| track.instrument.as_ref())
                .map(|instrument| instrument.uid);
            if bank == DrumBank::A && let Some(uid) = uid {
                use daw_core::rack_params::DrumField;
                for (field, before, after) in [
                    (DrumField::Gain, pad_before.gain, edited.gain),
                    (DrumField::Pan, pad_before.pan, edited.pan),
                    (DrumField::Tune, pad_before.tune_st, edited.tune_st),
                    (DrumField::Decay, pad_before.decay_s, edited.decay_s),
                ] {
                    if before != after
                        && let Some(info) = field.info(pad)
                    {
                        self.automation_knob_change(
                            track_id,
                            AutomationTarget::DeviceParam { device_uid: uid, param: info.index },
                            info.normalize(after),
                        );
                    }
                }
            }
        }
        if self.drum_ui.swing_refresh && !ui.input(|input| input.pointer.any_down()) {
            // Pad swing moves notes: rebuild the schedule like a groove edit.
            self.drum_ui.swing_refresh = false;
            self.groove_changed();
        }
                if let Some(pad) = toggle_mute {
            self.edit_drum_rack(track_id, false, |rack| {
                if let Some(slot) = rack.pad_mut(bank, pad) {
                    slot.muted = !slot.muted;
                }
            });
        }
        let selected_sample_replaced = new_sample.as_ref().is_some_and(|(slot, _)| *slot == selected);
        if let Some((pad, sample)) = new_sample {
            if let Some(sample) = &sample {
                self.native_samples.retry_failed();
                self.native_samples.request(sample);
            }
            self.edit_drum_rack(track_id, true, |rack| {
                if let Some(slot) = rack.pad_mut(bank, pad) {
                    slot.sample = sample;
                    slot.layers = None;
                    slot.region = None;
                    slot.fade_in_ms = 0;
                    slot.fade_out_ms = 0;
                    slot.reversed = false;
                }
                if bank == DrumBank::A { rack.kit = None; }
            });
        }
        let pad = &pads[selected];
        if !selected_sample_replaced && pad.audible_sample().is_some() {
            let sample = pad.sample.as_ref().filter(|_| pad.layers.is_none())
                .and_then(|reference| self.native_samples.ready(reference));
            if let Some(edited) = draw_pad_sample_editor(
                ui, ("pad-sample", track_id, bank as usize, selected, &pad.sample),
                sample, self.sample_rate, pad,
            ) {
                self.set_drum_pad_sample_edits(track_id, bank, selected, &edited);
            }
        }
        let current = rack.output_track(bank, selected);
        let mut output = None;
        let destinations = self.project.tracks.iter().filter(|track| {
            track.id != track_id && matches!(track.kind, TrackKind::Group | TrackKind::Return)
        });
        let name = current.and_then(|id| destinations.clone().find(|track| track.id == id))
            .map_or_else(
                || if current.is_some() { "rack output (strip missing)" } else { "rack output" },
                |track| track.name.as_str(),
            );
        egui::ComboBox::from_id_salt(("drum-output", track_id, bank as usize, selected))
            .selected_text(name)
            .show_ui(ui, |ui| {
                if ui.selectable_label(current.is_none(), "rack output").clicked() {
                    output = Some(PadOutputChoice::Default);
                }
                for track in destinations {
                    if ui.selectable_label(current == Some(track.id), &track.name).clicked() {
                        output = Some(PadOutputChoice::Track(track.id));
                    }
                }
                ui.separator();
                if ui.button("new mixer track").clicked() {
                    output = Some(PadOutputChoice::NewTrack);
                }
            }).response.help("PAD OUTPUT", "send this pad to its own mixer strip, before the rack track's inserts and fader.");
        if let Some(choice) = output {
            self.set_drum_pad_output(track_id, bank, selected, choice);
        }
        if let Some(layers) = edit_pad_layers(ui, track_id, bank, selected, &pads[selected]) {
            self.native_samples.retry_failed();
            for layer in layers.iter().flat_map(|layers| layers.slots.iter().flatten()) {
                self.native_samples.request(&layer.sample);
            }
            self.edit_drum_rack(track_id, true, |rack| {
                if let Some(pad) = rack.pad_mut(bank, selected) {
                    pad.layers = layers;
                }
            });
        }
        if let Some(choice) = kit_choice {
            let state = choice.map(drum_rack_from_kit).unwrap_or_default();
            self.edit_drum_rack(track_id, true, |rack| {
                if bank == DrumBank::A {
                    rack.pads = state.pads;
                    rack.kit = state.kit;
                } else {
                    for (slot, mut pad) in state.pads.into_iter().enumerate() {
                        if let Some(dest) = rack.pad_mut(bank, slot) {
                            pad.note = bank.note(slot).expect("slot is within the bank");
                            *dest = pad;
                        }
                    }
                }
            });
            self.status = match choice {
                Some(kit) => format!("drum kit loaded: {}", kit.name),
                None => "drum rack cleared".into(),
            };
        }
    }
}

#[cfg(test)]
mod drum_rack_ui_tests {
    use super::*;

    fn wait_for_samples(studio: &mut Studio) {
        for _ in 0..500 {
            studio.native_samples.poll();
            if !studio.native_samples.is_loading() {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("samples did not load");
    }

    #[test]
    fn every_hat_shares_one_choke_group() {
        for hat in ["Closed Hat", "Pedal Hat", "Open Hat"] {
            assert_eq!(default_choke_for_factory_voice(hat), Some(1));
        }
        assert_eq!(default_choke_for_factory_voice("Kick"), None);
    }

    #[test]
    fn a_factory_kit_lands_on_its_general_midi_pads_with_choked_hats() {
        for kit in daw_engine::drum_synth::factory_kits() {
            let rack = drum_rack_from_kit(kit);
            assert_eq!(rack.pads.len(), DRUM_PADS);
            for (voice, note) in kit.voices {
                let pad = rack.pads.iter().position(|pad| matches!(&pad.sample,
                    Some(SampleRef::Factory { voice: v, .. }) if v == voice)).unwrap();
                if (36..52).contains(note) {
                    assert_eq!(rack.pads[pad].note, *note, "{voice}");
                }
                assert_eq!(rack.pads[pad].choke, default_choke_for_factory_voice(voice));
            }
        }
    }

    #[test]
    fn loading_a_drum_rack_builds_a_playable_graph_and_survives_a_missing_file() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.load_native_device(None, DRUM_RACK_BANK);
        let track_id = studio.selected_track.unwrap();
        assert_eq!(studio.detail, Detail::Channel);
        assert_eq!(studio.native_kind(track_id), Some(NativeKind::DrumRack));
        // A missing file on pad 16 must not fail the graph.
        studio.edit_drum_rack(track_id, true, |rack| {
            rack.pads[15].sample = Some(SampleRef::File { path: "/nope/missing.wav".into() });
        });
        let ctx = egui::Context::default();
        studio.poll_native_samples(&ctx);
        wait_for_samples(&mut studio);
        let missing = SampleRef::File { path: "/nope/missing.wav".into() };
        assert!(matches!(studio.native_samples.status(&missing), NativeSampleStatus::Failed(_)));
        let graph = studio.compiled_graph_with_live(false);
        assert!(graph.is_ok(), "{:?}", graph.err());
        // Offline graph compilation must not create a handle in the live map.
        assert!(!studio.drum_rack_handles.contains_key(&studio.instrument_key(track_id).unwrap()));
        let labels = studio.drum_pad_labels(track_id).unwrap();
        assert_eq!(labels.len(), DRUM_PADS);
        assert!(labels.contains_key(&36) && labels.contains_key(&51));
    }

    #[test]
    fn export_renders_drum_pads_from_the_factory_kit() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.load_native_device(None, DRUM_RACK_BANK);
        let track_id = studio.selected_track.unwrap();
        let track = studio.project.track_mut(track_id).unwrap();
        track.solo = true;
        let ClipKind::Midi(midi) = &mut track.clips[0].kind else { panic!("midi clip") };
        midi.notes.push(MidiNote { expression: None,
            step: Default::default(),
            pitch: 36,
            velocity: 120,
            muted: false,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(PPQ / 4),
        });
        let graph = studio.compiled_graph_with_live(false).unwrap();
        let schedule = studio.compiled_arrangement_schedule();
        let file = std::env::temp_dir().join(format!("rusty-drum-export-{}.wav", std::process::id()));
        let peak = render_mix_to_wav(graph, &schedule, 24_000, &file, 48_000).unwrap();
        let _ = fs::remove_file(file);
        assert!(peak > 0.1, "kick should be audible, peak {peak}");
    }

    #[test]
    fn pad_sample_edits_round_trip_and_undo_leaves_other_banks_intact() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.load_native_device(None, DRUM_RACK_BANK);
        let id = studio.selected_track.unwrap();
        studio.edit_drum_rack(id, true, |rack| {
            rack.pad_mut(DrumBank::D, 0).unwrap().sample = rack.pads[0].sample.clone();
        });
        let clip = &mut studio.project.track_mut(id).unwrap().clips[0];
        let ClipKind::Midi(midi) = &mut clip.kind else { panic!("MIDI clip") };
        midi.notes = vec![MidiNote { expression: None,
            step: Default::default(),
            pitch: DrumBank::D.note(0).unwrap(), velocity: 127, muted: false,
            start: MusicalTime::ZERO, duration: MusicalTime::from_ticks(PPQ / 4),
        }];
        let render = |studio: &mut Studio| {
            let schedule = studio.compiled_arrangement_schedule();
            let graph = studio.compiled_plugin_export_graph().unwrap();
            let mut pcm = Vec::new();
            stream_export(graph, &schedule, 0, 4_800, false, |block| {
                pcm.extend(block.iter().map(|sample| sample.to_bits()));
                Ok(())
            }).unwrap();
            pcm
        };
        let plain = render(&mut studio);
        assert!(plain.iter().any(|&bits| f32::from_bits(bits).abs() > 0.05));
        let saved_rack = |studio: &Studio| studio.project.tracks.iter().find(|t| t.id == id)
            .unwrap().instrument.as_ref().unwrap().drum_rack.clone().unwrap();
        let before = saved_rack(&studio);
        let selection = studio.editor_selection();
        studio.history.observe(&mut studio.project, selection.clone(), false);
        let start = studio.history.undo_len();
        let region = daw_core::PadRegion { start_frame: 120, end_frame: 1_200, rate: 48_000 };
        let mut edited = before.pad(DrumBank::D, 0).unwrap().clone();
        edited.region = Some(region);
        edited.fade_in_ms = 4;
        edited.fade_out_ms = 8;
        edited.reversed = true;
        studio.set_drum_pad_sample_edits(id, DrumBank::D, 0, &edited);
        studio.history.observe(&mut studio.project, selection, false);
        assert_eq!(studio.history.undo_len(), start + 1);
        let edited_render = render(&mut studio);
        assert_ne!(edited_render, plain);
        assert!(edited_render.iter().any(|&bits| f32::from_bits(bits).abs() > 0.05));
        let saved = daw_core::migrate::project_to_json(&studio.project, false).unwrap();
        studio.project = daw_core::migrate::load_project_bytes(&saved).unwrap().project;
        let reopened = saved_rack(&studio);
        assert_eq!(reopened.pad(DrumBank::D, 0), Some(&edited));
        assert_eq!(reopened.pads, before.pads);
        assert_eq!(render(&mut studio), edited_render);
        studio.history_step(false);
        assert_eq!(saved_rack(&studio), before);
        assert_eq!(render(&mut studio), plain);
    }

    #[test]
    fn undo_restores_a_pad_edit_in_the_live_handle() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.load_native_device(None, DRUM_RACK_BANK);
        let track_id = studio.selected_track.unwrap();
        let _ = studio.compiled_graph_with_live(true);
        let selection = studio.editor_selection();
        studio.history.observe(&mut studio.project, selection.clone(), false);
        studio.edit_drum_rack(track_id, false, |rack| rack.pads[0].gain = 0.25);
        studio.history.observe(&mut studio.project, selection, false);
        let key = studio.instrument_key(track_id).unwrap();
        assert_eq!(studio.drum_rack_handles[&key].params().pads[0].gain, 0.25);
        studio.history_step(false);
        assert_eq!(studio.drum_rack_handles[&key].params().pads[0].gain, 1.0);
    }

    #[test]
    fn routed_pad_solo_follows_source_or_destination_and_preserves_print_boundaries() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.load_native_device(None, DRUM_RACK_BANK);
        let source = studio.selected_track.unwrap();
        let other = source + 10;
        let bus = source + 20;
        let mut second = studio.project.tracks.iter().find(|track| track.id == source).unwrap().clone();
        second.id = other;
        studio.project.tracks.push(second);
        studio.project.tracks.push(Track::new(bus, "snare bus", TrackKind::Group));
        for id in [source, other] {
            studio.project.track_mut(id).unwrap().instrument.as_mut().unwrap()
                .drum_rack.as_mut().unwrap().set_output_track(DrumBank::A, 2, Some(bus));
        }
        let source_track = |project: &Project, id| project.tracks.iter().position(|track| track.id == id).unwrap();
        let source_index = source_track(&studio.project, source);
        let other_index = source_track(&studio.project, other);
        let bus_index = source_track(&studio.project, bus);
        assert!(make_track_print_project(&studio.project, source).unwrap_err().contains("drum pad output"));
        assert!(make_track_print_project(&studio.project, bus).unwrap_err().contains("drum pad output"));
        studio.project.toggle_track_solo(source, false);
        assert!(studio.project.track_audible(&studio.project.tracks[bus_index]));
        assert!(studio.project.drum_pad_output_audible(&studio.project.tracks[source_index], &studio.project.tracks[bus_index]));
        assert!(!studio.project.drum_pad_output_audible(&studio.project.tracks[other_index], &studio.project.tracks[bus_index]));
        studio.project.toggle_track_solo(bus, false);
        assert!(studio.project.drum_pad_output_audible(&studio.project.tracks[source_index], &studio.project.tracks[bus_index]));
        studio.project.tracks[source_index].muted = true;
        assert!(!studio.project.drum_pad_output_audible(&studio.project.tracks[source_index], &studio.project.tracks[bus_index]));
    }

    #[test]
    fn knob_edits_reach_the_handle_without_a_rebuild() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.load_native_device(None, DRUM_RACK_BANK);
        let track_id = studio.selected_track.unwrap();
        let _ = studio.compiled_graph_with_live(true);
        studio.soundfont_rebuild_pending = false;
        studio.edit_drum_rack(track_id, false, |rack| rack.pads[2].tune_st = 5.0);
        assert!(!studio.soundfont_rebuild_pending);
        let handle = &studio.drum_rack_handles[&studio.instrument_key(track_id).unwrap()];
        assert_eq!(handle.params().pads[2].tune_st, 5.0);
    }

    /// The lower-left 3x3 plays from both key maps, every other pad still
    /// plays from the pointer, and a focused text field keeps its keys.
    #[test]
    fn audition_map_plays_pads_and_text_input_keeps_keys() {
        use egui::{Event, Key, Modifiers, PointerButton, RawInput};

        fn key_event(key: Key, pressed: bool) -> Event {
            Event::Key { key, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE }
        }

        fn frame(
            ctx: &egui::Context,
            studio: &mut Studio,
            track: u64,
            text: &mut String,
            text_id: &mut egui::Id,
            events: Vec<Event>,
        ) {
            let _ = ctx.run(RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1400.0, 900.0))),
                modifiers: events.iter().find_map(|event| match event {
                    Event::Key { modifiers, .. } => Some(*modifiers),
                    _ => None,
                }).unwrap_or_default(),
                events,
                ..Default::default()
            }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    studio.draw_drum_rack_device(ui, track);
                    let response = ui.add(
                        egui::TextEdit::singleline(text).id(egui::Id::new("audition-text")),
                    );
                    *text_id = response.id;
                });
            });
        }

        let ctx = eg_test_context();
        let mut studio = Studio::with_sample_rate(48_000);
        studio.load_native_device(None, DRUM_RACK_BANK);
        let track = studio.selected_track.unwrap();
        let mut text = String::new();
        let mut text_id = egui::Id::NULL;
        frame(&ctx, &mut studio, track, &mut text, &mut text_id, vec![]);
        let grid = studio.drum_ui.grid_id.expect("the pad grid is drawn");
        ctx.memory_mut(|memory| memory.request_focus(grid));
        let before = studio.drum_ui.selected_pad;
        frame(&ctx, &mut studio, track, &mut text, &mut text_id, vec![Event::Key {
            key: Key::S, physical_key: None, pressed: true, repeat: false,
            modifiers: Modifiers { ctrl: true, command: true, ..Modifiers::NONE },
        }]);
        assert_eq!(studio.drum_ui.selected_pad, before);
        assert!(studio.drum_ui.keyboard_audition.is_none());
        frame(&ctx, &mut studio, track, &mut text, &mut text_id, vec![key_event(Key::S, false)]);
        // Both nine-key maps reach their pads, and a release ends the note.
        for (pad, _, number, _, letter) in AUDITION_MAP {
            for key in [number, letter] {
                frame(&ctx, &mut studio, track, &mut text, &mut text_id,
                    vec![key_event(key, true)]);
                assert_eq!(studio.drum_ui.selected_pad, pad, "{key:?} plays pad {pad}");
                assert_eq!(studio.drum_ui.keyboard_audition, Some((key, pad)));
                frame(&ctx, &mut studio, track, &mut text, &mut text_id,
                    vec![key_event(key, false)]);
                assert_eq!(studio.drum_ui.keyboard_audition, None, "{key:?} released");
                ctx.memory_mut(|memory| memory.request_focus(grid));
            }
        }
        // The seven remaining pads still answer the pointer.
        for pad in [3, 7, 11, 12, 13, 14, 15] {
            let pos = studio.drum_ui.pad_rects[pad].center();
            frame(&ctx, &mut studio, track, &mut text, &mut text_id,
                vec![Event::PointerMoved(pos)]);
            frame(&ctx, &mut studio, track, &mut text, &mut text_id,
                vec![Event::PointerButton {
                    pos, button: PointerButton::Primary, pressed: true,
                    modifiers: Modifiers::NONE,
                }]);
            assert_eq!(studio.drum_ui.selected_pad, pad, "pad {pad} plays from the pointer");
            frame(&ctx, &mut studio, track, &mut text, &mut text_id,
                vec![Event::PointerButton {
                    pos, button: PointerButton::Primary, pressed: false,
                    modifiers: Modifiers::NONE,
                }]);
        }
        // Tab reaches a pad outside the 3x3 and Enter auditions it.
        ctx.memory_mut(|memory| memory.request_focus(grid));
        frame(&ctx, &mut studio, track, &mut text, &mut text_id, vec![]);
        for _ in 0..4 {
            frame(&ctx, &mut studio, track, &mut text, &mut text_id,
                vec![key_event(Key::Tab, true)]);
        }
        frame(&ctx, &mut studio, track, &mut text, &mut text_id,
            vec![key_event(Key::Enter, true)]);
        assert_eq!(studio.drum_ui.selected_pad, 3, "Enter plays the tab-focused pad");
        frame(&ctx, &mut studio, track, &mut text, &mut text_id,
            vec![key_event(Key::Enter, false)]);
        // A focused text field owns its keys: S types, it does not audition.
        let selected = studio.drum_ui.selected_pad;
        ctx.memory_mut(|memory| memory.request_focus(text_id));
        frame(&ctx, &mut studio, track, &mut text, &mut text_id, vec![]);
        frame(&ctx, &mut studio, track, &mut text, &mut text_id,
            vec![key_event(Key::S, true), Event::Text("s".into())]);
        assert_eq!(text, "s", "the text field receives the key");
        assert_eq!(studio.drum_ui.keyboard_audition, None);
        assert_eq!(studio.drum_ui.selected_pad, selected);
    }

    #[test]
    fn batched_and_split_pad_clicks_count_once_while_held_pointer_does_not() {
        use egui::{Event, PointerButton, Pos2, RawInput};
        let ctx = eg_test_context();
        let mut studio = Studio::with_sample_rate(48_000);
        studio.load_native_device(None, DRUM_RACK_BANK);
        let track = studio.selected_track.unwrap();
        let draw = |studio: &mut Studio, events: Vec<Event>| -> egui::FullOutput {
            ctx.run(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(
                        Pos2::ZERO,
                        Vec2::new(1400.0, 900.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        studio.draw_drum_rack_device(ui, track);
                    });
                },
            )
        };
        let button = |pos: Pos2, pressed: bool| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let _ = draw(&mut studio, vec![]);
        let nav = |studio: &Studio| studio.library.pad_load.selection_nav;

        // Split-frame press then release: exactly one navigation.
        let pad3 = studio.drum_ui.pad_rects[3].center();
        let before = nav(&studio);
        let _ = draw(&mut studio, vec![Event::PointerMoved(pad3)]);
        let _ = draw(&mut studio, vec![button(pad3, true)]);
        assert_eq!(nav(&studio), before + 1, "split press counts once");
        let _ = draw(&mut studio, vec![button(pad3, false)]);
        assert_eq!(nav(&studio), before + 1, "split release does not double count");
        assert_eq!(studio.drum_ui.selected_pad, 3);

        // One-frame batched press+release: clicked() is true while
        // is_pointer_button_down_on() is false; still counts once.
        let pad5 = studio.drum_ui.pad_rects[5].center();
        let before = nav(&studio);
        let _ = draw(
            &mut studio,
            vec![
                Event::PointerMoved(pad5),
                button(pad5, true),
                button(pad5, false),
            ],
        );
        assert_eq!(nav(&studio), before + 1, "batched click counts once");
        assert_eq!(studio.drum_ui.selected_pad, 5);

        // Holding a press across frames is one press, not repeated clicks.
        let before = nav(&studio);
        let _ = draw(&mut studio, vec![Event::PointerMoved(pad5)]);
        let _ = draw(&mut studio, vec![button(pad5, true)]);
        assert_eq!(nav(&studio), before + 1);
        let _ = draw(&mut studio, vec![]);
        let _ = draw(&mut studio, vec![]);
        assert_eq!(nav(&studio), before + 1, "held frames are not clicks");
        let _ = draw(&mut studio, vec![button(pad5, false)]);
        assert_eq!(nav(&studio), before + 1, "release does not recount held press");
    }

    #[test]
    fn explicit_pad_and_bank_selection_advances_navigation_only_on_user_intent() {
        use egui::{Event, Key, PointerButton, Pos2, RawInput};

        fn text_centers(output: &egui::FullOutput, label: &str) -> Vec<Pos2> {
            let mut found = Vec::new();
            let mut stack: Vec<&egui::epaint::Shape> =
                output.shapes.iter().map(|clipped| &clipped.shape).collect();
            while let Some(shape) = stack.pop() {
                match shape {
                    egui::epaint::Shape::Text(text) if text.galley.text() == label => {
                        found.push(text.pos + text.galley.size() / 2.0);
                    }
                    egui::epaint::Shape::Vec(children) => stack.extend(children.iter()),
                    _ => {}
                }
            }
            found
        }

        let ctx = eg_test_context();
        let mut studio = Studio::with_sample_rate(48_000);
        studio.load_native_device(None, DRUM_RACK_BANK);
        let track = studio.selected_track.unwrap();
        let draw = |studio: &mut Studio, events: Vec<Event>| -> egui::FullOutput {
            ctx.run(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(
                        Pos2::ZERO,
                        Vec2::new(1400.0, 900.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        studio.draw_drum_rack_device(ui, track);
                    });
                },
            )
        };
        let button = |pos: Pos2, pressed: bool| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let click = |studio: &mut Studio, pos: Pos2| {
            let _ = draw(studio, vec![Event::PointerMoved(pos)]);
            let _ = draw(studio, vec![button(pos, true)]);
            let _ = draw(studio, vec![button(pos, false)]);
        };

        let _ = draw(&mut studio, vec![]);
        assert_eq!(studio.library.pad_load.selection_nav, 0);
        // Automatic track reset changes bank/pad without being user navigation.
        studio.drum_ui.track = None;
        studio.drum_ui.bank = DrumBank::D;
        studio.drum_ui.selected_pad = 9;
        let output = draw(&mut studio, vec![]);
        assert_eq!(studio.drum_ui.bank, DrumBank::A);
        assert_eq!(studio.drum_ui.selected_pad, 0);
        assert_eq!(
            studio.library.pad_load.selection_nav, 0,
            "automatic reset must not count as explicit navigation"
        );
        let _ = draw(&mut studio, vec![]);
        assert_eq!(studio.library.pad_load.selection_nav, 0);

        // Open the shared bank picker and choose bank D.
        let bank_button = text_centers(&output, "bank A")[0];
        click(&mut studio, bank_button);
        let popup = draw(&mut studio, vec![]);
        let d_items = text_centers(&popup, "bank D");
        assert!(!d_items.is_empty(), "bank picker popup is visible");
        let bank_d = *d_items.iter().max_by(|a, b| a.y.total_cmp(&b.y)).unwrap();
        click(&mut studio, bank_d);
        assert_eq!(studio.drum_ui.bank, DrumBank::D);
        assert_eq!(studio.library.pad_load.selection_nav, 1);
        let output = draw(&mut studio, vec![]);
        assert_eq!(
            studio.library.pad_load.selection_nav, 1,
            "stable frames do not repeat bank navigation"
        );

        // Choose the already-current bank D: an explicit same-value click.
        let bank_button = text_centers(&output, "bank D")[0];
        click(&mut studio, bank_button);
        let popup = draw(&mut studio, vec![]);
        let d_items = text_centers(&popup, "bank D");
        let current_d = *d_items.iter().max_by(|a, b| a.y.total_cmp(&b.y)).unwrap();
        click(&mut studio, current_d);
        assert_eq!(studio.drum_ui.bank, DrumBank::D);
        assert_eq!(studio.library.pad_load.selection_nav, 2);

        // Same-pad pointer press is one navigation; holding the pointer does
        // not emit repeated navigation and release does not double-count it.
        let pad0 = studio.drum_ui.pad_rects[0].center();
        let nav = studio.library.pad_load.selection_nav;
        let _ = draw(&mut studio, vec![Event::PointerMoved(pad0)]);
        let _ = draw(&mut studio, vec![button(pad0, true)]);
        assert_eq!(studio.drum_ui.selected_pad, 0);
        assert_eq!(studio.library.pad_load.selection_nav, nav + 1);
        let _ = draw(&mut studio, vec![]);
        let _ = draw(&mut studio, vec![]);
        assert_eq!(
            studio.library.pad_load.selection_nav,
            nav + 1,
            "holding a pad must not count as repeated user navigation"
        );
        let _ = draw(&mut studio, vec![button(pad0, false)]);
        assert_eq!(studio.library.pad_load.selection_nav, nav + 1);

        // Unpolled away/back: both explicit pad clicks advance navigation even
        // though no poll_factory observes the intermediate state.
        let pad5 = studio.drum_ui.pad_rects[5].center();
        let nav = studio.library.pad_load.selection_nav;
        click(&mut studio, pad5);
        assert_eq!(studio.drum_ui.selected_pad, 5);
        assert_eq!(studio.library.pad_load.selection_nav, nav + 1);
        click(&mut studio, pad0);
        assert_eq!(studio.drum_ui.selected_pad, 0);
        assert_eq!(studio.library.pad_load.selection_nav, nav + 2);

        // Explicit keyboard audition selection is navigation too; release is not.
        let grid = studio.drum_ui.grid_id.expect("pad grid id");
        ctx.memory_mut(|memory| memory.request_focus(grid));
        let _ = draw(&mut studio, vec![]);
        let nav = studio.library.pad_load.selection_nav;
        let key_event = |pressed| Event::Key {
            key: Key::A,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        let _ = draw(&mut studio, vec![key_event(true)]);
        assert_eq!(studio.drum_ui.selected_pad, 4);
        assert_eq!(studio.library.pad_load.selection_nav, nav + 1);
        let _ = draw(&mut studio, vec![key_event(false)]);
        assert_eq!(studio.library.pad_load.selection_nav, nav + 1);
    }

    /// A Library sample lands on the pad where the primary button lifted, on
    /// the real grid: not on a pad reached later in the same frame, not on a
    /// pad under a floating layer, and not for another button's release.
    #[test]
    fn library_sample_drop_lands_only_on_the_visible_release_pad() {
        use egui::{Event, PointerButton, RawInput};
        const FROM: usize = 5;
        const TO: usize = 6;
        let button = |pos: Pos2, button: PointerButton, pressed: bool| Event::PointerButton {
            pos, button, pressed, modifiers: egui::Modifiers::NONE,
        };
        let dropped = SampleRef::File { path: "/nope/dropped.wav".into() };
        for (case, covered, expected) in [
            ("move", false, Some(FROM)),
            ("gone", false, Some(FROM)),
            ("move", true, None),
            ("secondary", false, None),
            ("secondary then primary", false, None),
        ] {
            let ctx = eg_test_context();
            let mut studio = Studio::with_sample_rate(48_000);
            studio.load_native_device(None, DRUM_RACK_BANK);
            let track = studio.selected_track.unwrap();
            let draw = |studio: &mut Studio, cover: Option<Rect>, events: Vec<Event>| {
                ctx.run(RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1400.0, 900.0))),
                    events,
                    ..Default::default()
                }, |ctx| {
                    if let Some(cover) = cover {
                        egui::Area::new(egui::Id::new("pad-drop-cover"))
                            .order(egui::Order::Foreground)
                            .fixed_pos(cover.min)
                            .show(ctx, |ui| {
                                ui.allocate_exact_size(cover.size(), Sense::hover());
                            });
                    }
                    egui::CentralPanel::default().show(ctx, |ui| {
                        studio.draw_drum_rack_device(ui, track);
                    });
                })
            };
            let samples = |studio: &Studio| -> Vec<Option<SampleRef>> {
                studio.project.tracks.iter().find(|candidate| candidate.id == track).unwrap()
                    .instrument.as_ref().unwrap().drum_rack.as_ref().unwrap()
                    .pads.iter().map(|pad| pad.sample.clone()).collect()
            };
            let _ = draw(&mut studio, None, vec![]);
            let _ = draw(&mut studio, None, vec![]);
            let cover = covered.then(|| studio.drum_ui.pad_rects[FROM]);
            let start = Pos2::new(2.0, 2.0);
            let _ = draw(&mut studio, cover, vec![
                Event::PointerMoved(start), button(start, PointerButton::Primary, true),
            ]);
            egui::DragAndDrop::set_payload(&ctx,
                LibraryItem::Sample("/nope/dropped.wav".into()));

            let from = studio.drum_ui.pad_rects[FROM];
            let hover = draw(&mut studio, cover, vec![Event::PointerMoved(from.center())]);
            let outlined = hover.shapes.iter().any(|clipped| matches!(&clipped.shape,
                egui::epaint::Shape::Rect(shape) if shape.rect == from.expand(1.0)
                    && shape.stroke == Stroke::new(2.0_f32, EG_EMBER)));
            assert_eq!(outlined, !covered, "hover outline: {case}, covered {covered}");

            let before = samples(&studio);
            let selected_before = studio.drum_ui.selected_pad;
            let nav_before = studio.library.pad_load.selection_nav;
            let a = studio.drum_ui.pad_rects[FROM].center();
            let b = studio.drum_ui.pad_rects[TO].center();
            let events = match case {
                "move" => vec![button(a, PointerButton::Primary, false), Event::PointerMoved(b)],
                "gone" => vec![button(a, PointerButton::Primary, false), Event::PointerGone],
                "secondary then primary" => vec![
                    button(a, PointerButton::Secondary, true),
                    button(a, PointerButton::Secondary, false),
                    button(a, PointerButton::Primary, false),
                ],
                _ => vec![
                    button(a, PointerButton::Secondary, true),
                    button(a, PointerButton::Secondary, false),
                ],
            };
            let _ = draw(&mut studio, cover, events);
            let mut wanted = before;
            if let Some(pad) = expected {
                wanted[pad] = Some(dropped.clone());
            }
            assert_eq!(studio.drum_ui.selected_pad, expected.unwrap_or(selected_before), "{case}");
            assert_eq!(samples(&studio), wanted, "{case}, covered {covered}");
            assert_eq!(studio.library.pad_load.selection_nav, nav_before + u64::from(expected.is_some()), "{case}");
            if case == "secondary then primary" {
                let _ = draw(&mut studio, None, vec![
                    Event::PointerMoved(b),
                    button(b, PointerButton::Primary, true),
                    button(b, PointerButton::Primary, false),
                ]);
                assert_eq!(studio.drum_ui.selected_pad, TO);
                assert_eq!(studio.library.pad_load.selection_nav, nav_before + 1);
                assert_eq!(samples(&studio), wanted);
            }
        }
    }

    #[test]
    fn pad_editor_sits_beside_wide_and_below_narrow() {
        use egui::RawInput;
        let ctx = eg_test_context();
        let mut studio = Studio::with_sample_rate(48_000);
        studio.load_native_device(None, DRUM_RACK_BANK);
        let track = studio.selected_track.unwrap();
        let draw = |studio: &mut Studio, width: f32| {
            let _ = ctx.run(RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 900.0))),
                ..Default::default()
            }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    studio.draw_drum_rack_device(ui, track);
                });
            });
        };
        draw(&mut studio, 1400.0);
        let pads_right = studio.drum_ui.pad_rects.iter()
            .map(|rect| rect.right()).fold(f32::MIN, f32::max);
        assert!(studio.drum_ui.editor_rect.left() >= pads_right, "editor is beside the pads");
        draw(&mut studio, 520.0);
        let pads_bottom = studio.drum_ui.pad_rects.iter()
            .map(|rect| rect.bottom()).fold(f32::MIN, f32::max);
        assert!(studio.drum_ui.editor_rect.top() >= pads_bottom, "editor stacks below the pads");
    }

    #[test]
    fn drum_rack_project_round_trips_through_save_and_old_projects_still_load() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.load_native_device(None, DRUM_RACK_BANK);
        let track_id = studio.selected_track.unwrap();
        studio.edit_drum_rack(track_id, false, |rack| {
            rack.pads[0].gain = 0.5;
            rack.pads[1].sample = Some(SampleRef::File { path: "kick.wav".into() });
        });
        let text = serde_json::to_string(&studio.project).unwrap();
        let reopened: Project = serde_json::from_str(&text).unwrap();
        assert_eq!(reopened, studio.project);
        // An old project without the new fields still parses.
        let old = r#"{"bank":"GeneralUser.sf2","preset":"Rhodes"}"#;
        let instrument: BuiltinInstrument = serde_json::from_str(old).unwrap();
        assert!(instrument.drum_rack.is_none() && instrument.sampler.is_none());
    }
}

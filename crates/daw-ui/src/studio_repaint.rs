// SPDX-License-Identifier: GPL-3.0-or-later
// When the window draws its next frame. Every delayed request goes through here.
//
// egui starts a delayed frame one predicted frame early. eframe never tells it
// the real frame time, so that is always 1/60 s: a request for 33 ms came after
// 16 ms, and one for 16 ms came at once. `after` adds the time back.

use super::*;

/// Time between frames while the playhead, a meter or a needle moves.
pub(super) const MOTION: Duration = Duration::from_millis(33);
/// The same while nobody looks at the window.
const AWAY: Duration = Duration::from_millis(100);
/// A key press reaches the meters and pad lights through the audio thread, so
/// the window keeps drawing for this long after input.
const SETTLE: Duration = Duration::from_millis(250);
/// How long after a click a second one can make it a double-click.
const SECOND_CLICK: Duration = Duration::from_millis(300);
/// Clicks that can have been made further apart than this stay single. One hole:
/// when the program is held up while the song and the mouse are at rest, no
/// frame was due, and the hold-up looks like rest. Two clicks up to about 1.5 s
/// apart can then still count as a double-click.
const APART: f64 = 0.6;
/// A frame that was due and came later than this was held up.
const HELD_UP: f32 = 0.1;

/// What this frame's requests depend on.
#[derive(Clone, Copy)]
struct Pace {
    live: bool,
    away: bool,
    last_input: f64,
    /// This frame asked for the next one.
    due: bool,
    /// How long before this frame its input can have been made.
    late: f64,
    /// Seconds in which the program was held up since the button last went
    /// down.
    held_up: f64,
    /// The frame of that click, and the earliest time at which its button
    /// went down.
    clicked: f64,
    earliest: Option<f64>,
}

fn pace_id() -> egui::Id {
    egui::Id::new("studio-frame-pace")
}

fn pace(ctx: &egui::Context) -> Pace {
    ctx.data(|data| data.get_temp(pace_id())).unwrap_or(Pace {
        live: false,
        away: false,
        last_input: f64::NEG_INFINITY,
        due: false,
        late: 0.0,
        held_up: 0.0,
        clicked: f64::NEG_INFINITY,
        earliest: None,
    })
}

fn interval(ctx: &egui::Context) -> Duration {
    if pace(ctx).away { AWAY } else { MOTION }
}

/// Start a frame, and ask for the next one while something moves. Call this
/// first, so that the time between two frames counts from start to start.
/// `live`: the playhead or a meter moves. `audio`: input can become sound.
/// `other_window`: a plug-in window is open and may have the focus.
pub(super) fn begin_frame(ctx: &egui::Context, live: bool, audio: bool, other_window: bool) {
    let (now, input, focused, minimized, passed, at_once) = ctx.input(|input| {
        (
            input.time,
            !input.events.is_empty(),
            input.focused,
            input.viewport().minimized == Some(true),
            input.unstable_dt,
            // The real time only if the last frame asked for this one at once,
            // as it does after every event.
            input.stable_dt,
        )
    });
    let before = pace(ctx);
    let last_input = if input { now } else { before.last_input };
    let held_up = passed > HELD_UP && (before.due && !before.away || at_once > HELD_UP);
    let late = f64::from(if held_up { passed } else { passed.min(HELD_UP) });
    let due = live
        || (audio && now - last_input < SETTLE.as_secs_f64())
        || now - before.clicked < SECOND_CLICK.as_secs_f64();
    let pace = Pace {
        live,
        away: minimized || !(focused || other_window),
        last_input,
        due,
        late,
        held_up: before.held_up + if held_up { late } else { 0.0 },
        clicked: before.clicked,
        earliest: before.earliest,
    };
    ctx.data_mut(|data| data.insert_temp(pace_id(), pace));
    if due {
        motion(ctx);
    }
}

/// How long before this frame its input can have been made.
pub(super) fn late(ctx: &egui::Context) -> f64 {
    pace(ctx).late
}

/// The button went down: the time in which a second press can follow starts
/// here. One frame is asked for, so that a hold-up before the release shows.
pub(super) fn note_press(ctx: &egui::Context) {
    let now = ctx.input(|input| input.time);
    let before = pace(ctx);
    let pace = Pace {
        due: true,
        held_up: 0.0,
        earliest: Some(now - before.late),
        ..before
    };
    ctx.data_mut(|data| data.insert_temp(pace_id(), pace));
    motion(ctx);
}

/// A click that a second one can follow. The window keeps drawing until it is
/// too late for that, so that a hold-up shows.
pub(super) fn await_second_click(ctx: &egui::Context) {
    let now = ctx.input(|input| input.time);
    let pace = Pace {
        due: true,
        clicked: now,
        ..pace(ctx)
    };
    ctx.data_mut(|data| data.insert_temp(pace_id(), pace));
    motion(ctx);
}

/// Whether a click of this frame still belongs to the last one, which was
/// good until `deadline`. The time in which the program was held up does not
/// count: what he did meanwhile comes late, all at once. But nobody knows when
/// he did it, so clicks that can be further apart than `APART` stay single: no
/// note is better than one he did not ask for.
pub(super) fn second_click_in_time(ctx: &egui::Context, deadline: f64) -> bool {
    let now = ctx.input(|input| input.time);
    let pace = pace(ctx);
    now - pace.held_up <= deadline && pace.earliest.is_none_or(|earliest| now - earliest <= APART)
}

/// Whether a small detail, a blink or a sway, may move in this frame. Nothing
/// moves by itself while Rusty is idle (the owner's choice, 28 December 2026),
/// so it takes the playhead or a meter, whose frames it shares. A detail never
/// asks for a frame of its own. Nobody sees it in a window that is minimised or
/// behind another one, so there it holds still.
pub(super) fn lively(ctx: &egui::Context) -> bool {
    let pace = pace(ctx);
    pace.live && !pace.away
}

/// Draw again after `delay`, whoever is looking: deadlines, takes and other
/// work that must not wait.
#[track_caller]
pub(super) fn after(ctx: &egui::Context, delay: Duration) {
    let early = ctx.input(|input| Duration::try_from_secs_f32(input.predicted_dt));
    ctx.request_repaint_after(delay.saturating_add(early.unwrap_or_default()));
}

/// The next frame of something that moves on screen.
#[track_caller]
pub(super) fn motion(ctx: &egui::Context) {
    after(ctx, interval(ctx));
}

/// Look again in `every` for a background result or a value on screen. Slower
/// while nobody looks.
#[track_caller]
pub(super) fn poll(ctx: &egui::Context, every: Duration) {
    let every = if pace(ctx).away {
        every.max(AWAY)
    } else {
        every
    };
    after(ctx, every);
}

/// Seconds since the last frame, for meters and needles. egui's `stable_dt` is
/// always 1/60 s after a delayed request, so they would fall at half speed.
pub(super) fn frame_time(ctx: &egui::Context) -> f32 {
    ctx.input(|input| input.unstable_dt).clamp(0.0, 0.25)
}

/// Lets a MIDI input thread wake the window. The thread only rings: egui holds
/// its lock while it prepares a frame, and waiting for that would delay the
/// time stamp of the next note.
#[derive(Clone, Default)]
pub(super) struct UiWake(Arc<std::sync::OnceLock<mpsc::SyncSender<()>>>);

impl UiWake {
    /// Start waking `ctx`. True the first time, when a message may already
    /// have come in unheard.
    pub(super) fn attach(&self, ctx: &egui::Context) -> bool {
        let mut first = false;
        self.0.get_or_init(|| {
            first = true;
            let (ring, rung) = mpsc::sync_channel(1);
            let ctx = ctx.clone();
            std::thread::spawn(move || wake_window(&ctx, &rung));
            ring
        });
        first
    }

    /// Never waits. One ring that is still unheard stands for any number.
    pub(super) fn ring(&self) {
        if let Some(ring) = self.0.get() {
            let _ = ring.try_send(());
        }
    }
}

/// MIDI may control transport or launch a scene. Wake at once for input; pace
/// only the follow-up frames that let its sound reach the meters.
fn wake_window(ctx: &egui::Context, rung: &Receiver<()>) {
    while rung.recv().is_ok() {
        let mut settled = Duration::ZERO;
        while settled < SETTLE {
            after(ctx, Duration::ZERO);
            let pace = interval(ctx);
            match rung.recv_timeout(pace) {
                Ok(()) => settled = Duration::ZERO,
                Err(mpsc::RecvTimeoutError::Timeout) => settled += pace,
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
            }
        }
    }
}

impl Studio {
    pub(super) fn begin_paced_frame(&self, ctx: &egui::Context) {
        let live = self.playing || self.meters.needs_repaint() || !self.meters.master_idle();
        let plugin_window = !self.plugin_editors.is_empty();
        begin_frame(ctx, live, self.driver.is_some(), plugin_window);
        read_clicks(ctx);
    }

    /// The next frame while the transport runs. Takes, a waiting scene and a
    /// held automation value are handled frame by frame, so they keep their
    /// pace in a window nobody looks at.
    pub(super) fn schedule_playback_frame(&self, ctx: &egui::Context) {
        if self.audio_take_present()
            || self.midi_take_present()
            || self.session_performance.is_some()
            || self.pending_performance_scene.is_some()
            || self.automation_gesture.is_some()
        {
            after(ctx, MOTION);
        } else {
            motion(ctx);
        }
    }
}

#[cfg(test)]
#[path = "studio_repaint_tests.rs"]
mod repaint_tests;

// SPDX-License-Identifier: GPL-3.0-or-later
use super::{SessionClock, SessionLaunch};
use crate::beat_effects::RackTimeline;
use crate::graph::{MAX_NODES, Source};
use crate::live_plugin::PluginTransportTimeline;
use daw_core::{TempoMap, TimeSignature};
use std::sync::Arc;

/// A replacement transport clock and optional scene launch, allocated before the
/// renderer. Retired clock owners return to the controller with the packet.
pub struct SessionSceneClockUpdate {
    pub(crate) ticket: u32,
    pub(crate) frame: u64,
    pub(crate) tick: i64,
    pub(crate) launch: Option<SessionLaunch>,
    pub(crate) external: bool,
    pub(crate) sequencer: Option<Box<crate::ArrangementSequencer>>,
    /// Loop bracket in frames of the incoming tempo map, adopted with the
    /// clock so a running loop keeps its musical boundaries.
    pub(crate) loop_range: Option<(u64, u64)>,
    pub(crate) clock: Arc<SessionClock>,
    pub(crate) transport: PluginTransportTimeline,
    pub(crate) modulation_timeline: Arc<RackTimeline>,
    pub(crate) old_clocks: Vec<Arc<SessionClock>>,
    pub(crate) old_transport: Option<PluginTransportTimeline>,
    pub(crate) old_modulation_timelines: Vec<Arc<RackTimeline>>,
    pub(crate) old_clicks: Vec<Source>,
}

impl SessionSceneClockUpdate {
    /// Apply a meter-only change at the next render boundary. The unchanged
    /// tempo preserves the time and phase of all running notes and launches.
    pub fn for_meter(
        map: &TempoMap,
        rate: u32,
        meter: TimeSignature,
        changes: &[(u32, TimeSignature)],
    ) -> Result<Self, &'static str> {
        let mut update = Self::new(0, 0, 0, SessionLaunch::new(0), map, rate, meter, changes)?;
        update.launch = None;
        Ok(update)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn new(
        ticket: u32,
        frame: u64,
        tick: i64,
        launch: SessionLaunch,
        map: &TempoMap,
        rate: u32,
        meter: TimeSignature,
        changes: &[(u32, TimeSignature)],
    ) -> Result<Self, &'static str> {
        let _shared = crate::process::shared_scope();
        Ok(Self {
            ticket,
            frame,
            tick,
            launch: Some(launch),
            external: false,
            sequencer: None,
            loop_range: None,
            clock: Arc::new(SessionClock::with_meter(map, rate, meter, changes)?),
            transport: PluginTransportTimeline::with_meter_changes(rate, map, meter, changes),
            modulation_timeline: Arc::new(
                RackTimeline::new(map, rate, meter, changes)
                    .map_err(|_| "invalid modulation timeline")?,
            ),
            old_clocks: Vec::with_capacity(MAX_NODES),
            old_transport: None,
            old_modulation_timelines: Vec::with_capacity(MAX_NODES),
            old_clicks: Vec::with_capacity(MAX_NODES),
        })
    }
    /// Adopt a prepared musical clock without launching a scene, rebuilding
    /// the graph or replacing its take. Old state rides back in this packet.
    pub fn external(mut self, sequencer: Option<crate::ArrangementSequencer>) -> Self {
        self.external = true;
        self.sequencer = crate::process::shared(|| sequencer.map(Box::new));
        self
    }
    /// Rebase an active Arrangement loop onto the incoming tempo map. The
    /// range is in project frames of that map and takes effect at `frame`.
    pub fn with_loop_range(mut self, loop_range: Option<(u64, u64)>) -> Self {
        self.loop_range = loop_range.filter(|(start, end)| end > start);
        self
    }
}

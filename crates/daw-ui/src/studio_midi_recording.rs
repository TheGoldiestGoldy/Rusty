// SPDX-License-Identifier: GPL-3.0-or-later
// Non-destructive realtime MIDI take capture. Each message is stored at the
// project frame it played at, from the stamp the MIDI input thread gave it
// (`Studio::midi_event_frame`), so UI frame timing does not move notes.
type NoteKey = (u8, u8, Option<Arc<str>>);

// A route may generate several edits. Reserve space for the largest reset
// (128 releases, all effective member lanes and expression/sustain cleanup)
// before admitting any part of the route.
const TAKE_EDIT_LIMIT: usize = 8192;
const TAKE_ROUTE_RESERVE: usize = 160;
const TAKE_COMPACT_INTERVAL: usize = 512;

/// Keep inputs, including apparent duplicates. Removing a rejected predecessor
/// can turn a duplicate into a real point or change a same-tick replacement.
#[derive(Clone)]
enum TakeEdit {
    NoteOn(u8, u8, u8, u64, Arc<str>, Option<u8>),
    NoteOff(u8, u8, u64, Option<Arc<str>>),
    Controller(Option<u8>, ControllerTarget, u16, u64),
    Expression(u8, u8, u16, u64, Arc<str>),
    Prepare(u8, Arc<str>),
    Pressure(u8, u8, u8, u64, Arc<str>),
    Sustain(u8, Arc<str>, Option<u8>, u8),
    ClearSustain(u8, Arc<str>),
    ResetExpression(u8, u64, Arc<str>),
    ResetControllers(u64, u8, Option<u8>),
    Panic(u64, u8, Option<u8>),
    Restore(CapturedMidi, u64),
    ReleaseAll(u64),
    // Ordered placeholder for the callback's emergency silence. Inert on
    // normal delivery, turned into ReleaseAll only if this release is lost.
    ReleaseOnRejection(u64),
}

impl TakeEdit {
    fn apply(&self, take: &mut MidiTake) -> bool {
        match *self {
            Self::NoteOn(ch, note, velocity, frame, ref port, effective) => {
                return take.note_on_from_port_with_channel(
                    ch,
                    note,
                    velocity,
                    frame,
                    Arc::clone(port),
                    effective,
                );
            }
            Self::NoteOff(ch, note, frame, Some(ref port)) => {
                take.note_off_from_port(ch, note, frame, port);
            }
            Self::NoteOff(ch, note, frame, None) => take.note_off(ch, note, frame),
            Self::Controller(Some(ch), target, raw, frame) => {
                take.member_controller(ch, target, raw, frame);
            }
            Self::Controller(None, target, raw, frame) => take.controller(target, raw, frame),
            Self::Expression(ch, kind, value, frame, ref port) => {
                take.member_expression_from_port(ch, kind, value, frame, port);
            }
            Self::Prepare(ch, ref port) => take.prepare_expression_port(ch, port),
            Self::Pressure(ch, note, value, frame, ref port) => {
                take.poly_pressure_from_port(ch, note, value, frame, port);
            }
            Self::Sustain(ch, ref port, effective, value) => {
                take.set_member_sustain(ch, port, effective, value);
            }
            Self::ClearSustain(ch, ref port) => take.clear_member_sustain_port(ch, port),
            Self::ResetExpression(ch, frame, ref port) => {
                take.reset_member_expression_from_port(ch, frame, port);
            }
            Self::ResetControllers(frame, ch, effective) => {
                take.reset_cc121_lanes(frame, ch, effective);
            }
            Self::Panic(frame, ch, effective) => take.reset_panic_lanes(frame, ch, effective),
            Self::Restore(ref event, frame) => return take.capture_message(event.clone(), frame),
            Self::ReleaseAll(frame) => take.release_all_held(frame),
            Self::ReleaseOnRejection(_) => {}
        }
        true
    }
}

#[derive(Clone)]
struct RecordedEdit {
    id: u64,
    status: Option<daw_engine::live_midi::TakeDeliveryStatus>,
    map: Arc<daw_core::TempoMap>,
    edit: TakeEdit,
}

impl RecordedEdit {
    fn replay(&self, take: &mut MidiTake) {
        if take.tempo_map != *self.map {
            take.tempo_map.clone_from(&self.map);
        }
        self.edit.apply(take);
    }
}

#[derive(Clone)]
struct TakeJournal {
    // One settled prefix for the take. It never has a journal of its own.
    settled: MidiTake,
    edits: std::collections::VecDeque<RecordedEdit>,
    since_compaction: usize,
    overflowed: bool,
}

#[derive(Clone)]
struct MidiTake {
    track_id: u64,
    start_tick: i64,
    sample_rate: u32,
    tempo_map: daw_core::TempoMap,
    overdub_clip: Option<u64>,
    timing: Option<RecordingPlan>,
    session_loop_offset: i64,
    session_overdub: Option<Arc<daw_engine::session::SlotMeter>>,
    /// Held notes keyed by (source channel, pitch, input port). Each value is
    /// (start frame, velocity, effective playback member channel).
    held: HashMap<NoteKey, (u64, u8, u8)>,
    expression: HashMap<NoteKey, daw_core::model::NoteExpression>,
    /// Effective member channel assigned to each active (source channel, port)
    /// group, keeping simultaneous port notes independent in playback/export.
    group_channels: HashMap<(u8, Option<Arc<str>>), u8>,
    /// Active source groups whose sustain pedal is currently down. Keeps
    /// controller-only reservations until pedal-up, matching live routing.
    group_sustain: std::collections::HashSet<(u8, Option<Arc<str>>)>,
    mpe_enabled: bool,
    mpe_pitch: [u16; 16],
    mpe_pressure: [u8; 16],
    mpe_timbre: [u8; 16],
    /// Input port that currently owns each member channel's live snapshot.
    mpe_port: [Option<Arc<str>>; 16],
    /// Independent member-channel expression snapshots per input port.
    port_states: HashMap<(u8, Arc<str>), (u16, u8, u8)>,
    notes: Vec<MidiNote>,
    /// Pitch bend, mod wheel, sustain, other CCs and aftertouch, as played.
    controllers: std::collections::BTreeMap<ControllerTarget, ControllerLane>,
    /// Recorded member-channel ordinary controllers (notably sustain) kept
    /// on their effective playback channel instead of collapsing to master.
    member_controllers: std::collections::BTreeMap<(u8, ControllerTarget), ControllerLane>,
    journal: Option<Box<TakeJournal>>,
    delivery_status: Option<daw_engine::live_midi::TakeDeliveryStatus>,
}

impl MidiTake {
    fn new(
        track_id: u64,
        start_frame: u64,
        sample_rate: u32,
        tempo_map: daw_core::TempoMap,
    ) -> Self {
        let start_tick = tick_at_project_frame(&tempo_map, sample_rate, start_frame);
        Self {
            track_id,
            start_tick,
            sample_rate,
            tempo_map,
            overdub_clip: None,
            timing: None,
            session_loop_offset: 0,
            session_overdub: None,
            held: HashMap::new(),
            expression: HashMap::new(),
            group_channels: HashMap::new(),
            group_sustain: std::collections::HashSet::new(),
            mpe_enabled: false,
            mpe_pitch: [8192; 16],
            mpe_pressure: [0; 16],
            mpe_timbre: [64; 16],
            mpe_port: std::array::from_fn(|_| None),
            port_states: HashMap::new(),
            notes: Vec::new(),
            controllers: Default::default(),
            member_controllers: Default::default(),
            journal: None,
            delivery_status: None,
        }
    }

    fn begin_take_delivery(
        &mut self,
        id: u64,
        registry: Option<&Arc<daw_engine::live_midi::LiveDeliveryRejections>>,
    ) -> bool {
        self.delivery_status = None;
        if self.journal.as_ref().is_some_and(|journal| {
            journal.since_compaction >= TAKE_COMPACT_INTERVAL
                || journal.edits.len() + TAKE_ROUTE_RESERVE > TAKE_EDIT_LIMIT
        }) {
            // A delayed callback can still reject the oldest edit. Never
            // overwrite it to make room; use the existing input-overflow path.
            self.rollback_deliveries(&[]);
            if self.journal.as_ref().is_some_and(|journal| {
                journal.overflowed || journal.edits.len() + TAKE_ROUTE_RESERVE > TAKE_EDIT_LIMIT
            }) {
                return false;
            }
        }
        if id != 0 {
            self.delivery_status = registry.map(|registry| registry.track_take(id));
        }
        true
    }

    fn record_take_edit(&mut self, id: u64, edit: TakeEdit) -> bool {
        if self.journal.is_none() {
            if id == 0 {
                return edit.apply(self);
            }
            let mut settled = self.clone();
            settled.delivery_status = None;
            self.journal = Some(Box::new(TakeJournal {
                settled,
                edits: Default::default(),
                since_compaction: 0,
                overflowed: false,
            }));
        }
        // Include untagged keyboard and recovery changes in the suffix so
        // replaying an older rejection cannot lose them.
        let journal = self.journal.as_mut().expect("initialized above");
        if journal.edits.len() == TAKE_EDIT_LIMIT {
            // Defensive guard for recovery edits outside normal route admission.
            journal.overflowed = true;
            return false;
        }
        let map = journal
            .edits
            .back()
            .filter(|previous| *previous.map == self.tempo_map)
            .map_or_else(
                || Arc::new(self.tempo_map.clone()),
                |previous| Arc::clone(&previous.map),
            );
        let status = if id == 0 {
            None
        } else {
            self.delivery_status.clone()
        };
        journal.edits.push_back(RecordedEdit {
            id,
            status,
            map,
            edit: edit.clone(),
        });
        journal.since_compaction += 1;
        edit.apply(self)
    }

    fn rollback_delivery(&mut self, delivery_id: u64) -> bool {
        self.rollback_deliveries(&[delivery_id])
    }

    fn rollback_deliveries(&mut self, delivery_ids: &[u64]) -> bool {
        let Some(mut journal) = self.journal.take() else {
            return false;
        };
        let rejected: std::collections::HashSet<_> = delivery_ids.iter().copied().collect();
        let before = journal.edits.len();
        journal.since_compaction = 0;
        let mut settled_prefix = 0;
        let mut pending = false;
        let mut outcomes = HashMap::new();
        let mut recovered_release = false;
        journal.edits.retain_mut(|entry| {
            let outcome = if entry.id == 0 {
                Some(true)
            } else if rejected.contains(&entry.id) {
                Some(false)
            } else {
                // A rejection arriving during reconciliation must not split
                // a transaction into a retained half and a discarded half.
                *outcomes.entry(entry.id).or_insert_with(|| {
                    entry.status.as_ref().and_then(|status| status.outcome())
                })
            };
            if outcome == Some(false)
                && let TakeEdit::ReleaseOnRejection(frame) = entry.edit
            {
                entry.edit = TakeEdit::ReleaseAll(frame);
                entry.status = None;
                entry.id = 0;
                recovered_release = true;
                if !pending {
                    settled_prefix += 1;
                }
                return true;
            }
            match outcome {
                Some(false) => return false,
                None => pending = true,
                Some(true) if !pending => settled_prefix += 1,
                Some(true) => {}
            }
            true
        });
        let changed = recovered_release || journal.edits.len() != before;
        // Only a contiguous accepted prefix may become irreversible. Preserve
        // subsequent inputs in their original order, even after a later ID
        // settled first or several updates collapsed onto the same point.
        for entry in journal.edits.drain(..settled_prefix) {
            entry.replay(&mut journal.settled);
        }
        if changed {
            let mut rebuilt = journal.settled.clone();
            for entry in &journal.edits {
                entry.replay(&mut rebuilt);
            }
            rebuilt.tempo_map = self.tempo_map.clone();
            rebuilt.delivery_status = self.delivery_status.take();
            *self = rebuilt;
        }
        self.journal = Some(journal);
        changed
    }

    /// A CC121 Reset All Controllers is an instantaneous return of every
    /// applicable ordinary lane that had moved. Anchor the previous value one
    /// tick earlier as a hold and put the rest on the reset frame so later
    /// replay cannot ramp toward neutral ahead of the gesture.
    fn reset_lane_at(lane: &mut ControllerLane, target: ControllerTarget, rest: u16, tick: i64) {
        let Some(last) = lane.points.last().copied() else {
            return;
        };
        if target.to_raw(last.value) == rest {
            return;
        }
        if last.time.ticks() < tick {
            if tick > 0 {
                lane.set_point(tick - 1, last.value, true);
            }
            lane.set_point(tick, target.from_raw(rest), true);
        } else {
            // A controller already recorded at the reset frame is replaced by
            // the instantaneous final state at that frame.
            lane.set_point(tick, target.from_raw(rest), true);
        }
    }

    fn recorded_controller_rest(target: ControllerTarget) -> u16 {
        match target {
            ControllerTarget::PitchBend => 8192,
            ControllerTarget::ChannelPressure => 0,
            ControllerTarget::Cc(7) => 100,
            ControllerTarget::Cc(10) => 64,
            ControllerTarget::Cc(11) => 127,
            ControllerTarget::Cc(daw_core::controllers::CC_SUSTAIN) => 0,
            ControllerTarget::Cc(74) => 64,
            ControllerTarget::Cc(_) => 0,
        }
    }

    fn reset_member_controller_lanes_for(&mut self, effective: u8, tick: i64) {
        let targets: Vec<ControllerTarget> = self
            .member_controllers
            .keys()
            .filter(|(channel, _)| *channel == effective)
            .map(|(_, target)| *target)
            .collect();
        for target in targets {
            if let Some(lane) = self.member_controllers.get_mut(&(effective, target)) {
                Self::reset_lane_at(lane, target, Self::recorded_controller_rest(target), tick);
            }
        }
    }

    /// Record the ordinary lanes touched by a live CC121 Reset All
    /// Controllers. This matches the live controller rests exactly: CC7, CC10
    /// and other ordinary controllers are deliberately preserved.
    fn reset_cc121_lanes(&mut self, frame: u64, channel: u8, effective: Option<u8>) {
        if self.timing.is_some_and(|plan| {
            !plan.includes(frame)
                || plan
                    .end
                    .is_some_and(|end| self.ticks_at(frame) >= self.ticks_at(end))
        }) {
            return;
        }
        let tick = self.ticks_at(frame);
        let resets = [
            (ControllerTarget::PitchBend, 8192_u16),
            (ControllerTarget::ChannelPressure, 0),
            (ControllerTarget::Cc(daw_core::controllers::CC_MOD_WHEEL), 0),
            (
                ControllerTarget::Cc(daw_core::controllers::CC_EXPRESSION),
                127,
            ),
            (ControllerTarget::Cc(daw_core::controllers::CC_SUSTAIN), 0),
        ];
        if self.mpe_enabled && channel > 0 {
            let effective = effective.unwrap_or(channel);
            if !(1..16).contains(&effective) {
                return;
            }
            for (target, rest) in resets {
                if let Some(lane) = self.member_controllers.get_mut(&(effective, target)) {
                    Self::reset_lane_at(lane, target, rest, tick);
                }
            }
            if let Some(lane) = self
                .member_controllers
                .get_mut(&(effective, ControllerTarget::Cc(74)))
            {
                Self::reset_lane_at(lane, ControllerTarget::Cc(74), 64, tick);
            }
            return;
        }
        for (target, rest) in resets {
            if let Some(lane) = self.controllers.get_mut(&target) {
                Self::reset_lane_at(lane, target, rest, tick);
            }
        }
    }

    /// Record the expanded controller rests of a channel panic / All Notes Off,
    /// which resets every tracked ordinary member controller as well.
    fn reset_panic_lanes(&mut self, frame: u64, channel: u8, effective: Option<u8>) {
        if self.timing.is_some_and(|plan| {
            !plan.includes(frame)
                || plan
                    .end
                    .is_some_and(|end| self.ticks_at(frame) >= self.ticks_at(end))
        }) {
            return;
        }
        let tick = self.ticks_at(frame);
        let mut resets = vec![
            (ControllerTarget::PitchBend, 8192_u16),
            (ControllerTarget::ChannelPressure, 0),
            (ControllerTarget::Cc(daw_core::controllers::CC_MOD_WHEEL), 0),
            (
                ControllerTarget::Cc(daw_core::controllers::CC_EXPRESSION),
                127,
            ),
            (ControllerTarget::Cc(daw_core::controllers::CC_SUSTAIN), 0),
            (ControllerTarget::Cc(7), 100),
            (ControllerTarget::Cc(10), 64),
        ];
        if channel == 0 || !self.mpe_enabled {
            if channel > 0 {
                resets.push((ControllerTarget::Cc(74), 64));
            }
            for &(target, rest) in &resets {
                if let Some(lane) = self.controllers.get_mut(&target) {
                    Self::reset_lane_at(lane, target, rest, tick);
                }
            }
            let extras: Vec<ControllerTarget> = self
                .controllers
                .keys()
                .filter(|target| {
                    !resets.iter().any(|(listed, _)| listed == *target)
                        && **target != ControllerTarget::Cc(74)
                })
                .copied()
                .collect();
            for target in extras {
                if let Some(lane) = self.controllers.get_mut(&target) {
                    Self::reset_lane_at(lane, target, Self::recorded_controller_rest(target), tick);
                }
            }
            return;
        }
        // MPE member panics reset that member's ordinary lanes (including
        // sustain and every tracked CC7/CC10/other controller), never master
        // lanes.
        let effective = effective.unwrap_or(channel);
        if !(1..16).contains(&effective) {
            return;
        }
        self.reset_member_controller_lanes_for(effective, tick);
    }

    fn reset_member_lanes_effective(&mut self, effective: u8, frame: u64) {
        if !(1..16).contains(&effective)
            || self.timing.is_some_and(|plan| {
                !plan.includes(frame)
                    || plan
                        .end
                        .is_some_and(|end| self.ticks_at(frame) >= self.ticks_at(end))
            })
        {
            return;
        }
        let tick = self.ticks_at(frame);
        self.reset_member_controller_lanes_for(effective, tick);
    }

    /// Record one controller message at its arrival frame. Repeats of the
    /// same value are dropped; switches (sustain) hold as steps, continuous
    /// controllers ramp between the recorded points.
    fn controller(&mut self, target: ControllerTarget, raw: u16, frame: u64) {
        self.controller_internal(target, raw, frame, false);
    }

    /// Synthetic ownership restoration is instantaneous: hold the previous
    /// value at its existing breakpoint until the transition tick, then step.
    fn controller_discontinuous(&mut self, target: ControllerTarget, raw: u16, frame: u64) {
        self.controller_internal(target, raw, frame, true);
    }

    fn controller_internal(
        &mut self,
        target: ControllerTarget,
        raw: u16,
        frame: u64,
        discontinuous: bool,
    ) {
        if self.timing.is_some_and(|plan| {
            !plan.includes(frame)
                || plan
                    .end
                    .is_some_and(|end| self.ticks_at(frame) >= self.ticks_at(end))
        }) {
            return;
        }
        if let ControllerTarget::Cc(cc) = target
            && matches!(cc, 0 | 6 | 32 | 38 | 96..=101 | 120..=127)
        {
            return;
        }
        let tick = self.ticks_at(frame);
        let lane = self.controllers.entry(target).or_insert_with(|| {
            let mut lane = ControllerLane::new(target);
            lane.start_at_first = true;
            lane
        });
        let value = target.from_raw(raw);
        if !discontinuous && Self::controller_duplicate(lane, tick, value) {
            return;
        }
        if discontinuous {
            Self::hold_before_discontinuity(lane, tick);
        }
        let step =
            discontinuous || target == ControllerTarget::Cc(daw_core::controllers::CC_SUSTAIN);
        lane.set_point_with_discontinuity(tick, value, step, discontinuous);
    }

    fn hold_before_discontinuity(lane: &mut ControllerLane, tick: i64) {
        if let Some(previous) = lane
            .points
            .iter_mut()
            .rev()
            .find(|point| point.time.ticks() < tick)
        {
            previous.step = true;
        }
    }

    /// True when inserting `value` at `tick` changes no sample. A delayed
    /// message earlier than the recorded tail must compare with the state
    /// before its own tick, never with the last (later) point.
    fn controller_duplicate(lane: &ControllerLane, tick: i64, value: f32) -> bool {
        if let Some(existing) = lane.points.iter().find(|point| point.time.ticks() == tick) {
            return existing.value == value;
        }
        lane.points
            .iter()
            .rev()
            .find(|point| point.time.ticks() < tick)
            .is_some_and(|point| point.value == value)
    }

    fn member_controller(&mut self, channel: u8, target: ControllerTarget, raw: u16, frame: u64) {
        self.member_controller_with(channel, target, raw, frame, false, false);
    }

    fn member_controller_restore(
        &mut self,
        channel: u8,
        target: ControllerTarget,
        raw: u16,
        frame: u64,
    ) {
        self.member_controller_with(channel, target, raw, frame, false, true);
    }

    /// `preserve_ownership_tail` keeps post-key-release expression as a
    /// channel-tagged gesture even when the previous lane point already holds
    /// the same value: an intervening note on the same effective channel can
    /// have reset the instrument's actual timbre/pressure/bend in between.
    fn member_controller_with(
        &mut self,
        channel: u8,
        target: ControllerTarget,
        raw: u16,
        frame: u64,
        preserve_ownership_tail: bool,
        discontinuous: bool,
    ) {
        if !self.mpe_enabled || !(1..16).contains(&channel) {
            if discontinuous {
                self.controller_discontinuous(target, raw, frame);
            } else {
                self.controller(target, raw, frame);
            }
            return;
        }
        if self.timing.is_some_and(|plan| {
            !plan.includes(frame)
                || plan
                    .end
                    .is_some_and(|end| self.ticks_at(frame) >= self.ticks_at(end))
        }) {
            return;
        }
        if let ControllerTarget::Cc(cc) = target
            && matches!(cc, 0 | 6 | 32 | 38 | 96..=101 | 120..=127)
        {
            return;
        }
        let tick = self.ticks_at(frame);
        let lane = self
            .member_controllers
            .entry((channel, target))
            .or_insert_with(|| {
                let mut lane = ControllerLane::new(target);
                lane.midi_channel = Some(channel);
                lane.start_at_first = true;
                lane
            });
        let value = target.from_raw(raw);
        if !preserve_ownership_tail
            && !discontinuous
            && Self::controller_duplicate(lane, tick, value)
        {
            return;
        }
        if discontinuous {
            Self::hold_before_discontinuity(lane, tick);
        }
        let step =
            discontinuous || target == ControllerTarget::Cc(daw_core::controllers::CC_SUSTAIN);
        lane.set_point_with_discontinuity(tick, value, step, discontinuous);
    }

    fn ticks_at(&self, frame: u64) -> i64 {
        tick_at_project_frame(&self.tempo_map, self.sample_rate, frame)
            .saturating_sub(self.start_tick)
            .max(0)
    }

    /// Associate a member channel's live snapshot with an input port. Each
    /// port keeps its own channel state; a port that has never owned this
    /// channel starts neutral instead of inheriting another controller.
    fn prepare_expression_port(&mut self, channel: u8, port: &Arc<str>) {
        if !self.mpe_enabled || !(1..16).contains(&channel) {
            return;
        }
        let index = usize::from(channel);
        if let Some(owner) = self.mpe_port[index].clone()
            && owner.as_ref() != port.as_ref()
        {
            // Preserve the outgoing owner's latest live snapshot before the
            // shared arrays are repurposed for another port.
            self.port_states.insert(
                (channel, owner),
                (
                    self.mpe_pitch[index],
                    self.mpe_pressure[index],
                    self.mpe_timbre[index],
                ),
            );
        }
        let key = (channel, Arc::clone(port));
        let state = if let Some(state) = self.port_states.get(&key).copied() {
            state
        } else {
            let state = match &self.mpe_port[index] {
                None => (
                    self.mpe_pitch[index],
                    self.mpe_pressure[index],
                    self.mpe_timbre[index],
                ),
                Some(owner) if owner.as_ref() == port.as_ref() => (
                    self.mpe_pitch[index],
                    self.mpe_pressure[index],
                    self.mpe_timbre[index],
                ),
                Some(_) => (8192, 0, 64),
            };
            self.port_states.insert(key, state);
            state
        };
        self.mpe_port[index] = Some(Arc::clone(port));
        self.mpe_pitch[index] = state.0;
        self.mpe_pressure[index] = state.1;
        self.mpe_timbre[index] = state.2;
    }

    fn seed_port_snapshots(&mut self, snapshots: impl IntoIterator<Item = MidiSnapshotSeed>) {
        if !self.mpe_enabled {
            return;
        }
        for (port, channel, state) in snapshots {
            if channel < 16 {
                self.port_states.insert((channel, port), state);
            }
        }
    }

    fn store_port_snapshot(&mut self, channel: u8, port: &Arc<str>) {
        if !self.mpe_enabled || !(1..16).contains(&channel) {
            return;
        }
        let index = usize::from(channel);
        self.port_states.insert(
            (channel, Arc::clone(port)),
            (
                self.mpe_pitch[index],
                self.mpe_pressure[index],
                self.mpe_timbre[index],
            ),
        );
    }

    fn append_curve_reset(
        points: &mut Vec<daw_core::model::NoteExpressionPoint>,
        tick: i64,
        neutral: u16,
    ) {
        if points.is_empty() {
            return;
        }
        if tick > 0
            && let Some(before) = points
                .iter()
                .rfind(|point| point.tick < tick)
                .map(|point| point.value)
        {
            // Anchor the old value one tick before reset so linear
            // interpolation cannot slide toward neutral beforehand.
            daw_core::model::push_note_expression_point(points, tick - 1, before);
        }
        daw_core::model::push_note_expression_point(points, tick, neutral);
    }

    fn reset_curve(expression: &mut daw_core::model::NoteExpression, tick: i64) {
        Self::append_curve_reset(&mut expression.pitch, tick, 8192);
        Self::append_curve_reset(&mut expression.pressure, tick, 0);
        Self::append_curve_reset(&mut expression.timbre, tick, 64);
    }

    fn reset_member_expression_for(&mut self, channel: u8, frame: u64, port: Option<&Arc<str>>) {
        if channel >= 16 {
            return;
        }
        let index = usize::from(channel);
        self.mpe_pitch[index] = 8192;
        self.mpe_pressure[index] = 0;
        self.mpe_timbre[index] = 64;
        match port {
            Some(port) => {
                if self.mpe_enabled {
                    self.port_states
                        .insert((channel, Arc::clone(port)), (8192, 0, 64));
                    self.mpe_port[index] = Some(Arc::clone(port));
                }
            }
            None => {
                for ((stored_channel, _), state) in &mut self.port_states {
                    if *stored_channel == channel {
                        *state = (8192, 0, 64);
                    }
                }
                self.mpe_port[index] = None;
            }
        }
        if self.timing.is_some_and(|plan| !plan.includes(frame)) {
            return;
        }
        let tick = self.ticks_at(frame);
        let held: Vec<_> = self
            .held
            .iter()
            .filter(|((holder, _pitch, owner), (start, _, _))| {
                *holder == channel
                    && frame >= *start
                    && port.is_none_or(|port| {
                        owner
                            .as_ref()
                            .is_some_and(|saved| saved.as_ref() == port.as_ref())
                    })
            })
            .map(|(key, (start, _, _))| (key.clone(), self.ticks_at(*start)))
            .collect();
        for (key, start_tick) in held {
            if let Some(expression) = self.expression.get_mut(&key) {
                Self::reset_curve(expression, tick.saturating_sub(start_tick));
            }
        }
    }

    /// CC121/panic resets member expression in the worker; record neutral
    /// points on held member notes and neutralize future snapshots.
    fn reset_member_expression(&mut self, channel: u8, frame: u64) {
        self.reset_member_expression_for(channel, frame, None);
    }

    fn reset_member_expression_from_port(&mut self, channel: u8, frame: u64, port: &Arc<str>) {
        if self.mpe_enabled && (1..16).contains(&channel) {
            self.prepare_expression_port(channel, port);
        }
        self.reset_member_expression_for(channel, frame, Some(port));
    }

    fn group_has_held(&self, channel: u8, port: &Option<Arc<str>>) -> bool {
        self.held.keys().any(|(ch, _, owner)| {
            *ch == channel
                && match (owner, port) {
                    (Some(a), Some(b)) => a.as_ref() == b.as_ref(),
                    (None, None) => true,
                    _ => false,
                }
        })
    }

    fn release_idle_group(&mut self, channel: u8, port: &Option<Arc<str>>) {
        let key = (channel, port.clone());
        if !self.group_has_held(channel, port) && !self.group_sustain.contains(&key) {
            self.group_channels.remove(&key);
        }
    }

    fn set_member_sustain(
        &mut self,
        source_channel: u8,
        port: &Arc<str>,
        effective: Option<u8>,
        value: u8,
    ) {
        if !self.mpe_enabled || !(1..16).contains(&source_channel) {
            return;
        }
        let key = (source_channel, Some(Arc::clone(port)));
        if value >= 64 {
            self.group_sustain.insert(key.clone());
            if let Some(effective) = effective.filter(|effective| (1..16).contains(effective)) {
                self.group_channels.insert(key, effective);
            }
        } else {
            self.group_sustain.remove(&key);
            self.release_idle_group(source_channel, &key.1);
        }
    }

    fn clear_member_sustain_port(&mut self, source_channel: u8, port: &Arc<str>) {
        let key = (source_channel, Some(Arc::clone(port)));
        self.group_sustain.remove(&key);
        self.release_idle_group(source_channel, &key.1);
    }

    fn capture_member_effective(
        &mut self,
        channel: u8,
        port: &Arc<str>,
        hint: Option<u8>,
    ) -> Option<u8> {
        if !(1..16).contains(&channel) {
            return Some(channel);
        }
        let key = (channel, Some(Arc::clone(port)));
        if let Some(effective) = hint.filter(|effective| (1..16).contains(effective)) {
            if self.group_has_held(channel, &key.1) || self.group_sustain.contains(&key) {
                self.group_channels.insert(key, effective);
            }
            return Some(effective);
        }
        if let Some(effective) = self.group_channels.get(&key).copied() {
            return Some(effective);
        }
        self.allocate_channel(channel, &key.1)
    }

    fn session_overdub_valid(&self) -> bool {
        self.session_overdub
            .as_ref()
            .and_then(|meter| meter.first_overdub_change())
            .is_none_or(|frame| {
                self.timing
                    .and_then(|plan| plan.end)
                    .is_some_and(|end| frame >= end)
            })
    }

    fn allocate_channel(&mut self, channel: u8, port: &Option<Arc<str>>) -> Option<u8> {
        if !(1..16).contains(&channel) {
            return Some(channel);
        }
        let group = (channel, port.clone());
        if let Some(&effective) = self.group_channels.get(&group) {
            return Some(effective);
        }
        let used: Vec<u8> = self.group_channels.values().copied().collect();
        let effective = if !used.contains(&channel) {
            channel
        } else {
            (1..16).find(|candidate| !used.contains(candidate))?
        };
        self.group_channels.insert(group, effective);
        Some(effective)
    }

    #[cfg(test)]
    fn note_on_with_port(
        &mut self,
        channel: u8,
        pitch: u8,
        velocity: u8,
        frame: u64,
        port: Option<Arc<str>>,
    ) -> bool {
        self.note_on_with_port_channel(channel, pitch, velocity, frame, port, None)
    }

    fn note_on_with_port_channel(
        &mut self,
        channel: u8,
        pitch: u8,
        velocity: u8,
        frame: u64,
        port: Option<Arc<str>>,
        routed_channel: Option<u8>,
    ) -> bool {
        if self.timing.is_some_and(|plan| {
            !plan.includes(frame)
                || plan
                    .end
                    .is_some_and(|end| self.ticks_at(frame) >= self.ticks_at(end))
        }) {
            return true;
        }
        let key: NoteKey = (channel, pitch, port.clone());
        self.note_off_key(&key, frame);
        let effective = if self.mpe_enabled && (1..16).contains(&channel) {
            match routed_channel {
                Some(effective) if (1..16).contains(&effective) => {
                    if let Some(port) = &port {
                        self.group_channels
                            .insert((channel, Some(Arc::clone(port))), effective);
                    }
                    effective
                }
                Some(_) => return false,
                None => match self.allocate_channel(channel, &port) {
                    Some(effective) => effective,
                    None => return false,
                },
            }
        } else {
            channel
        };
        self.held.insert(key.clone(), (frame, velocity, effective));
        if self.mpe_enabled && (1..16).contains(&channel) {
            use daw_core::model::{NoteExpression, NoteExpressionPoint};
            let index = usize::from(channel);
            self.expression.insert(
                key,
                NoteExpression {
                    channel: Some(effective),
                    pitch: vec![NoteExpressionPoint {
                        tick: 0,
                        value: self.mpe_pitch[index],
                    }],
                    pressure: vec![NoteExpressionPoint {
                        tick: 0,
                        value: u16::from(self.mpe_pressure[index]),
                    }],
                    timbre: vec![NoteExpressionPoint {
                        tick: 0,
                        value: u16::from(self.mpe_timbre[index]),
                    }],
                },
            );
        }
        true
    }

    #[cfg(test)]
    fn note_on(&mut self, channel: u8, pitch: u8, velocity: u8, frame: u64) {
        self.note_on_with_port(channel, pitch, velocity, frame, None);
    }

    #[cfg(test)]
    fn poly_pressure(&mut self, channel: u8, pitch: u8, value: u8, frame: u64) -> bool {
        self.poly_pressure_for_port(channel, pitch, value, frame, None)
    }

    fn poly_pressure_from_port(
        &mut self,
        channel: u8,
        pitch: u8,
        value: u8,
        frame: u64,
        port: &Arc<str>,
    ) -> bool {
        self.poly_pressure_for_port(channel, pitch, value, frame, Some(Arc::clone(port)))
    }

    fn poly_pressure_for_port(
        &mut self,
        channel: u8,
        pitch: u8,
        value: u8,
        frame: u64,
        port: Option<Arc<str>>,
    ) -> bool {
        let member = channel > 0;
        if member && !self.mpe_enabled {
            return false;
        }
        let key: NoteKey = (channel, pitch, port);
        let Some((start, _, _)) = self.held.get(&key).copied() else {
            return false;
        };
        if frame < start || self.timing.is_some_and(|plan| !plan.includes(frame)) {
            return false;
        }
        let tick = self.ticks_at(frame).saturating_sub(self.ticks_at(start));
        let points = &mut self
            .expression
            .entry(key)
            .or_insert_with(|| daw_core::model::NoteExpression {
                channel: member.then_some(channel),
                ..Default::default()
            })
            .pressure;
        daw_core::model::push_note_expression_point(points, tick, u16::from(value.min(127)))
    }

    /// Record a member-channel gesture for every note currently held there.
    #[cfg(test)]
    fn member_expression(&mut self, channel: u8, kind: u8, value: u16, frame: u64) {
        self.apply_member_expression(channel, kind, value, frame, None);
    }

    fn member_expression_from_port(
        &mut self,
        channel: u8,
        kind: u8,
        value: u16,
        frame: u64,
        port: &Arc<str>,
    ) {
        if self.mpe_enabled && (1..16).contains(&channel) {
            self.prepare_expression_port(channel, port);
        }
        self.apply_member_expression(channel, kind, value, frame, Some(port));
    }

    fn apply_member_expression(
        &mut self,
        channel: u8,
        kind: u8,
        value: u16,
        frame: u64,
        port: Option<&Arc<str>>,
    ) {
        if !self.mpe_enabled || !(1..16).contains(&channel) {
            return;
        }
        let value = if kind == 0 {
            value.min(16_383)
        } else {
            value.min(127)
        };
        let index = usize::from(channel);
        match kind {
            0 => self.mpe_pitch[index] = value.min(16_383),
            1 => self.mpe_pressure[index] = value.min(127) as u8,
            2 => self.mpe_timbre[index] = value.min(127) as u8,
            _ => return,
        }
        if let Some(port) = port {
            self.store_port_snapshot(channel, port);
        }
        if self.timing.is_some_and(|plan| !plan.includes(frame)) {
            return;
        }
        let tick = self.ticks_at(frame);
        let held: Vec<_> = self
            .held
            .iter()
            .filter(|((ch, _pitch, owner), (start, _, _))| {
                *ch == channel
                    && frame >= *start
                    && port.is_none_or(|port| {
                        owner
                            .as_ref()
                            .is_some_and(|saved| saved.as_ref() == port.as_ref())
                    })
            })
            .map(|(key, (start, _, _))| (key.clone(), self.ticks_at(*start)))
            .collect();
        for (key, start_tick) in held {
            let Some(expression) = self.expression.get_mut(&key) else {
                continue;
            };
            let points = match kind {
                0 => &mut expression.pitch,
                1 => &mut expression.pressure,
                _ => &mut expression.timbre,
            };
            daw_core::model::push_note_expression_point(
                points,
                tick.saturating_sub(start_tick),
                value,
            );
        }
        // A pedal-held member voice keeps sounding after its physical key is
        // released. Record later expression as channel-tagged controller
        // events so replay/export never extend the key gate.
        let Some(port) = port else {
            return;
        };
        let has_held = self.held.keys().any(|(ch, _, owner)| {
            *ch == channel
                && owner
                    .as_ref()
                    .is_some_and(|saved| saved.as_ref() == port.as_ref())
        });
        if has_held {
            return;
        }
        let group = (channel, Some(Arc::clone(port)));
        if !self.group_sustain.contains(&group) {
            return;
        }
        let Some(effective) = self.group_channels.get(&group).copied() else {
            return;
        };
        let target = match kind {
            0 => ControllerTarget::PitchBend,
            1 => ControllerTarget::ChannelPressure,
            _ => ControllerTarget::Cc(74),
        };
        self.member_controller_with(effective, target, value, frame, true, false);
    }

    fn note_off_key(&mut self, key: &NoteKey, frame: u64) {
        let Some((start, velocity, _effective)) = self.held.remove(key) else {
            return;
        };
        let (channel, pitch, owner) = key;
        let active = self
            .held
            .keys()
            .any(|(ch, _, port)| *ch == *channel && *port == *owner);
        if !active && !self.group_sustain.contains(&(*channel, owner.clone())) {
            self.group_channels.remove(&(*channel, owner.clone()));
        }
        let start_tick = self.ticks_at(start);
        let end_tick = self.ticks_at(self.timing.map_or(frame, |plan| plan.clamp_end(frame)));
        let duration = end_tick.saturating_sub(start_tick).max(1);
        let expression = self
            .expression
            .remove(key)
            .map(|expression| expression.cropped(0, duration));
        self.notes.push(MidiNote {
            expression,
            step: Default::default(),
            pitch: *pitch,
            velocity,
            muted: false,
            start: MusicalTime::from_ticks(start_tick),
            duration: MusicalTime::from_ticks(duration),
        });
    }

    fn note_off(&mut self, channel: u8, pitch: u8, frame: u64) {
        let key: NoteKey = (channel, pitch, None);
        self.note_off_key(&key, frame);
    }

    fn note_off_from_port(&mut self, channel: u8, pitch: u8, frame: u64, port: &Arc<str>) {
        let key: NoteKey = (channel, pitch, Some(Arc::clone(port)));
        self.note_off_key(&key, frame);
    }

    #[cfg(test)]
    fn note_on_from_port(
        &mut self,
        channel: u8,
        pitch: u8,
        velocity: u8,
        frame: u64,
        port: Arc<str>,
    ) -> bool {
        self.note_on_from_port_with_channel(channel, pitch, velocity, frame, port, None)
    }

    fn note_on_from_port_with_channel(
        &mut self,
        channel: u8,
        pitch: u8,
        velocity: u8,
        frame: u64,
        port: Arc<str>,
        routed_channel: Option<u8>,
    ) -> bool {
        self.prepare_expression_port(channel, &port);
        self.note_on_with_port_channel(channel, pitch, velocity, frame, Some(port), routed_channel)
    }

    #[allow(clippy::too_many_arguments)]
    fn note_on_from_port_with_channel_tracked(
        &mut self,
        channel: u8,
        pitch: u8,
        velocity: u8,
        frame: u64,
        port: Arc<str>,
        routed_channel: Option<u8>,
        delivery_id: u64,
    ) -> bool {
        self.record_take_edit(
            delivery_id,
            TakeEdit::NoteOn(channel, pitch, velocity, frame, port, routed_channel),
        )
    }

    fn note_off_tracked(&mut self, channel: u8, pitch: u8, frame: u64, delivery_id: u64) {
        self.record_take_edit(delivery_id, TakeEdit::NoteOff(channel, pitch, frame, None));
    }

    fn note_off_from_port_tracked(
        &mut self,
        channel: u8,
        pitch: u8,
        frame: u64,
        port: &Arc<str>,
        delivery_id: u64,
    ) {
        self.record_take_edit(
            delivery_id,
            TakeEdit::NoteOff(channel, pitch, frame, Some(Arc::clone(port))),
        );
    }

    fn controller_tracked(
        &mut self,
        delivery_id: u64,
        target: ControllerTarget,
        raw: u16,
        frame: u64,
    ) {
        self.record_take_edit(delivery_id, TakeEdit::Controller(None, target, raw, frame));
    }

    fn member_controller_tracked(
        &mut self,
        delivery_id: u64,
        channel: u8,
        target: ControllerTarget,
        raw: u16,
        frame: u64,
    ) {
        self.record_take_edit(
            delivery_id,
            TakeEdit::Controller(Some(channel), target, raw, frame),
        );
    }

    fn member_expression_from_port_tracked(
        &mut self,
        delivery_id: u64,
        channel: u8,
        kind: u8,
        value: u16,
        frame: u64,
        port: &Arc<str>,
    ) {
        self.record_take_edit(
            delivery_id,
            TakeEdit::Expression(channel, kind, value, frame, Arc::clone(port)),
        );
    }

    fn prepare_expression_port_tracked(
        &mut self,
        delivery_id: u64,
        channel: u8,
        port: &Arc<str>,
    ) {
        if self.mpe_enabled && (1..16).contains(&channel) {
            self.record_take_edit(delivery_id, TakeEdit::Prepare(channel, Arc::clone(port)));
        }
    }

    fn poly_pressure_from_port_tracked(
        &mut self,
        delivery_id: u64,
        channel: u8,
        note: u8,
        value: u8,
        frame: u64,
        port: &Arc<str>,
    ) {
        self.record_take_edit(
            delivery_id,
            TakeEdit::Pressure(channel, note, value, frame, Arc::clone(port)),
        );
    }

    fn set_member_sustain_tracked(
        &mut self,
        delivery_id: u64,
        channel: u8,
        port: &Arc<str>,
        effective: Option<u8>,
        value: u8,
    ) {
        self.record_take_edit(
            delivery_id,
            TakeEdit::Sustain(channel, Arc::clone(port), effective, value),
        );
    }

    fn clear_member_sustain_port_tracked(
        &mut self,
        delivery_id: u64,
        channel: u8,
        port: &Arc<str>,
    ) {
        self.record_take_edit(
            delivery_id,
            TakeEdit::ClearSustain(channel, Arc::clone(port)),
        );
    }

    fn reset_member_expression_from_port_tracked(
        &mut self,
        delivery_id: u64,
        channel: u8,
        frame: u64,
        port: &Arc<str>,
    ) {
        self.record_take_edit(
            delivery_id,
            TakeEdit::ResetExpression(channel, frame, Arc::clone(port)),
        );
    }

    fn reset_cc121_lanes_tracked(
        &mut self,
        delivery_id: u64,
        frame: u64,
        channel: u8,
        effective: Option<u8>,
    ) {
        self.record_take_edit(
            delivery_id,
            TakeEdit::ResetControllers(frame, channel, effective),
        );
    }

    fn reset_panic_lanes_tracked(
        &mut self,
        delivery_id: u64,
        frame: u64,
        channel: u8,
        effective: Option<u8>,
    ) {
        self.record_take_edit(delivery_id, TakeEdit::Panic(frame, channel, effective));
    }

    fn capture_message_tracked(
        &mut self,
        event: CapturedMidi,
        frame: u64,
        delivery_id: u64,
    ) -> bool {
        self.record_take_edit(delivery_id, TakeEdit::Restore(event, frame))
    }

    fn holds_port_note(&self, port: &str, channel: u8, pitch: u8) -> bool {
        self.held.keys().any(|(ch, p, owner)| {
            *ch == channel
                && *p == pitch
                && owner.as_ref().is_some_and(|saved| saved.as_ref() == port)
        })
    }

    fn has_unowned_note(&self, channel: u8, pitch: u8) -> bool {
        self.held.contains_key(&(channel, pitch, None))
    }

    fn has_note(&self, channel: u8, pitch: u8) -> bool {
        self.held
            .keys()
            .any(|(ch, p, _)| *ch == channel && *p == pitch)
    }

    /// Close any currently-down recorded sustain lane at a panic/recovery
    /// tick, matching the live silence even when the later take continues.
    fn release_recorded_sustain_at(&mut self, frame: u64) {
        let tick = self.ticks_at(frame);
        let member_channels: Vec<u8> = self
            .member_controllers
            .iter()
            .filter_map(|(&(channel, target), lane)| {
                (target == ControllerTarget::Cc(daw_core::controllers::CC_SUSTAIN)
                    && lane
                        .points
                        .last()
                        .is_some_and(|point| target.to_raw(point.value) >= 64))
                .then_some(channel)
            })
            .collect();
        for channel in member_channels {
            if let Some(lane) = self.member_controllers.get_mut(&(
                channel,
                ControllerTarget::Cc(daw_core::controllers::CC_SUSTAIN),
            )) {
                lane.set_point_with_discontinuity(
                    tick,
                    ControllerTarget::Cc(daw_core::controllers::CC_SUSTAIN).from_raw(0),
                    true,
                    true,
                );
            }
        }
        if let Some(lane) = self
            .controllers
            .get_mut(&ControllerTarget::Cc(daw_core::controllers::CC_SUSTAIN))
            && lane.points.last().is_some_and(|point| {
                ControllerTarget::Cc(daw_core::controllers::CC_SUSTAIN).to_raw(point.value) >= 64
            })
        {
            lane.set_point_with_discontinuity(
                tick,
                ControllerTarget::Cc(daw_core::controllers::CC_SUSTAIN).from_raw(0),
                true,
                true,
            );
        }
    }

    fn release_all_held(&mut self, frame: u64) {
        let frame = self.timing.map_or(frame, |plan| plan.clamp_end(frame));
        self.release_recorded_sustain_at(frame);
        let keys = self.held.keys().cloned().collect::<Vec<_>>();
        for key in keys {
            self.note_off_key(&key, frame);
        }
        self.group_sustain.clear();
        self.group_channels.clear();
    }

    fn finish(mut self, frame: u64) -> (u64, MidiClip, i64) {
        // A sender change or an earlier consumer may have drained the wakeup
        // batch already. Consult the originating flags before closing notes.
        self.rollback_deliveries(&[]);
        let frame = self.timing.map_or(frame, |plan| plan.clamp_end(frame));
        let keys = self.held.keys().cloned().collect::<Vec<_>>();
        for key in keys {
            self.note_off_key(&key, frame);
        }
        self.notes.sort_by_key(|note| note.start.ticks());
        let duration = self
            .ticks_at(frame)
            .max(
                self.notes
                    .iter()
                    .map(|note| note.start.ticks().saturating_add(note.duration.ticks()))
                    .max()
                    .unwrap_or(0),
            )
            .max(1);
        let clip = MidiClip {
            notes: self.notes,
            controllers: self
                .controllers
                .into_values()
                .chain(self.member_controllers.into_values())
                .collect(),
            midi_channel: None,
            step_view: None,
        };
        (self.track_id, clip, duration)
    }
}

impl Studio {
    fn midi_transport_frame(&self) -> u64 {
        self.driver.as_ref().map_or(self.playhead_frame, |driver| {
            driver.telemetry().project_frame.load(Ordering::Relaxed)
        })
    }

    fn midi_overdub_target(&self, track_id: u64, start_tick: i64) -> Option<u64> {
        if !self.midi_overdub {
            return None;
        }
        let track = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id)?;
        track
            .clips
            .iter()
            .filter(|clip| {
                let start = clip.start.ticks();
                matches!(clip.kind, ClipKind::Midi(_))
                    && start <= start_tick
                    && start_tick < start.saturating_add(clip.duration.ticks())
            })
            .max_by_key(|clip| (Some(clip.id) == self.selected_clip, clip.start.ticks()))
            .map(|clip| clip.id)
    }

    /// Build the initial recording take with every relevant pre-record
    /// route/port/channel expression snapshot already seeded. Shared by
    /// Arrangement and Session recording start paths.
    fn initial_midi_take(
        &mut self,
        track_id: u64,
        start: u64,
        timing: Option<RecordingPlan>,
    ) -> MidiTake {
        let mut take = MidiTake::new(
            track_id,
            start,
            self.sample_rate,
            self.playback_tempo_map().clone(),
        );
        take.timing = timing;
        take.mpe_enabled = self.midi_mpe_recording;
        self.reconcile_live_midi_expression();
        let snapshots = self.midi_expression_snapshots_for(track_id);
        take.seed_port_snapshots(snapshots);
        take
    }

    fn start_midi_take(&mut self, track_id: u64) {
        if self.midi_take.is_some() || self.recorder.is_some() {
            return;
        }
        if !self.recording_output_clock_available() {
            return;
        }
        if !self
            .project
            .tracks
            .iter()
            .any(|track| track.id == track_id && track.kind == TrackKind::Midi)
        {
            self.error = Some("select a midi track before recording midi notes".into());
            return;
        }
        if !self.arrangement_tracks_unfrozen([track_id]) {
            return;
        }
        if !self.midi_keyboard_available() {
            self.error = Some(
                "enable a midi port or the computer keys in devices before recording midi".into(),
            );
            return;
        }
        self.prepare_recording_rate();
        let timing = self.recording_plan();
        let start = timing.map_or(self.playhead_frame, |plan| plan.start);
        if self.clip_count() >= MAX_CLIPS
            && self
                .midi_overdub_target(track_id, self.tick_at_frame(start))
                .is_none()
        {
            self.error = Some(format!(
                "maximum {MAX_CLIPS} clips; cannot record another midi clip"
            ));
            return;
        }
        if let Some(plan) = timing {
            let previous = self.playhead_frame;
            self.view = View::Arrangement;
            self.playhead_frame = plan.play_from;
            self.start_playback_with_capture(true, None, Some((plan, None)));
            if !self.playing {
                self.playhead_frame = previous;
            }
        } else if !self.playing {
            self.start_playback();
        }
        if !self.playing {
            self.error = Some("audio transport failed to start for midi recording".into());
            return;
        }
        let start = timing.map_or(self.playhead_frame, |plan| plan.start);
        let mut take = self.initial_midi_take(track_id, start, timing);
        take.overdub_clip = self.midi_overdub_target(track_id, take.start_tick);
        self.midi_take = Some(take);
        self.error = None;
        self.status = "recording midi notes • rec again or stop to finish".into();
    }

    // Stop can arrive between applying an input notice and receiving its
    // callback verdict. A later submission covers earlier work on the same
    // sender. Do not hold a lock while waiting or move the recorded end.
    fn settle_take_deliveries(&self) -> bool {
        let Some(status) = self.midi_take.as_ref()
            .and_then(|take| take.journal.as_ref())
            .and_then(|journal| journal.edits.iter().rev().find_map(|edit| edit.status.as_ref()))
        else {
            return true;
        };
        let ms = (3_000 * u64::from(self.buffer_frames))
            .div_ceil(u64::from(self.sample_rate.max(1)))
            .clamp(32, 150);
        let deadline = Instant::now() + Duration::from_millis(ms);
        while status.in_flight() {
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        true
    }

    fn finish_midi_take(&mut self) {
        self.observe_clock_adoption();
        let Some(overdub_valid) = self.midi_take.as_ref().map(MidiTake::session_overdub_valid)
        else {
            return;
        };
        let end_frame = self.midi_transport_frame();
        let settled = !overdub_valid || self.settle_take_deliveries();
        self.rollback_rejected_deliveries();
        if !settled && self.error.is_none() {
            self.error = Some(
                "the audio engine did not confirm the last midi input. it was kept. check the end of the take."
                    .into(),
            );
        }
        let Some(take) = self.midi_take.take() else {
            return;
        };
        let session_slot = self.session_record_target.take();
        if !overdub_valid {
            self.error = Some("the clip relaunched or stopped. overdub cancelled.".into());
            return;
        }
        let start_ticks = take.start_tick;
        let overdub_clip = take.overdub_clip;
        let plan = take.timing;
        let phase = take.session_loop_offset;
        let (track_id, midi, duration) = take.finish(end_frame);
        if midi.notes.is_empty() && midi.controllers.is_empty() {
            self.status = "midi take finished without notes; project unchanged".into();
            return;
        }
        if let Some(slot) = session_slot {
            let Some(plan) = plan else {
                self.recover_session_midi(
                    slot,
                    &midi,
                    duration,
                    "the slot take has no timing plan",
                );
                return;
            };
            let duration = if slot.bars.is_some() {
                self.session_take_duration(slot, plan, 0, self.sample_rate)
                    .max(duration)
            } else {
                duration
            };
            self.finish_session_midi_take(slot, midi, duration, phase);
            return;
        }
        if !self.arrangement_tracks_unfrozen([track_id]) {
            return;
        }
        if let Some(target) = overdub_clip
            && let Some(track) = self.project.track_mut(track_id)
            && let Some(clip) = track.clips.iter_mut().find(|clip| clip.id == target)
            && let ClipKind::Midi(existing) = &mut clip.kind
            && start_ticks >= clip.start.ticks()
        {
            let offset = start_ticks.saturating_sub(clip.start.ticks());
            for mut note in midi.notes {
                note.start = MusicalTime::from_ticks(offset.saturating_add(note.start.ticks()));
                existing.notes.push(note);
            }
            existing.notes.sort_by_key(|note| note.start.ticks());
            for lane in midi.controllers {
                let destination =
                    existing.controller_mut_for_channel(lane.target, lane.midi_channel);
                if destination.points.is_empty() {
                    destination.start_at_first = lane.start_at_first || offset > 0;
                }
                if let Some(earliest) = lane
                    .points
                    .iter()
                    .map(|point| offset.saturating_add(point.time.ticks()))
                    .min()
                {
                    destination.anchor_before_overdub(earliest);
                }
                for point in lane.points {
                    destination.set_overdub_point(
                        offset.saturating_add(point.time.ticks()),
                        point.value,
                        point.step,
                        point.discontinuity,
                    );
                }
            }
            clip.duration =
                MusicalTime::from_ticks(clip.duration.ticks().max(offset.saturating_add(duration)));
            self.selected_clip = Some(target);
            self.selected_track = Some(track_id);
            self.detail = Detail::Clip;
            self.dirty = true;
            self.status = "midi overdub added to the existing clip".into();
            return;
        }
        if self.clip_count() >= MAX_CLIPS {
            self.error = Some(format!(
                "maximum {MAX_CLIPS} clips; recorded midi take was not added"
            ));
            return;
        }
        if self.insert_midi_take_clip(track_id, start_ticks, midi, duration) {
            self.status = "midi performance captured in a new editable clip".into();
        }
    }

    fn insert_midi_take_clip(
        &mut self,
        track_id: u64,
        start_ticks: i64,
        midi: MidiClip,
        duration: i64,
    ) -> bool {
        let new_id = self.next_id;
        if let Some(track) = self.project.track_mut(track_id) {
            track.clips.push(Clip {
                id: new_id,
                start: MusicalTime::from_ticks(start_ticks),
                duration: MusicalTime::from_ticks(duration),
                kind: ClipKind::Midi(midi),
                scale_override: None,
                envelopes: Vec::new(),
                session_capture: None,
                take_id: None,
                groove: None,
                color: None,
            });
            self.next_id = self.next_id.saturating_add(1);
            self.selected_clip = Some(new_id);
            self.selected_track = Some(track_id);
            self.detail = Detail::Clip;
            self.dirty = true;
            return true;
        }
        false
    }
}

#[cfg(test)]
mod midi_take_tests {
    use super::*;

    #[test]
    fn brief201_midi_record_and_publication_reject_frozen_arrangement_target() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.view = View::Session;
        let mut track = Track::new(1, "Frozen Keys", TrackKind::Midi);
        track.frozen = Some(daw_core::FrozenRender {
            path: "unused.wav".into(),
            frames: 1,
        });
        studio.project.tracks = vec![track];
        studio.selected_track = Some(1);
        let before = studio.project.clone();

        studio.start_midi_take(1);
        assert!(studio.midi_take.is_none());
        let start_error = studio.error.take();

        let mut take = MidiTake::new(1, 0, studio.sample_rate, studio.project.tempo_map.clone());
        take.note_on(0, 60, 87, 0);
        studio.midi_take = Some(take);
        studio.playhead_frame = 24_000;
        studio.finish_midi_take();

        assert_eq!(studio.project, before);
        assert!(
            start_error
                .as_deref()
                .is_some_and(|error| error.starts_with("unfreeze"))
        );
        assert!(
            studio
                .error
                .as_deref()
                .is_some_and(|error| error.starts_with("unfreeze"))
        );
    }

    #[test]
    fn overdub_uses_the_start_clip_and_project_tempo_map() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new("Overdub", Tempo::default());
        let mut track = Track::new(1, "Keys", TrackKind::Midi);
        let mut original = MidiClip::new(Vec::new());
        original
            .controller_mut(ControllerTarget::Cc(1))
            .set_point(12, 0.1, false);
        original.notes.push(MidiNote {
            expression: None,
            step: Default::default(),
            pitch: 48,
            velocity: 127,
            muted: false,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(90),
        });
        let clip_start = PPQ;
        track.clips.push(Clip {
            id: 2,
            start: MusicalTime::from_ticks(clip_start),
            duration: MusicalTime::from_ticks(2 * PPQ),
            kind: ClipKind::Midi(original),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        });
        studio.project.tracks = vec![track];
        studio
            .project
            .tempo_map
            .insert(
                MusicalTime::from_ticks(2 * PPQ),
                Tempo::from_bpm(60.0).unwrap(),
            )
            .unwrap();
        assert_eq!(studio.midi_overdub_target(1, 2 * PPQ), None);
        studio.midi_overdub = true;
        assert_eq!(studio.midi_overdub_target(1, 3 * PPQ), None);
        let mut take = MidiTake::new(1, 48_000, 48_000, studio.project.tempo_map.clone());
        take.overdub_clip = studio.midi_overdub_target(1, take.start_tick);
        assert_eq!(take.overdub_clip, Some(2));
        take.note_on(0, 60, 87, 48_000);
        take.controller(ControllerTarget::Cc(1), 100, 72_000);
        studio.midi_take = Some(take);
        studio.playhead_frame = 144_000;
        studio.finish_midi_take();
        let track = &studio.project.tracks[0];
        assert_eq!(track.clips.len(), 1);
        let clip = &track.clips[0];
        assert_eq!(studio.selected_clip, Some(clip.id));
        assert_eq!(clip.duration.ticks(), 3 * PPQ);
        let ClipKind::Midi(midi) = &clip.kind else {
            panic!("expected MIDI");
        };
        assert_eq!(midi.notes.len(), 2);
        assert_eq!(midi.notes[0].pitch, 48);
        assert_eq!(midi.notes[1].start.ticks(), PPQ);
        assert_eq!(midi.notes[1].duration.ticks(), 2 * PPQ);
        assert_eq!(midi.notes[1].velocity, 87);
        let lane = midi.controller(ControllerTarget::Cc(1)).unwrap();
        assert_eq!(lane.points[0].time.ticks(), 12);
        assert_eq!(lane.points[1].time.ticks(), PPQ + PPQ / 2);
    }

    #[test]
    fn lower_zone_capture_keeps_member_gestures_independent() {
        let mut take = MidiTake::new(1, 0, 48_000, daw_core::TempoMap::default());
        take.mpe_enabled = true;
        take.member_expression(1, 0, 9000, 0);
        take.note_on(1, 60, 90, 0);
        take.note_on(2, 60, 91, 0);
        take.member_expression(1, 0, 10_000, 12_000);
        take.member_expression(1, 1, 65, 12_000);
        take.member_expression(1, 2, 85, 12_000);
        take.member_expression(2, 0, 7000, 12_000);
        take.note_off(1, 60, 24_000);
        take.note_off(2, 60, 24_000);
        let (_, clip, _) = take.finish(24_000);
        let a = clip
            .notes
            .iter()
            .find(|note| note.velocity == 90)
            .unwrap()
            .expression
            .as_ref()
            .unwrap();
        let b = clip
            .notes
            .iter()
            .find(|note| note.velocity == 91)
            .unwrap()
            .expression
            .as_ref()
            .unwrap();
        assert_eq!(a.channel, Some(1));
        assert_eq!(
            a.pitch.iter().map(|point| point.value).collect::<Vec<_>>(),
            [9000, 10_000]
        );
        assert_eq!(a.pressure.last().unwrap().value, 65);
        assert_eq!(a.timbre.last().unwrap().value, 85);
        assert_eq!(b.channel, Some(2));
        assert_eq!(
            b.pitch.iter().map(|point| point.value).collect::<Vec<_>>(),
            [8192, 7000]
        );
        assert_eq!(b.pressure[0].value, 0);
        assert_eq!(b.timbre[0].value, 64);
    }

    #[test]
    fn poly_pressure_is_recorded_only_on_its_channel_and_pitch() {
        let mut take = MidiTake::new(1, 0, 48_000, daw_core::TempoMap::default());
        take.mpe_enabled = true;
        take.note_on(1, 60, 90, 0);
        take.note_on(2, 60, 91, 0);
        take.poly_pressure(1, 60, 70, 12_000);
        take.poly_pressure(2, 60, 40, 12_000);
        take.poly_pressure(1, 61, 99, 12_000);
        take.note_off(1, 60, 24_000);
        take.note_off(2, 60, 24_000);
        let (_, clip, _) = take.finish(24_000);
        let first = clip
            .notes
            .iter()
            .find(|note| note.velocity == 90)
            .unwrap()
            .expression
            .as_ref()
            .unwrap();
        let second = clip
            .notes
            .iter()
            .find(|note| note.velocity == 91)
            .unwrap()
            .expression
            .as_ref()
            .unwrap();
        assert_eq!(first.channel, Some(1));
        assert_eq!(second.channel, Some(2));
        assert_eq!(
            first
                .pressure
                .iter()
                .map(|point| point.value)
                .collect::<Vec<_>>(),
            [0, 70]
        );
        assert_eq!(
            second
                .pressure
                .iter()
                .map(|point| point.value)
                .collect::<Vec<_>>(),
            [0, 40]
        );
        assert_eq!(first.pressure.last().unwrap().tick, PPQ / 2);
        assert_eq!(second.pressure.last().unwrap().tick, PPQ / 2);
    }

    #[test]
    fn poly_pressure_requires_mpe_for_member_channels_but_keeps_channel_zero_expression() {
        let mut take = MidiTake::new(1, 0, 48_000, daw_core::TempoMap::default());
        take.note_on(1, 60, 90, 0);
        take.note_on(0, 60, 91, 0);
        assert!(!take.poly_pressure(1, 60, 70, 12_000));
        assert!(take.poly_pressure(0, 60, 55, 12_000));
        assert!(!take.poly_pressure(2, 60, 40, 12_000));
        take.note_off(1, 60, 24_000);
        take.note_off(0, 60, 24_000);
        let (_, clip, _) = take.finish(24_000);
        let member = clip.notes.iter().find(|note| note.velocity == 90).unwrap();
        let master = clip.notes.iter().find(|note| note.velocity == 91).unwrap();
        assert!(
            member.expression.is_none(),
            "member capture needs the MPE opt-in"
        );
        let expression = master.expression.as_ref().unwrap();
        assert_eq!(expression.channel, None);
        assert_eq!(expression.pressure[0].value, 55);
        assert_eq!(expression.pressure[0].tick, PPQ / 2);
    }

    #[test]
    fn recording_bounds_expression_curve_and_project_saves() {
        use daw_core::model::MAX_NOTE_EXPRESSION_POINTS;
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new("Bounded take", Tempo::default());
        studio
            .project
            .tracks
            .push(Track::new(1, "Keys", TrackKind::Midi));
        studio.selected_track = Some(1);
        studio.next_id = 10;
        let mut take = MidiTake::new(1, 0, 48_000, studio.project.tempo_map.clone());
        take.mpe_enabled = true;
        take.note_on(1, 60, 100, 0);
        for index in 0..=MAX_NOTE_EXPRESSION_POINTS {
            let frame = (index as u64).saturating_mul(25);
            let value = if index % 2 == 0 { 0 } else { 16_383 };
            take.member_expression(1, 0, value, frame);
        }
        let end_frame = ((MAX_NOTE_EXPRESSION_POINTS + 1) as u64) * 25;
        take.note_off(1, 60, end_frame);
        studio.midi_take = Some(take);
        studio.playhead_frame = end_frame;
        studio.finish_midi_take();
        let ClipKind::Midi(midi) = &studio.project.tracks[0].clips[0].kind else {
            panic!("expected a MIDI clip")
        };
        let note = &midi.notes[0];
        let expression = note.expression.as_ref().unwrap();
        assert_eq!(expression.pitch.len(), MAX_NOTE_EXPRESSION_POINTS);
        assert!(
            expression
                .pitch
                .windows(2)
                .all(|pair| pair[0].tick < pair[1].tick)
        );
        assert!(
            expression
                .pitch
                .iter()
                .all(|point| point.tick <= note.duration.ticks())
        );
        assert!(
            daw_core::project_to_json(&studio.project, false).is_ok(),
            "bounded take must save"
        );
    }

    #[test]
    fn midi_take_preserves_note_lengths_velocity_and_retrigger() {
        let mut take = MidiTake::new(9, 48_000, 48_000, daw_core::TempoMap::default());
        take.note_on(0, 60, 96, 48_000);
        take.note_off(0, 60, 72_000);
        take.note_on(0, 64, 80, 72_000);
        take.note_on(0, 64, 99, 84_000);
        let (track_id, clip, duration) = take.finish(96_000);
        let notes = clip.notes;
        assert_eq!(track_id, 9);
        assert_eq!(notes.len(), 3);
        assert_eq!(notes[0].pitch, 60);
        assert_eq!(notes[0].velocity, 96);
        assert_eq!(notes[0].start.ticks(), 0);
        assert_eq!(notes[0].duration.ticks(), 960);
        assert_eq!(notes[1].pitch, 64);
        assert_eq!(notes[1].duration.ticks(), 480);
        assert_eq!(notes[2].velocity, 99);
        assert_eq!(notes[2].start.ticks(), 1440);
        assert_eq!(duration, 1920);
    }

    #[test]
    fn zero_length_and_held_notes_never_create_invalid_notes() {
        let mut take = MidiTake::new(1, 0, 44_100, daw_core::TempoMap::default());
        take.note_on(3, 73, 127, 0);
        let (_, clip, duration) = take.finish(0);
        let notes = clip.notes;
        assert_eq!(duration, 1);
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].duration.ticks(), 1);
        let (_, empty, duration) =
            MidiTake::new(1, 0, 44_100, daw_core::TempoMap::default()).finish(0);
        assert!(empty.notes.is_empty() && empty.controllers.is_empty());
        assert_eq!(duration, 1);
    }

    #[test]
    fn take_records_bend_mod_and_sustain_lanes_from_synthetic_input() {
        // 120 BPM at 48 kHz: 24 000 frames per beat.
        let mut take = MidiTake::new(4, 0, 48_000, daw_core::TempoMap::default());
        take.note_on(0, 60, 100, 0);
        take.controller(ControllerTarget::PitchBend, 8192, 0);
        take.controller(ControllerTarget::PitchBend, 12_288, 12_000);
        take.controller(ControllerTarget::PitchBend, 12_288, 13_000); // repeat dropped
        take.controller(ControllerTarget::PitchBend, 16_383, 24_000);
        take.controller(ControllerTarget::Cc(1), 64, 6_000);
        take.controller(ControllerTarget::Cc(64), 127, 0);
        take.controller(ControllerTarget::Cc(64), 0, 48_000);
        take.controller(ControllerTarget::Cc(101), 0, 0); // RPN setup is not a lane
        take.note_off(0, 60, 48_000);
        let (_, clip, _) = take.finish(48_000);
        let bend = clip.controller(ControllerTarget::PitchBend).unwrap();
        assert_eq!(
            bend.points
                .iter()
                .map(|p| p.time.ticks())
                .collect::<Vec<_>>(),
            vec![0, PPQ / 2, PPQ]
        );
        assert_eq!(
            ControllerTarget::PitchBend.to_raw(bend.value_at(PPQ / 2).unwrap()),
            12_288
        );
        let sustain = clip.controller(ControllerTarget::Cc(64)).unwrap();
        assert!(sustain.points.iter().all(|p| p.step));
        assert_eq!(sustain.points[1].time.ticks(), 2 * PPQ);
        assert!(clip.controller(ControllerTarget::Cc(1)).is_some());
        assert!(clip.controller(ControllerTarget::Cc(101)).is_none());
        assert_eq!(clip.notes.len(), 1);
    }
}

#[test]
fn overdub_preserves_authored_pre_overdub_hold_in_both_timing_modes() {
    for start_at_first in [false, true] {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new("Overdub anchor", Tempo::from_bpm(120.0).unwrap());
        let mut track = Track::new(1, "Keys", TrackKind::Midi);
        let mut existing = MidiClip::new(Vec::new());
        let mut lane = ControllerLane::new(ControllerTarget::Cc(64));
        lane.midi_channel = Some(1);
        lane.start_at_first = start_at_first;
        lane.set_point(960, ControllerTarget::Cc(64).from_raw(0), true);
        existing.controllers.push(lane);
        track.clips.push(Clip {
            id: 7,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(4 * PPQ),
            kind: ClipKind::Midi(existing),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        });
        studio.project.tracks = vec![track];
        studio.selected_track = Some(1);
        studio.selected_clip = Some(7);
        studio.next_id = 10;
        studio.view = View::Arrangement;
        studio.midi_overdub = true;
        let mut take = MidiTake::new(1, 0, 48_000, studio.project.tempo_map.clone());
        take.mpe_enabled = true;
        take.overdub_clip = studio.midi_overdub_target(1, take.start_tick);
        assert_eq!(take.overdub_clip, Some(7));
        take.member_controller(1, ControllerTarget::Cc(64), 127, studio.tick_to_frame(480));
        studio.midi_take = Some(take);
        studio.playhead_frame = studio.tick_to_frame(1200);
        studio.finish_midi_take();
        let ClipKind::Midi(merged) = &studio.project.tracks[0].clips[0].kind else {
            panic!("expected MIDI clip")
        };
        let lane = merged
            .controllers
            .iter()
            .find(|lane| lane.target == ControllerTarget::Cc(64) && lane.midi_channel == Some(1))
            .expect("merged sustain lane");
        assert_eq!(lane.start_at_first, start_at_first);
        let events = daw_core::clip_controller_events(std::slice::from_ref(lane), 1200, false);
        if start_at_first {
            assert_eq!(
                events
                    .iter()
                    .map(|event| (event.tick, event.raw))
                    .collect::<Vec<_>>(),
                vec![(480, 127), (960, 0)],
                "authored imported timing must not gain a tick-zero hold"
            );
        } else {
            assert!(
                events.iter().any(|event| event.tick == 0 && event.raw == 0),
                "pre-overdub neutral hold must be pinned before tick 480: {events:?}"
            );
            assert!(
                events
                    .iter()
                    .all(|event| { event.tick >= 480 || event.raw == 0 }),
                "overdub pedal-down leaked before its own tick: {events:?}"
            );
            assert!(
                events
                    .iter()
                    .any(|event| event.tick == 480 && event.raw == 127),
                "overdub pedal-down missing: {events:?}"
            );
        }
    }
}

#[cfg(test)]
mod midi_recording_late_event_tests {
    use super::*;

    #[test]
    fn recorded_member_sustain_first_event_timing_survives_replay_and_export() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new("Late sustain", Tempo::from_bpm(120.0).unwrap());
        studio
            .project
            .tracks
            .push(Track::new(1, "Keys", TrackKind::Midi));
        studio.selected_track = Some(1);
        studio.next_id = 10;
        studio.view = View::Arrangement;
        let port: Arc<str> = Arc::from("Port A");
        let mut take = MidiTake::new(1, 0, 48_000, studio.project.tempo_map.clone());
        take.mpe_enabled = true;
        take.note_on_from_port_with_channel(
            1,
            60,
            90,
            frame_at(&studio, 0),
            Arc::clone(&port),
            Some(1),
        );
        take.note_off_from_port(1, 60, frame_at(&studio, 120), &port);
        take.member_controller(1, ControllerTarget::Cc(64), 127, frame_at(&studio, 480));
        let (_, clip, duration) = take.finish(frame_at(&studio, 960));
        let lane = clip
            .controller(ControllerTarget::Cc(64))
            .expect("member sustain lane");
        assert_eq!(lane.midi_channel, Some(1));
        assert!(lane.start_at_first);
        assert_eq!(lane.points[0].time.ticks(), 480);
        let events = daw_core::clip_controller_events(&clip.controllers, 960, false);
        assert!(
            events
                .iter()
                .all(|event| event.target != ControllerTarget::Cc(64) || event.tick >= 480),
            "recorded sustain leaked to tick zero: {events:?}"
        );
        let clip_id = clip_export_id(studio.next_id);
        studio.project.tracks[0].clips.push(Clip {
            id: clip_id,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(duration),
            kind: ClipKind::Midi(clip.clone()),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        });
        studio.selected_clip = Some(clip_id);
        let compiled = studio.compiled_midi_events();
        let sustain = |events: &[(u64, daw_engine::EngineCommand)]| {
            events
                .iter()
                .filter_map(|(frame, command)| match command {
                    daw_engine::EngineCommand::LiveMidi {
                        channel: 1,
                        message: daw_engine::live_plugin::LiveMidiMessage::ControlChange(64, 127),
                        ..
                    } => Some(*frame),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(sustain(&compiled), vec![studio.tick_to_frame(480)]);
        assert!(!sustain(&compiled).contains(&studio.tick_to_frame(0)));

        // Direct retrospective capture uses the same timed lane.
        let mut replay = MidiTake::new(1, 0, 48_000, studio.project.tempo_map.clone());
        replay.mpe_enabled = true;
        let captured = |frame, message: LiveMidiMessage, effective| CapturedMidi {
            time_ns: frame,
            channel: 1,
            message,
            position: CapturePosition::Playing {
                frame,
                sample_rate: 48_000,
                seek_revision: 0,
                clock_origin: 0,
            },
            port: Arc::clone(&port),
            effective_channel: effective,
            sequence: 0,
            restore: false,
            delivery_id: 0,
        };
        assert!(replay.capture_message(
            captured(
                frame_at(&studio, 0),
                LiveMidiMessage::NoteOn(60, 90),
                Some(1)
            ),
            frame_at(&studio, 0),
        ));
        assert!(replay.capture_message(
            captured(
                frame_at(&studio, 120),
                LiveMidiMessage::NoteOff(60),
                Some(1)
            ),
            frame_at(&studio, 120),
        ));
        assert!(replay.capture_message(
            captured(
                frame_at(&studio, 480),
                LiveMidiMessage::Sustain(127),
                Some(1)
            ),
            frame_at(&studio, 480),
        ));
        let (_, captured_clip, _) = replay.finish(frame_at(&studio, 960));
        let lane = captured_clip
            .controller(ControllerTarget::Cc(64))
            .expect("retrospective sustain lane");
        assert!(lane.start_at_first);
        assert_eq!(lane.points[0].time.ticks(), 480);
        let events = daw_core::clip_controller_events(&captured_clip.controllers, 960, false);
        assert!(
            events
                .iter()
                .all(|event| { event.target != ControllerTarget::Cc(64) || event.tick >= 480 })
        );

        let (bytes, _) = studio.midi_export_bytes(true).unwrap();
        let imported = daw_core::import_midi(&bytes).unwrap();
        let track = imported
            .tracks
            .iter()
            .find(|track| track.channel == 1)
            .expect("exported channel 1");
        let lane = track
            .clip
            .controller(ControllerTarget::Cc(64))
            .expect("exported sustain lane");
        assert!(
            lane.points
                .first()
                .is_some_and(|point| point.time.ticks() == 480),
            "SMF export must not move sustain to tick zero: {:?}",
            lane.points
        );
    }

    fn clip_export_id(next_id: u64) -> u64 {
        next_id
    }

    fn frame_at(studio: &Studio, tick: i64) -> u64 {
        studio.tick_to_frame(tick)
    }

    #[test]
    fn arrangement_overdub_merges_member_lanes_by_channel_and_preserves_timing() {
        for preload in [false, true] {
            let mut studio = Studio::with_sample_rate(48_000);
            studio.project = Project::new("Overdub", Tempo::from_bpm(120.0).unwrap());
            let mut track = Track::new(1, "Keys", TrackKind::Midi);
            let mut existing = MidiClip::new(vec![MidiNote {
                expression: None,
                step: Default::default(),
                pitch: 48,
                velocity: 90,
                muted: false,
                start: MusicalTime::ZERO,
                duration: MusicalTime::from_ticks(240),
            }]);
            if preload {
                for channel in [1u8, 2u8] {
                    let mut lane = ControllerLane::new(ControllerTarget::Cc(64));
                    lane.midi_channel = Some(channel);
                    lane.start_at_first = true;
                    lane.set_point(0, ControllerTarget::Cc(64).from_raw(0), true);
                    existing.controllers.push(lane);
                }
            }
            let clip_id = 7;
            track.clips.push(Clip {
                id: clip_id,
                start: MusicalTime::ZERO,
                duration: MusicalTime::from_ticks(4 * PPQ),
                kind: ClipKind::Midi(existing),
                scale_override: None,
                envelopes: Vec::new(),
                session_capture: None,
                take_id: None,
                groove: None,
                color: None,
            });
            studio.project.tracks = vec![track];
            studio.selected_track = Some(1);
            studio.next_id = 10;
            studio.view = View::Arrangement;
            studio.midi_overdub = true;
            let start_frame = studio.tick_to_frame(PPQ);
            let mut take = MidiTake::new(1, start_frame, 48_000, studio.project.tempo_map.clone());
            take.mpe_enabled = true;
            take.overdub_clip = studio.midi_overdub_target(1, take.start_tick);
            assert_eq!(take.overdub_clip, Some(clip_id));
            take.member_controller(
                1,
                ControllerTarget::Cc(64),
                127,
                studio.tick_to_frame(PPQ + 120),
            );
            take.member_controller(
                1,
                ControllerTarget::Cc(64),
                0,
                studio.tick_to_frame(PPQ + 240),
            );
            take.member_controller(
                2,
                ControllerTarget::Cc(64),
                127,
                studio.tick_to_frame(PPQ + 60),
            );
            take.member_controller(
                2,
                ControllerTarget::Cc(64),
                0,
                studio.tick_to_frame(PPQ + 300),
            );
            studio.midi_take = Some(take);
            studio.playhead_frame = studio.tick_to_frame(3 * PPQ);
            studio.finish_midi_take();
            assert_eq!(
                studio.project.tracks[0].clips.len(),
                1,
                "overdub edited target clip"
            );
            let ClipKind::Midi(clip) = &studio.project.tracks[0].clips[0].kind else {
                panic!("expected MIDI clip")
            };
            for (channel, expected) in [
                (1u8, vec![(120, 127), (240, 0)]),
                (2u8, vec![(60, 127), (300, 0)]),
            ] {
                let lane = clip
                    .controllers
                    .iter()
                    .find(|lane| {
                        lane.target == ControllerTarget::Cc(64)
                            && lane.midi_channel == Some(channel)
                    })
                    .unwrap_or_else(|| {
                        panic!(
                            "channel {channel} sustain lane missing: {:?}",
                            clip.controllers
                        )
                    });
                assert!(lane.start_at_first, "recorded timing mode lost");
                if !preload {
                    assert!(
                        lane.points.iter().all(|point| point.time.ticks() > 0),
                        "new overdub lane emitted before its first recorded event: {:?}",
                        lane.points
                    );
                }
                for (relative, raw) in expected {
                    let tick = PPQ + relative;
                    assert!(
                        lane.points.iter().any(|point| {
                            point.time.ticks() == tick
                                && ControllerTarget::Cc(64).to_raw(point.value) == raw
                        }),
                        "channel {channel} tick {tick} raw {raw} missing: {:?}",
                        lane.points
                    );
                }
                assert!(
                    lane.points.iter().all(|point| !(point.time.ticks() == 0
                        && ControllerTarget::Cc(64).to_raw(point.value) == 127)),
                    "overdub sustain leaked to clip start: {:?}",
                    lane.points
                );
            }
            assert!(
                clip.controllers.iter().all(|lane| lane
                    .midi_channel
                    .as_ref()
                    .is_none_or(|channel| matches!(channel, 1 | 2))),
                "member lanes collapsed into another channel: {:?}",
                clip.controllers
            );
            let saved = daw_core::project_to_json(&studio.project, false).unwrap();
            let reopened = daw_core::load_project_bytes(&saved).unwrap();
            assert_eq!(reopened.project, studio.project);
            let events = studio.compiled_midi_events();
            let has = |channel: u8, want_tick: i64, raw: u8| {
                events.iter().any(|(frame, command)| {
                    *frame == studio.tick_to_frame(want_tick)
                        && matches!(
                            command,
                            daw_engine::EngineCommand::LiveMidi {
                                channel: event_channel,
                                message: daw_engine::live_plugin::LiveMidiMessage::ControlChange(64, value),
                                ..
                            } if *event_channel == channel && *value == raw
                        )
                })
            };
            assert!(
                has(1, PPQ + 120, 127),
                "channel 1 overdub missing from playback"
            );
            assert!(
                has(2, PPQ + 60, 127),
                "channel 2 overdub missing from playback"
            );
            assert!(!has(1, 0, 127) && !has(2, 0, 127));
            studio.selected_clip = Some(clip_id);
            let (bytes, _) = studio.midi_export_bytes(true).unwrap();
            let imported = daw_core::import_midi(&bytes).unwrap();
            for channel in [1u8, 2u8] {
                let track = imported
                    .tracks
                    .iter()
                    .find(|track| track.channel == channel)
                    .unwrap_or_else(|| panic!("export missing channel {channel}"));
                assert!(
                    track.clip.controller(ControllerTarget::Cc(64)).is_some(),
                    "SMF lost channel {channel} member sustain after overdub"
                );
            }
            assert!(
                imported
                    .tracks
                    .iter()
                    .filter(|track| track.channel == 0)
                    .all(|track| track.clip.controller(ControllerTarget::Cc(64)).is_none()),
                "overdub sustain leaked to master SMF channel"
            );
        }
    }
}

#[cfg(test)]
mod recording_start_snapshot_tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    fn monitor_router(studio: &Studio, port: &str) -> LiveMidiRouter {
        LiveMidiRouter::with_port(
            studio.midi_live.clone(),
            Arc::from(port),
            Arc::clone(&studio.midi_live.targets),
            Arc::new(AtomicBool::new(true)),
        )
    }

    #[test]
    fn stopped_arrangement_and_session_record_start_preserve_live_and_take_snapshots() {
        for (session, count_in, punch) in [
            (false, false, false),
            (false, true, false),
            (false, false, true),
            (true, false, false),
        ] {
            let mut studio = Studio::with_sample_rate(48_000);
            studio.backend = Backend::Alsa;
            studio.project =
                Project::new("Stopped record snapshots", Tempo::from_bpm(120.0).unwrap());
            studio.project.session = Some(daw_core::Session::default());
            let mut track = Track::new(1, "Keys", TrackKind::Midi);
            track.armed = true;
            studio.project.tracks.push(track);
            studio.selected_track = Some(1);
            studio.midi_mpe_recording = true;
            studio.computer_keyboard = true;
            studio.next_id = 10;
            studio.view = if session {
                View::Session
            } else {
                View::Arrangement
            };
            if count_in {
                studio.project.count_in_bars = 1;
            }
            if punch {
                studio.project.punch_range = Some(daw_core::ArrangementLoop {
                    start: MusicalTime::from_ticks(0),
                    end: MusicalTime::from_ticks(4 * PPQ),
                    enabled: true,
                });
            }
            studio.sync_live_midi();
            studio.start_monitor_driver();
            assert!(
                studio.driver.is_some(),
                "private ALSA monitor stream did not start: {:?}",
                studio.error
            );
            let mut port_a = monitor_router(&studio, "Port A");
            let mut port_b = monitor_router(&studio, "Port B");
            let mut time = live_clock_ns();
            for (port, bend, pressure, timbre) in
                [(&mut port_a, 13_000, 80, 110), (&mut port_b, 7_000, 20, 30)]
            {
                for event in [
                    MidiInputEvent::PitchBend {
                        channel: 1,
                        value: bend,
                    },
                    MidiInputEvent::ChannelPressure {
                        channel: 1,
                        value: pressure,
                    },
                    MidiInputEvent::ControlChange {
                        channel: 1,
                        controller: 74,
                        value: timbre,
                    },
                ] {
                    time = time.saturating_add(100_000);
                    let routed = port.route(event, time);
                    assert!(routed.delivered, "monitor delivery failed: {routed:?}");
                    studio.apply_routed_midi(routed);
                }
            }
            assert_eq!(studio.midi_expression_snapshots_for(1).len(), 2);
            let node = Studio::track_midi_node(1).unwrap();
            for (port, state) in [("Port A", (13_000, 80, 110)), ("Port B", (7_000, 20, 30))] {
                assert_eq!(
                    studio
                        .midi_live
                        .member_expression
                        .lock()
                        .unwrap()
                        .get(&(node, Arc::from(port), 1))
                        .map(|state| (state.pitch, state.pressure, state.timbre)),
                    Some(state),
                    "live expression store before record"
                );
            }

            if session {
                studio.start_session_midi_take(SessionRecordTarget {
                    track: 1,
                    scene: 1,
                    overdub: None,
                    bars: None,
                });
            } else {
                studio.start_midi_take(1);
            }
            assert!(
                studio.playing && studio.midi_take.is_some(),
                "stopped record start did not run (session={session}, count_in={count_in}, punch={punch}): {:?}",
                studio.error
            );
            let take = studio.midi_take.as_ref().unwrap();
            for (port, state) in [("Port A", (13_000, 80, 110)), ("Port B", (7_000, 20, 30))] {
                assert_eq!(
                    take.port_states.get(&(1, Arc::from(port))).copied(),
                    Some(state),
                    "take seed lost pre-record state (session={session}, count_in={count_in}, punch={punch})"
                );
                assert_eq!(
                    studio
                        .midi_live
                        .member_expression
                        .lock()
                        .unwrap()
                        .get(&(node, Arc::from(port), 1))
                        .map(|state| (state.pitch, state.pressure, state.timbre)),
                    Some(state),
                    "live state lost across record playback start (session={session}, count_in={count_in}, punch={punch})"
                );
            }
            if !session && !count_in && !punch {
                let mut routed = port_a.route(
                    MidiInputEvent::NoteOn {
                        channel: 1,
                        note: 60,
                        velocity: 90,
                    },
                    time + 100_000,
                );
                assert!(routed.delivered);
                // No routing notice is needed here because the take is the
                // active recipient and all live member input lands in it.
                studio.apply_routed_midi(routed);
                routed = port_a.route(
                    MidiInputEvent::NoteOff {
                        channel: 1,
                        note: 60,
                    },
                    time + 200_000,
                );
                studio.apply_routed_midi(routed);
                let (_, clip, _) = studio.midi_take.take().unwrap().finish(48_000);
                let recorded = clip.notes.iter().find(|note| note.pitch == 60).unwrap();
                let expression = recorded.expression.as_ref().unwrap();
                assert_eq!(
                    (
                        expression.pitch[0].value,
                        expression.pressure[0].value,
                        expression.timbre[0].value
                    ),
                    (13_000, 80, 110),
                    "Arrangement take must record the pre-record snapshots"
                );
            }
            studio.stop_playback();
            studio.drop_all_drivers();
        }
    }
}

#[cfg(test)]
mod equal_tick_overdub_regression_tests {
    use super::*;

    #[test]
    fn arrangement_overdub_replacing_the_first_authored_breakpoint_keeps_the_tick_zero_hold() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new("Equal-tick overdub", Tempo::from_bpm(120.0).unwrap());
        let mut track = Track::new(1, "Keys", TrackKind::Midi);
        let mut existing = MidiClip::new(Vec::new());
        let mut lane = ControllerLane::new(ControllerTarget::Cc(64));
        lane.midi_channel = Some(1);
        lane.start_at_first = false;
        lane.set_point(960, ControllerTarget::Cc(64).from_raw(0), true);
        existing.controllers.push(lane);
        track.clips.push(Clip {
            id: 7,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(4 * PPQ),
            kind: ClipKind::Midi(existing),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        });
        studio.project.tracks = vec![track];
        studio.selected_track = Some(1);
        studio.selected_clip = Some(7);
        studio.next_id = 10;
        studio.view = View::Arrangement;
        studio.midi_overdub = true;
        let mut take = MidiTake::new(1, 0, 48_000, studio.project.tempo_map.clone());
        take.mpe_enabled = true;
        take.start_tick = 960;
        take.overdub_clip = Some(7);
        // Local tick zero maps to the clip's exact original first breakpoint.
        take.member_controller(1, ControllerTarget::Cc(64), 127, studio.tick_to_frame(960));
        studio.midi_take = Some(take);
        studio.playhead_frame = studio.tick_to_frame(2400);
        studio.finish_midi_take();
        let ClipKind::Midi(merged) = &studio.project.tracks[0].clips[0].kind else {
            panic!("expected MIDI clip")
        };
        let lane = merged
            .controllers
            .iter()
            .find(|lane| lane.target == ControllerTarget::Cc(64) && lane.midi_channel == Some(1))
            .expect("merged sustain lane");
        let events = daw_core::clip_controller_events(std::slice::from_ref(lane), 1920, false);
        assert!(
            events.iter().any(|event| event.tick == 0 && event.raw == 0),
            "equal-tick overdub must keep the pre-overdub tick-zero hold: {events:?}"
        );
        assert!(
            events
                .iter()
                .all(|event| event.tick >= 960 || event.raw == 0),
            "replacement at tick 960 leaked before its own tick: {events:?}"
        );
        assert!(
            events
                .iter()
                .any(|event| event.tick == 960 && event.raw == 127),
            "equal-tick replacement missing: {events:?}"
        );
    }

    #[test]
    fn arrangement_overdub_restoration_steps_from_existing_unstepped_hold() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new("Restoration overdub", Tempo::from_bpm(120.0).unwrap());
        let mut track = Track::new(1, "Keys", TrackKind::Midi);
        let mut existing = MidiClip::new(Vec::new());
        let mut lane = ControllerLane::new(ControllerTarget::Cc(11));
        lane.midi_channel = Some(1);
        lane.start_at_first = false;
        lane.set_point(0, ControllerTarget::Cc(11).from_raw(0), false);
        existing.controllers.push(lane);
        track.clips.push(Clip {
            id: 7,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(4 * PPQ),
            kind: ClipKind::Midi(existing),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        });
        studio.project.tracks = vec![track];
        studio.selected_track = Some(1);
        studio.selected_clip = Some(7);
        studio.next_id = 10;
        studio.view = View::Arrangement;
        studio.midi_overdub = true;
        let mut take = MidiTake::new(1, 0, 48_000, studio.project.tempo_map.clone());
        take.mpe_enabled = true;
        take.overdub_clip = Some(7);
        take.member_controller_restore(1, ControllerTarget::Cc(11), 127, studio.tick_to_frame(480));
        studio.midi_take = Some(take);
        studio.playhead_frame = studio.tick_to_frame(960);
        studio.finish_midi_take();
        let ClipKind::Midi(merged) = &studio.project.tracks[0].clips[0].kind else {
            panic!("expected MIDI clip")
        };
        let lane = merged
            .controllers
            .iter()
            .find(|lane| lane.target == ControllerTarget::Cc(11) && lane.midi_channel == Some(1))
            .expect("merged expression lane");
        let events = daw_core::clip_controller_events(std::slice::from_ref(lane), 1920, false);
        assert!(
            events
                .iter()
                .filter(|event| event.tick < 480)
                .all(|event| event.raw == 0),
            "overdub restoration must not ramp toward 127 before its tick: {events:?}"
        );
        assert!(
            events
                .iter()
                .any(|event| event.tick == 480 && event.raw == 127),
            "overdub restoration missing at tick 480: {events:?}"
        );
    }
}

#[cfg(test)]
mod overdub_ramp_trajectory_tests {
    use super::*;

    #[test]
    fn arrangement_overdub_keeps_ramp_before_stepped_restoration_hold() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new("Ramp overdub", Tempo::from_bpm(120.0).unwrap());
        let mut track = Track::new(1, "Keys", TrackKind::Midi);
        let existing = MidiClip::new(Vec::new());
        track.clips.push(Clip {
            id: 7,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(4 * PPQ),
            kind: ClipKind::Midi(existing),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        });
        studio.project.tracks = vec![track];
        studio.selected_track = Some(1);
        studio.selected_clip = Some(7);
        studio.next_id = 10;
        studio.view = View::Arrangement;
        studio.midi_overdub = true;
        let mut take = MidiTake::new(1, 0, 48_000, studio.project.tempo_map.clone());
        take.mpe_enabled = true;
        take.overdub_clip = Some(7);
        take.member_controller(1, ControllerTarget::Cc(11), 20, studio.tick_to_frame(0));
        take.member_controller(1, ControllerTarget::Cc(11), 100, studio.tick_to_frame(240));
        take.member_controller_restore(1, ControllerTarget::Cc(11), 127, studio.tick_to_frame(480));
        studio.midi_take = Some(take);
        studio.playhead_frame = studio.tick_to_frame(960);
        studio.finish_midi_take();
        let ClipKind::Midi(merged) = &studio.project.tracks[0].clips[0].kind else {
            panic!("expected MIDI clip")
        };
        let lane = merged
            .controllers
            .iter()
            .find(|lane| lane.target == ControllerTarget::Cc(11) && lane.midi_channel == Some(1))
            .expect("merged expression lane");
        let raw_at = |tick: i64| ControllerTarget::Cc(11).to_raw(lane.value_at(tick).unwrap());
        let midpoint = raw_at(120);
        assert!(
            midpoint > 20 && midpoint < 100,
            "legitimate 20->100 ramp was replaced by a hold: midpoint={midpoint}, points={:?}",
            lane.points
        );
        assert_eq!(raw_at(240), 100);
        assert_eq!(
            raw_at(479),
            100,
            "restoration holds previous value until its tick"
        );
        assert_eq!(raw_at(480), 127);
    }
}

#[cfg(test)]
mod delivery_reconciliation_tests {
    use super::*;

    #[test]
    fn replay_keeps_accepted_duplicates_and_same_tick_replacements() {
        let target = ControllerTarget::Cc(11);
        for (frame, value) in [(960, 96), (1_440, 64)] {
            let mut take = MidiTake::new(1, 0, 48_000, daw_core::TempoMap::default());
            take.controller_tracked(1, target, 32, 480);
            take.controller_tracked(2, target, 64, 960);
            // Either overwrite the rejected point or repeat its value later.
            // In the latter case the optimistic lane suppresses the repeat.
            take.controller_tracked(3, target, value, frame);
            take.controller_tracked(4, target, 70, 1_920);
            take.controller_tracked(5, target, 100, 2_400);
            assert!(take.rollback_delivery(2));
            assert!(take.rollback_delivery(4));
            assert!(!take.rollback_delivery(2));

            let mut control = MidiTake::new(1, 0, 48_000, daw_core::TempoMap::default());
            control.controller(target, 32, 480);
            control.controller(target, value, frame);
            control.controller(target, 100, 2_400);
            assert_eq!(take.controllers, control.controllers);
        }
    }

    #[test]
    fn replay_preserves_accepted_expression_after_note_closes() {
        let port: Arc<str> = Arc::from("P");
        let mut take = MidiTake::new(1, 0, 48_000, daw_core::TempoMap::default());
        take.mpe_enabled = true;
        assert!(take.note_on_from_port_with_channel(1, 60, 90, 0, Arc::clone(&port), Some(1)));
        let mut control = take.clone();
        let target = ControllerTarget::Cc(11);
        take.member_controller_tracked(2, 1, target, 30, 480);
        take.member_expression_from_port_tracked(2, 1, 0, 12_000, 480, &port);
        take.member_controller_tracked(3, 1, target, 95, 960);
        take.member_expression_from_port_tracked(3, 1, 0, 9_000, 960, &port);
        take.note_off_from_port_tracked(1, 60, 1_440, &port, 4);
        assert!(take.rollback_delivery(2));
        control.member_controller(1, target, 95, 960);
        control.member_expression_from_port(1, 0, 9_000, 960, &port);
        control.note_off_from_port(1, 60, 1_440, &port);
        assert_eq!(take.notes, control.notes);
        assert_eq!(take.member_controllers, control.member_controllers);
        assert_eq!(take.port_states, control.port_states);
        assert!(take.held.is_empty());
    }

    #[test]
    fn rejected_note_pair_leaves_later_accepted_note_intact() {
        for reject in [false, true] {
            let mut take = MidiTake::new(1, 0, 48_000, daw_core::TempoMap::default());
            let port: Arc<str> = Arc::from("P");
            for (pitch, start, id) in [(60, 480, 1), (48, 1_440, 3)] {
                assert!(take.note_on_from_port_with_channel_tracked(
                    1,
                    pitch,
                    100,
                    start,
                    Arc::clone(&port),
                    Some(1),
                    id,
                ));
                take.note_off_from_port_tracked(1, pitch, start + 480, &port, id + 1);
            }
            if reject {
                // A collateral discard may be reported after the failing
                // release, so rejection order can't drive the unwind.
                assert!(take.rollback_deliveries(&[2, 1]));
            }
            assert!(take.held.is_empty());
            let (_, clip, _) = take.finish(4_800);
            let pitches: Vec<_> = clip.notes.iter().map(|note| note.pitch).collect();
            assert_eq!(pitches, if reject { vec![48] } else { vec![60, 48] });
        }
    }

    #[test]
    fn rollback_restores_controller_expression_sustain_and_synthetic_restore() {
        let port: Arc<str> = Arc::from("P");
        let mut take = MidiTake::new(1, 0, 48_000, daw_core::TempoMap::default());
        take.mpe_enabled = true;
        assert!(take.note_on_from_port_with_channel(
            1,
            60,
            100,
            0,
            Arc::clone(&port),
            Some(1),
        ));
        let controllers = take.controllers.clone();
        let member_controllers = take.member_controllers.clone();
        let expression = take.expression.clone();
        let before = take.clone();
        let id = 77;
        take.member_controller_tracked(id, 1, ControllerTarget::Cc(7), 0, 480);
        take.member_expression_from_port_tracked(id, 1, 0, 12_000, 480, &port);
        take.set_member_sustain_tracked(id, 1, &port, Some(1), 127);
        take.prepare_expression_port_tracked(id, 1, &port);
        take.reset_cc121_lanes_tracked(id, 960, 1, Some(1));
        take.capture_message_tracked(
            CapturedMidi {
                time_ns: 960,
                channel: 1,
                message: daw_engine::live_plugin::LiveMidiMessage::ControlChange(11, 127),
                position: daw_engine::midi_capture::CapturePosition::Stopped,
                port,
                effective_channel: Some(1),
                sequence: 5,
                restore: true,
                delivery_id: id,
            },
            960,
            id,
        );
        assert_ne!(take.member_controllers, member_controllers);
        assert!(take.rollback_delivery(id));
        assert_eq!(take.controllers, controllers);
        assert_eq!(take.member_controllers, member_controllers);
        assert_eq!(take.expression, expression);
        assert_eq!(take.group_channels, before.group_channels);
        assert_eq!(take.group_sustain, before.group_sustain);
        assert_eq!(take.mpe_pitch, before.mpe_pitch);
        assert_eq!(take.mpe_pressure, before.mpe_pressure);
        assert_eq!(take.mpe_timbre, before.mpe_timbre);
        assert_eq!(take.mpe_port, before.mpe_port);
        assert_eq!(take.port_states, before.port_states);
    }
}

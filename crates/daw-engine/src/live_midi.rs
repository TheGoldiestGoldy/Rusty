// SPDX-License-Identifier: GPL-3.0-or-later
//! Timestamped live MIDI (maturity 2, third stage).
//!
//! Hardware MIDI is stamped with [`live_clock_ns`] on the MIDI input thread
//! and pushed straight into the engine through a [`LiveMidiSender`], so it
//! never waits for a UI frame. The audio callback maps each stamp onto an
//! engine frame with a smoothed clock ([`LiveClock`]) plus one buffer of
//! latency, so an event that arrived during the previous buffer plays at the
//! same offset in this one: constant latency, no jitter from buffer
//! boundaries or the UI.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Instant;

use rtrb::{Consumer, Producer};

use crate::engine::EngineTelemetry;
use crate::live_plugin::LiveMidiMessage;

/// Live MIDI events in flight between the MIDI thread and the callback.
pub const LIVE_MIDI_CAPACITY: usize = 1024;
/// Callback-side live admission failures reported back to capture/UI.
pub const LIVE_REJECTION_CAPACITY: usize = 65_536;
const MAX_RECORDED_REJECTIONS: usize = LIVE_REJECTION_CAPACITY;

/// Callback times more than this many buffers off the smoothed clock reset
/// it (an xrun, a stall or the first callback).
const RESET_BUFFERS: f64 = 2.0;

/// Weight of each callback's measured time in the smoothed clock. Small,
/// so wake-up jitter of a millisecond moves events by about 0.04 ms; the
/// clock settles within about 128 callbacks (under a second at 256 frames).
const SMOOTHING: f64 = 1.0 / 128.0;

/// Monotonic nanoseconds since the clock's epoch (the first call in this
/// process). Lock-free and allocation-free after the first call, which
/// [`crate::create_engine`] makes on the control thread.
pub fn live_clock_ns() -> u64 {
    static EPOCH: OnceLock<Instant> = OnceLock::new();
    let elapsed = EPOCH.get_or_init(Instant::now).elapsed();
    u64::try_from(elapsed.as_nanos()).unwrap_or(u64::MAX)
}

/// One live MIDI message for `node`, stamped with [`live_clock_ns`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimedLiveMidi {
    pub time_ns: u64,
    pub node: u32,
    pub channel: u8,
    pub message: LiveMidiMessage,
    /// Input-routing generation fencing stale events during emergency
    /// recovery. Zero is valid before any recovery barrier.
    pub generation: u64,
    /// Route transaction identity shared by all messages of one routing
    /// event, used to report callback-side admission failures back to
    /// retrospective capture and the active-take mirror. Zero means untagged.
    pub delivery_id: u64,
}

impl TimedLiveMidi {
    /// Use the same recovery rule before and after live-ring admission.
    pub fn release_node(&self) -> Option<u32> {
        crate::engine::lost_release_node(crate::engine::EngineCommand::LiveInputMidi {
            node: self.node,
            channel: self.channel,
            message: self.message,
            generation: self.generation,
        })
    }
}

/// Callback-to-control notifications of live events rejected by the engine's
/// pending store after ring admission succeeded. The callback only pushes a
/// `u64` into the preallocated walkie-talkie ring; readers drain it under a
/// non-realtime mutex.
pub struct LiveDeliveryRejections {
    consumer: Mutex<Option<Consumer<u64>>>,
    state: Mutex<RejectionState>,
    pending: Mutex<VecDeque<u64>>,
    overflowed: Arc<AtomicBool>,
    submitted: AtomicU64,
    settled: Arc<AtomicU64>,
}

#[derive(Default)]
struct RejectionState {
    order: VecDeque<u64>,
    set: HashSet<u64>,
    capture: HashMap<u64, Weak<AtomicBool>>,
    registrations_since_prune: usize,
    rejection_serial: u64,
}

/// One retrospective entry's rejection status, retained independently of the
/// recent-ID cache. Duplicate entries for a transaction share the same flag.
pub(crate) struct CaptureDeliveryStatus {
    registry: Arc<LiveDeliveryRejections>,
    rejected: Arc<AtomicBool>,
}

/// A recording edit can be retired only after all messages submitted before
/// its UI notice have left both the live ring and the callback pending store.
/// A route can send multiple messages with the same (non-contiguous) ID.
#[derive(Clone)]
pub struct TakeDeliveryStatus {
    registry: Arc<LiveDeliveryRejections>,
    through: u64,
    rejected: Arc<AtomicBool>,
}

impl TakeDeliveryStatus {
    /// Control-thread query. Once the engine drops its producer it can
    /// no longer decide queued deliveries, so waiting would be pointless.
    pub fn in_flight(&self) -> bool {
        self.registry.settled.load(Ordering::Acquire) < self.through
            && !self.registry.overflowed()
            && self.registry.consumer.lock().is_ok_and(|slot| {
                slot.as_ref()
                    .is_some_and(|consumer| !consumer.is_abandoned())
            })
    }

    /// `Some(true)` is settled, `Some(false)` rejected. `None` means the
    /// callback still owns a message or the notification ring overflowed.
    pub fn outcome(&self) -> Option<bool> {
        let settled = self.registry.settled.load(Ordering::Acquire) >= self.through;
        // The callback publishes rejection IDs before advancing `settled`.
        self.registry.drain();
        if self.rejected.load(Ordering::Acquire) {
            Some(false)
        } else if self.registry.overflowed() {
            None
        } else {
            settled.then_some(true)
        }
    }
}

impl CaptureDeliveryStatus {
    pub(crate) fn is_rejected(&self) -> bool {
        self.registry.drain();
        self.registry.overflowed() || self.rejected.load(Ordering::Acquire)
    }
}

impl LiveDeliveryRejections {
    pub(crate) fn new(consumer: Consumer<u64>) -> Self {
        Self {
            consumer: Mutex::new(Some(consumer)),
            state: Mutex::new(RejectionState::default()),
            pending: Mutex::new(VecDeque::new()),
            overflowed: Arc::new(AtomicBool::new(false)),
            submitted: AtomicU64::new(0),
            settled: Arc::new(AtomicU64::new(0)),
        }
    }

    pub(crate) fn overflow_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.overflowed)
    }

    pub(crate) fn settled_counter(&self) -> Arc<AtomicU64> {
        Arc::clone(&self.settled)
    }

    pub fn track_take(self: &Arc<Self>, delivery_id: u64) -> TakeDeliveryStatus {
        let status = self.track_capture(delivery_id);
        TakeDeliveryStatus {
            registry: status.registry,
            through: self.submitted.load(Ordering::Acquire),
            rejected: status.rejected,
        }
    }

    fn drain(&self) {
        // Keep the consumer locked until its batch is published, so another
        // reader can't observe an empty ring before the IDs are visible.
        let Ok(mut slot) = self.consumer.lock() else {
            return;
        };
        let Some(consumer) = slot.as_mut() else {
            return;
        };
        let mut fresh = Vec::new();
        while let Ok(id) = consumer.pop() {
            fresh.push(id);
        }
        if !fresh.is_empty() {
            self.record(fresh);
        }
    }

    /// Reject a transaction on the control side whose messages never reached
    /// the ring, so capture and take edits already tagged with it are undone
    /// exactly like after a callback rejection.
    pub fn reject_unpublished(&self, delivery_id: u64) {
        if delivery_id != 0 {
            self.record(vec![delivery_id]);
        }
    }

    fn record(&self, fresh: Vec<u64>) {
        if let Ok(mut state) = self.state.lock() {
            state.rejection_serial = state.rejection_serial.wrapping_add(1);
            for id in &fresh {
                if let Some(flag) = state.capture.get(id).and_then(Weak::upgrade) {
                    flag.store(true, Ordering::Release);
                }
                if state.set.insert(*id) {
                    state.order.push_back(*id);
                    while state.order.len() > MAX_RECORDED_REJECTIONS {
                        if let Some(old) = state.order.pop_front() {
                            state.set.remove(&old);
                        }
                    }
                }
            }
        }
        if let Ok(mut pending) = self.pending.lock() {
            // These IDs wake the UI. A stalled poll must not grow a second
            // unbounded queue. Pinned transaction flags above remain authoritative
            // for every take edit, including IDs beyond the notification limit.
            let room = LIVE_REJECTION_CAPACITY.saturating_sub(pending.len());
            pending.extend(fresh.into_iter().take(room));
        }
    }

    pub(crate) fn track_capture(self: &Arc<Self>, delivery_id: u64) -> CaptureDeliveryStatus {
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        let rejected = if let Some(flag) = state.capture.get(&delivery_id).and_then(Weak::upgrade) {
            flag
        } else {
            state.registrations_since_prune += 1;
            if state.registrations_since_prune == LIVE_MIDI_CAPACITY {
                state.capture.retain(|_, flag| flag.strong_count() != 0);
                state.registrations_since_prune = 0;
            }
            let flag = Arc::new(AtomicBool::new(state.set.contains(&delivery_id)));
            state.capture.insert(delivery_id, Arc::downgrade(&flag));
            flag
        };
        CaptureDeliveryStatus {
            registry: Arc::clone(self),
            rejected,
        }
    }

    /// True when the callback reported that this delivery failed admission.
    pub fn is_rejected(&self, delivery_id: u64) -> bool {
        if delivery_id == 0 {
            return false;
        }
        self.drain();
        if self.overflowed.load(Ordering::Acquire) {
            return true;
        }
        self.state
            .lock()
            .is_ok_and(|state| state.set.contains(&delivery_id))
    }

    /// Non-consuming change marker for control-side delivery journals.
    /// Even a different reader draining the callback ring advances it.
    pub fn rejection_serial(&self) -> u64 {
        self.drain();
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .rejection_serial
    }

    /// Consume a bounded batch of rejected IDs. A nonempty batch prompts the
    /// take to check all retained statuses, including any coalesced notices.
    pub fn take_newly_rejected(&self) -> Vec<u64> {
        self.drain();
        self.pending
            .lock()
            .ok()
            .map(|mut pending| pending.drain(..).collect())
            .unwrap_or_default()
    }

    pub fn overflowed(&self) -> bool {
        self.overflowed.load(Ordering::Acquire)
    }
}

/// Sends timestamped live MIDI to one engine. Clones share the same queue;
/// use it from any non-audio thread (it takes a short lock).
#[derive(Clone)]
pub struct LiveMidiSender {
    producer: Arc<Mutex<LiveProducer>>,
    telemetry: Arc<EngineTelemetry>,
    rejections: Arc<LiveDeliveryRejections>,
}

struct LiveProducer {
    ring: Producer<TimedLiveMidi>,
    /// Slots promised to unpublished [`LiveMidiGroup`]s. The callback only
    /// frees slots, so a promise holds as long as other sends respect it.
    reserved: usize,
}

impl LiveProducer {
    fn unreserved(&self) -> usize {
        self.ring.slots().saturating_sub(self.reserved)
    }
}

/// Messages of one route transaction, staged until [`Self::publish`] makes
/// all of them visible to the callback at once. Dropping it publishes nothing.
///
/// Every message must carry the same nonzero `delivery_id`: the callback
/// recognizes a group by its run of equal IDs in the ring.
pub struct LiveMidiGroup {
    sender: LiveMidiSender,
    reserved: usize,
    events: Vec<TimedLiveMidi>,
}

impl LiveMidiGroup {
    /// Stage one message. Beyond the reserved length this needs another free
    /// slot; false means the group is incomplete and must not be published.
    pub fn push(&mut self, event: TimedLiveMidi) -> bool {
        if self.events.len() == self.reserved {
            if !self.sender.reserve(1) {
                return false;
            }
            self.reserved += 1;
        }
        self.events.push(event);
        true
    }

    /// Destination nodes of the staged messages, with repeats.
    pub fn nodes(&self) -> impl Iterator<Item = u32> + '_ {
        self.events.iter().map(|event| event.node)
    }

    /// Destinations the callback will silence if admission fails. Reuse
    /// the engine's exact release policy, including synthetic releases.
    pub fn release_nodes(&self) -> impl Iterator<Item = u32> + '_ {
        self.events.iter().filter_map(TimedLiveMidi::release_node)
    }

    /// Publish every staged message with one ring update, or none of them.
    pub fn publish(mut self) -> bool {
        let reserved = std::mem::take(&mut self.reserved);
        let Ok(mut producer) = self.sender.producer.lock() else {
            return false;
        };
        producer.reserved = producer.reserved.saturating_sub(reserved);
        if self.events.is_empty() {
            return true;
        }
        if producer.ring.push_entire_slice(&self.events).is_err() {
            // Unreachable while every sender respects the reservation.
            self.sender.count_overflow();
            return false;
        }
        self.sender
            .rejections
            .submitted
            .fetch_add(self.events.len() as u64, Ordering::Release);
        true
    }
}

impl Drop for LiveMidiGroup {
    fn drop(&mut self) {
        if self.reserved > 0
            && let Ok(mut producer) = self.sender.producer.lock()
        {
            producer.reserved = producer.reserved.saturating_sub(self.reserved);
        }
    }
}

impl LiveMidiSender {
    pub(crate) fn new(
        producer: Producer<TimedLiveMidi>,
        telemetry: Arc<EngineTelemetry>,
        rejections: Arc<LiveDeliveryRejections>,
    ) -> Self {
        Self {
            producer: Arc::new(Mutex::new(LiveProducer {
                ring: producer,
                reserved: 0,
            })),
            telemetry,
            rejections,
        }
    }

    fn count_overflow(&self) {
        self.telemetry
            .queue_overflows
            .fetch_add(1, Ordering::Relaxed);
    }

    fn reserve(&self, len: usize) -> bool {
        let reserved = self.producer.lock().is_ok_and(|mut producer| {
            if producer.unreserved() < len {
                return false;
            }
            producer.reserved += len;
            true
        });
        if !reserved {
            self.count_overflow();
        }
        reserved
    }

    /// Reserve room for one transaction of `len` messages before any of its
    /// side effects happen. `None` when the queue cannot take all of them,
    /// counted as one queue overflow.
    pub fn reserve_group(&self, len: usize) -> Option<LiveMidiGroup> {
        self.reserve(len).then(|| LiveMidiGroup {
            sender: self.clone(),
            reserved: len,
            events: Vec::with_capacity(len),
        })
    }

    /// Queue all of `events` (one transaction, see [`LiveMidiGroup`]) or none.
    pub fn send_group(&self, events: &[TimedLiveMidi]) -> bool {
        let Some(mut group) = self.reserve_group(events.len()) else {
            return false;
        };
        events.iter().all(|&event| group.push(event)) && group.publish()
    }

    pub fn delivery_rejections(&self) -> Arc<LiveDeliveryRejections> {
        Arc::clone(&self.rejections)
    }

    /// Queue one event. False when the queue is full, which is counted as
    /// a queue overflow (the status bar shows DROPPED). Messages sharing a
    /// `delivery_id` must go through [`Self::send_group`] instead.
    pub fn send(&self, event: TimedLiveMidi) -> bool {
        let sent = self.producer.lock().is_ok_and(|mut producer| {
            if producer.unreserved() == 0 || producer.ring.push(event).is_err() {
                return false;
            }
            self.rejections.submitted.fetch_add(1, Ordering::Release);
            true
        });
        if !sent {
            self.count_overflow();
        }
        sent
    }

    /// Read the callback clock from the MIDI input thread so retrospective
    /// recording can keep the position at arrival, across later seeks.
    pub fn clock_snapshot(&self) -> Option<LiveClockSnapshot> {
        self.telemetry.live_clock()
    }

    /// True when both send to the same engine.
    pub fn same_engine(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.producer, &other.producer)
    }
}

/// Where the clock says a callback starts: `ref_ns` is the smoothed time of
/// engine frame `ref_frame`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LiveClock {
    pub ref_ns: f64,
    pub ref_frame: u64,
    pub sample_rate: u32,
    valid: bool,
}

impl LiveClock {
    pub fn new(sample_rate: u32) -> Self {
        Self {
            sample_rate,
            ..Self::default()
        }
    }

    /// Feed the time a callback for `frame` started. Follows the device
    /// slowly, so wake-up jitter does not move events; jumps on a reset.
    pub fn update(&mut self, now_ns: u64, frame: u64, buffer_frames: usize) {
        let ns_per_frame = 1e9 / f64::from(self.sample_rate.max(1));
        let now = now_ns as f64;
        if self.valid && frame >= self.ref_frame {
            let predicted = self.ref_ns + (frame - self.ref_frame) as f64 * ns_per_frame;
            let error = now - predicted;
            if error.abs() <= RESET_BUFFERS * buffer_frames.max(1) as f64 * ns_per_frame {
                self.ref_ns = predicted + error * SMOOTHING;
                self.ref_frame = frame;
                return;
            }
        }
        self.ref_ns = now;
        self.ref_frame = frame;
        self.valid = true;
    }

    /// Engine frame at which an event stamped `time_ns` plays, `latency`
    /// frames after its time on the clock. Never before `ref_frame`.
    pub fn frame_at(&self, time_ns: u64, latency: u64) -> u64 {
        let offset = self.offset_at(time_ns, latency);
        self.ref_frame.saturating_add(offset.max(0) as u64)
    }

    /// Frames from `ref_frame` to where an event stamped `time_ns` plays,
    /// negative when that is before the reference.
    pub fn offset_at(&self, time_ns: u64, latency: u64) -> i64 {
        let frames = (time_ns as f64 - self.ref_ns) * f64::from(self.sample_rate) / 1e9;
        frames.round() as i64 + latency as i64
    }
}

/// A consistent copy of the callback's live clock, for the control thread:
/// where live MIDI stamped at a given time plays, on the engine and the
/// project timeline. See [`EngineTelemetry::live_clock`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LiveClockSnapshot {
    pub clock: LiveClock,
    /// Frames of latency added to every live event (the last buffer size).
    pub latency: u64,
    /// Project frame at `clock.ref_frame`.
    pub project_frame: u64,
    pub playing: bool,
}

impl LiveClockSnapshot {
    /// Engine frame at which an event stamped `time_ns` plays.
    pub fn engine_frame_at(&self, time_ns: u64) -> u64 {
        self.clock.frame_at(time_ns, self.latency)
    }

    /// Project frame at which an event stamped `time_ns` plays (the
    /// position a recording should store), also for events the callback
    /// already played. Loop wraps are not followed.
    pub fn project_frame_at(&self, time_ns: u64) -> u64 {
        if !self.playing {
            return self.project_frame;
        }
        let offset = self.clock.offset_at(time_ns, self.latency);
        self.project_frame.saturating_add_signed(offset)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steady_callbacks_map_an_event_one_buffer_later() {
        let mut clock = LiveClock::new(48_000);
        // 256-frame buffers, exactly on time.
        let period = 256.0 * 1e9 / 48_000.0;
        for k in 0..20_u64 {
            clock.update((k as f64 * period) as u64, k * 256, 256);
        }
        // An event 100 frames into callback 18's buffer time plays 100
        // frames into callback 19's buffer.
        let time = (18.0 * period + 100.0 * 1e9 / 48_000.0) as u64;
        assert_eq!(clock.frame_at(time, 256), 19 * 256 + 100);
    }

    #[test]
    fn wake_up_jitter_barely_moves_the_clock_and_a_stall_resets_it() {
        let mut clock = LiveClock::new(48_000);
        let period = 256.0 * 1e9 / 48_000.0;
        let mut seed = 7_u32;
        for k in 0..400_u64 {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            // Up to +-1 ms late or early.
            let jitter = (f64::from(seed >> 8) / f64::from(1 << 24) - 0.5) * 2e6;
            clock.update((k as f64 * period + 5e9 + jitter) as u64, k * 256, 256);
        }
        let ideal = 5e9 + 399.0 * period;
        assert!(
            (clock.ref_ns - ideal).abs() < 0.25e6,
            "{}",
            clock.ref_ns - ideal
        );
        // Ten buffers late: an xrun. The clock follows at once.
        clock.update((ideal + 11.0 * period) as u64, 400 * 256, 256);
        assert_eq!(clock.ref_ns, (ideal + 11.0 * period) as u64 as f64);
    }

    #[test]
    fn early_stamps_clamp_to_the_reference_frame() {
        let mut clock = LiveClock::new(48_000);
        clock.update(1_000_000_000, 48_000, 256);
        assert_eq!(clock.frame_at(0, 256), 48_000);
    }

    fn test_sender(capacity: usize) -> (LiveMidiSender, Consumer<TimedLiveMidi>) {
        let (producer, consumer) = rtrb::RingBuffer::new(capacity);
        let (_, rejections) = rtrb::RingBuffer::new(4);
        let sender = LiveMidiSender::new(
            producer,
            Arc::new(EngineTelemetry::default()),
            Arc::new(LiveDeliveryRejections::new(rejections)),
        );
        (sender, consumer)
    }

    fn message(delivery_id: u64, note: u8) -> TimedLiveMidi {
        TimedLiveMidi {
            time_ns: 0,
            node: 2,
            channel: 0,
            message: LiveMidiMessage::NoteOn(note, 100),
            generation: 0,
            delivery_id,
        }
    }

    #[test]
    fn a_group_is_published_whole_or_not_at_all_at_the_ring_boundary() {
        for occupied in [1, 2] {
            let (sender, mut ring) = test_sender(4);
            for _ in 0..occupied {
                assert!(sender.send(message(0, 1)));
            }
            let group = [message(7, 60), message(7, 61), message(7, 62)];
            let fits = occupied == 1;
            assert_eq!(sender.send_group(&group), fits);
            let submitted = sender.rejections.submitted.load(Ordering::Acquire);
            assert_eq!(submitted, if fits { 4 } else { 2 });
            assert_eq!(ring.slots(), submitted as usize);
            assert_eq!(
                sender.telemetry.queue_overflows.load(Ordering::Relaxed),
                u64::from(!fits)
            );
            for _ in 0..occupied {
                assert_eq!(ring.pop().unwrap().delivery_id, 0);
            }
            if fits {
                for expected in group {
                    assert_eq!(ring.pop().unwrap(), expected);
                }
            } else {
                // The failed reservation left nothing behind.
                assert!(sender.send_group(&[message(8, 1); 4]));
            }
        }
    }

    #[test]
    fn a_staged_group_is_invisible_and_keeps_its_slots_until_published_or_dropped() {
        let (sender, ring) = test_sender(4);
        let mut group = sender.reserve_group(3).unwrap();
        assert!(group.push(message(7, 60)));
        assert_eq!(ring.slots(), 0);
        assert!(sender.send(message(0, 1)), "one slot is not reserved");
        assert!(!sender.send(message(0, 1)), "reserved slots are taken");
        assert!(group.push(message(7, 61)));
        assert!(group.push(message(7, 62)));
        assert!(
            !group.push(message(7, 63)),
            "no room beyond the reservation"
        );
        assert!(group.publish());
        assert_eq!(ring.slots(), 4);
        assert_eq!(sender.rejections.submitted.load(Ordering::Acquire), 4);

        let (sender, ring) = test_sender(2);
        let mut group = sender.reserve_group(2).unwrap();
        assert!(group.push(message(7, 60)));
        drop(group);
        assert_eq!(ring.slots(), 0, "a dropped group publishes nothing");
        assert!(sender.send(message(0, 1)) && sender.send(message(0, 2)));
    }

    #[test]
    fn rejecting_an_unpublished_group_invalidates_its_tagged_edits() {
        let (sender, _ring) = test_sender(2);
        let registry = sender.delivery_rejections();
        let status = registry.track_take(7);
        registry.reject_unpublished(7);
        registry.reject_unpublished(0);
        assert_eq!(status.outcome(), Some(false));
        assert_eq!(registry.take_newly_rejected(), vec![7]);
        assert!(!registry.is_rejected(0));
    }

    #[test]
    fn take_delivery_flag_outlives_bounded_notification_batch() {
        let (mut tx, rx) = rtrb::RingBuffer::new(LIVE_REJECTION_CAPACITY);
        let registry = Arc::new(LiveDeliveryRejections::new(rx));
        let last = LIVE_REJECTION_CAPACITY as u64 + 1;
        let status = registry.track_take(last);
        for id in 1..last {
            tx.push(id).unwrap();
        }
        assert!(registry.is_rejected(1));
        tx.push(last).unwrap();
        assert_eq!(status.outcome(), Some(false));
        let batch = registry.take_newly_rejected();
        assert_eq!(batch.len(), LIVE_REJECTION_CAPACITY);
        assert!(!batch.contains(&last));
        assert_eq!(status.outcome(), Some(false));
        assert!(!registry.overflowed());
    }

    #[test]
    fn rejection_cache_covers_history_lifetime_and_evicts_only_the_oldest() {
        use rtrb::RingBuffer;
        let (mut tx, rx) = RingBuffer::new(LIVE_REJECTION_CAPACITY);
        let rejections = LiveDeliveryRejections::new(rx);
        for id in 1..=LIVE_REJECTION_CAPACITY as u64 {
            tx.push(id).unwrap();
        }
        assert!(rejections.is_rejected(1));
        tx.push(u64::MAX).unwrap();
        assert!(rejections.is_rejected(u64::MAX));
        assert!(
            !rejections.is_rejected(1),
            "only the oldest rejection may leave the full history-lifetime cache"
        );
    }
}

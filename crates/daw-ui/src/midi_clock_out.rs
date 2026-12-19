// SPDX-License-Identifier: GPL-3.0-or-later
use daw_core::time::{PPQ, TempoMap, TempoTimeline};
use daw_engine::{
    LiveClockSnapshot, engine::EngineTelemetry, live_clock_ns, midi_clock::ClockPulse,
};
use midir::{MidiOutput, MidiOutputConnection};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::Duration;

/// One enabled ALSA destination. Port I/O and deadline waits live exclusively
/// on this thread. Disconnecting the sender wakes it and sends Stop on exit.
pub(crate) struct ClockPort {
    tx: Option<mpsc::Sender<Source>>,
    worker: Option<thread::JoinHandle<Result<(), String>>>,
    map: Option<TempoMap>,
    telemetry: Option<Arc<EngineTelemetry>>,
    pub offset_ms: i32,
    offset_sent: i32,
}

struct Source {
    telemetry: Option<Arc<EngineTelemetry>>,
    timeline: TempoTimeline,
    start_frame: u64,
    offset_ms: i32,
}

impl ClockPort {
    pub fn open(name: String) -> Result<Self, String> {
        let output = MidiOutput::new("Rusty clock").map_err(|e| e.to_string())?;
        // Saved clock outputs use the stable identity without ALSA's transient
        // `client:port` address; only one unambiguous live port may match.
        let wanted = daw_core::midi_map::stable_midi_port_name(&name);
        let mut matches = output.ports().into_iter().filter(|port| {
            output
                .port_name(port)
                .ok()
                .is_some_and(|found| daw_core::midi_map::stable_midi_port_name(&found) == wanted)
        });
        let port = match (matches.next(), matches.next()) {
            (Some(port), None) => port,
            (Some(_), Some(_)) => {
                return Err(format!(
                    "several MIDI clock output ports are named {wanted}; cannot choose safely"
                ));
            }
            _ => return Err(format!("MIDI clock output disconnected: {wanted}")),
        };
        let connection = output
            .connect(&port, "Rusty clock")
            .map_err(|e| e.to_string())?;
        let (tx, rx) = mpsc::channel();
        let worker = thread::Builder::new()
            .name("rusty-midi-clock".into())
            .spawn(move || dispatch(connection, rx))
            .map_err(|e| e.to_string())?;
        Ok(Self {
            tx: Some(tx),
            worker: Some(worker),
            map: None,
            telemetry: None,
            offset_ms: 0,
            offset_sent: 0,
        })
    }

    pub fn sync(
        &mut self,
        telemetry: Option<&Arc<EngineTelemetry>>,
        map: &TempoMap,
        rate: u32,
        start_frame: u64,
    ) -> Result<(), String> {
        if self.worker.as_ref().is_some_and(|w| w.is_finished()) {
            return self
                .worker
                .take()
                .unwrap()
                .join()
                .map_err(|_| "MIDI clock worker panicked")?
                .and(Err("MIDI clock destination closed".into()));
        }
        let same = match (&self.telemetry, telemetry) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        if same && self.map.as_ref() == Some(map) && self.offset_sent == self.offset_ms {
            return Ok(());
        }
        let timeline = TempoTimeline::new(map, rate).map_err(|e| e.to_string())?;
        self.tx
            .as_ref()
            .unwrap()
            .send(Source {
                telemetry: telemetry.cloned(),
                timeline,
                start_frame,
                offset_ms: self.offset_ms,
            })
            .map_err(|_| "MIDI clock destination closed")?;
        self.map = Some(map.clone());
        self.telemetry = telemetry.cloned();
        self.offset_sent = self.offset_ms;
        Ok(())
    }
}

impl Drop for ClockPort {
    fn drop(&mut self) {
        self.tx.take();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

#[derive(Default)]
struct Schedule {
    next: Option<ClockPulse>,
    // Difference is invariant while the engine advances without a seek or wrap.
    origin: Option<i128>,
    first_play: bool,
}

impl Schedule {
    fn stop(&mut self, mut send: impl FnMut(&[u8]) -> Result<(), String>) -> Result<(), String> {
        if self.next.take().is_some() {
            send(&[0xfc])?;
        }
        self.origin = None;
        Ok(())
    }

    // A receiver can only address six-clock steps with SPP. Resume on the
    // next representable boundary, with the following clock as its first pulse.
    fn reposition(
        &mut self,
        timeline: &TempoTimeline,
        frame: u64,
        mut send: impl FnMut(&[u8]) -> Result<(), String>,
    ) -> Result<(), String> {
        let tick = if frame == 0 {
            0
        } else {
            timeline.next_grid(frame - 1, PPQ / 4)
        };
        let position = tick / (PPQ / 4);
        if position > 16383 {
            return Err("MIDI song position exceeds the 14-bit destination range".into());
        }
        send(&[0xf2, (position & 127) as u8, (position >> 7) as u8])?;
        send(&[0xfb])?;
        self.next = Some(ClockPulse::at_or_after(
            timeline,
            timeline.frame_at_tick(tick),
        ));
        Ok(())
    }

    fn poll(
        &mut self,
        source: &Source,
        clock: LiveClockSnapshot,
        now: u64,
        mut send: impl FnMut(&[u8]) -> Result<(), String>,
    ) -> Result<Duration, String> {
        let rate = clock.clock.sample_rate;
        let offset = (f64::from(source.offset_ms) * f64::from(rate) / 1000.).round() as i64;
        let origin = i128::from(clock.project_frame) - i128::from(clock.clock.ref_frame);
        // Never free-run through a suspended or starved driver.
        let elapsed_ns = (now as f64 - clock.clock.ref_ns).max(0.);
        if !clock.playing || elapsed_ns > (4e9 * clock.latency as f64 / f64::from(rate)).max(50e6) {
            self.stop(send)?;
            return Ok(Duration::from_millis(1));
        }
        if self.origin != Some(origin) {
            self.stop(&mut send)?;
            let frame = if self.first_play {
                self.first_play = false;
                source.start_frame
            } else {
                clock.project_frame
            };
            if frame == 0 {
                send(&[0xfa])?;
                self.next = Some(ClockPulse::at_or_after(&source.timeline, 0));
            } else {
                self.reposition(&source.timeline, frame, &mut send)?;
            }
            self.origin = Some(origin);
        }
        let cursor = self.next.as_mut().unwrap();
        let target = cursor.frame(&source.timeline, offset);
        let deadline = clock.clock.ref_ns
            + (target as f64 - clock.project_frame as f64) * 1e9 / f64::from(rate);
        if deadline <= now as f64 {
            send(&[0xf8])?;
            cursor.advance();
            // A late userspace wakeup must not send a burst of overdue clocks.
            let now_frame = clock
                .project_frame
                .saturating_add((elapsed_ns * f64::from(rate) / 1e9) as u64);
            if cursor.frame(&source.timeline, offset) <= now_frame {
                send(&[0xfc])?;
                self.reposition(
                    &source.timeline,
                    now_frame.saturating_add(1).saturating_add_signed(-offset),
                    &mut send,
                )?;
            }
            return Ok(Duration::ZERO);
        }
        Ok(Duration::from_nanos(
            ((deadline - now as f64) as u64).min(1_000_000),
        ))
    }
}

fn dispatch(mut output: MidiOutputConnection, rx: mpsc::Receiver<Source>) -> Result<(), String> {
    let mut source: Option<Source> = None;
    let mut schedule = Schedule::default();
    let mut send = |bytes: &[u8]| output.send(bytes).map_err(|e| e.to_string());
    loop {
        let mut wait = Duration::from_millis(10);
        if let Some(source) = &source
            && let Some(clock) = source.telemetry.as_ref().and_then(|t| t.live_clock())
        {
            wait = schedule.poll(source, clock, live_clock_ns(), &mut send)?;
        }
        match rx.recv_timeout(wait) {
            Ok(new) => {
                let same_engine = source
                    .as_ref()
                    .and_then(|s| s.telemetry.as_ref())
                    .zip(new.telemetry.as_ref())
                    .is_some_and(|(a, b)| Arc::ptr_eq(a, b));
                if !same_engine {
                    schedule.stop(&mut send)?;
                    schedule.first_play = true;
                }
                source = Some(new);
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => return schedule.stop(send),
            Err(mpsc::RecvTimeoutError::Timeout) => (),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use daw_core::Tempo;
    use daw_engine::LiveClock;

    #[test]
    fn clock_dispatch_tracks_transport_offsets_seek_and_callback_loss() {
        let map = TempoMap::new(Tempo::from_bpm(120.).unwrap());
        for offset in [-5, 0, 7] {
            let source = Source {
                telemetry: None,
                timeline: TempoTimeline::new(&map, 48_000).unwrap(),
                offset_ms: offset,
                start_frame: 0,
            };
            let mut schedule = Schedule {
                first_play: true,
                ..Schedule::default()
            };
            let mut clock = LiveClock::new(48_000);
            let mut log = Vec::new();
            for frame in (0..24_000).step_by(4) {
                let now = frame * 1_000_000_000 / 48_000;
                if frame % 128 == 0 {
                    clock.update(now, frame, 128);
                }
                let snapshot = LiveClockSnapshot {
                    clock,
                    project_frame: clock.ref_frame,
                    latency: 128,
                    playing: true,
                };
                schedule
                    .poll(&source, snapshot, now, |bytes| {
                        log.push((frame, bytes.to_owned()));
                        Ok(())
                    })
                    .unwrap();
            }
            assert_eq!(log[0].1, [0xfa]);
            let times: Vec<_> = log
                .iter()
                .filter(|(_, b)| b == &[0xf8])
                .map(|(f, _)| *f as i64)
                .collect();
            for (index, time) in times.iter().enumerate() {
                let expected = (index as i64 * 1000 + i64::from(offset) * 48).max(0);
                assert!((*time - expected).abs() < 24, "{index} {time} {expected}");
            }
            assert_eq!(times.len(), if offset < 0 { 25 } else { 24 });
            let now = clock.ref_ns as u64;
            let seek = LiveClockSnapshot {
                clock,
                project_frame: 48_000,
                latency: 128,
                playing: true,
            };
            let mut messages = Vec::new();
            schedule
                .poll(&source, seek, now, |b| {
                    messages.push(b.to_vec());
                    Ok(())
                })
                .unwrap();
            assert_eq!(&messages[..3], &[vec![0xfc], vec![0xf2, 8, 0], vec![0xfb]]);
            messages.clear();
            schedule
                .poll(&source, seek, now + 100_000_000, |b| {
                    messages.push(b.to_vec());
                    Ok(())
                })
                .unwrap();
            assert_eq!(messages, [vec![0xfc]]);
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
mod alsa_clock_test {
    use super::*;
    use daw_engine::{EngineCommand, GraphBuilder, NodeSpec};
    use midir::{Ignore, MidiInput, os::unix::VirtualInput};

    #[test]
    #[ignore = "requires a working ALSA sequencer; creates only a private virtual destination"]
    fn virtual_alsa_clock_port_receives_start_pulses_and_stop() {
        let marker = format!("rusty-clock-test-{}", std::process::id());
        let mut input = MidiInput::new(&marker).unwrap();
        input.ignore(Ignore::None);
        let (tx, rx) = mpsc::channel();
        let _port = input
            .create_virtual(
                &marker,
                move |_, bytes, _| {
                    let _ = tx.send(bytes.to_vec());
                },
                (),
            )
            .unwrap();
        let list = MidiOutput::new("rusty-clock-test-list").unwrap();
        let name = list
            .ports()
            .iter()
            .filter_map(|p| list.port_name(p).ok())
            .find(|name| name.contains(&marker))
            .unwrap();
        let mut output = ClockPort::open(name).unwrap();
        let mut builder = GraphBuilder::new(48_000);
        builder.add_node(NodeSpec::master(9));
        let (mut controller, mut engine) = daw_engine::create_engine(builder.build().unwrap());
        let map = TempoMap::default();
        output
            .sync(Some(controller.telemetry()), &map, 48_000, 0)
            .unwrap();
        controller.immediate(EngineCommand::Play).unwrap();
        let mut samples = [0.; 960];
        let start = std::time::Instant::now();
        for index in 0..24 {
            engine.process_interleaved_at(&mut samples, 2, live_clock_ns());
            thread::sleep(
                (Duration::from_millis((index + 1) * 10)).saturating_sub(start.elapsed()),
            );
        }
        controller.immediate(EngineCommand::Stop).unwrap();
        engine.process_interleaved_at(&mut samples, 2, live_clock_ns());
        drop(output);
        let mut messages = Vec::new();
        loop {
            let msg = rx.recv_timeout(Duration::from_secs(2)).unwrap();
            let stopped = msg == [0xfc];
            messages.push(msg);
            if stopped {
                break;
            }
        }
        assert_eq!(messages.first().unwrap(), &[0xfa]);
        let pulses = messages
            .iter()
            .filter(|msg| msg.as_slice() == [0xf8])
            .count();
        assert!(pulses >= 2, "{messages:?}");
        eprintln!("private ALSA destination received Start, {pulses} timing clocks, Stop");
    }
}

#[cfg(test)]
mod reposition_tests {
    use super::*;
    use daw_engine::LiveClock;
    #[test]
    fn late_dispatch_reanchors_receiver_at_the_next_six_clock_boundary() {
        let source = Source {
            telemetry: None,
            timeline: TempoTimeline::new(&TempoMap::default(), 48000).unwrap(),
            start_frame: 0,
            offset_ms: 0,
        };
        let mut schedule = Schedule {
            first_play: true,
            ..Schedule::default()
        };
        let mut clock = LiveClock::new(48000);
        let mut events = Vec::new();
        for frame in [0_u64, 3700, 5999, 6000] {
            let time = frame * 1_000_000_000 / 48000;
            clock.update(time, frame, 128);
            let snap = LiveClockSnapshot {
                clock,
                latency: 128,
                project_frame: frame,
                playing: true,
            };
            schedule
                .poll(&source, snap, time, |bytes| {
                    events.push((frame, bytes.to_owned()));
                    Ok(())
                })
                .unwrap();
        }
        assert_eq!(
            events,
            [
                (0, vec![0xfa]),
                (0, vec![0xf8]),
                (3700, vec![0xf8]),
                (3700, vec![0xfc]),
                (3700, vec![0xf2, 1, 0]),
                (3700, vec![0xfb]),
                (6000, vec![0xf8])
            ]
        );
    }
}

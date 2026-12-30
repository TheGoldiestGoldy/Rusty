# Rustie Agent Report: 28 December 2026 / Hybrid playback prototype

> **Status:** Working experiment, off by default, for the owner's review. Not for merging.
> **Evidence:** Automated only. No physical sound device, no listening, one computer.
> **Workspace:** `checkouts/hybrid-playback`, branch `claude/hybrid-playback`
> **Agent and date:** omp coding assistant, 28 December 2026

## In short

- Ordinary-priority threads can take clip reading off the audio callback without changing a sample. The callback never waits for them.
- This helps where reading clips is expensive: pitched clips, or many at once. A song that needs 104% of one core played without a late callback, and the callback itself used under 2%.
- **It does not help an ordinary mix.** Copying a page costs as much as reading one plain clip. EQ8 and COMP on every track cost about nine times as much as the rest of the callback, clips included, and they stay on the callback.
- **It lowers the usual load, not the worst one.** After a loop wrap or a seek in a heavy song, and whenever the helpers get no processor time, the callback does all the work again.
- **Recommendation:** do not make a product feature of it as it is. The step worth testing next is running built-in inserts ahead too. Section 5 has the plan and a stop rule.

## 1. What I implemented

With an ordinary-priority creating thread, `RUSTY_EXPERIMENT_HYBRID=2` starts two ordinary-priority threads; without the variable, or when the creating thread already has real-time priority, nothing starts.

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Read-ahead threads | `crates/daw-engine/src/graph/hybrid.rs` | Each thread keeps a copy of a track's clips and reads them into eight pages of 256 frames ahead of playback | Working |
| Callback | `graph/block_source.rs`, `graph.rs` | Copy a ready page, or read the clips as before | Working |
| Control | `engine.rs`, `driver.rs` | Hand every new graph and every seek to the threads. With the experiment on, the driver does not start the real-time pool | Working |
| Tests and benchmark | `graph/hybrid/tests.rs`, `graph/hybrid/tests/bench.rs` | Sample-by-sample comparison with an engine without threads; paced and device benchmarks | Working |
| Documentation | `docs/AUDIO_ENGINE.md` | How it works | Done |

Why falling back is safe:

- **A page holds only the raw sound of a track's clips.** That depends on the position and nothing else. Inserts, automation, faders, sends, live input and the loop seam stay on the callback and run exactly once per block. No device state exists twice.
- **Nobody waits.** Both sides only try to take a page. If it is taken, late or missing, the callback reads the clips itself.
- **Every page carries its start position.** An edited track is a new track with new pages, so an old page can never be played.

A track takes part if all its clips are resident. Automatic streaming excludes files of 30 seconds or more, while stretched clips never take part; forcing resident media can include long files.

## 2. Current state and measurements

No interface change, so no screenshots.

**Conditions.** i7-10700F (8 cores, 16 threads), Linux 7.4.0-3-cachyos, `powersave` governor, a desktop in normal use. 48 kHz, 128 frames (2.67 ms) and two helper threads unless stated. The benchmark calls the engine on a timer, so a late callback is a missed deadline, not a dropout that anybody heard.

**Figures.** Medians of three runs of 4 to 6 seconds, with the modes taking turns. At 128 frames such a run has 1,500 to 2,250 callbacks, so p99.9 is only its second or third worst one. Percentages are shares of the time one callback may take; for processor use, shares of one core. A run during which another program compiled was repeated (three times).

### 48 tracks, steady playback, computer otherwise quiet

Callback time, median / p99, with real-time priority for the callback:

| Song | Single thread | Real-time pool | Read-ahead | Both |
| --- | --- | --- | --- | --- |
| Plain: one clip per track | 1.3 / 4.5% | 1.3 / 4.5% | 1.3 / 4.8% | 1.2 / 4.8% |
| Layered: 16 clips at once | 4.6 / 8.3% | 2.7 / 5.9% | 1.3 / 4.8% | 1.3 / 4.7% |
| Pitched: one clip, a semitone up | 5.9 / 10.3% | 3.1 / 6.6% | 1.3 / 4.8% | 1.2 / 4.7% |
| Heavy: 16 pitched clips at once | 78 / 116%, 74 of 2,250 late | 28 / 38% | 1.3 / 4.4% | 1.3 / 3.4% |
| Inserts: plain clip, EQ8 and COMP | 13.5 / 22.3% | 6.2 / 9.8% | 13.6 / 20.6% | 6.1 / 9.5% |

What read-ahead changes against the single thread:

| Song | p99, callback with real-time priority | p99, real-time priority forbidden | Processor use |
| --- | --- | --- | --- |
| Plain | +3% | −1% | 1.6 → 2.2% |
| Layered | −39% | −51% | 4.9 → 5.2% |
| Pitched | −54% | −55% | 6.3 → 7.0% |
| Heavy | −96% | −97% | 80 → 80% |
| Inserts | −14% | +6% | 14.2 → 14.7% |

The changes of p99 are medians of paired runs. Plain and insert songs show noise, not a gain: their median callback does not move.

"Both" runs the real-time pool and the read-ahead threads together. Its callback times match the better of the two, and it uses the most processor time (17% with inserts).

### More than one core can do: 64 heavy tracks

| Mode | Callback, median | Late callbacks of 1,500 | Processor use, all threads |
| --- | --- | --- | --- |
| Single thread | 104% | 1,500 | 100% |
| Real-time pool, 2 helpers | 38% | 0 | 112% |
| Read-ahead, 2 helpers | 1.7% | 0 | 106% |
| Read-ahead, helpers stopped | 105% | 1,500 | 100% |

106% of one core while on time means that at least two cores worked at once. The last row is the limit of the idea: without the helpers the callback is about as slow as today.

With 48 heavy tracks, one, two and four read-ahead threads all bring the callback's median to 1.4%. After the first 40 callbacks, one thread left up to 52 of 1,500 blocks unready, two and four left none. The real-time pool goes from 79% to 41, 28 and 22% with one, two and four helpers.

### Busy computer: 32 threads that never sleep

Late callbacks of 1,875, median and range of three runs:

| Song | Callback priority | Single thread | Ordinary threads in the pool | Real-time pool | Read-ahead |
| --- | --- | --- | --- | --- | --- |
| 48 pitched | Real-time | 0 | 0 | 0 | 0 |
| 48 pitched | Ordinary | 244 (214–353) | 556 (237–705) | 60 (19–76) | 21 (7–31) |
| 24 heavy | Real-time | 0 | 44 (30–66) | 0 | 0 |
| 24 heavy | Ordinary | all | all | 456 (271–464) | 777 (298–1,310) |
| 24 heavy, 4 helpers | Ordinary | – | – | 269 (69–459) | 24 (8–24) |

- With an ordinary callback the runs vary a lot. Read-ahead with its helpers stopped does the same work as the single thread, and it was late 33 to 241 times in the pitched song. Read the figures as orders of magnitude, not as a ranking of the pool and read-ahead.
- Ordinary threads inside the existing pool made callbacks late that a single thread finished on time. The callback must not depend on ordinary threads, and here it does not.
- Two helpers could not keep up with the heavy song. In 1,486 of 1,875 blocks the callback read at least one track itself. With real-time priority it was still never late.
- For the pitched song eight pages were enough: none missing with 32 busy threads, up to 8 blocks with 64. Four pages ran out in both cases.

### Start, seek and loop

| Event in 6 seconds, callback with real-time priority | Song | Blocks with a track that was not ready | Late callbacks, single thread → read-ahead |
| --- | --- | --- | --- |
| Play after half a second of rest | Pitched | 0 | 0 → 0 |
| Play after half a second of rest | Heavy | 2 to 7 of the first 40 | 0 to 21 → 0 |
| 22 seeks | Pitched | 0 | 0 → 0 |
| 22 seeks | Heavy | 99 to 132 of 2,250 | 2 to 108 → 1 to 4 |
| 22 seeks, 32 busy threads | Pitched | 10 to 44 of 2,250 | 0 → 0 |
| 12 wraps of a half-second loop | Pitched | 28 to 38, 2 to 3 per wrap | 0 → 0 |
| 12 wraps of a half-second loop | Heavy | 84 to 102, 7 to 9 per wrap | 22 to 174 → 2 |

**Jumping costs extra processor time**, because the helpers have read pages for places that playback then leaves. The 22 seeks added 1.8 points of a core in the pitched song and 13.5 in the heavy one. The half-second loop added 1.1 and 10.1 points, a two-second loop 0.4 in the pitched song.

### Through the app's driver, on a private PulseAudio server

A null sink instead of a sound card, 48 heavy tracks, two runs of 15 seconds each. The figures are inferred gaps (`GAPS`), run 1 / run 2.

| Load | Real-time priority | Single thread | Real-time pool, 7 helpers | Read-ahead, 2 helpers | Read-ahead, 4 helpers |
| --- | --- | --- | --- | --- | --- |
| None | Refused | 4 / 4 | Not possible | 0 / 0 | 0 / 0 |
| None | Allowed | 4 / 2 | 0 / 0 | 0 / 0 | 0 / 0 |
| 32 busy threads | Refused | 1,707 / 1,682 | Not possible | 690 / 708 | 59 / 222 |
| 32 busy threads | Allowed | 579 / 561 | 0 / 1 | 182 / 177 | 2 / 1 |

The driver as it ships uses the pool where real-time priority is allowed and the single thread where it is refused. In this song, all of whose work is clip reading, four read-ahead helpers come close to the pool. The pool also speeds up inserts and instruments, so it stays the better choice where it can run.

`XRUN` stayed at 0 in every run, even in one that delivered only a quarter of the callbacks. On this route that counter proves nothing.

### What the shipped path costs

With the experiment off, all 12 scenarios of `render_bench` take 0.98 to 1.02 times as long as at the base commit (fastest of five runs each).

### Against the targets of the development plan

The plan asks for 5-minute runs on hardware. These are runs of seconds without hardware, so "met" means met here, not accepted.

| Target | Result |
| --- | --- |
| 48 tracks without real-time priority: p99 at least 20% below single thread | **Partly.** Layered −51%, pitched −55%, heavy −97%. Plain and insert songs gain nothing |
| Real parallel work on different cores | Met: 106% of one core while on time |
| p99.9 at most 80% of a period, no overrun | Met in steady playback on the quiet computer: at most 27% in any run, no overrun. **Not met** in the heavy song when seeking or looping (81 to 100%, 1 to 3 overruns), nor on the busy computer with an ordinary callback. With a real-time callback there, one of three heavy runs reached 85%, without an overrun |
| All helpers stalled: same samples, no waiting | Met |
| No added latency | Live input arrives on the same frame, bit for bit. No loopback measurement |
| Processor use at most 1 point more, or 10% for heavy songs | Met in steady playback: median differences of 0.2 to 0.9 points, and of −0.1 and 1.4 points for the heavy song. **Not met** with frequent seeks or a half-second loop |
| Idle cost at most 1 point | Met: about 0.08 points at most while stopped |
| Memory bounded | Met: 16.5 KB per track, 0.8 MB for 48 |
| No dropout on real devices; two Linux distributions; two buffer sizes on hardware | **Not tested** |

## 3. Verification

Code commit `9115bb1a10fd421d6722c3be95deb5382684c77c`. Tests ran with a private home folder; the owner's profile was unchanged.

**Automated**

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| Engine suite, experiment off | `cargo test -p daw-engine --features test-gates` | 1,022 passed, 0 failed, 21 ignored |
| Engine suite, experiment on, real-time priority forbidden | The same with `RUSTY_EXPERIMENT_HYBRID=2` under `prlimit --rtprio=0:0` | 1,022 passed, 0 failed, 21 ignored |
| Callback allocations in release | `cargo test -p daw-engine --release --test rt_no_alloc`, both ways | 100 passed, 1 ignored, each |
| Same sound | Every paced run hashes its output: 288 runs of 19 workloads, all modes, with and without load | One output per workload |
| Tests can fail | 13 planted bugs, one at a time: stale page, lost clip position (two places), blocking lock, missing hand-over (three places), seek not passed on, dead pages kept, stretched clip dropped, real-time helpers, always on, position overflow | All 13 caught |
| Clippy, format, layout, licences | The commands in `AGENTS.md`; Clippy for `daw-engine` | Passed |
| Independent review of the code | Read-only, exact commits | Changes required on `fb3ade98`; approved on `9115bb1a` |
| The other crates, release build of the app | – | Not run here. No public item of the engine changed. The draft pull request runs the hosted checks |

The tests cover ready, late and missing pages, a helper that stopped or crashed while holding a page, automation, seeks, loops with a seam, stop and restart, live edits, replaced graphs, live input, tracks with an insert or a Session lane, and callbacks of 1 to 2,048 frames.

Benchmarks: `RUSTY_BENCH_MODE=ahead RUSTY_BENCH_SCENE=pitched RUSTY_BENCH_TRACKS=48 RUSTY_BENCH_REALTIME=1 cargo test --release -p daw-engine --lib -- --ignored --nocapture --exact graph::hybrid::tests::bench::paced`. `Setup` in `bench.rs` lists the settings. The 316 raw results are on the owner's computer in `Rustie-launch-plan/reference/2026-12-28-hybrid-playback-bench.jsonl` (SHA-256 `dc7c085d3d136c17…`).

**Hardware and people**

| Check | Result |
| --- | --- |
| Sound card, headphones, loopback latency | Not tested |
| A stock Linux installation, a second computer | Not tested. Refused real-time priority was imitated on this computer |
| PipeWire, JACK and ALSA with the experiment on | Not tested |
| App window with the experiment on | Not tested |
| Listening | Not tested. Only the owner can accept it |

## 4. Known issues and limitations

- **It raises average capacity, not guaranteed capacity.** A song that needs more than one core can glitch after a loop wrap, after a seek, or when other programs keep the helpers from running.
- **Few tracks gain.** Plain clips gain nothing. Recordings of 30 seconds or more and stretched clips do not take part.
- **Inserts and instruments run on one core while the experiment is on**, because the driver leaves out the real-time pool. A project full of them runs worse than today on a system that allows real-time priority.
- **Not every start is announced.** Recording and Session launches do not wake the helpers, so the first blocks may come from the callback. A seek that waits for stretched clips can lose the pages read for it.
- **The lookahead is counted in frames.** It is 43 ms at 48 kHz but 21 ms at 96 kHz. A callback of 2,048 frames uses up all pages at once: 88% of the reads were ready.
- **`try_lock` on the audio thread.** It cannot wait, and unlocking never makes a system call here. Still, the project rule says no locks in a callback. The owner has to allow this exception, or a production version needs a slot design with `unsafe` code.
- **The benchmark counts ready pages inside the callback.** That costs the read-ahead modes slightly more than it would in the app.

## 5. What remains: next priorities

Nothing here blocks the release. The current rule stays right: the real-time pool where the system allows it, a single thread otherwise.

**P1, needs the owner's decision: a second prototype that runs built-in inserts ahead.** Inserts are where an ordinary mix spends its time. This is harder than reading clips, because inserts have state. It has to solve:

- **An exact snapshot.** A helper would own a copy of the insert chain and store, with every page, the state of the devices at its end. If the next page is missing, the callback continues from that state. `EffectRack::copy_state_from` shows that such a copy needs no allocation, but it is made for live edits and is not exact: it leaves out running automation, restarts the coefficient countdown of EQ8 and the reverb, and skips the convolution reverb.
- **Automation.** The callback applies insert automation today. A helper needs the same events at the same frames.
- **Handing the state back.** After a miss the callback holds the newest state, and the helper has to continue from there.
- **Memory and copying.** Every page would hold a copy of each delay and reverb line. Starting with EQ, COMP and similar small devices avoids that.
- **What stays on the callback:** external plug-ins, the convolution reverb, live input, played instruments and tracks with sidechains. A plug-in's state cannot be copied there, so a late helper would mean a dropout.

**Accept** if 48 tracks with EQ8 and COMP show a p99 at least 20% below single thread without real-time priority, with identical sound while the helpers are stopped, and a knob that is heard as soon as today. **Stop** if the snapshots cost more than they save.

**P2, only if that succeeds, before any release**

- Keep the first pages of a loop ready, and announce recording and Session starts.
- Count the lookahead in milliseconds. Use more than two helpers on a busy computer. Leave out tracks that gain nothing.
- Run the real-time pool alongside where it is allowed.
- Show the worst load in the meter, not only the average, so that a song near the limit does not look safe.
- Run the hardware, distribution and listening gates of the development plan.

**Separate and still open:** the RTKit audit task ("Start render workers without RTKit refusal"), the crash-isolated engine, and the physical-audio check of #421.

**Found on the way, a bug on `main`:** a change to nothing but a clip's crossfade is not heard while the song plays, until something else rebuilds the track. The lane's state key (`Source::derived_state_key` in `graph.rs`) leaves out `crossfade_frames` and `crossfade_curve`, so a live edit keeps the old lane. A throwaway engine test confirmed it. Not fixed here.

## 6. Git state and deliverables

- Branch `claude/hybrid-playback`. Its base `e9fafb5` is `main` at `33764921` merged with #421 at `20cee012`. The prototype needs the block rendering of #421.
- Code: `fb3ade98` and `9115bb1a`. This report and the documentation follow in later commits.
- Committed: yes. Pushed: only after an independent review approved the final commit, as a draft pull request that must not be merged.
- `CHANGELOG.md` is unchanged, because no user sees a difference.
- Privacy: every test sound is generated. The changed files were searched for home folders, addresses and keys; none are included.

## 7. Next-agent handoff

- Read "Read-ahead playback" in `docs/AUDIO_ENGINE.md`, then `graph/hybrid.rs`.
- Keep the rule that a page holds nothing but what depends on the position. `copy_of` admits in-memory clips only; a new kind of clip must not be added there unless it has no state.
- Any change to how a lane reads clips must keep `render_outside_seam` independent of block sizes, or pages and direct reads will differ.
- Run the engine suite with and without `RUSTY_EXPERIMENT_HYBRID=2`; one test checks the switch itself.
- Do not merge this branch, and do not merge #421 before its physical-audio check.

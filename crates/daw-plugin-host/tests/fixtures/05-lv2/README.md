# LV2 host fixtures (launch 290)

Adopted from the verified standalone fixture in the launch plan. `verify.sh`
there still covers the original gain and MIDI/transport URIs with GCC, Clang
and sanitizers. These copies add the host-level checks:

| Bundle | URI | Purpose |
|---|---|---|
| `rusty-test.lv2` | `urn:rusty:test:lv2:gain` | Mono audio input/output, linear gain 0..4. The host sums stereo input to mono and duplicates the output. |
| `rusty-test.lv2` | `urn:rusty:test:lv2:instrument` | Atom MIDI and `time:Position` transport, plus serialized state. |
| `rusty-test.lv2` | `urn:rusty:test:lv2:stereo-gain` | Stereo input/output gain; proves both channels stay separate. |
| `unsupported.lv2` | `urn:rusty:test:lv2:unsupported` | A required port with no audio/control/atom class; must be rejected before instantiation. |
| `crash.lv2` | `urn:rusty:test:lv2:crash` | Aborts during instantiation; must kill only the worker. |
| `hang.lv2` | `urn:rusty:test:lv2:hang` | Blocks in `run()`; the production bridge must fall back to aligned dry audio. |
| `log.lv2` | `urn:rusty:test:lv2:log` | Calls the LV2 log feature during instantiation; messages must reach stderr. |
| `worker.lv2` | `urn:rusty:test:lv2:worker` | Schedules a worker message in `run()` and changes its output only after `work_response`. |

`cargo test -p daw-plugin-host --test lv2_fixture` compiles these with the
system LV2 headers and runs them through the real worker binary. Install
`lv2-dev` and `liblilv-dev` first.

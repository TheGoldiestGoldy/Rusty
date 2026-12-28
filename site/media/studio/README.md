# The website's instruments

`window.rustyStudioInstruments` plays 62 of Rusty's factory presets on seven instruments. The browser runs the app's instrument code compiled to WebAssembly.

| File | What it is |
| --- | --- |
| `site/studio-instruments.js` | The page's side. Load it as an ordinary script. It holds the catalogue |
| `site/studio-instruments-worklet.js` | Keeps time on the audio thread |
| `instruments.wasm` | `crates/daw-web-instruments`, about 200 KB |
| `piano.i16`, `epiano.i16` | The recordings of PNO-1 (1.2 MB) and EPN-1 (0.8 MB) |
| `tines/*.flac` | 65 lossless recordings for Rusty Tines 73, 19 MB together |

The page loads instrument assets when it calls `create` or `preload`. JUNE-6, LDR-3, SYN-1 and FM-1 need the engine. PNO-1 and EPN-1 add their one recording each. Tines adds 4.4 MB before its first note, then single recordings as notes need them. One engine per audio context reserves an 82 MiB address range for decoded recordings. Uploads fill the shared range in bounded pieces, with one copy per recording even when several voices play.

## Use it

```js
const { catalog, create, preload, paramDefault, format } = window.rustyStudioInstruments;
const voice = await create(context, destination, "june", "3", { onProgress, onError });
await voice.prepare([{ note: 60, velocity: 100 }]);
voice.noteOn(60, 100, context.currentTime + 0.1);
voice.noteOff(60, context.currentTime + 0.6);
```

**`catalog`** lists the instruments: `{ id, label, role, firstPreset, credit, presets, controls }`.
- A preset is `{ id, label, values }`. Its `id` is its position in the factory bank, from zero, as text. Always use it with the instrument's id: JUNE-6 and LDR-3 both have a Glass Bell.
- `values` holds the preset's own setting for each control. **A control that is missing there does nothing in that preset**, so don't show it.
- A control is `{ id, label, unit, min, max, step, name, help }`. Preset values and `setParam` use the control's `min` to `max` scale. Use `format` to display a value. For example, an LDR-3 cutoff value of `50` displays as `632 Hz`.

**`create(context, destination, instrumentId, presetId, options)`** gives a voice connected to `destination`. It never starts or resumes the context and never connects to the speakers itself. Leave out the preset for the instrument's first sound. `onProgress(loaded, total)` counts bytes. `onError(error)` hears about later failures.

**`preload(context, instrumentId, options)`** loads the same files without making a voice.

**`paramDefault(instrumentId, presetId, controlId)`** is `values[controlId]`. **`format(instrumentId, controlId, value)`** gives the text the app's panel shows, such as `632 Hz`.

A voice has:

| Call | What it does |
| --- | --- |
| `noteOn(note, velocity, time)` | Strike a key, 0 to 127, at velocity 1 to 127 |
| `noteOff(note, time)` | Let it go. If two strikes of one key overlap, it sounds until the second note-off |
| `allNotesOff(time)` | Drop every note already sent for `time` or later, and let go of all keys at `time`. Releases and echoes ring out |
| `silence(time)` | The same, but fade everything out in 5 ms |
| `cancelScheduled(time)` | Drop everything already sent for `time` or later, knob turns too. Held keys stay down |
| `setParam(controlId, value, time)` | Turn a knob |
| `setPreset(presetId, time)` | Change the sound and set all its knobs. Held notes carry on with it, as in the app |
| `prepare(notes)` | Load the exact recordings these notes need, which only Tines has. For every instrument it also waits until the audio thread has all earlier calls |
| `dispose()` | Fade out, then free the voice. Later calls do nothing |

**Time** is in seconds on the context's clock. A time that is missing or past means now. Events land on their exact sample. At the same moment, all-notes-off comes first, then presets and knobs, then note-offs, then note-ons, whatever order they were sent in. A cancel only reaches messages sent before it, so you can call `allNotesOff(t)` and then send new notes for `t`.

**One voice is one instrument.** Give played keys and sequenced notes a voice each, so they can hold the same key independently.

**Tines** plays any key as soon as `create` finishes. A velocity whose recording is not here yet uses the nearest one that is, and the page fetches the right one for the next strike. Call `prepare` with a clip's notes before playing it, and its first pass is exact too.

**Errors** have a `code`: `unsupported`, `network`, `decode`, `worklet` or `engine`. A failed load is forgotten, so calling `create` again retries it. An unknown name is a `RangeError`. If the choice can change while `create` waits, compare a counter when it returns and `dispose` a voice nobody wants any more.

Make voices after a click or key press has started the context. Some browsers don't answer from a stopped one. Before `startRendering()` on an offline context, `await voice.prepare()`, or the first notes can come late.

## Build it

```sh
rustup target add wasm32-unknown-unknown
python3 scripts/build-site-instruments.py
node scripts/test-site-instruments.mjs
```

The build writes the reference sound and the catalogue from the engine first, so a changed preset or readout reaches the site too. After an edit to the worklet alone, `--catalog` is enough. `--check` says whether the files fit together. `--tines` cuts the Tines recordings again.

Both tests compare the website with samples the Rust engine rendered: `test-site-instruments.mjs` in Node, `test-site-instruments.py` in Chrome.

## Credits

**Rusty Tines 73** plays [jRhodes3d](https://github.com/sfzinstruments/jlearman.jRhodes3d/tree/4508215a0ec6613a2af19d6f4dc7b329e0e7bba0) by Jeffrey Learman. The website redistributes the recordings under [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/). Keep this credit with any redistribution of the recordings. The [upstream licence](tines/LICENSE) also explains the terms for music made with the instrument. The website cuts recordings longer than eight seconds and fades the last 2.5 seconds of those cuts.

**PNO-1, EPN-1, SYN-1 and FM-1** are ports of the mda instruments by Paul Kellett, from the JUCE edition by Matthijs Hollemans, MIT. [Licence](LICENSE-mda.txt). **LDR-3** adapts rusted-moog by gpasquero, MIT. [Licence](LICENSE-rusted-moog.txt). **JUNE-6** is Rusty's own. The rest is GPL-3.0-or-later.

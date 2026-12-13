# The Teenage Engineering design book

Dec 11, 2026 · @Johnny

## How to use this book

Teenage Engineering (TE) products feel loved because every pixel, knob and animation is wired to a real state your hand can change, and that state is drawn as a small playful object instead of a form. This book teaches a design agent to rebuild that feeling in software menus and plugins: dark OLED-style canvas, a few strong colours, tiny animations, very little graphics cost.

**Reader.** The agent that will design the menu UIs, plugin screens, behaviours and motion of the product. A human designer can use it the same way.

**Markers used throughout.**

- **Observed** — something TE actually built or said. Every observed fact traces to a page in Sources.
- **Rule** — a decision rule distilled from TE practice, written as an instruction you can apply.
- **Spec** — a concrete starting value (sizes, timings, colours). Specs are this book's defaults, not numbers TE published. Tune them, but keep their ratios.

**Reading order.** Parts 1–2 give the why. Parts 3–4 are the evidence, product by product and screen by screen. Parts 5–9 are the how: motion, visuals, menus, plugins, performance. Parts 10–13 cover voice, failure modes, review and the compressed skill.

**The thesis, in one paragraph.** Pick one job per screen. Give it four controls, each with a colour. Draw the thing being controlled as a tiny cartoon of a real object, and wire every part of that cartoon to a parameter, so turning a control visibly moves its coloured part. Add one small living detail (a blink, a spin, a bounce) that runs at idle and reacts to input. Keep the canvas black, the lines thin, the type small and lowercase, the depth shallow. Then hide one or two jokes for people who explore.

**Context, as of December 2026.** In an October 2026 interview, founder Jesper Kouthoofd said TE plans to stop making synthesizers, OP-1 included, and that the company should not be defined by its products. The design lessons in this book are unaffected: they come from fifteen years of shipped hardware and software.

## Part 1 — Why people love Teenage Engineering

People love TE because its products look like toys, behave like serious instruments, and treat the user as a curious ten-year-old with good taste. The affection is not mystical: it comes from about ten repeatable mechanisms, listed below with the software version of each.

### 1.1 The founding attitude: stay a kid on purpose

**Observed.** Kouthoofd frames the company name as a reminder to never get old: stay curious, stay naive, try new things (SFMOMA interview). In 2026 he put the same idea as “what you do when you're 10 is what you should be doing when you're grown up” (Highsnobiety). The founders came from games, sound engineering and advertising rather than from a synth company.

**Rule.** Design every screen so a curious child would want to poke it and an expert would not be slowed down by it. If a screen is only pleasant for one of them, it is not finished.

### 1.2 Toy on the surface, instrument underneath

**Observed.** Reviewers describe the products as minimalist industrial design with an almost childlike sense of humour. The OP-1 was openly influenced by Casio's VL-Tone, a 1979 calculator-synth known for toy sounds. Yet the same OP-1 holds 11 synth engines, a sampler, sequencers and a four-track tape.

**Rule.** The first ten seconds must feel like a toy: something moves, something reacts, nothing asks you to configure it. The next ten hours must reveal depth through the same four controls, never through a settings maze.

### 1.3 Visible, generous constraint

**Observed.** The OP-1 gives each synth engine exactly four adjustable parameters on four colour-coded encoders. Kouthoofd repeats that limitations spark creativity. The OP-1 ships six small sequencers that each do one job instead of one sequencer that does everything.

**Why it is loved.** Constraint removes the fear of the blank, endless parameter list. Four things is a number your hand and memory can hold at once, so you play instead of reading.

### 1.4 Everything has a character

**Observed.** The OP-1 Finger sequencer shows two keyboard players in synth mode and two gorillas in drum mode. The Tombola sequencer drops your notes as balls into a spinning drum. The tape screen shows spinning reels. Reviewers of the OP-1 field noted, with relief, that it still has the monkey drummers.

**Why it is loved.** People attach to characters, not to sliders. A parameter that belongs to a creature or object becomes something you look after.

### 1.5 The digital behaves like the physical

**Observed.** You can mount a crank on the OP-1's blue knob and hand-crank a recording, even backwards. Shaking the OP-1 erases a Sketch sequence. The TP-7 recorder's motorised reel spins while it records and lets you grab the recording with your thumb. Playdate's crank, a TE contribution, made a game console famous.

**Rule.** Give at least one interaction per product a physical verb: drop, spin, crank, shake, grab, flick, stretch. On screen, the result must obey cartoon physics (momentum, bounce, settle).

### 1.6 Honest engineering, shown proudly

**Observed.** Pocket Operators ship as a bare circuit board: putting the parts under the LCD removed the need for a case, and the cavity doubles as the speaker box. Field products share bare aluminium bodies and visible screws.

**Rule.** Show the mechanism instead of hiding it behind gloss. In software, that means drawing the signal, the buffer, the waveform, the tape position, the actual numbers — and never a fake spinner that encodes nothing.

### 1.7 Surprise, jokes and a product that keeps growing

**Observed.** The EP-1320 Medieval re-skinned a sampler with mock-Latin labels, marginalia art and cocoa-scented pads. The choir is eight singing wooden dolls. The OB-4 radio has a “disk mode” TE calls its public research space, where new experiments arrive over time. Firmware updates routinely add engines and effects.

**Rule.** Plan one surprise per product and one new toy per update. Surprise must never sit on the critical path of a task.

### 1.8 Therapy, not just productivity

**Observed.** Kouthoofd describes the OP-1 as a protest against laptop music and says most synth buyers want therapy, entertainment or a hobby. Reviewers of the OP-XY say “we don't need it but we want one”.

**Rule.** Optimise for the pleasure of fiddling, not only for task speed. A pleasant idle state, satisfying detents and visible cause-and-effect are features, not polish.

### 1.9 One family, one grammar

**Observed.** The four colour-coded encoders run from OP-1 to OP-Z and OP-1 field; OP-XY keeps the four-button page grammar in grayscale. Field-system products share aluminium unibodies, 3.5 mm I/O and USB-C, so they read as one set.

**Rule.** Every plugin and menu in your product speaks the same grammar: same four colours, same control positions, same transition, same type. Novelty lives inside the metaphor, never in the grammar.

### 1.10 Desire, scarcity and the price of love

**Observed.** TE objects are priced and made like design objects (OP-XY launched at $2,299). Reviews call products divisive, and some criticism is pointed: EP-1320's names were called confusing; OP-Z users must memorise which LED colour means which page.

**Rule.** Learn from the criticism as much as the praise. Whimsy that blocks comprehension is a bug. Part 11 lists these failure modes.

### 1.11 The mechanisms at a glance

| Feeling | TE mechanism | Software equivalent |
| --- | --- | --- |
| “I get it instantly” | Four colour-coded knobs, four parameters | Four primary controls per screen, colour-matched to what they move |
| “It's alive” | Reels spin, gorillas drum, balls bounce | One idle animation per screen, bound to real state |
| “I caused that” | Graphics run in real time with modulation | Every input animates its own coloured part within one frame |
| “It's mine” | Characters, objects, physical verbs | One metaphor per module, with a name |
| “I'm not lost” | Modes on hardware keys, two presses max | Flat navigation: mode, page, shift, done |
| “It's honest” | Bare PCB, visible screws, real waveforms | Draw true data; no fake loaders |
| “There's more” | Disk mode, updates, easter eggs | A hidden toy per release |
| “It's beautiful” | No-fuzz geometry, basic palette | Black canvas, thin lines, 4+2 colours |

## Part 2 — The philosophy as decision rules

Sixteen principles cover almost every TE decision; when two conflict, the lower number wins. Each has what TE did, the rule, and a yes/no test the agent can run on a design.

### P1. One screen, one job, four hands-on controls

- **Observed.** OP-1 maps four parameters per screen to four encoders. OP-Z and OP-1 field keep the same four colour encoders; OP-XY switches its modules with four buttons under the screen.
- **Rule.** Each screen exposes at most four primary parameters. A second set of four may sit under a shift layer. Nothing else is adjustable on that screen.
- **Test.** Can you name the screen's single job in five words, and are there four or fewer primary controls?

### P2. Colour is a wire

- **Observed.** OP-1's colour-coded graphics relate directly to its four-colour encoders and keyboard legend. On the envelope page, blue is attack, green decay, white sustain, orange release, and the graphic changes colour as you turn.
- **Rule.** A control's colour is the colour of the thing it moves on screen, and nothing else on screen uses that colour. Colours are bound to positions (control 1 is always colour 1), not to meanings.
- **Test.** Cover the labels. Can a user still tell which control moves which shape?

### P3. Every graphic is a live readout

- **Observed.** OP-1's vector GUI runs in real time at 60 fps, so a modulated parameter visibly moves. A long-time OP-1 blogger singled out the engines whose graphics did not map to synth state (Digital, Cluster) as the weakest, and praised the “semantically rich” ones.
- **Rule.** Each moving part of a graphic must encode a parameter, a signal or a state. Decoration that encodes nothing is allowed only for idle life (P5), and must stay small.
- **Test.** For every animated element, can you name the variable that drives it?

### P4. One metaphor per module

- **Observed.** Tape is reels. Album is a vinyl record with sides A and B. Tombola is a lottery drum. Finger is two players. Crank is a crank. Medieval is a manuscript.
- **Rule.** Every plugin or menu module gets one concrete metaphor from the physical world, games, or everyday objects. Its controls become parts of that object.
- **Test.** Can you describe the screen as a noun a child knows (a drum, a spring, a tap, a fish tank)?

### P5. Motion explains cause; idle motion shows life

- **Observed.** Reels rotate in the direction of play; balls bounce harder when notes play louder; the TP-7 reel spins only while audio moves.
- **Rule.** Motion has two jobs only: show the result of an input or of the signal (causal motion), and show the module is on (idle motion). Never animate for transition drama.
- **Test.** Pause the input and the signal. Does everything except the idle detail stop?

### P6. Shallow depth, fast return

- **Observed.** OP-1 modes live on dedicated keys; sound pages on four keys under the screen; secondary functions sit behind shift. Browsers open with shift + page key and close with the same key.
- **Rule.** Any function is at most two actions from any mode. The key or gesture that opened something also closes it.
- **Test.** Count actions from home to the deepest setting. More than two is a fail; three needs a written reason.

### P7. Many small tools beat one big tool

- **Observed.** OP-1 has six sequencers that each do one task, instead of one that does everything. TP-7 is pitched as a device that does one thing well.
- **Rule.** When a feature needs a mode switch inside itself, split it into two modules with two metaphors.
- **Test.** Does any module have an internal “mode” dropdown? Split it.

### P8. Swap the block, keep the rest

- **Observed.** An OP-1 sound is four blocks (engine, envelope, effect, LFO). Any block can be swapped while the other three stay, giving over a thousand combinations.
- **Rule.** Build modules as slots with a stable interface. Swapping a module keeps its neighbours' settings.
- **Test.** Can a user change one module without losing work in another?

### P9. Give it a physical verb

- **Observed.** Crank, shake to erase, drop notes into a drum, grab the reel, bend with a rubber band.
- **Rule.** Each product has at least one interaction named by a physical verb, with cartoon physics behind it.
- **Test.** Name the verb. If it is “click” or “select”, look again.

### P10. Serious function, silly surface — in that order

- **Observed.** EP-133 is a fast, punchy, affordable sampler first; the Muhammad Ali boxing theme is a costume. EP-1320's jokes are on top of the same engine.
- **Rule.** Humour lives in names, idle animations, empty states and easter eggs. It never replaces a label on an action that loses data.
- **Test.** Remove every joke. Does the product still work and read clearly?

### P11. No fuzz

- **Observed.** A TE designer described the house style as “no fuzz”: as little design as possible, simple geometry, a basic colour palette, accommodating everyone.
- **Rule.** Circles, lines, rectangles, dots. No gradients for depth, no drop shadows, no glassy highlights, no textures.
- **Test.** Could the screen be drawn with a ruler and a compass?

### P12. Restraint is a palette choice per product

- **Observed.** OP-XY's screen can show full colour but stays monochrome with sparing red. OP-1 field moved to darker blue, ochre, grey and orange.
- **Rule.** Choose a product palette of four control colours plus white, a grey ramp and at most one alert colour. Use colour only where it carries meaning.
- **Test.** Count hues on screen. More than six is a fail.

### P13. Honest materials, honest data

- **Observed.** Bare PCBs, aluminium, visible screws; real waveforms in the sampler; a Lissajous figure for output on OP-1 field.
- **Rule.** Draw actual data at the resolution you have. Prefer a raw waveform, level, position or count to a generic icon.
- **Test.** Is any indicator a lie (an indeterminate spinner when progress is known)?

### P14. Explorers get rewarded

- **Observed.** OB-4 disk mode, hidden modes, a game on the OP-1, steady firmware additions.
- **Rule.** Ship one hidden thing per product and one new small toy per update. Never put core functions only in a hidden place.
- **Test.** Is there something to discover in week three?

### P15. A family speaks one grammar

- **Observed.** Same knobs, colours and naming scheme (OP, PO, TX, TP, EP, OB) across a decade.
- **Rule.** Shared layout, colours, type and transitions across every plugin. Variation lives in the metaphor.
- **Test.** Put two plugin screens side by side. Is the frame identical and the drawing different?

### P16. Lowercase, plain, a little cheeky

- **Observed.** TE's product pages and guides are written mostly in lowercase, in short sentences, with jokes (“bubonic beats”, “did we mention fm broadcasting?”).
- **Rule.** UI text is lowercase, short and literal; personality goes in names and empty states. Part 10 has the details.
- **Test.** Read the screen aloud. Does it sound like a friend who knows the machine?

## Part 3 — Every product broken into decisions

Across sixteen products the same five decisions repeat: a hard constraint, a single metaphor, colour or light bound to controls, one physical verb, and one joke. The table is the summary; each product below lists its decisions and the one thing to steal for software.

| Product | Display | The constraint | The metaphor | The physical verb | Steal this |
| --- | --- | --- | --- | --- | --- |
| OP-1 (2011) | 320 × 160 AMOLED, 60 fps, vector UI | 4 encoders, 4 params per page | Tape, vinyl, lottery drum, band | Crank, shake, bend | Colour-wired 4-param pages |
| OP-1 field (2022) | High-res flush glass display | Same workflow, stereo | 4 tape formats, each drawn differently | Same | Redraw everything, keep the grammar |
| OP-Z (2018) | None; LEDs + phone app | No screen at all | Colour pages on LEDs | Press-and-hold combos | Encode state in light colour + brightness |
| OP-XY (2024) | High-res, near-monochrome | Grayscale with sparing red | Sequencing as a gradient | Punch-in | Restraint as identity |
| Pocket Operators | Segment LCD with animated art | \~$49 target, bare PCB | One cartoon per model | Thumbs | Tiny character loops on a fixed sprite |
| EP-133 K.O. II | “Super segment” display, 66 icons | Pressure pads, one fader | Boxing / early samplers | Punch | A fixed icon vocabulary |
| EP-1320 Medieval | Same hardware | Re-skin only | Medieval manuscript | Same | A theme can be a whole product |
| TX-6 | Small mono OLED | Six channels in a palm | Mixer | Turn and press | Dense info, one select knob |
| TP-7 | LED VU meter, no screen | Do one thing well | Reel-to-reel tape | Grab the spinning reel | A moving part as both display and control |
| OB-4 | Minimal | A radio | Endless tape loop, mantra box | Rewind live radio | A public research space |
| Choir | None | Eight wooden dolls | A choir | Sing (MIDI) | Personify the output |
| computer-1 | None | Flat-pack sheet | IKEA furniture | Fold | Assembly as delight |
| Frekvens (IKEA) | LEDs | Modular party set | Bauhaus blocks | Stack | Modularity as play |
| Playdate (Panic) | 400 × 240 1-bit | Black and white, crank | Game & Watch | Crank | One weird input, games built around it |
| rabbit r1 | 2.88" touchscreen | One button, one wheel | Pocket companion | Push to talk, scroll | Orange object, pixel mascot |
| Nothing (partner) | Glyph lights | Transparent shells | See-through tech | — | Show the insides |

### OP-1 (2011): the source text

- **Constraint.** Four colour-coded encoders (blue, green, white, orange) drive every page. Each synth engine offers only four adjustable parameters, each with its own graphic.
- **Navigation.** Four main modes on dedicated keys: synth, drum, tape, mixer. Under the screen, T1–T4 select the four blocks of a sound: engine, envelope, effect, LFO. Shift opens browsers and second functions.
- **Display.** A 320 × 160 AMOLED at 60 fps with a vector UI. All graphics run in real time, so modulation is visible as it happens.
- **Metaphors.** Tape mode is a four-track with spinning reels; album mode is a vinyl record with sides A and B; sequencers are a lottery drum, two musicians, a drawing pad, a music box. The OP-1 boots into the tape screen, and a transparent overlay teaches the eight-step workflow.
- **Physical play.** G-force accelerometer as a modulation source; crank accessory for hand-cranked recording and a music-box sequencer; bender with a rubber band; LEGO-compatible brick shafts.
- **Influences.** The Casio VL-Tone calculator-synth. An award jury credited its clever colour scheme and fantastic graphics.
- **Steal this.** The four-colour wired page is the core pattern of this book. Part 4 dissects it.

### OP-1 field (2022): redraw everything, keep the grammar

- **Decision.** TE “meticulously reworked all graphics, screen by screen” for a sharper flush-glass display, with a new font, pop-up info graphics and a new colour scheme.
- **Colour shift.** Encoders and display moved to darker blue, ochre, grey and orange; the parameter–sound–visual relationship stayed the same.
- **More objects.** Four recording formats (studio 4-track, vintage 4-track, porta, disc mini), each with its own character and graphics. Output shows as a Lissajous curve on an oscilloscope view.
- **Kept on purpose.** The workflow and the monkey drummers.
- **Steal this.** A redesign can change every pixel and palette while keeping positions, verbs and characters. Users forgive new looks; they do not forgive moved controls.

### OP-Z (2018): when there is no screen

- **Decision.** No built-in display. State is shown by multicolour LEDs in the keys; the encoders bank through pages shown by LED colour, and brightness shows values. An optional phone app is the screen.
- **Multimedia.** Photomatic sequences photos to the beat; videolab integrates the Unity engine for MIDI-driven 3D visuals.
- **Cost.** Users must memorise which LED colour means which page.
- **Steal this.** When you have no room for graphics (status bars, tiny widgets, collapsed plugin views), encode state as colour plus brightness on a few dots. Pair it with a legend the first time.

### OP-XY (2024): restraint as identity

- **Decision.** All-black body, same size as OP-1 field, with a grayscale gradient across the trig keys. The screen is high-res and colour-capable but stays grayscale with sparing red.
- **Behaviour.** Reviewers call the display nicely animated and interactive; the punch-in performance interactions are pure TE.
- **Steal this.** A “pro” variant of your UI can be the same grammar with colour removed and one accent kept. Fewer colours read as more serious.

### Pocket Operators: character on a budget

- **Decision.** Kouthoofd wanted synths at about $49 (they sold for $59–$99). So: one circuit board, no case, components under the LCD, the cavity doubling as speaker box, two AAA batteries.
- **Display.** A segmented LCD with fixed, pre-drawn art. Each model has its own animated scene, plus a clock and alarm. Some models show note density or waveforms.
- **Steal this.** Fixed sprites switched on and off can feel alive. A 2–4 frame loop of a little figure, synced to the tempo, costs almost nothing to render.

### EP-133 K.O. II (2023): a fixed icon vocabulary

- **Decision.** A custom “super segment hybrid display” with 66 unique icons, each standing for one feature. Pressure-sensitive pads and punch-in effects; vintage-style keys.
- **Theme.** The PO-33 K.O! boxing joke grown up (Muhammad Ali quotes), with a workflow reviewers compare to early Akai MPCs.
- **Steal this.** Define a closed set of icons, each tied to one function, and light them rather than inventing new graphics per screen. A user learns the vocabulary once.

### EP-1320 Medieval (2024): a theme is a product

- **Decision.** The EP-133 hardware re-skinned as “the world's first medieval electronic instrument”: period sounds, foley (swords, peasants, witches), marginalia art of a monk with a sampler, cocoa-scented pads.
- **Cost.** Reviewers loved it and also called the mock-Latin control names confusing.
- **Steal this.** Seasonal or themed skins are a cheap source of delight if the grammar stays fixed. Keep function labels readable under any theme.

### TX-6 (2021): density with one knob

- **Decision.** A six-channel mixer and audio interface smaller than a phone, with a small monochrome OLED, a main select knob in the OP-1 style, and a customisable UI. It also hides a synth, drum machine and tuner.
- **Steal this.** A small screen can carry dense information if one knob selects and one press enters. Extra instruments hidden in a utility are a classic TE surprise.

### TP-7 (2023): the display is a moving part

- **Decision.** A field recorder with no screen; its centre is a motorised “tape reel” that spins while recording or playing. A brushless motor and hall sensor let you grab, scrub and pause the recording with your thumb; it also navigates menus. Levels show on an LED VU meter.
- **Steal this.** Let the main visual also be the main control. In software, the spinning object you watch should be the object you drag.

### OB-4 “magic radio” (2020): a research space inside a product

- **Decision.** A radio and speaker with an always-on recording loop, so live radio can be paused and rewound. “Disk mode” is TE's public research space, shipping experiments like an ambient drone made from radio snippets and “karma”, a mantra box.
- **Lineage.** Commentators read clear nods to Braun portable radios of the 1960s.
- **Steal this.** Reserve a labelled experimental area in your product where new toys land. It sets expectations and keeps the core stable.

### Choir (2022) and the Absolut choir (2007)

- **Decision.** Eight handmade beech dolls, each with a voice and a country, playable over MIDI or from OP-1 field and OP-Z. They echo TE's first project, a 22-doll art installation.
- **Steal this.** Personify output. A voice, a meter, a channel can be a little figure that “sings” when signal passes.

### computer-1 and Frekvens: assembly and modularity as play

- **computer-1.** A flat-pack computer case you fold yourself.
- **Frekvens.** A modular party audio and light set with IKEA, built from Bauhaus-like blocks.
- **Steal this.** Let users build their setup from blocks they can see and rearrange. Assembly is part of the fun, not friction to remove.

### Playdate (with Panic, 2022): one weird input

- **Decision.** TE co-designed the hardware and chose the crank. A 1-bit, 400 × 240 reflective screen with no backlight. Reviewers say the limits invite developers to design differently.
- **Steal this.** One unusual input plus a strict visual limit creates a recognisable style. In software: a custom drag gesture or wheel behaviour can be your crank.

### rabbit r1 (with Rabbit, 2024): object first

- **Decision.** A bright “leuchtorange” square with a 2.88-inch screen, one push-to-talk button, an analogue scroll wheel and a rotating camera. A pixel rabbit mascot and witty feature names; reviewers noted the on-screen animation and jokes gave it flavour.
- **Steal this.** One loud colour for the object, one input for everything, one mascot for the voice.

### Nothing (partner since 2021)

- **Decision.** TE was named design partner for Nothing's brand and worked on the audio of ear (1); the line is known for transparent shells.
- **Steal this.** Showing the insides is a brand, not only an engineering habit.

## Part 4 — The OP-1 screen dissected

The OP-1's little animations work because they are not animations in the film sense: they are live drawings of the machine's state, redrawn 60 times a second, in which each of the four knob colours owns one moving part. Once you see that, the whole style becomes a buildable system.

### 4.1 The hardware contract behind the pixels

- **Canvas.** 320 × 160 pixels, a 2:1 strip, AMOLED with 16.7 million colours and a high contrast ratio, at 60 fps. Black pixels are off, so the screen reads as glowing lines floating on the aluminium.
- **Renderer.** Vector-based and fully real-time: when an LFO modulates a parameter, you watch that parameter move.
- **Input.** Four colour encoders sit directly to the right of the screen, in screen order. Under the screen, four keys (T1–T4) pick the page. Shift turns encoders and keys into their second function.
- **Implication.** Every screen is designed for four simultaneous controls whose colour is already in the user's peripheral vision. The screen does not need labels for them; colour does the labelling.

### 4.2 Anatomy of one page

Every OP-1 page is built from the same five layers. Recreate them in this order.

1. **Ground.** Pure black. Nothing decorative.
2. **Stage.** A neutral drawing in white or grey: the object (an envelope shape, a drum, a pair of reels, a keyboard). This is the metaphor at rest.
3. **Four coloured actors.** The parts of the stage that four parameters control, each drawn in its encoder's colour: blue, green, white, orange on the original; darker blue, ochre, grey, orange on the field. Turning a knob moves or reshapes its actor, and the envelope graphic visibly changes colour as you turn.
4. **Signal layer.** What the sound is doing right now: a moving cursor, bouncing balls, rotating reels, a level, a waveform. This is where idle life comes from when music plays.
5. **Pop-ups.** Short-lived information: the value you are turning, a help hint, a confirmation. The field added dedicated pop-up info graphics.

### 4.3 Each module, one metaphor, one map

The table maps each module's metaphor to what actually moves and which control drives it. Rows are from TE's own guides; the right-hand column is the lesson.

| Module | Metaphor | What moves, and what drives it | Lesson for software |
| --- | --- | --- | --- |
| Envelope (T2) | A line graph of attack, decay, sustain, release | Blue = attack, green = decay, white = sustain, orange = release; the shape and its colours change as each turns | The simplest form of P2: four segments, four colours |
| Synth engines (T1) | A different graphic per engine (11 on OP-1) | Engine parameters map to the four encoders as macros; the engine visual is the first screen you see | A plugin's main screen is its “face” |
| Tombola sequencer | A lottery drum with balls | Notes drop in as balls; blue = rotation speed and direction, green = gravity, orange = bounciness, white = opens the drum to release notes; harder bounces play louder | Physics as the sequencer: behaviour is the visual |
| Finger sequencer | Two musicians (synth) or two gorillas (drums) | Each white key is a pattern shown as checkered rows; notes are small white crosses; a green dot shows swing; the two characters stand for the two layered sequences | Characters that perform the data |
| Pattern sequencer | A 16-step grid | A horizontal white cursor line runs across the steps; blue moves it, green rotates notes, white sets length, orange holds | Playhead + grid, nothing more |
| Sketch sequencer | A drawing pad | Blue and green draw the pitch curve; shift + white toggles a grid; shaking the unit erases | A physical verb (shake) wired to a visual (wipe) |
| Arpeggio | A rhythm strip | Dots mark triggered steps, dashes mark rests | Typography as graphics |
| Endless sequencer | A music box | Can be hand-cranked with the crank accessory | Tempo given to the hand |
| Tape mode | A four-track reel-to-reel | Reels rotate in the direction of play; tape scrolls past the head; recording while cranking keeps the reels still until you turn | Transport state = reel motion |
| Album mode | A vinyl record, sides A and B | The mix is “cut” to a virtual record | The output format is an object |
| Element LFO | The world as a modulator | Accelerometer, mic, line, radio, envelope or level drive a parameter | Sensors as controls |
| Output (field) | An oscilloscope | Output drawn as a Lissajous curve | Honest signal, beautiful by itself |

TE does not publish frame-by-frame descriptions of every engine graphic. Do not copy the drawings; copy the method in 4.2 and the mapping discipline in this table.

### 4.4 Why these animations feel so good

1. **They are causal.** Every movement answers “what did I just do?” or “what is the sound doing?” A drawing that moves for its own sake was the weakest part of the OP-1 according to its most detailed critic.
2. **They respond in one frame.** At 60 fps, a knob turn shows within about 17 ms. Latency kills the feeling of touching the sound.
3. **They use a tiny cast of primitives.** Lines, circles, dots, small rectangles, a few sprites. The eye reads them instantly at 320 × 160.
4. **They use cartoon physics.** Balls fall with gravity and bounce; reels spin with inertia; tape winds. Physics gives motion a weight the user already understands.
5. **They perform the music.** Gorillas drum, players play, balls hit. The animation is tied to note events, so it is always in time.
6. **Colour is earned.** Most of the stage is white or grey; colour appears only on the four actors. So the eye lands exactly where the hand is.
7. **They are low-resolution on purpose.** A small canvas forces bold, legible shapes. It also makes the drawing cheap.
8. **They carry a joke.** A gorilla on a drum is funnier than a velocity bar. The joke rewards looking.

### 4.5 How to read any TE screen (a reverse-engineering checklist)

Use this whenever you study a TE screenshot or video to extract a pattern.

- What is the single object (the metaphor)?
- Which four parts are coloured, and which control drives each?
- What moves when nothing is touched, and what drives that motion?
- What happens in the first frame after a knob turns?
- Which primitive shapes is it made of? Count them.
- What is the joke?
- What would a plain UI have shown instead (slider, number, list), and what did TE gain by not showing it?

## Part 5 — The motion system: recreating TE-style animation in software

TE-style motion is a renderer, not a set of keyframed clips: each frame is drawn from the current state and the clock, so the picture can never disagree with the machine. Build that renderer once, then every plugin only describes what its actors are and which variables drive them.

### 5.1 Three kinds of motion, two allowed

- **Causal motion (required).** Shows the result of an input or of the signal: a knob turn reshapes its actor; a note makes a character hit; audio spins a reel.
- **Idle motion (one per screen).** Shows the module is on: a slow blink, a gentle bob, a reel creeping, a ball resting and wobbling. Small, slow, and it yields the moment anything causal happens.
- **Decorative transitions (avoid).** Long slides, zooms, parallax and fades between screens. TE screens mostly cut. A transition longer than about 160 ms makes a hardware-feeling UI feel like a website.

### 5.2 The time model

- **Draw is a pure function.** `draw(state, t)` renders the whole screen from current state and time. No stored tweens that can drift from reality.
- **Simulation is separate.** Physics (balls, springs, reels with inertia) runs at a fixed step (Spec: 120 Hz) and is read by draw.
- **Inputs write state, never pixels.** A knob handler changes a parameter; the next frame shows it. This guarantees the one-frame response.
- **Tempo is a clock.** When there is a musical or rhythmic clock, idle loops and character frames read their phase from it, so everything moves in time.

### 5.3 Timing tokens (Spec)

| Token | Value | Used for |
| --- | --- | --- |
| `t.frame` | 16.7 ms (60 fps) | Base unit; never animate below it |
| `t.respond` | ≤ 1 frame | Input to visible change. Non-negotiable |
| `t.flash` | 80 ms | Actor brightens when its control is touched |
| `t.snap` | 120 ms | Pop-ups in, toggles flip, page change wipe |
| `t.settle` | 180–260 ms | Spring settle of needles and values |
| `t.hold` | 700 ms | Value pop-up stays after the last input |
| `t.fade` | 160 ms | Pop-ups out |
| `t.release` | 300 ms | Meter fall-off; peak hold 1 s |
| `t.blink` | 2 frames, every 3–7 s at random | Character eyes, cursor |
| `t.idle` | 1 beat, 1 bar, or 2–4 s if no clock | Breathing and bobbing loops |
| `t.scene` | 0–100 ms | Mode change: hard cut, or a 2–6 frame wipe |

### 5.4 Easing vocabulary

Use exactly these five motion characters. Never the default ease-in-out cubic on everything: it is what makes interfaces feel generic.

| Character | Curve | Use it for |
| --- | --- | --- |
| Mechanical | Linear, constant speed | Reels, tape, playheads, rotating drums, scrolling tape |
| Stepped | `steps(n)`, 2–8 frames | Sprites, LCD-style figures, blinking, digit rolls |
| Springy | Critically or slightly under-damped spring | Needles, values, pop-up arrival, toggles |
| Ballistic | Gravity + restitution | Balls, drops, anything that falls or bounces |
| Decay | Exponential fall-off | Meters, glows after a hit, after-images |

### 5.5 Recipes

Each recipe names the driver variable first. If you cannot name the driver, do not build the animation.

**R1 — Coloured actor response (the core).** Driver: parameter value. On change, redraw the actor at its new shape on the next frame. For `t.flash`, draw it at full brightness (its resting brightness is about 85%). Show the value pop-up (R2). Do not tween the shape: the actor tracks the knob exactly; only the brightness animates.

**R2 — Value pop-up.** Driver: last-touched parameter. A small label in the control's colour appears near the actor within `t.snap` (slide 4 px + fade in), shows the name and value with tabular digits, stays `t.hold` after the last input, then fades in `t.fade`. One pop-up at a time; a new touch replaces it instantly.

**R3 — Reels, drums and anything that spins.** Driver: transport speed and direction. Angular velocity = base × speed, signed by direction; reverse play spins backwards. Add inertia (spring toward target speed, `t.settle`) so starting and stopping feels like a motor. On tape reels, the radius of the tape pack can shrink and grow with position.

**R4 — Bouncers (tombola-style).** Driver: events and three physics parameters. Each event spawns a ball; gravity, restitution and container rotation are the user's parameters; a collision above a speed threshold fires the event, louder when faster. Cap bodies at 16–32 and run fixed-step.

**R5 — Characters that perform.** Driver: triggers and tempo. A sprite of 2–4 frames: rest, anticipate, hit, recover. A trigger jumps to “hit”, then steps back to rest over two frames. Between triggers, the idle frame bobs on the beat. Two characters can share a screen when two streams run (Finger's players).

**R6 — Idle life.** Driver: clock. One element only: a blink, a 1-pixel bob, a slow breathing brightness (85–95%), a reel creeping at 2% speed. Stop or slow it after 60 s without input to save power and avoid burn-in.

**R7 — Meters.** Driver: signal level. Attack instant, release `t.release`, peak marker holds 1 s then drops. Draw as segments (stepped) rather than a smooth bar: it reads as hardware.

**R8 — Mode and page change.** Driver: navigation state. Hard cut by default. If a wipe is wanted, a 1-pixel line sweeps across in 4–6 frames and reveals the new page behind it. The coloured actors of the new page get one `t.flash` so the eye finds them.

**R9 — Software versions of physical verbs.** Crank: circular drag around an actor, angle delta = value delta, with detent ticks. Shake: a fast left-right drag or a key-hold triggers “erase” with a 3-frame jitter of the whole stage. Grab: press on a spinning object stops it (speed spring to 0) and dragging scrubs it. Flick: release velocity carries on with friction.

**R10 — Honest signal.** Driver: audio or data buffer. Waveforms, Lissajous figures and spectra drawn as 1-unit polylines, decimated to the canvas width. Do not smooth away the character of the data.

### 5.6 Reference implementation (TypeScript, Canvas 2D)

A minimal engine that applies everything above. It is deliberately small: logical resolution, fixed-step physics, a pure draw, tempo phase and a spring.

```ts
// Logical canvas: design in units, scale by an integer for crisp pixels.
const W = 320, H = 160;
const ctx = (document.querySelector('canvas') as HTMLCanvasElement).getContext('2d')!;

type State = {
  params: [number, number, number, number]; // the four actors, 0..1
  touchedAt: number[];                         // last touch time per param (ms)
  transport: { speed: number; dir: 1 | -1 };
  bpm: number;
};

// Critically damped spring: smooth, no overshoot. Use for needles and reel speed.
function spring(x: number, v: number, target: number, dt: number, settleMs = 220) {
  const w = 8 / (settleMs / 1000);           // stiffness from desired settle time (approximate)
  const a = w * w * (target - x) - 2 * w * v;
  v += a * dt; x += v * dt;
  return [x, v];
}

// Tempo phase 0..1 within a beat; drive idle loops and sprite frames from it.
const beatPhase = (t: number, bpm: number) => ((t / 1000) * bpm / 60) % 1;
const spriteFrame = (t: number, bpm: number, frames: number) => Math.floor(beatPhase(t, bpm) * frames);

declare const state: State;                   // the app's live state, written by input handlers
let reelAngle = 0, reelSpeed = 0, reelVel = 0;
const STEP = 1 / 120; let acc = 0, last = performance.now();

function simulate(s: State, dt: number) {
  [reelSpeed, reelVel] = spring(reelSpeed, reelVel, s.transport.speed * s.transport.dir, dt);
  reelAngle += reelSpeed * 2 * Math.PI * dt;  // one turn per second at speed 1
}

function draw(s: State, t: number) {
  ctx.fillStyle = '#000'; ctx.fillRect(0, 0, W, H);  // true black ground
  const colors = ['--c1', '--c2', '--c3', '--c4'].map(css);
  s.params.forEach((p, i) => {
    const flashing = t - s.touchedAt[i] < 80;          // t.flash
    ctx.globalAlpha = flashing ? 1 : 0.85;
    drawActor(i, p, colors[i]);                          // the plugin supplies this
  });
  ctx.globalAlpha = 1;
  drawReel(reelAngle);                                   // signal layer
}

function loop(now: number) {
  acc += (now - last) / 1000; last = now;
  while (acc >= STEP) { simulate(state, STEP); acc -= STEP; }
  draw(state, now);
  requestAnimationFrame(loop);
}
```

`css()`, `drawActor()` and `drawReel()` are the plugin's own: read a CSS custom property such as --c1, draw one actor from its 0–1 value, draw the reel at an angle. Part 9 covers when to stop the loop to save power.

**Sprite stepping in pure CSS**, for DOM-based menus where a canvas is overkill:

```css
.critter { width: 16px; height: 16px; background: url(critter.png) 0 0 / 64px 16px;
  image-rendering: pixelated; animation: bob 0.5s steps(4) infinite; }
@keyframes bob { to { background-position: -64px 0; } }
.critter.hit { animation: none; background-position: -32px 0; } /* frame 3 = hit */
@media (prefers-reduced-motion: reduce) { .critter { animation: none; } }
```

### 5.7 Reduced motion and accessibility

- Honour the system reduced-motion setting: keep causal motion (it carries information), drop idle loops and wipes, replace bounces with single-frame jumps.
- Never encode state only in motion: a stopped reel must also show a stop glyph or label.
- Never flash more than three times per second, and never flash large areas.

## Part 6 — Visual language for an OLED look

The look is glowing thin lines on true black, four control colours plus white and greys, small lowercase type, and shapes you could draw with a ruler and compass. All values below are this book's Specs, chosen to evoke TE's OP-1, OP-1 field and OP-XY; they are not TE's published values.

### 6.1 Canvas and grid

- **Logical resolution.** Design every screen at a small fixed canvas and scale it up by whole numbers. Spec: 320 × 160 units for a full plugin face (the OP-1's own 2:1 proportion), 160 × 80 for a compact card, 64 × 48 for a micro widget.
- **Base unit.** 4 units. Margins 8. Gaps 4 or 8. Nothing sits on a half unit.
- **Four zones.** Divide the stage into four vertical or horizontal zones that line up with the four controls, so actor 1 sits nearest control 1. On a 320-wide face: 8 + 4 × 72 + 3 × 8 = 320.
- **Integer scaling only.** Render at the logical size, then scale ×2, ×3 or ×4 with nearest-neighbour or draw directly at device pixels with coordinates snapped. Blurry half-pixels destroy the look.

### 6.2 Colour

Three palettes, one per mood. Pick one per product; never mix palettes on one screen.

| Role | Classic (OP-1-like) | Field (muted) | Mono (OP-XY-like) |
| --- | --- | --- | --- |
| Control 1 | #3F7CFF blue | #3554D1 deep blue | #FFFFFF |
| Control 2 | #2FD27A green | #D8A21E ochre | #B8B8B8 |
| Control 3 | #E8E8E8 white | #9A9A9A grey | #7A7A7A |
| Control 4 | #FF6A1A orange | #FF5B1F orange | #4A4A4A |
| Ink (stage lines, text) | #FFFFFF at 85% | #F2F0EA at 85% | #FFFFFF at 85% |
| Dim (secondary text, grid) | #6B6B6B | #6E6A62 | #5A5A5A |
| Faint (guides, off segments) | #1E1E1E | #1F1D1A | #1A1A1A |
| Ground | #000000 | #000000 | #000000 |
| Alert (one only) | #FF2D2D | #FF3B2F | #FF2D2D (the only hue) |

**Rules.**

- Ground is true black: on OLED, black pixels are off, which is the whole glow effect.
- The four control colours appear only on their actors, their pop-ups and their hardware or on-screen knob. Never as decoration, headings or backgrounds.
- Alert red is reserved for recording, clipping and destructive confirmation.
- Stage drawings use ink at about 85%. Full 100% is reserved for the touched actor (R1 flash) and the playhead.
- Saturated pure blue (#0000FF) is too dark on black. Keep blues light enough to read as lines.

### 6.3 Type

- **Family.** One family, two styles at most. Choose a monospaced or narrow geometric sans with clear digits; at very small sizes, a pixel font drawn on the 4-unit grid. Tabular figures everywhere a number changes.
- **Case.** Lowercase for labels, names and messages. Uppercase only for codes and units that are conventionally upper (OP-1, BPM, dB, ms).
- **Sizes (Spec, in logical units at 320 × 160).** 7 for labels and units; 9 for values and list items; 14 for the module name; 24–32 for one hero number (tempo, time). Never more than three sizes on one screen.
- **Placement.** Labels sit next to their actor, in the actor's colour or in dim grey. Values appear in pop-ups rather than permanently, unless the value is the point of the screen.
- **Numbers.** Use units and fixed decimals: 120.0 bpm, −12 dB, 1/16, 340 ms.

### 6.4 Line, shape and fill

- **Strokes.** 1 unit for the stage, 2 units for actors, round caps and joins. No other widths.
- **Shapes.** Circles, arcs, lines, rectangles with 0 or full radius (pills), dots. Polygons only when the metaphor needs them (a hexagonal drum).
- **Fill.** Outlines by default; fill means “on”, “selected” or “playing”. A filled dot is an active step; an outlined dot is an empty one.
- **Forbidden.** Gradients for depth, drop shadows, inner shadows, glass, bevels, textures, blur glows, photographic images inside the stage.
- **Allowed exception.** A grayscale gradient as an identity mark (OP-XY's keys), used once, never behind content.

### 6.5 Icons and glyphs

- **A closed vocabulary.** Following EP-133's 66-icon display, define a fixed set of glyphs (play, record, stop, loop, shift, tempo, mute, each module's mascot) and reuse them everywhere. New glyphs need a review.
- **Grid.** 8 × 8 or 12 × 12 units, one stroke weight, drawn on whole units.
- **States.** Off = faint, available = dim, on = ink, active/causal = control colour, alert = red.
- **Segment-style numerals** are a good fit for tempo, time and counters; draw them from 7 segments on the grid and light the unlit segments in faint, as an LCD would.

### 6.6 OLED behaviour rules

These apply whether the target is a real OLED or a screen pretending to be one.

- **Keep the lit area small.** Spec: under 15% of pixels lit on a typical screen. It looks better, saves power on OLED and avoids burn-in.
- **No large static bright shapes.** Static headers and frames are drawn in dim or faint, not ink.
- **Pixel shift.** On real OLED, move static UI by 1 unit every few minutes, invisibly.
- **Idle dimming.** After 60 s without input, dim to 60% and slow idle loops; after 5 min, show only the playhead and one glyph.
- **Brightness control.** Expose it; OP-1 field added screen brightness control.

### 6.7 Tokens, ready to paste

```json
{
  "canvas": { "w": 320, "h": 160, "unit": 4, "margin": 8 },
  "color": {
    "ground": "#000000", "ink": "rgba(255,255,255,0.85)", "dim": "#6B6B6B", "faint": "#1E1E1E",
    "c1": "#3F7CFF", "c2": "#2FD27A", "c3": "#E8E8E8", "c4": "#FF6A1A", "alert": "#FF2D2D"
  },
  "stroke": { "stage": 1, "actor": 2, "cap": "round" },
  "type": { "label": 7, "value": 9, "title": 14, "hero": 28, "case": "lower", "figures": "tabular" },
  "motion": { "flash": 80, "snap": 120, "settle": 220, "hold": 700, "fade": 160, "release": 300, "scene": 100 },
  "limits": { "maxHuesPerScreen": 6, "maxTypeSizesPerScreen": 3, "maxPrimaryControls": 4, "maxLitArea": 0.15 }
}
```

## Part 7 — Menus and navigation the TE way

TE navigation is a flat, five-level stack that never nests: mode, page, four parameters, a shift layer, and a pop-up or browser that the same key opens and closes. Any function sits at most two actions from anywhere, and the screen is always the object being controlled, never a menu about it.

### 7.1 The stack

1. **Mode.** The big areas of the product (OP-1: synth, drum, tape, mixer). Always one action away, on persistent keys or a persistent strip. 4 modes is ideal, 8 is the maximum.
2. **Page.** Up to four pages per mode or per module (OP-1: engine, envelope, effect, LFO on T1–T4). Pages are siblings, never parents.
3. **Four parameters.** The page's four coloured actors, driven by the four controls.
4. **Shift layer.** Holding shift gives each control a second job on the same page, and gives each page key a browser. Release shift and you are back.
5. **Pop-up or browser.** A list or info card on top of the page. The key that opened it closes it; choosing an item closes it too.

The diagram below draws the stack.

&#91;embedded content: navigation stack · 5 levels, never nested\]

Mode keys stay visible, pages are siblings, the four coloured parameters are the screen itself, and the key that opens a browser also closes it.

### 7.2 Mapping the stack to software input

| Level | Keyboard | Mouse / trackpad | Touch | MIDI or hardware |
| --- | --- | --- | --- | --- |
| Mode | F1–F4 or a top strip of 4 glyph tabs | Click a mode glyph | Tap a mode glyph | Dedicated buttons |
| Page | 1–4 | Click one of four page tabs under the stage | Tap page tab | Four buttons |
| Parameters | Hold Q / W / E / R and move the mouse, or arrow keys with Q–R held | Scroll or drag directly on the coloured actor; drag on one of four on-screen knobs | Drag on the actor; two fingers for two actors | Four endless encoders |
| Shift | Shift | Shift-scroll on an actor | A held shift pad in a fixed corner | Shift button |
| Pop-up / browser | Shift + page number; Esc or the same key closes | Click page tab with shift, or long-press | Long-press page tab | Shift + page button |

**Rules.** Hovering an actor on desktop brightens it and its control together (a preview of P2). Direct manipulation of the actor and the abstract control must stay in sync. Wheel and drag get detents: a tick every step, a stronger tick at 0, centre and limits.

### 7.3 Lists and browsers

- **One column, one scroller.** Control 1 scrolls the list. If the list has categories, control 1 picks the category and control 2 picks the item, as in the OP-1 preset browser (blue = engine type, green = preset).
- **Live audition.** The item under the cursor is previewed immediately (heard, drawn or applied); confirming only commits it.
- **Selection style.** The selected row is drawn in ink with a coloured bracket in control 1's colour; all other rows are dim. No row backgrounds, no zebra stripes.
- **Length.** Show 5–7 rows. Position is a column of tiny dots or a 1-unit scroll line at the edge.
- **Naming.** Items are short and lowercase; names longer than 12 characters are truncated with a tidy end, never wrapped.

### 7.4 Settings, when you cannot avoid them

- One list per page, each row `name …… value`, value right-aligned with tabular digits.
- Values change with the encoder or drag; there are no text fields except for naming.
- Toggles are a word (`on` / `off`) or a 2-state glyph, never a checkbox.
- Group by page (four pages maximum), never by folders.
- System-level settings live in one utility mode, like OP-1's COM mode, not scattered through the product.

### 7.5 Confirming destructive actions without dialogs

- **Hold to confirm.** Press and hold for 600 ms while a ring fills in alert red around the glyph. Releasing early cancels. This is faster and more physical than a modal.
- **Physical verb erase.** For playful erasure (a sketch, a pattern), a shake gesture with a short stage jitter (R9), plus undo.
- **Undo first.** Where undo exists, skip confirmation and show a 2-second “undo” pop-up instead.

### 7.6 Help that lives on the page

- A help key or shift + help shows a pop-up listing what each colour does on the current page, in four coloured lines. OP-1 has a dedicated help pop-up and tools screen.
- First run shows one overlay with the core workflow in at most eight steps, echoing the OP-1's transparent overlay that teaches synth to recording in eight steps.
- Help text is written for the page, not as a manual chapter.

### 7.7 Empty states and loading

- An empty module shows its mascot doing something small (waiting, sleeping, juggling) plus one line on what to do next.
- Loading with known progress shows a real bar or count; unknown progress shows the mascot's idle loop, never a generic spinner.

### 7.8 Status line

- One line at the top or bottom, in dim, made of glyphs from the closed vocabulary: mode, tempo, record dot, level, connection.
- Status glyphs change colour only to signal something: recording turns the dot red; clipping flashes the level red once.

### 7.9 Navigation rules in short

- Depth: two actions maximum to any function.
- Symmetry: the opener is the closer.
- Persistence: mode keys are always visible; the user never hunts for “back”.
- Stability: controls never move between pages; only what they drive changes.
- Memory: each mode remembers its last page and each page its last cursor.
- Speed: no screen change takes longer than `t.scene` (100 ms).

## Part 8 — Plugin anatomy: how each plugin looks, acts and moves

Every plugin is the same frame with a different creature inside: a shared shell (status line, four page tabs, four colour controls, pop-up area) around a stage that holds one metaphor with four coloured actors. The agent fills in the spec card below for each plugin before drawing anything.

### 8.1 The spec card (fill this first)

```markdown
plugin: <short lowercase name>      code: <two letters + number, e.g. dl-1>
job: <one sentence, five words ideal>
metaphor: <one concrete object a child knows>

page 1 actors (control colour → parameter → what moves on stage)
  c1 → ...
  c2 → ...
  c3 → ...
  c4 → ...
shift layer (same colours, second job)
  c1 → ...  c2 → ...  c3 → ...  c4 → ...
pages 2–4 (optional): <name> — <job>

signal layer: <what the live signal or data makes move>
idle: <the one living detail when nothing happens>
trigger: <what a note, event or transient does on stage, in frames>
physical verb: <drag, flick, crank, shake, grab ... and its effect>
bypass look: <how it sleeps>
empty / error look: <mascot pose + one line>
help lines: <four lines, one per colour>
joke: <one hidden or small funny thing>
budget: <max bodies, max sprites, redraw rule>
```

### 8.2 Lifecycle and states

| State | What the stage does | Timing |
| --- | --- | --- |
| Loading | Stage lines draw on left to right; actors appear last and flash once | 4–6 frames total |
| Active, idle | Actors at 85% ink or colour; one idle detail runs | Continuous, tempo-locked if possible |
| Active, touched | Touched actor flashes to 100%, value pop-up shows | `t.flash`, `t.hold` |
| Active, signal | Signal layer moves with the data; triggers fire sprite frames | Per event, 2–4 frames |
| Bypassed | Stage drops to faint, idle stops, a small sleep glyph appears | `t.snap` |
| Focused (large) | Same drawing at higher integer scale; never a different layout | Cut |
| Collapsed (tiny) | Only four dots in the four colours, brightness = value (the OP-Z approach) | Cut |
| Error | Alert glyph plus mascot's “shrug” frame and one line of text | Cut, no shake loop |

### 8.3 Behaviour rules

- **Same positions everywhere.** Control 1 is always top-left or leftmost. Pages 1–4 always in the same strip. Only the stage drawing differs between plugins.
- **Macros, not raw parameters.** Like OP-1 engines, expose four musical or meaningful macros, not the twelve internal values. Put the rest on shift or page 2.
- **Swap keeps neighbours.** Replacing one plugin in a chain keeps the others' settings (P8).
- **Defaults sound or look good.** The first load must already do something pleasant.
- **Value pop-ups use the plugin's units.** ms, %, dB, Hz, steps, bpm.

### 8.4 Worked example — delay: “ping-pong”

- **Metaphor.** A ball bouncing between two paddles.
- **c1 time** → distance between the paddles (and the ball's travel time).
- **c2 feedback** → number of fading after-image balls trailing behind.
- **c3 mix** → the ball's size.
- **c4 tone** → a horizon line behind the paddles; lower is darker.
- **Signal.** Each input transient launches a ball; each echo is a paddle hit, drawn one frame brighter.
- **Idle.** The ball rests on the left paddle and wobbles once every bar.
- **Verb.** Tap the paddle in rhythm to set time (tap tempo).
- **Joke.** At 100% feedback the paddles start to sweat (two pixel drops).

### 8.5 Worked example — reverb: “rooms”

- **Metaphor.** Nested outlines of a room seen from above.
- **c1 size** → outer room size.
- **c2 decay** → number of nested inner outlines, each dimmer.
- **c3 pre-delay** → gap between the sound dot and the first wall.
- **c4 damping** → far walls fade from ink to dim.
- **Signal.** Each transient sends a ring out from the dot; rings stop at walls and fade.
- **Idle.** The dot breathes (85–95% brightness, one bar period).

### 8.6 Worked example — compressor: “the press”

- **Metaphor.** A plate resting on a spring.
- **c1 threshold** → a horizontal line the plate must cross before the spring engages.
- **c2 ratio** → number of coils (more coils = softer).
- **c3 attack and release** → how fast the plate drops and rises (spring settle time).
- **c4 makeup** → a small stack of blocks on the plate.
- **Signal.** Level pushes the plate down; the squeezed spring is the gain reduction, drawn honestly in dB on hover.

### 8.7 Worked example — filter: “horizon”

- **Metaphor.** A landscape line (the frequency response) with a sun sitting on it.
- **c1 cutoff** → the sun's horizontal position.
- **c2 resonance** → a hill rising under the sun.
- **c3 type** → the landscape morphs from valley (low-pass) to cliff (high-pass).
- **c4 drive** → the horizon line gets a shimmer (1-unit jitter).
- **Signal.** Modulation moves the sun; the spectrum is drawn faintly below as dots.

### 8.8 Worked example — a non-audio module: preset library as “the crate”

- **Metaphor.** A crate of records you flick through.
- **c1 category** → which crate.
- **c2 item** → which record is pulled up (live preview as you go).
- **c3 sort** → the crate tilts left or right (by name, by date).
- **c4 favourite** → a small orange sticker on the sleeve.
- **Verb.** Flick: a fast drag scrolls with momentum and settles on a record with a spring.
- **Empty.** An empty crate with one dust mote drifting, and “no presets yet — save one with shift + 1”.

### 8.9 Worked example — system settings: “the toolbox”

- **Metaphor.** An open toolbox with four trays (the four pages).
- **Rows.** `name …… value`, changed with c1; c2 jumps between groups.
- **Joke.** A tiny screwdriver rattles when you change a value that needs a restart.
- **Rule.** Even utilities get a metaphor, but a quiet one.

### 8.10 Inventing new metaphors

When the agent needs a metaphor for a new plugin, it works through this list in order and stops at the first that fits all four parameters.

1. **The literal machine** the process came from (tape, spring, press, record, radio).
2. **A toy or game object** (paddles, marbles, dice, a pinball, a lottery drum, a yo-yo).
3. **A creature** whose behaviour matches the process (a frog that jumps on transients, a worm that stretches with time).
4. **A landscape or weather** (horizon, sun, rain, tide) for slow, continuous processes.
5. **Pure geometry** (rings, grids, dots) only when nothing else fits; then make the geometry move with physics.

Reject any metaphor where one of the four parameters has no visible part to move.

## Part 9 — Playful but light: rendering and performance budget

The TE look is cheap by nature: a small canvas, thin lines, few colours and short loops cost far less than gradients, blurs and big bitmaps. Keep it that way with hard budgets, and stop drawing whenever nothing moves.

### 9.1 Budgets (Spec)

| Budget | Limit |
| --- | --- |
| Draw time per plugin face | ≤ 1 ms per frame on a mid-range laptop; ≤ 2 ms worst case |
| Frame rate | 60 fps while input or signal moves; 30 fps for idle-only motion; 0 fps when hidden, bypassed or static |
| Physics bodies | ≤ 32 per plugin, fixed step 120 Hz |
| Sprites | ≤ 4 characters per screen, ≤ 8 frames each, one shared atlas per product |
| Path points | Waveforms decimated to ≤ 1 point per logical unit of width |
| Colours per frame | ≤ 6 fill or stroke styles (one style switch is a cost) |
| Assets | Prefer drawn vectors; the whole sprite atlas ≤ 64 KB |
| Idle CPU | Near zero when the user is away: idle loops stop after 60 s |

### 9.2 Rendering choices

- **Canvas 2D or a tiny immediate-mode renderer** for plugin stages. Draw everything every frame at the logical size; it is a few hundred primitives.
- **WebGL or GPU** only when a stage draws thousands of points (dense spectra, particle fields). Keep the same look: lines, dots, no post-processing glow.
- **DOM and CSS** for menus, lists and settings. Animate only `transform` and `opacity`; never animate layout properties.
- **Native (JUCE, Qt, SwiftUI, Flutter)** follows the same rules: one paint call per stage, cached static layers, a timer that stops when idle.
- **Static layer cache.** Draw the stage's unchanging parts (frame, grid, labels) once into an offscreen buffer and blit it each frame.
- **Dirty flags.** If no input, no signal change and no idle loop is due, skip the frame entirely.

### 9.3 Cheap tricks that look expensive

- **After-images instead of blur.** Draw the last 2–4 positions of a moving object at falling opacity. Reads as speed and glow for the price of a few dots.
- **Additive dot halos instead of blur glows.** A 1-unit ring at 20% around a bright dot.
- **Dithered or segmented fills** (every other unit lit) instead of gradients.
- **Stepped animation** at 12–15 fps for characters, while lines and playheads move at 60. The contrast makes both feel intentional.
- **Faint “unlit segments”** behind numerals and meters to suggest hardware.
- **Integer scaling with pixel snapping** so a 1-unit line is always exactly one or two device pixels.

### 9.4 Power and battery

- Stop `requestAnimationFrame` (or the native timer) when the window is hidden, the plugin is collapsed or bypassed, or nothing is due.
- Read audio meters at 30–60 Hz from a lock-free buffer; never let the UI pull from the audio thread.
- Drop to 30 fps on battery, and pause idle loops entirely when the system asks for low power.

### 9.5 Quick performance checklist

- [ ] The stage is drawn at a logical size and scaled by an integer.
- [ ] There is no blur, shadow or gradient in the render path.
- [ ] Static parts are cached.
- [ ] The loop stops when nothing moves.
- [ ] Physics runs at a fixed step and is capped in bodies.
- [ ] Measured draw time is ≤ 1 ms per face.

## Part 10 — Voice, naming and copy

TE writes like a smart friend who builds machines: lowercase, short, literal about function, and quietly funny in the names. The fun lives in nouns; the instructions stay plain.

### 10.1 What TE does

- **Lowercase almost everywhere.** Product pages and guides read “the vector based graphical user interface is displayed on the brilliant super amoled display…” with no capitals.
- **Codes as names.** OP-1, OP-Z, PO-33, EP-133, TX-6, TP-7, OB-4: two letters for the family, a number for the model. Short, stable, collectable.
- **Evocative module names.** Tombola, finger, sketch, endless, nitro, mother (a reverb), karma (a mantra box), dr wave, dna, dimension.
- **Dry jokes in marketing.** “did we mention fm broadcasting?”; EP-1320's “bubonic beats” and “worldeth's firste medieval electronik instrumenth”.
- **One-line promises.** TP-7 is described as doing only one thing and doing it well.

### 10.2 Rules for your product

- **Names: playful nouns.** Modules and plugins get a short evocative noun (one or two syllables when possible) plus a code: `ping-pong dl-1`, `rooms rv-1`, `press cp-1`, `horizon fl-1`.
- **Actions: plain verbs.** save, load, record, erase, bounce, undo. Never a joke on an action that changes or deletes data.
- **Labels: one word.** time, feedback, mix, tone. Max 10 characters.
- **Values: number + unit.** 340 ms, 62 %, −12 db, 1/16, 120.0 bpm.
- **Messages: one line, no exclamation marks.** “saved to slot 3.” “memory full — erase a sample to record.”
- **Empty states: the only place for a small joke in the work area.** “no presets yet. the crate is lonely.”
- **Errors: what happened + what to do,** in that order, no blame, no jokes.
- **Help: page-specific, four lines, one per colour.**

### 10.3 Copy patterns

| Situation | Good | Bad |
| --- | --- | --- |
| Parameter pop-up | `time 340 ms` | `Delay Time: 340.000 Milliseconds` |
| Save confirmation | `saved to slot 3.` | `Success! Your preset has been saved!` |
| Destructive hold | `hold to erase pattern` | `Are you sure you want to delete?` |
| Empty preset list | `no presets yet. save one with shift + 1.` | `No items found.` |
| Error | `can't record: memory full. erase a sample first.` | `Error 0x1F: operation failed` |
| Plugin name | `ping-pong dl-1` | `Stereo Delay Pro Plugin` |

### 10.4 Where whimsy goes wrong

Reviewers enjoyed EP-1320 but found its themed control names hard to decipher. So: themed language may decorate names and art, but the function label a user needs to act on stays in plain words, or appears in plain words in the pop-up.

## Part 11 — Anti-patterns: what breaks the spell

Most failed “TE-style” interfaces copy the surface (orange, monospace, black) and miss the wiring (colour bound to control, motion bound to state). The table lists the common mistakes, the principle each breaks and the fix.

| Anti-pattern | Breaks | Fix |
| --- | --- | --- |
| Orange and monospace sprinkled on an ordinary form | P1, P2, P4 | Start from the metaphor and four actors, not from the palette |
| Colour used for categories or decoration | P2 | Colour belongs only to the four controls and alert |
| An animation no variable drives (spinning logo, floating particles) | P3 | Name the driver or delete it; one idle detail allowed |
| Graphics that look clever but do not show the state (the critique of OP-1's Digital and Cluster screens) | P3 | Every moving part encodes a parameter |
| Eased slides and zooms between screens | P5 | Hard cut or a 4–6 frame wipe |
| Animation lagging the knob (tweening the actor) | P5 | Actor tracks the value in one frame; only brightness animates |
| Menus within menus, “advanced” drawers | P6 | Mode, page, shift, pop-up; split the module |
| One module with an internal mode switch | P7 | Two modules, two metaphors |
| Twelve raw parameters on screen | P1, P8 | Four macros; the rest on shift or page 2 |
| Gradients, shadows, glass, glows by blur | P11 | Lines, dots, after-images, dithering |
| Full-colour everything because the screen can | P12 | Pick a palette of 4 + white + greys + alert |
| Generic spinner while progress is known | P13 | Real progress, real counts, real waveforms |
| Jokes on destructive actions or error messages | P10 | Plain verbs; jokes live in names and empty states |
| Themed names replacing function labels (EP-1320's lesson) | P10, P16 | Theme the art; keep labels readable |
| State shown only by colour, with nothing else (OP-Z's memorise-the-LED cost) | P2 | Pair colour with position, a glyph or a first-run legend |
| Different layouts per plugin | P15 | One shell, different creature inside |
| Big bright static areas on OLED | 6.6 | Dim static parts, keep lit area under 15% |
| Delight that slows experts (forced intro animations, mandatory tutorials) | 1.2 | Delight runs beside the task, never in front of it |
| Copying TE's exact drawings, characters or logos | — | Copy the method, invent your own creatures and objects |

**The last row matters legally and creatively.** TE's characters, artwork and marks belong to TE. This book teaches the grammar; your product needs its own vocabulary of creatures and objects.

## Part 12 — Review rubric and checklists

Score every screen on twelve criteria from 0 to 2; ship at 20 or more out of 24, with no zero on the first four. The first four are the wiring; without them the rest is decoration.

### 12.1 The rubric

| # | Criterion | 0 | 1 | 2 |
| --- | --- | --- | --- | --- |
| 1 | Colour wiring (P2) | Colours decorative | Mostly bound, some leaks | Each control colour appears only on what it moves |
| 2 | Live readout (P3) | Static or fake motion | Some parts encode state | Every moving part has a named driver |
| 3 | One frame response | Visible lag or tween | Fast but eased | Actor tracks input on the next frame |
| 4 | Four controls, one job (P1) | More than 4 primaries | 4 primaries, unclear job | 4 primaries, job in five words |
| 5 | Metaphor (P4) | Generic widgets | Abstract geometry | A concrete object, all four params visible on it |
| 6 | Shallow navigation (P6) | 3+ actions to a function | 2 with exceptions | ≤ 2 everywhere, opener closes |
| 7 | Idle life (P5) | None, or many | One, not tied to clock | One, tempo- or clock-locked, yields to input |
| 8 | No fuzz (P11) | Gradients, shadows, blur | Mostly clean | Ruler-and-compass only |
| 9 | Palette discipline (P12) | More than 6 hues | 6 hues | 4 + ink + greys + alert, colour only with meaning |
| 10 | Type and copy (P16) | Title case, long labels | Mixed | Lowercase, one-word labels, units on values |
| 11 | Performance (Part 9) | Draws while idle, > 2 ms | Within budget while active | ≤ 1 ms, stops when idle |
| 12 | Delight (P14, P10) | None, or in the way | Present but generic | One joke, never on the critical path |

### 12.2 Before drawing a screen

- [ ] Spec card (8.1) is filled in completely.
- [ ] The metaphor shows all four parameters as visible parts.
- [ ] Each actor has a driver variable and a control colour.
- [ ] The idle detail and its clock are chosen.
- [ ] The screen's place in the stack (mode, page) is decided.

### 12.3 Before handing off a screen

- [ ] Rubric score ≥ 20, no zero on rows 1–4.
- [ ] Tested with reduced motion: causal motion stays, idle stops.
- [ ] Tested on true black at low brightness and at full brightness.
- [ ] Tested with labels hidden: the colour-to-actor link is still clear.
- [ ] Copy checked: lowercase, units, no jokes on actions.
- [ ] Measured draw time and idle CPU.

### 12.4 The five-second test

Show the screen to someone for five seconds, then hide it. Ask: what is it, what were the four things you could change, and what was moving? Three correct answers mean the screen works the TE way.

## Part 13 — Skill seed: the compressed rules for SKILL.md

The whole book compresses into the draft below: a SKILL.md an agent can load before designing any menu or plugin. Keep this book as the skill's reference file and let the skill point to its parts for detail.

```markdown
---
name: playful-oled-ui
description: Design menus, plugin screens and motion in a playful, Teenage Engineering-inspired style on a dark OLED canvas. Use for any new or changed menu, plugin face, browser, settings page or animation.
---

# Playful OLED UI

Goal: every screen is a tiny live drawing of one object, wired to four coloured controls, with one living detail and very low render cost.

## Always, in this order
1. Fill the spec card (book 8.1): job in five words, one metaphor, four actors
   (control colour -> parameter -> moving part), shift layer, signal, idle,
   trigger, physical verb, bypass, empty/error, four help lines, one joke, budget.
2. Reject the metaphor if any of the four parameters has no visible part.
3. Place the screen in the stack: mode -> page (max 4) -> 4 params -> shift -> pop-up.
   Max two actions to any function. The opener is the closer.
4. Draw at a logical canvas (320x160, unit 4, margin 8), integer-scaled, on #000.
5. Wire motion: draw(state, t) every frame; inputs write state only;
   actor tracks value on the next frame; only brightness flashes (80 ms).
6. Add exactly one idle detail, clock- or tempo-locked; stop it after 60 s idle.
7. Write copy: lowercase, one-word labels, number + unit, no jokes on actions.
8. Score with the rubric (book 12.1). Ship at >= 20/24, no zero on rows 1-4.

## Hard rules
- Max 4 primary controls per screen; colour i belongs only to control i's actor,
  pop-up and knob. Alert red only for record, clip, destroy.
- Every moving element has a named driver variable.
- Motion characters: mechanical (linear), stepped (steps 2-8), springy,
  ballistic, decay. Never default ease-in-out everywhere.
- Timing: flash 80, snap 120, settle 220, hold 700, fade 160, release 300,
  scene <= 100 ms. Response <= 1 frame.
- Shapes: lines, circles, arcs, dots, rects (radius 0 or full). Strokes 1 (stage),
  2 (actors). No gradients, shadows, blur, glass, textures.
- Palette per product: 4 control colours + ink 85% + dim + faint + one alert.
  Max 6 hues on screen. Lit area < 15%.
- Type: one family, <= 3 sizes (7/9/14, one hero), lowercase, tabular figures.
- Lists: control 1 scrolls, control 2 picks within category, live preview,
  5-7 rows, selected row = ink + colour bracket.
- Destructive: hold 600 ms with a filling red ring, or undo pop-up. No modal dialogs.
- States: loading draws on in 4-6 frames; bypass = faint + sleep glyph;
  collapsed = four coloured dots, brightness = value.
- Performance: <= 1 ms draw per face, <= 32 bodies, <= 4 sprites, stop loop when idle.
- Reduced motion: keep causal, drop idle and wipes.
- Never copy TE's drawings, characters or marks; invent your own.

## Metaphor search order
literal machine -> toy or game object -> creature -> landscape or weather -> geometry with physics.

## References
- Principles P1-P16: book Part 2
- OP-1 page anatomy: book 4.2
- Motion recipes R1-R10 and code: book Part 5
- Tokens JSON: book 6.7
- Worked plugin examples: book 8.4-8.9
- Anti-patterns: book Part 11
```

## Sources and confidence notes

Observed facts come from TE's own pages and guides first, then from reviews and interviews; Specs, hex values, timings and worked examples are this book's own recommendations.

**Confidence notes.**

- TE does not publish its UI colours, fonts, timings or per-engine animation specs. Every hex code and millisecond here is a starting value, not a measurement.
- Founding year is given as 2005 by Wikipedia and 2007 by It's Nice That; the book avoids depending on it.
- One review reports the OP-1 field display is an LCD rather than OLED; TE calls it a high-resolution flush glass display. The OLED behaviour rules in 6.6 apply to real OLED targets and to the look in general.
- The TX-6 display size (48 × 64 pixels) is from one review, not TE.
- Kouthoofd's plan to stop making synths was reported in October 2026; product availability may change.

**TE pages and guides**

- [OP-1 original overview](https://teenage.engineering/products/op-1/original/overview) — 60 fps vector UI, real-time graphics
- [OP-1 original modules](https://teenage.engineering/products/op-1/original/modules) — swappable blocks, engines, sensors, accessories
- [OP-1 original features](https://teenage.engineering/products/op-1/original/features) — six one-task sequencers
- [OP-1 accessories](https://teenage.engineering/products/op-1/original/accessories) — crank recording, music-box sequencer
- [OP-1 guide: synthesizer mode](https://teenage.engineering/guides/op-1/original/synthesizer-mode) — T1–T4, ADSR colours, engines, preset browser
- [OP-1 guide: sequencers](https://teenage.engineering/guides/op-1/original/sequencers) — tombola, finger, pattern, sketch, arpeggio visuals
- [OP-1 guide: LFO](https://teenage.engineering/guides/op-1/original/lfo) — element, crank and bend LFOs
- [OP-1 guide: tape mode](https://teenage.engineering/guides/op-1/original/tape-mode) — tracks, tape tricks, crank recording
- [OP-1 guide: song rendering and connectivity](https://teenage.engineering/guides/op-1/original/song-rendering-and-connectivity) — album and COM modes
- [OP-1 field product page](https://teenage.engineering/products/op-1) — reworked graphics, new font, pop-up info, tape formats
- [OP-XY product page](https://teenage.engineering/products/op-xy) — all-black body, grayscale graphics
- [OP-XY guide: layout](https://teenage.engineering/guides/op-xy/layout) — modules on four buttons, shift for extra parameters
- [EP-133 product page](https://teenage.engineering/products/ep-133) — super segment hybrid display, pressure pads
- [EP-133 guide: screen](https://teenage.engineering/guides/ep-133/screen) — 66 unique icons
- [Pocket Operators](https://teenage.engineering/products/po) — components under the LCD, no case
- [OP-Z videolab](https://teenage.engineering/products/op-z/videolab) — Unity integration
- [Choir](https://teenage.engineering/products/choir)

**Interviews and profiles**

- [Highsnobiety interview with Jesper Kouthoofd (October 2026)](https://www.highsnobiety.com/p/teenage-engineering-interview/) — stopping synths, “what you do when you're 10”
- [SFMOMA: Stay curious, stay naïve](https://www.sfmoma.org/read/stay-curious-stay-naive-an-interview-with-teenage-engineering-jesper-kouthoofd/)
- [XLR8R Q&A](https://xlr8r.com/?p=54283) — “no fuzz” philosophy
- [Talk summary: limitations spark creativity](https://onlyonceshop.mindsparklemag.com/blog/from-braun-to-teenage-engineering)
- [Wallpaper: OB-4](https://wallpaper.com/technology/teenage-engineering-ob-4-minimal-portable-speaker) — disk mode as public research space
- [Fast Company: rabbit r1 design](https://fastcompany.com/91013196/how-design-drove-10m-in-pre-orders-for-rabbit-r1-ai-hardware)

**Reviews and references**

- [Wikipedia: Teenage Engineering OP-1](https://en.wikipedia.org/wiki/Teenage_Engineering_OP-1) — VL-Tone influence, 11 engines
- [Wikipedia: Teenage Engineering](https://en.Wikipedia.com/wiki/Teenage_Engineering) — founders, $49 PO goal, Frekvens, Nothing, Playdate, rabbit
- [iFixit: OP-1](https://ts.ifixit.com/Device/Teenage_Engineering_OP-1) — 320 × 160 AMOLED, 60 fps
- [MusicRadar: OP-1 review](https://musicradar.com/reviews/teenage-engineering-op-1) — four parameters per engine, colour-coded encoders
- [Metropolis: OP-1](https://metropolismag.com/products/teenage-engineerings-new-synthesizer-is-class-one/) — 8-bit-style characters, spinning tape spools
- [Sound On Sound: OP-1](https://www.soundonsound.com/reviews/teenage-engineering-op1) — boots into tape, overlay, album sides
- [Sound On Sound: OP-1 field](https://www.soundonsound.com/reviews/teenage-engineering-op-1-field) — Lissajous output, monkey drummers
- [Perfect Circuit: OP-1 field](https://perfectcircuit.com/signal/teenage-engineering-op-1-field-review) — new encoder colours
- [op-101 blog: Digital critique](https://op-101.blogspot.com/2011/09/digital-critique.html) — “semantically rich” visuals
- [Sound On Sound: OP-XY](https://www.soundonsound.com/reviews/teenage-engineering-op-xy?amp) — monochrome screen, sparing red
- [Perfect Circuit: OP-XY](https://www.perfectcircuit.com/signal/teenage-engineering-op-xy-review) — animated, interactive display
- [MusicRadar: OP-XY](https://musicradar.com/music-tech/synths/teenage-engineering-op-xy-review) — price, divisive reception
- [Sound On Sound: OP-Z](https://www.soundonsound.com/reviews/teenage-engineering-op-z) — LED colour pages, brightness as value
- [Cult of Mac: OP-Z](https://www.cultofmac.com/news/op-z-pocket-synthesizer-uses-the-iphone-as-its-screen) — memorising LED colours
- [Sound On Sound: Pocket Operators](https://www.soundonsound.com/reviews/teenage-engineering-pocket-operators)
- [Sound On Sound: EP-133](https://soundonsound.com/reviews/teenage-engineering-ep-133-ko-ii) — early MPC reference
- [MusicRadar: EP-1320 review](https://www.musicradar.com/music-tech/samplers/teenage-engineering-ep-1320-medieval-review) — confusing naming
- [Gizmodo: EP-1320](https://gizmodo.com/teenage-engineering-ep-1320-medieval-review-the-sampler-that-brought-out-the-bard-in-me-2000490028)
- [Juno: TX-6 review](https://www.juno.co.uk/junodaily/2022/08/19/teenage-engineering-tx-6-review/)
- [New Atlas: TP-7](https://newatlas.com/technology/teenage-engineering-tp-7-field-recorder/?amp=true) — reel as display and navigation
- [MusicRadar: TP-7](https://musicradar.com/news/teenage-engineering-tx7-field-recorder) — “only one thing and do it well”
- [CDM: OB-4](https://cdm.link/?p=100831) — Braun references, always-on tape
- [TechCrunch: Playdate](https://techcrunch.com/?p=1831397) — crank chosen by TE
- [Inverse: Playdate review](https://www.inverse.com/input/reviews/playdate-review-crank-fun-quirkly-lovable-handheld) — 1-bit 400 × 240 screen
- [Engadget: rabbit r1](https://www.engadget.com/rabbit-r1-hands-on-already-more-fun-and-accessible-than-the-humane-ai-pin-163622560.html) — animation and jokes
- [Yanko Design: Choir](https://www.yankodesign.com/2022/11/12/teenage-engineering-creates-wooden-dolls-thatll-sing-you-lullabies-in-enchanting-choir/amp/) — Absolut choir lineage

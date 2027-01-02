# Rusty changelog

## Unreleased · A recording that was cut off comes back

- If Rusty ends in the middle of an audio recording, by a crash or a power cut, the next start offers your song with the recording in its place: "your song with the recording that was cut off: 4 min 12 s on 2 tracks." RECOVER opens it as an unsaved copy. The song's own file stays as it is.
- Loop recordings and takes for a Session slot are not put back into the song yet. The window names their files, so that you can import them. The same happens when something no longer fits, for example when the track is gone.
- A recording that was cut off by a power cut can be shorter than you remember: up to 10 s can be missing if the disk stood still.
- OPEN READ-ONLY keeps the offer. A session with nothing to recover gets no row any more, the session you used last stands first, and an old lock no longer reads as "still open" for ever.
- If the song's file is newer than the copy on offer, the window says so.

## Unreleased · ALSA never takes a sound card away from other programs

- Choosing ALSA no longer silences your other programs. Rusty now uses ALSA only for a sound card that no other program uses. A card that your computer's sound program uses stays with it, also while nothing plays: Rusty leaves it alone and says, for example, "AIR 192 6 is used by pulseaudio, for all programs. rusty left it alone. choose pulseaudio in OUTPUT." Before, Rusty asked the sound program to let go of the card, and on one computer all sound stayed gone for a quarter of an hour.
- This holds for playback, for recording inputs and for the list of inputs, also when you chose no output yourself and also when PulseAudio fails. If Rusty cannot find out whether a card is in use, it leaves it alone and says so.
- The OUTPUT menu and Settings say "alsa: only for a sound card that no other program uses.", and a card in use is greyed in the ALSA output list with the name of the program that uses it. While Rusty has a card, the line at the bottom says "AIR 192 6 belongs to rusty while alsa is on."
- If your saved ALSA output is a card in use, Rusty opens without sound and shows why. It does not change the driver by itself.
- Some ALSA entries do not say which sound card they open, for example lavrate, samplerate, speexrate, upmix, vdownmix, sysdefault without a card and names you defined yourself. Rusty now opens one of them only while no sound card in the computer is in use. While your sound program uses a card, such an entry stays in the list, and choosing it says "rusty cannot tell whether lavrate reaches a card in use, so it left it alone. choose pulseaudio in OUTPUT." pulse, pipewire and jack are not affected. The system default works as before while your sound program answers, and with no sound program running. While one runs and does not answer Rusty, the default is left alone like the entries above.
- With no sound server running, and with a card that no program uses, ALSA works as before.
- When audio cannot start as Rusty opens, the small loading window grows so that you can read the whole reason. Before, only its first words showed.
- Known issue: if your computer's sound program is completely gone, Rusty can still take the card, and that program then waits until Rusty lets go.

## Unreleased · An export has the sound you set

- What you set last in a plug-in is in the exported file, in a bounce and in a frozen channel: a knob on Rusty's own card, and a knob or a preset in the plug-in's own window. It no longer matters whether the song played or stood still when you set it. Before, once the song had been played and stopped, the file had the plug-in's earlier sound, and the line at the bottom still said "exported 1 file(s)". Only Play and Stop before the export helped. With a MIDI keyboard connected it did not happen.
- This holds for the whole song, a range, stems, plug-ins inside a rack, and for CLAP, VST3 and LV2. The file is the same as one you export after Play, Stop and Ctrl+S.
- The file has that sound from its first sample. A plug-in that glides to a new value does not glide at the start of the file, and automation of the same knob still wins.
- What you have undone is not in the file, also when it was a knob you dragged in the plug-in's own window. Unfreeze does not bring it back either. One exception: after an undo in a plug-in's own window, Ctrl+S or a knob you turn there next can bring the undone value back.
- You can press Play or Ctrl+S while a bounce or a freeze renders. Rusty storing the plug-ins' settings in the song then no longer stops the render.
- A bounce or a freeze has the sound from the moment you started it. If you change a plug-in while it renders, render again: Rusty often asks you to, but not always.
- If a plug-in that is heard in the file does not answer, nothing is exported, bounced or frozen. Rusty names the plug-in and its channel, for example "can't export: TubeEqBtw on KNOB did not answer. press play and try again, or turn it off.", and no file or folder is made. Before, the export went on with the earlier sound when the song was stopped, and refused with "kept previous plug-in state" when it played. A plug-in on a muted channel, or on a channel that is not part of the stem or the bounce, stops nothing.
- An export or a bounce changes nothing in your song: no undo step, and the song does not count as changed because of it. Before, an export while the song played stored the plug-ins' settings in the song.
- Consolidate asks no plug-in, because it renders the clips without the channel's devices.
- Known issues:
  - With a plug-in that does not answer, the window stands still for up to 1.2 s for each such plug-in before Rusty says so, as it does at Ctrl+S.
  - A plug-in that never answers stops every export, bounce and freeze it is heard in, until you turn it off or replace it. Rusty does not yet offer to export with its earlier settings.
  - A plug-in whose knob you turned on Rusty's card while the song stood still loads twice for each exported file, so such an export takes a little longer.
  - As at Play, a knob you turned on Rusty's own card while stopped wins over a preset you choose after it in the plug-in's window.
  - If you turn two knobs in a plug-in's window while the song stands still and undo the second, the first is gone as well, at the next Play and in the file. Ctrl+S before you turn the second keeps the first.
  - A change that moves no knob and that the plug-in does not report, such as a sample loaded in its window, made while a bounce or a freeze renders, can be missing from it without a warning.
  - After you undo something you set in a plug-in's own window, a preset you choose there next can be lost at the next Play. With the song stopped and no MIDI input it can be missing from the file too.
  - Ctrl+S after you undo a drag in a plug-in's own window can put the dragged value back into the song.
  - If you undo something in a plug-in's own window and then turn another knob there, the undone value can be in the file too, as you hear it.

## Unreleased · The keys work after any click

- After a click on a library sound, a drum pad, the grip of a device or a volume knob of the step grid, the keyboard shortcuts work at once: Space, Tab, Ctrl+D, Ctrl+C, M, L and the others. Before, they did nothing until you clicked elsewhere. What you clicked keeps only the keys it uses: the library list, the grip and the knob their arrows, the pads their letters and digits.
- After a click on a library sound, Space plays and stops the song. While the song is stopped, Space plays the sound if the pointer is still over the library or after you used the arrows in the list.
- Delete and Ctrl+X after a click on a library sound delete nothing, and Rusty says so: the clip that is still selected may be out of view. Click what you want to delete first.
- A key never changes the song behind an open question, menu, dialog or Settings. Space used to start the song behind Settings. Now Rusty says to close the window first. Space still stops a song that plays or records, unless you type, a file window is open, or you walked to a button or a menu row with the keys.
- A window that asks for a name takes what you type at once, with the old name selected. Enter confirms and Escape cancels. This holds for channels, presets, the master chain and templates.
- "Save master chain" no longer overwrites an older chain of the same name: Rusty says that the name is used and the window stays, and the window now suggests a name that is still free. Before, one Enter replaced your chain, and Ctrl+Z does not bring a file back.
- With two name windows open, each has its own field: what you type goes only where you clicked, and Ctrl+Z in a name field never brings back a name from another window.
- In a window or a menu, Tab stops only on things that light up. Before, it also stopped on the edge of a window or on a list that scrolls, where nothing showed and Space did nothing.
- The Devices window, the history, the marker list, the MIDI mappings, JUNE-6, the progress of an export and "export complete" stand beside your work, and the keys go on there.
- Ctrl+Z and Delete work while the Devices window shows a built-in instrument, and while a song is exported. Before, Rusty said to close the window first.
- Escape never throws away a recording into a Session slot. Before, one Escape did, even when it only closed a menu or left the search field. Now Escape calls off only a recording that has not begun yet, and only when no menu, window or text field took the key. The same holds for a recording that waits for its turn. If you do not want a take, press Stop and then Ctrl+Z.
- The arrow keys walk through a menu that you opened with the keyboard, down to the last row and back, also when you hold an arrow, and a long list scrolls along. They walk past a number box too: a number changes only when you type one or use the mouse. Before, they could leave the menu for a button behind it.
- The library's list keeps the keyboard however often you press an arrow. Before, an arrow could take the keyboard to a button beside the list, and the next arrow moved the selected clip.
- Ctrl+X takes a marker that is lit, as Delete does. Before, it cut the selected clip.
- What you reached with Tab keeps Space, Enter, Tab and the arrows. A click with the mouse ends that.
- F4 opens the marker list and F6 shows or hides the markers from the piano roll too.
- Each import is one Ctrl+Z, also when several quick ones arrive together, when the song has a return, or while the cursor is in the library's search field. Files dropped together are one.

## Unreleased · JACK and ALSA say what happened

- When playback on JACK stops, Rusty names what left, for example "M-Audio AIR PulseAudio Output" left JACK, and says when it is back. Before, it told you to reconnect "JACK Output", which is nothing you can find or plug in. If you press Play too early, the line that refuses it goes away once the output is back.
- If only the link was cut, for example because you took a cord out in a patchbay, Rusty says that instead. Of several outputs it names only the one that left.
- Cords you move by hand in a patchbay while nothing plays stay where you put them, and after Play the line at the bottom says where the sound goes now. Before, Rusty put the old ones back. A recorder you add beside your output stays linked too, also when your output was away for a moment.
- If the same port leaves again within half a minute, Rusty says how often it has happened and what helps: choose pulseaudio in OUTPUT, or restart the program behind that port. A changed sample rate and a closed connection to JACK have words of their own.
- After a cable pull while the song was stopped, the first Play works. Before, it stopped at once and only the second one played. A port that was missing when Rusty opened is used by the next Play, too.
- When another program uses the sound card, Rusty names the program and what you can do. Before, it said the output was busy and to free it "in the other app".
- Rusty still does not start the song again by itself after an output was lost.

## Unreleased · Notes as fast as you click

- Every double-click on the empty grid of the piano roll makes its note, however fast they follow each other, and each is one Ctrl+Z. Before, two quick double-clicks counted as one long run of clicks, and all but the first made nothing. A fast double-click also counts when your hand is already leaving for the next note, or has reached another one, before the button is up; no selection box flashes and the note stands where you pressed. A short hold-up of the computer between the two clicks costs no note. On a computer that is so busy that Rusty draws only two or three times a second, some double-clicks still make none.
- The name of the chord has a fixed place above the grid, at the right end of the strip with the selected note. A name that does not fit ends with "…" and stands whole in the help when you point at it. The grid no longer jumps while chords are named, or when the hundredth note is added.
- COMMIT GROOVE is in the window again at the default width. It was cut off behind the GROOVE box.
- A double-click on an empty MIDI lane makes a clip, and one on a channel's name opens the channel, also right after a click somewhere else and also when your hand has already moved on. In the mixer and in Session, one click right after another no longer opens a channel.

## Unreleased · A plug-in's own window

- A preset you choose in a plug-in's own window is heard after Play and saved with the song. So is everything else you set there: the mouse wheel, a double-click that resets a knob, buttons and menus. It does not matter whether the song played or stood still when you did it, or whether you press Play, Record, a Session clip or a key on your keyboard next. Before, Play brought the old sound back unless you had pressed Ctrl+S.
- Play asks the plug-ins while it loads the new ones, which takes a few hundredths of a second. One that does not answer in time holds nothing up. It plays its earlier settings, and Rusty tells you which one it is and to set it again.
- A preset that Play takes over is one undo step, as it is when you save. Pressing Play with a plug-in's window open changes nothing in the undo list if you changed nothing in the window. What you undo while the song plays stays undone after Stop and Play.
- If you press Play while Rusty still waits for a plug-in of an earlier Delete, the other plug-ins of that channel play what you last chose in them. Before, the song could hold the new preset while the old one played.
- A knob you turn in a plug-in's own window while the song is stopped is saved with the song, heard after Play, and still there when you delete the plug-in and press Ctrl+Z. Before, Rusty heard of it only when the song played again, and a save kept the old value.
- Ctrl+S right after you let go of the knob, or right after Stop, holds the last value. It can take a quarter of a second longer then.
- After a drag while the song plays, Stop and then Play start with the value where you let go of the knob. Before, they could bring back a value from the middle of the drag.
- A knob you turn on Rusty's own card stays there when the plug-in's window reports an earlier position of it late.
- Known issues:
  - A knob you turned on Rusty's own card while stopped still wins over a preset you choose after it in the plug-in's window. Press Play once before you choose the preset.
  - If you press Play while Rusty waits for a plug-in of a Delete that does not answer, a preset you have just chosen in another plug-in of that channel can be lost. Rusty tells you when that happens.
  - If your song plays from an external clock, its Start waits for nobody. Press Ctrl+S after you choose a preset, or press Play in Rusty once. Rusty names a plug-in that started with its earlier settings.
  - If automation moves a knob of a plug-in and the plug-in's window is open, each Play stores the last automated value with the song and marks the song as changed. If you delete the automation later, the knob stays where it was last.
  - A plug-in that moves its own knobs, with a MIDI learn of its own for example, looks to Rusty as if you had changed it. The song is then marked as changed again right after a save, and each Play makes an undo step and empties redo.
  - If an edit while the song plays makes Rusty start all plug-ins again, it does not ask them first. A preset you chose just before can then be lost. Press Ctrl+S after you choose one.
  - If four or more big plug-ins changed at once, Play can take noticeably longer, because they load twice.

## Unreleased · One Ctrl+Z, one step

- One Ctrl+Z takes back one edit, whatever you clicked before. After a click on a drum pad, on the grip of a device or on another control that keeps the keyboard, everything you did next went into one undo step: two deleted pads came back together, and a deleted sound took the knob you had turned before it along.
- A held or quickly pressed arrow key on a knob is one step. So are a typed name, a typed number, a TAP burst and an automation write, as before.
- A press anywhere else leaves a text field or a number box, also when that press turns a knob, and what you typed just before it still counts. Ctrl+Z then belongs to the song again. Before, the field kept the keyboard until a click without a drag.
- Ctrl+V pastes a copied channel also when nothing was on the system clipboard. Before, it did nothing until you had copied some text somewhere. As with copied clips, a short text such as "rusty channels · 1" takes the place of what was on the system clipboard.
- The same holds for copied automation points: Ctrl+V now pastes them also when the system clipboard was empty.

## Unreleased · Delete for drum pads and the parts of a rack

- Delete and Backspace empty the highlighted drum pad, as its CLEAR key does: the sound, its layers and its trim go, what its knobs are set to stays. A click on a pad, on one of its knobs or keys, or on its sample, output or layers makes that pad the target. Ctrl+Z brings the sound back.
- A chain of a rack, a chain's instrument and a device inside a chain can be highlighted with a click and removed with Delete or Backspace, with the X at the end of their row, or from their right-click menu. Before, nothing inside a rack could be removed, and an instrument once chosen could not be replaced. A removed instrument leaves the sine, which can be replaced. Macros that moved the removed part go with it, and Ctrl+Z brings all of it back, a plug-in with its latest sound.
- While a pad or a part of a rack is highlighted, its box is not: only one thing is lit, and that is what Delete removes. Before, a turned knob of a pad or a click on a chain's name highlighted the whole box, and Delete removed the whole drum rack or rack.
- Ctrl+Z and Ctrl+Shift+Z work while the drum pads, the grip of a device or the library list have the keyboard. Before, after a click on a pad or in the library, undo did nothing until you clicked somewhere else. While you type in a text field, Ctrl+Z still belongs to the text.
- While a menu, a question or a window such as RECOVER SESSION is in front, Ctrl+Z, Ctrl+Shift+Z and Ctrl+Y leave the song behind it alone, as Delete does, and the status line says to close it first. The Devices window, History and the other windows that edit the song keep them.
- The only chain of a rack stays. Rusty says "a rack keeps one chain. remove the rack with its x."
- Effect, instrument and plug-in boxes have a right-click menu: turn off or on, group (Ctrl+G) and remove (Del). On one of several highlighted boxes it acts on all of them. On JUNE-6, LDR-3 and Rusty Tines 73 the menu opens from the header band and the edge of the box; a right-click on the synth itself does what it did before. The pad menu shows Del beside "clear pad".
- In the step grid, Delete and Backspace change nothing, as before. The status line now says how a step goes: "click a step to remove it."
- A Delete pressed while Rusty still waits for a plug-in of an earlier Delete is no longer dropped: another channel, device or part follows when the first is done. Ctrl+Z during the wait takes back the latest one first.
- Two Deletes that reach Rusty in the same moment, after it was busy, remove one thing. Before, the second removed the neighbour before it was seen highlighted.
- The question "can't undo fully" names the plug-in that did not hand over its sound.
- "ask before deleting · paused" in the Edit menu switches the questions off for good with one click, and on with the next. Before, the first click switched them on.
- The menu of a Session clip no longer offers "colour" and "crossfade curve", which did nothing there, and Rusty no longer says "updated" when nothing changed.

## Unreleased · Export

- A whole-song export keeps the ending: echoes, reverbs and long releases play on until they are silent, at most 10 s after the last clip, or longer when a device asks for it. Before, the file stopped half a second after the song unless you ticked a box or a device, such as a hall reverb, had asked for more. A song without an ending stops exactly with its last clip.
- If the limit cuts off a sound, Rusty names the files after the export and tells you how to keep all of it. It also notices when the limit falls in the quiet before another echo.
- Untick "keep the ending until it is silent" if you don't want it. Rusty remembers the choice. A loop bracket or clip range always has its exact length.
- Stems share the longest ending, also when automation makes one LDR-3 ring longer than the other stems. Before, that export could fail with "short pcm input".
- With normalizing on, silence is measured against the loudest sample of each file. A quiet song or stem no longer loses its ending when it is turned up.
- Before the first render, Rusty checks that the chosen folder has room for the export, and says how much it needs at least if it cannot fit. If the disk fills up later all the same, Rusty says that too and leaves nothing half-finished behind. An export at another sample rate takes less space while it runs.

## Unreleased · Saving

- Ctrl+S, the SAVE button and File > save count while Rusty is still saving. One more save follows by itself and holds everything up to your last press. While a plug-in hands over its settings, the save follows when that is done. Before, such a press was dropped.
- Ctrl+S during an audio take writes the song at once, with everything but the take, and the recording goes on untouched. One more save follows by itself when the take ends and adds it. It holds for every kind of take: several tracks, count-in, punch, loop passes, a Session slot and another track's sound. Before, nothing was written until you pressed Stop.
- While you record, the status line says what the file has and what it lacks: "song.rusty has everything but this take. rusty saves when the take ends." After a take it says "recorded", and "saved" only when the song's file holds the take.
- Autosaves go on while you record audio, and one follows right after every take, also after a take of notes or a Session performance. Before, edits made during a take were in no recovery copy until it ended.
- A recording that is cut off by a crash or a logout is not offered at the next start yet. What was recorded stays in Music/Rusty Recordings as a file ending in .wav.partial.
- An autosave that could not be written no longer cancels a Record press that waits. The warning stays on the screen until an autosave works or the song is in its file.
- "collect all and save" during an audio take writes the song at once and copies the sounds when the take ends. The status line says so.
- A save asked for before a take starts does not wait for that take. Stop, Ctrl+S, Record puts the finished take in the file while the next one runs.
- "saved" with the name of the song's file appears only while that file holds the whole song. Otherwise the status line says what is still missing or what Rusty waits for.
- A failed save says which file is not saved and why, in plain words, until another save starts. Ctrl+S tries that file again, also after a failed Save As. Without a new press nothing is repeated.
- Save As during a save opens its window at once, or, when another save already waits, as soon as that one has started. While you choose the new place, what you change does not reach the first file. If you cancel Save As, a save you pressed goes to the song's own file with everything in it. While the Save As window is open, Rusty does not close when you close its window. Ctrl+S after Save As means the new file.
- A first save or Save As during a take asks for the place when the take ends, so that no window covers the take.
- A failed or finished save no longer cancels a waiting Record press, and the status line shows both.
- Holding S cuts a clip once. Ctrl+S never cuts one, also when you let go of Ctrl first.
- After Ctrl+O, no key reaches the song until the file window is closed, even when Rusty was busy.
- In the drum sequencer, Shift with an arrow key changes a drum's volume finely also when Rusty was busy.
- A click anywhere in a device's box highlights the device: on its name, on its format or on one of its controls. Delete then removes that device. Before, a click on the name of an outside plug-in left the channel highlighted, and Delete asked to remove the whole channel.

## Unreleased · Recording

- A disk that stands still for 8 seconds no longer ends a take or tears it. Before, a take ended after about 3 seconds, and after 2 when it recorded another track's sound.
- Takes recorded through PulseAudio could miss a few milliseconds now and then without a word, and everything after the gap played early. Rusty now lets the sound server keep more sound for it, so short hold-ups during a take no longer cut pieces out of it.
- When recorded sound reaches Rusty late around Record, a count-in or a punch-in, the take still starts at the right place.
- Press Record while the last take is being saved or the input is still opening, and Rusty keeps the press and starts when it is ready. The Record key stays lit while it waits. Stop or Escape cancels it. If the input does not open within two seconds, Rusty says so and the new take does not start. Session slots do not keep the press yet.

## Unreleased · Deleting, menus, quick keys and the scale highlight

- The questions before a channel is removed and before a clip's menu deletes the clip can be switched off. Tick "don't ask again this session" in the question to stop them until Rusty closes, or turn off "ask before deleting" in the Edit menu or in Settings > General to stop them for good. Delete and Backspace then remove the highlighted channel at once, and Ctrl+Z brings it back.
- Rusty still asks, whatever the setting, when a plug-in you remove does not hand over its latest sound, because undo could then only bring back an older one.
- Removing a plug-in, or a channel with plug-ins, no longer freezes the window when a plug-in does not answer. Ctrl+Z during the short wait takes the delete back, and what you change in the other plug-ins meanwhile is kept.
- Delete and Backspace remove a highlighted marker, on the timeline and from the marker list. They never remove a channel hidden inside a folded group.
- A right-click highlights the clip, channel or drum pad it opens on, and in the Library an instrument, effect, MIDI effect, plug-in, sample, MIDI file or chain. The key shown beside an action means that thing. The open channel strip stays, and the clip editor follows the highlighted clip, as it does on a left click.
- When you right-click one of several highlighted clips or channels, the menu acts on all of them, as its keys do, and says how many: "3 clips". Actions that fit only one, such as rename, name that one. Copy, paste and duplicate now also take several channels.
- Enter answers a delete question only when you press it after the question has appeared.
- Undo after a delete also restores what you changed in a plug-in's own window while Rusty was stopped, and after "remove insert" in the plug-in tools. Before, that sound was lost.
- Delete and Backspace do nothing to the song while a menu or a dialog is open. They remove a device selected in the channel strip while the Devices window is open. Holding the key does not go on to the next channel.
- Quick keys work while Rusty is busy. Before, Ctrl+S could cut the selected clip instead of saving, and Ctrl+Z could zoom. Keys pressed in quick succession now run one after the other, each with the Ctrl or Shift it was pressed with.
- Every right-click menu has one look. It names what it acts on, and shows the key of each action that has one as key caps. File, Edit, View and Plugins match.
- The clip menu is in groups: copy, duplicate, split, reverse and consolidate, then colour, crossfade and stretch, then delete, then the channel's menu. Colour choices show their colour. The channel menu says "channel" throughout.
- The piano roll's scale highlight is easier to see and has its own colour: yellow, or blue or teal in Settings > General. The scale shows as quiet rows with thin lines, and each of their keys has a small lamp. The root row stays orange.

## Unreleased · Arrangement

- Right-click the track header or its name for track actions. Moving across tracks no longer changes the selection. Click to select a track for editing, or double-click its header to show its channel.

## Unreleased · Time signatures

- Choose the opening time signature from the transport dropdown. Show the separate beats-per-bar and beat-value controls from the View menu.

## Unreleased · Piano roll and instruments

- Paste notes or a chord at the blue line without including the space around the selection. A phrase selected across several starts keeps its rests.
- Resize the JUNE-6 panel and keyboard together. Built-in editors open sized for the instrument and scroll on smaller screens.
- JUNE-6 and LDR-3 show the instrument's sound before effects. In an instrument rack, select a branch's preset label to see its source.

## Unreleased · Audio engine recovery

- Playback and recording run in their own process. If it stops, Rusty and your open project stay. An interrupted take keeps the audio recorded so far. Press Play to start the engine again.
- When audio stops or restarts, Rusty asks running plug-ins for unsaved presets in the background. It keeps the previous settings if a plug-in cannot answer, or if a Session clip automates it and it did not report a change.
- New Project waits for those settings before asking whether to save. Opening an input for its meter no longer holds up the window while the audio engine starts.
- On an ordinary Linux account, playback now uses up to four processor cores by default. If RealtimeKit refuses or withdraws priority, Rusty uses fewer cores, down to one. The system's real-time limit applies to the audio engine, not the editor.
- If RealtimeKit temporarily refuses or takes back real-time priority, Rusty can use the affected workers again without reopening the sound card.
- If the engine stops while finishing a multitrack recording, Rusty keeps the tracks the same length, filling a missing last sample with silence.
- On accounts that already played on several cores, songs with few tracks now take less processor time.
- Play could now and then do nothing while Rusty showed a playing song. The audio engine could take Play a moment before the song it was meant for. Session launches, mixer changes and the start of a recording had the same gap.
- An edit right after Play, or a jump right after two quick edits, could leave the playhead standing still while the song played. It moves now.

## Unreleased · Browser studio

- In Notes, choose a root and scale to highlight matching rows. Drag a chord onto the grid or select it and place it by touch or keyboard. Set one division per bar for a sustained chord.
- Hear the same eight bars of Afterburn on all seven instrument cards, including JUNE-6, LDR-3 and Tines 73, without opening the studio.

- The [press kit](README.md#press-kit) links straight to the playable studio.

- Arrange four tracks through Intro, Groove, Hook and Outro. Launch a section on the next available downbeat, edit and link four-bar clips, and give each track its own six effects.
- Play 62 factory presets across JUNE-6, LDR-3, Tines 73, PNO-1, EPN-1, SYN-1 and FM-1 in the browser.
- Play the piano keys, record a four-bar take and export editable notes to an arrangement cell.
- The drum rack starts with Big Rusty Drums at 80 BPM and 63% swing. The typing and numeric keypads play all sixteen pads, and the rack shows ten lanes on larger displays.

## Unreleased · Guided scan status

- Guided mastering now reports when its bar-by-bar scan is complete, incomplete or missing, so a result is not mistaken for full evidence.

## 28 December 2026 · Nothing moves while Rusty is idle

- When the song is stopped and nothing sounds, the window stands still. The small picture in the toolbar, the blinking eyes on JUNE-6 and Rusty Tines 73, and the sway on FLANGER, PHASER and AUTO PAN used to go on for up to a minute. Now the picture moves only during playback, and the others while the song plays or a meter moves.
- The cursor in a text field no longer blinks.

## 28 December 2026 · Less processor work during playback

- Playback uses roughly a third less processor time in our test songs, and they come out sample for sample the same as before. Silent tracks and idle samplers cost almost nothing.
- On a computer where Rusty can use only one core for audio, large songs play with fewer dropouts.

## 28 December 2026 · Damaged audio files

- A damaged M4A, CAF, MKV, FLAC, OGG or WAV file can no longer close Rusty by claiming an absurd size, and a damaged MKV can no longer load for ever. Rusty now refuses such a file, or loads the part it can read. Files that are whole sound the same as before.

## 28 December 2026 · Crossfade edits while playing

- Changing a crossfade while the song plays is now heard: a new curve at once, a new length when you let go of the handle. Before, the old crossfade could keep playing until you changed that track in another way.

## 27 December 2026 · Every plug-in in a VST3 file

- A VST3 file that holds several plug-ins now lists all of them, and you choose which one goes on the track. Before, Rusty showed only the first.
- When you insert one, the chooser has a search box and scrolls, so files with hundreds of plug-ins stay usable.
- Rendering a clip through a VST3 uses the plug-in you chose.

## Unreleased · LDR-3

- Play ladder, an eight-voice synth with three oscillators, a resonant filter, an arpeggiator, chorus and delay. The 38 patches include walnut bass. Drag a knob to change it or double-click to return to the patch setting.
- Ladder's filter and delay stop processing traces of an inaudible tail once the input is silent.

## 27 December 2026 · D-Bus reliability

- Updated zbus to 6.9.0 to keep D-Bus connections responsive when a message contains an unfamiliar header field (RUSTSEC-2026-0724).

## 27 December 2026 · Less work while idle

- Rusty uses less processor time while it is open and silent on PulseAudio or PipeWire. The PulseAudio client no longer clears a megabyte of memory for every message it reads.

## 27 December 2026 · Less drawing while idle

- The playhead and meters update about 30 times a second during playback, and about 10 times a second when the window is unfocused. Input and record-related updates still wake the window when needed.
- MIDI notes and mapped controls wake the window without constant redraws while the controller is idle. A periodic poll checks for disconnected and returning ports. Visible spectrum and tuner displays keep updating fast enough to read their audio while unfocused.

## 27 December 2026 · Guided mastering

- Guided mastering checks for pending edits and sample rate changes before applying a chain. A take in progress blocks the change without adding an undo step.
- Scan an Arrangement offline, compare its measurements with an optional local reference, and check a suggested chain before applying it as one undoable edit.
- Compare verified settings with the original passage at matched loudness. The comparison stays out of project files and exports. Starting a library preview ends the comparison and preserves the library loop setting.
- Guided checks support built-in Arrangement playback. Rusty explains when an external plug-in, hardware instrument, or unsupported spatial device prevents a check.

## 27 December 2026 · Less work between audio buffers

- Render workers stop spinning when the audio callback finishes. They still wake when the next block needs them.
- EQ3 clears inaudible filter tails after its input falls silent.
- When the system gives real-time priority to only some of Rusty's audio threads, Rusty now uses those instead of none.

## 27 December 2026 · Rusty JUNE-6

- Play eight new patches on a six-voice polysynth with a resonant filter and stereo chorus. Use the sunset knobs in the channel strip or expand to see all 29 controls and the keyboard.
- Loading a built-in instrument bypasses the previous instrument plug-in and keeps the track effects. Song export includes the JUNE-6 release, including changes written to automation.

## 27 December 2026 · Your work survives closing

- Closing Rusty, opening another song and recovering an autosave ask first when there is unsaved work. If the desktop closes Rusty anyway, the next start offers the work.
- Each unsaved song has its own autosaves. Later work no longer replaces those of a session that crashed.
- A project that is open in another Rusty window opens read-only. Rusty asks before it replaces a project file that something else has changed.
- Saving keeps a plug-in knob you turned while the plug-in was not running. Before, Rusty asked you to play and save again, and closing lost the value.
- When a save changes the format of a project file, the original is kept in the project's `backups` folder.

## 27 December 2026 · Exports stay out of playback's way

- Exporting a song with VST3 plug-ins no longer runs them ahead of playback. Before, an export could compete with the music you were playing at the same time.

## 27 December 2026 · Large plug-in settings are saved

- A plug-in can keep up to 16 MiB of settings in a project. Before, Rusty could not save more than 256 KiB.
- When a plug-in stops answering, saving names it and keeps the project marked unsaved. Before, the project counted as saved without the plug-in's latest settings.
- Undo counts the settings of plug-ins inside racks towards its memory limit.

## 26 December 2026 · Afterburn piano and timing

- The Afterburn film brings forward Dark Piano with hall reverb and compression, removes the early build-up hi-hats and tightens two shots.


## 26 December 2026 · Rusty Tines 73

- Play Jeffrey Learman’s jRhodes3d stereo recordings in a new native instrument. Six presets and sixteen automatable controls cover touch, tone, damper response, amp drive, stereo tremolo and spring reverb. The keyboard responds to where you strike each key. Existing EPN-1 projects keep their original sound.
- Choosing a built-in instrument for a track now switches off a plug-in instrument on that track, so you hear the one you chose.
- Held keys on the on-screen keyboards in the Channel sound for as long as you hold them. Before, PNO-1, EPN-1, SYN-1, FM-1, LNF-1 and SoundFont keys cut off at once unless the Devices window was open.

## 26 December 2026 · More grooves in the website drum rack

- Groove shuffles at least 16 patterns for each time signature. The rack shows the pattern name, and 6/8 includes a slow blues backbeat.
- Space starts and stops the rack while you're working in it. Enter edits a focused step.

## 26 December 2026 · Steadier LV2 effects and plug-in windows

- LV2 effects keep playing while the computer is busy with other work. Before, other programs could hold them up, and you heard short stretches without the effect. VST3 effects were already protected from this. So were CLAP effects, except on the backup connection Rusty uses when it can't set up shared memory; that one is protected now too.
- A mistake in a plug-in's own window code no longer stops the plug-in's sound. Before, closing and reopening the window of some CLAP effects could end the plug-in, and the track played on without it. VST3 effects get the same protection, but no VST3 plug-in was tested for it.
- When a CLAP plug-in closes its own window, Rusty confirms it as the standard asks, so the plug-in can clean up and open the window again.
- After a plug-in crash, the plug-in manager says how the plug-in ended. Before, it could say that the plug-in had stopped responding.

## 26 December 2026 · Eight silent instruments play

- All 379 recorded instruments in the Library now make a sound. The four Headroom pianos, the Ixox flute, the Shinyguitar and two Pastabass combos were silent or refused to load.
- When every layer of an SFZ file waits for a controller that the file never sets, the first layer starts open.
- SFZ files can set how long a note rings after you let go, how strongly it follows velocity, and how volume and pan follow a controller. Some saxophones, basses, cellos and tubas from the Library ring out longer than before, and the MTG saxophones are 2 dB louder, also in saved projects.

## 26 December 2026 · The status line knows when a preview ends

- When a Library preview or one of your samples has played to its end, the status line no longer says that it plays.
- The player's STOP key says "preview stopped", even while the sound is still loading.
- Losing the sound device while one of your samples plays shows an error in the status line.

## 26 December 2026 · Steadier Library previews

- The Library no longer waits forever on something that only looks like a sound file, and it says why it can't play it.
- When the sound device drops out, the message belongs to the sound that stopped. A late one from an earlier sound no longer stops the next.
- A preview can't play a file from outside its factory pack, also not through a link. Links to your own samples still play.
- A damaged SFZ file with thousands of impossible zones no longer fills the memory with messages. Its other zones still play.

## 26 December 2026 · The browser drum rack

- On phones, the full 4/4 bar fits across the rack in both the 1/8 and 1/16 grids.
- See the drum rack in one view on phones and desktops. Choose 1/8, 1/16 or 1/32 steps without shifting your hits.
- All eleven browser kits start with pad volumes matched to their samples. Change a pad's level, switch kits and come back to your edit.

## 26 December 2026 · Afterburn and the illustrated manuals

- At 38 seconds in the Afterburn film, hear the mix follow the Utility pan knob, then dip and recover as the compressor threshold moves.
- Watch the Grand clip slide into place, turn two master controls and launch a scene in Afterburn. The film brings the piano forward with a longer hall reverb. The session replay and project retain the original mix. Both videos have English captions.
- Download the dark studio manual from the manual page. The separate architecture guide has a new screen tour with the current sequencer, instruments and effects.

## 26 December 2026 · A new website, manual and README

- The website opens with the film and then hands you the six effect pictures. Turn their knobs, pick a mood and send your own beat, a piano, a synth or a whole song through them. The sound is a browser port of the same six devices, and a test compares it with the app's engine.
- The drum sequencer on the website can play through the effects.
- The website, manual and README show the app with its effect pictures and cover what landed in December. They also say what isn't finished.
- The manual has live effect pictures and new parts on the Channel, the Library, stretching audio, mastering chains, plug-in permissions, monitoring and Recover Session.
- The manual's chapter numbers are easier to read, and you can scroll wide command examples and keyboard tables with the keyboard. Effect power buttons have names that include the text shown on them.
- The PDF supplement and the roadmap are up to date.

## 26 December 2026 · Scroll the Channel devices with the arrows

- The Channel arrows reveal earlier and later devices when the rack is wider than the panel.

## 26 December 2026 · Use sampler gain from the first note

- A newly loaded multisampler starts at its saved gain and controller levels, so the first note no longer starts at unity before the gain settles.

## 26 December 2026 · Headroom for recorded factory instruments

- Newly loaded factory patches that exceeded full scale in the qualification phrase start with measured instrument gain to leave headroom. The gain remains editable.

## 26 December 2026 · Remove devices with an X or the Delete key

- Every device box has an X at its top right: instruments, MIDI effects, effects, plug-ins, racks and the master's effects. Before, instruments and racks could not be removed, and the others had a small "remove" key inside the box. The input, the master fader and the default sine belong to their channel and stay.
- Click a box beside its controls to select it. It turns orange, and Delete or Backspace removes it. Hold shift to select several effects in a row. Ctrl+Z brings back what you removed, with its settings.
- With a channel selected, Delete asks whether to remove that channel, or all selected channels. Enter confirms and Escape cancels. Undo restores the channel with its clips.
- A mixer strip is selected by a click anywhere beside its controls, not only on its name.
- While you record, devices and channels can't be removed. Before, a channel could be removed during a MIDI recording, and the take was lost.
- Undo brings a removed plug-in back with the sound it had, also one set in its own window.
- After a recording, Delete means the new clip.
- After playing a drum pad, Delete leaves the drum rack alone while the pads have keyboard focus.
- Creating a channel or group selects the new one without leaving the source channel selected.

## 26 December 2026 · Piano roll editing

- Notes resize from either end. The pointer and a line at the end show which one you have. With several notes selected, dragging one end changes all of them by the same amount, in one undo step.
- **Double-click** empty grid to add a note or stamp a chord. A single click now clears the selection and sets the paste line, so a stray click no longer adds a note.
- **Alt+scroll** makes the pitch rows taller or shorter around the pointer, from 12 to 48. Resetting the zoom brings the rows back.
- **Shift+Left/Right** shorten or lengthen the selected notes by one grid step. **Alt+Space+Left/Right** does the same where the desktop passes Alt+Space on. **TOOLS** has both steps.
- The grid no longer moves when you select or deselect a note.

## 26 December 2026 · Pictures for Bitcrush, Utility and Chorus, and undo during a performance

- BITCRUSH, UTILITY and CHORUS have pictures in the style of EQ3, COMP and LIMITER. Each part of a picture shows a setting and has the colour of its knob. BITCRUSH is a round creature that turns into blocks as the bits go down. UTILITY is a seesaw with a twin for each channel, and an inverted channel hangs upside down. CHORUS is a choir with one singer for each voice.
- The chorus's nine knobs are in one row under its picture, and UTILITY's switches are beside its knobs. The bitcrusher's DOWNSAMPLE knob is now called "hold", because it holds each sample that many times.
- The synced CHORUS wave spans four quarter notes or four bars, marked by short or tall ticks. UTILITY shows which output is inverted after a swap, even in mono or at zero width.
- Slow chorus and filter speeds show their real value, such as 0.45 Hz. Before, they showed "0 Hz".
- The knobs of the chorus, delay and filter all have their name above and their value below.
- The bottom of the SAMPLER is no longer cut off by two pixels.
- Undo, redo and the history list now wait while you record a Session performance into the arrangement, as they already did for audio and MIDI recordings. Before, an undo could change tracks and clips that the recording still needed.
- If the sound device stops working just as you press Stop during such a performance, the recording ends by itself. Before, it stayed open until you restarted Rusty.

## 25 December 2026 · Devices side by side in equal boxes

- The CHANNEL tab is one row from left to right. Every instrument, MIDI effect, effect, plug-in and rack sits in its own box with a border and a header. All boxes have the same height, and a device that shows more is wider, never taller.
- Drag the panel up and every box grows with it in the same proportions, with its knobs, displays and text. Before, the boxes stayed small at the top of an empty panel. A very low panel keeps the boxes readable and scrolls.
- The DRUM RACK, SAMPLER, LNF-1, PNO-1, EPN-1, SYN-1 and FM-1 show their controls side by side, so nothing is below the edge. The drum rack's bank menu is next to its kit menu, and the selected pad's sample editor, output and layers are beside the pads.
- Each MIDI effect has its own box with its preview and controls. The separate expand and dock buttons are gone, because the panel itself now does that.
- Reverbs, delay, filter, saturator, gate, glue, multiband, de-ess, convolution, spectrum and tuner have full-width displays. Knobs that were cut off at the right, such as four of the chorus's nine, are in view.
- The instrument that plays when a plug-in can't has its own box beside the plug-in.
- Master, mastering chains and bus chains use the same boxes in the same row.
- "Show automation" for the main controls moved from the face into each device's automation menu.
- A drum rack preset or new pad layers can no longer be loaded during a recording, like kits.
- A desktop file dropped on a pad is no longer refused because a tooltip happens to be open.

## 25 December 2026 · Drum kits in the step sequencer, recorded kits and mixed volumes

- The DRUM SEQUENCER has the kit menu next to the bank menu, so you can change kits while you work on a beat. Your steps stay. The menu also lists the drum kits of your installed content packs, here and in the drum rack.
- The step grid starts with the eight drums of a classic kit: kick, snare, closed hat, open hat, high tom, low tom, crash and ride. A menu next to the bank shows 4 to 16 drums, and Rusty remembers your choice. A drum with steps in the open clip always stays in view, and your own samples come before empty pads.
- Two recorded kits are built in: Big Rusty Drums and Virtuosity Drums, the same CC0 recordings as on the website, in lossless quality.
- A kit now loads mixed. Each drum starts at the volume it would have on a miked kit, with hats, ride and small percussion well below the kick and snare, instead of every pad at 100%. The volumes come from the measured loudness of each sound, for the built-in kits and for the kits of the Octal, Phazite and Stargate packs. Double-click a pad's volume to return to its mixed level. Your own sound on a pad starts at 100% unless you had set that pad's volume. The kit menu is greyed out while you record, and kits, instruments and pad sounds can't change until the take ends. Racks in saved projects keep their volumes.

## 24 December 2026 · Piano pitch zoom

- The Piano Roll has **PITCH +** and **PITCH -** controls for taller or shorter pitch rows. Pitch zoom is view-only: it keeps note data and time zoom unchanged and keeps the pitches in the middle of the view in place.

## 25 December 2026 · Jumping into a stretched clip

- Jumping into a time-stretched clip during Arrangement playback, or to just before one, no longer starts it with a short silence. Rusty gets the clip ready first and keeps playing where it was for that moment, usually well under a tenth of a second. If the computer is too busy to be ready within 0.1 seconds, the jump happens anyway and a short gap can remain.

## 25 December 2026 · Tempo wheel outside 20-300 BPM

- On a project whose opening tempo is above 300 or below 20 BPM, scrolling or dragging the TEMPO display no longer jumps to the limit. Turning up a 400 BPM tempo used to lower it to 300.
- The tempo lane now shows points above 300 or below 20 BPM at their own height, and dragging one no longer pulls it back to the limit.

## 25 December 2026 · A buffer size that does not work is undone

- If the audio output does not open with a new buffer size, or does not offer that size, Rusty now puts your previous size back, reopens the output, resumes playback if it was playing and tells you why. Before, the new size stayed saved and the output stayed closed or ran at another size.

## 25 December 2026 · Input monitoring on a different device buffer

- When the audio device used a larger block than your buffer setting, a monitored input could drop out over and over. A smaller block could leave it later than needed. Rusty now sizes the monitor from the block the device really uses.

## 25 December 2026 · Very large WAV samples with unusual headers

- A WAV sample with an unusual header is now refused with "sample file too large" when the file is over 879 MiB, instead of being read whole into memory. The limit is on file size, so a long file with more than two channels and such a header can be refused.

## 25 December 2026 · A plug-in render that stops without answering

- If an offline plug-in render ended without reporting a result, Rusty kept waiting for it and refused every further render. Rusty now says that the render failed, leaves your clips as they were and lets you render again.

## 25 December 2026 · Rendering a clip through an LV2 plug-in is repeatable

- Some LV2 plug-ins do slow work, such as loading a file, in the background. When you rendered a clip through one, the result could arrive at a different place each time, or too late to be heard. Rusty now waits for that work before it renders the next block.

## 25 December 2026 · Plug-in knobs on a busy computer and at Stop

- On a busy computer, Rusty could save an older value of a plug-in knob you had just turned and still show the project as saved. Rusty now treats the value as saved only after the plug-in has confirmed it. If that takes a moment, the value is stored as soon as the plug-in has it.
- If you pressed Stop or Pause while still holding a plug-in knob, or right after turning it with the mouse wheel, an export could use the value from before the turn. Stop and Pause now store the knob first. The exceptions are Stop during a recording, and a plug-in that a Session clip has automated: the value then stays marked as unsaved until the next Play. Turning a knob further after Stop still reaches the project at the next Play.

## 25 December 2026 · Audio files dropped on the MASTER strip

- An audio file dropped from your file manager on the mixer's MASTER strip now goes to the selected audio track, not to a new track. If the selected track cannot hold audio, you still get a new track.

## 25 December 2026 · Undo after turning a plug-in knob while stopped

- With playback stopped, turning a plug-in knob and then pressing Undo could take back an older value of that plug-in instead of your last edit, and lose the knob turn. It depended on how busy the computer was. Rusty now skips the extra plug-in state capture when playback is stopped, unless the plug-in has announced a state change. This fixes the tested late-value Undo case; other delayed-value cases remain under investigation.

## 25 December 2026 · A waiting note edit stays within reach

- Retry and cancel for a waiting note edit show on every editor tab, and shortcuts that don't change notes or history keep working.
- Retry needs only the clips the edit changes, and keeps waiting if one of its notes is trimmed away or its track is frozen.
- Splitting several clips on one track is its own undo step even while another change is in progress. When an edit truly can't be separated, Rusty says so.

## 25 December 2026 · Waiting and rejected piano edits

- Dragging a note so its clip would grow over a trimmed note says why nothing moved.
- Retrying a waiting note edit works while another clip is open, and waits until every clip it changes is selected again.

## 25 December 2026 · STEP edits during other gestures

- Starting a STEP edit finishes a conflicting piano-note gesture first, so each edit can be undone separately. Unrelated edits remain pending.
- STEP edits to a clip being overdubbed are refused with a message; recording continues.
- If an unfinished change cannot safely be separated, Rusty asks you to finish it before editing steps. It also asks you to finish a note edit before adding more when pending note history reaches its memory limit. A released piano drag that cannot be recorded yet stays on screen with retry and cancel.

## 24 December 2026 · Stretched clips keep their first beat after a rewind

- Rewinding to before a time-stretched clip that has already played no longer risks a short silence at the clip's start. Rusty now gets the clip ready as the playhead approaches. Jumping straight into a stretched clip, or to just before it, can still give a short gap.

## 24 December 2026 · Steadier monitoring in the PipeWire build

- In the opt-in PipeWire build, when Rusty falls back to another audio driver, a monitored input now follows the input device's clock. Before, a long session could slowly add delay or drop short gaps. The standard build already did this.

## 24 December 2026 · SFZ file limits

- An SFZ instrument, or a file it includes, larger than 8 MiB (16 MiB together), or one that is a device or pipe, is now refused with a message instead of being read without limit.

## 24 December 2026 · Held SoundFont notes survive edits

- Editing the project during Arrangement playback no longer cuts held notes or release tails on SoundFont instrument tracks whose instrument you did not change. A SoundFont still starts fresh if its controllers, pedal or pitch wheel sit away from their starting values, or if its preset or tone was changed during playback without a rebuild. This also applies to SoundFonts in racks, which before kept playing regardless.

## 24 December 2026 · Optional limits on plug-ins

- Plug-ins > manager has a new choice, “limit plug-ins”. It is off by default. When on, a plug-in cannot read common places for keys, passwords and browser data, change your projects or documents, or open ordinary TCP connections. It keeps its existing settings folders. The lists of protected places cannot be complete, and this contains mistakes and nosy plug-ins, not a hostile one.
- With limits on, online activation fails and a plug-in cannot make its first settings folder. Turn limits off, set the plug-in up once, then turn them on again. A plug-in blocked because it failed with limits on is unblocked when you turn them off. Commercial plug-ins and Windows plug-ins through yabridge are not tested with limits.
- Limits need Linux 6.7 or newer with Landlock. Elsewhere Rusty says so and the choice cannot be turned on. A project or preset cannot change it.

## 24 December 2026 · Buffer selection and recording offsets

- If Rusty cannot save a new buffer setting, it keeps the old setting and open audio stream. A stopped output requests a fresh warm-up with the new buffer, and the status distinguishes the request from an actual reported period.
- Opening the audio settings no longer switches native PipeWire from server-managed to fixed mode. Choosing a fixed size explicitly, even the current saved size, still works.
- A known changed ALSA period or native PipeWire quantum/mode no longer inherits an ambiguous old recording offset. Older measurements remain saved; measure or enter a manual offset for the identified route.

## 24 December 2026 · Audio loads in the background

- Pressing play or record no longer freezes the window while audio files are still being loaded, as after a change of sample rate. The status line says “loading audio…” and playback or the count-in begins when they are ready. Press Stop to call it off. A file that cannot be read stays silent, and Rusty names it.

## 24 December 2026 · Plug-ins start in the background

- Pressing play or record, or changing a plug-in during playback, no longer freezes the window while plug-ins start. The status line says “starting plug-ins…” and playback or the count-in begins when they are ready. Press Stop to call it off; if a waiting recording is cancelled, Rusty explains that the take did not start, and distinguishes stopping playback from changing projects.
- Several plug-ins start side by side, so ones that fail no longer add their waits together.
- Removing one of two copies of the same plug-in during playback no longer gives the other copy the removed one's settings.
- A plug-in knob you turn while playback is stopped, or while Play waits for plug-ins, is no longer lost. It reaches the project once playback runs. If you save before that, Rusty says that those values are not saved yet and keeps the project marked as changed.

## 24 December 2026 · Damaged audio files

- A damaged audio file is now an error message. Some could stop Rusty, or make it ask for gigabytes of memory because the file claimed an impossible sample rate.
- Custom impulse responses load again at every project rate and room size. Some were refused at 176.4 and 192 kHz.
- A float audio file holding "not a number" or infinity now plays silence at those points. Before, one such value could spread into effects.
- More AIFF files load in streaming mode and previews. Rusty refused some whole files as cut short.
- Audio cached by an earlier version no longer plays "not a number" or infinity.

## 24 December 2026 · Drum step drags stay in view

- Dragging across the drum grid no longer paints rows hidden by scrolling. Releasing outside the grid still finishes the stroke; horizontal edge and velocity gestures are unchanged.

## 24 December 2026 · Plug-in parameter searches stay with their device

- Each plug-in card keeps its own search, focus and scroll position when you reorder, close or reopen the card. Removing or replacing a plug-in discards its search. Searches are not saved to the project.

## 24 December 2026 · `--check-project` judges files as the app does

- `--check-project` now opens a project the same way Rusty does. An older file is upgraded in memory, a damaged file is refused, and relative media paths resolve from the project's folder. It never writes the file.

## 24 December 2026 · Damaged files and a crash log

- Rusty no longer writes a project file that it could not open again. If a value inside the project is broken, the save stops with a message and the last good file stays as it was.
- A project with an impossibly large number is refused with a clear message when you open it.
- After an internal failure, `~/.cache/rusty/crash.log` holds the version, time, place and message. It stays on your computer.

## 24 December 2026 · File windows no longer stop the interface

- While a file or folder window is open, meters, the playhead, recording and automatic saves keep running on screen. Before, Rusty's window froze until you chose a file.
- Until you answer the file window, Rusty takes no other clicks or keys, so the answer always applies to what you had selected. Press Esc in Rusty to cancel it. Closing Rusty waits for the answer. The status bar says so for as long as the window is open.
- A cancelled folder window returns to the export choices.

## 24 December 2026 · Plug-ins from shared projects ask first

- A project or preset can name a plug-in file anywhere on the computer. Rusty now starts a plug-in only from the folders it scans, including the ones you add in Settings. Anything else stays off, and opening the project tells you its name.
- If you trust it, press **allow** in Plug-ins → manager. Rusty remembers the choice until you press **stop allowing**. The project keeps the plug-in and its settings either way.
- Saving a project now also syncs its folder, so a power cut right after a save cannot bring back the older file.

## 24 December 2026 · Predictable inputs and a MON switch

- A new empty audio track takes the first free input of your interface: IN 1, then IN 2. When every input is in use, Rusty asks which one to share and names the tracks using it. Cancel adds no track.
- Arming a track no longer plays its live input. The new **MON** key beside the input meter does that. It is off on new, copied and opened tracks, works during a take without changing the recording, and turns itself off when the input changes or its device disappears.
- If an interface disappears, a message above the status bar says which device it was, what stopped, how many seconds were kept on which tracks, and what to do next. When the device returns, nothing plays, records or monitors until you ask.
- When several armed tracks record together, every one of them draws its take while it grows.
- Recover Session says why a session can't be recovered and what you can still open.

## 24 December 2026 · Quick drum step edits undo separately

- Two rapid clicks on a drum step now apply in order, even when both arrive together. Each completed grid paint stroke is one Undo step, without ending a separate tempo or text edit.

## 24 December 2026 · Clearer audio latency status

- Audio Settings labels the predicted output delay separately from callback, backend or saved buffer duration. A stalled stream marks its last readings. None of these numbers is a measured round trip; the existing recording correction is separate.

## 24 December 2026 · Safer multi-core audio

- An internal failure in one instrument or effect no longer freezes audio or crashes Rusty when several CPU cores render. Audio goes silent and **restart audio** is offered. An export in progress stops with an error instead of running forever.

## 24 December 2026 · Scroll to adjust the opening tempo

- Hover over TEMPO and scroll to preview the opening tempo by 1 BPM per notch; hold Shift for 0.1 BPM. The preview applies once scrolling stops, without changing recording clocks mid-gesture.

## 24 December 2026 · Keep parallel tracks audible through Flanger mode changes

- Switching an existing Flanger in or out of Through Zero now retains the compensation history of competing audio routes instead of briefly dropping unaffected tracks at 48 or 96 kHz.

## 24 December 2026 · Keep zoom separate from control wheels

- Ctrl/Cmd wheel zoom no longer changes a hovered knob or fader. Ordinary scrolling and Shift fine adjustments still turn only the intended control, even when zoom and control wheel events arrive together.

## 23 December 2026 · Drop where you release, swap from the device

- Files dragged from the desktop land on what is under the pointer: a drum pad, a sampler, an audio track, a mixer strip, an empty Session slot, or the Library for folders. The target is outlined while the file hovers. Empty space makes a new audio track, and several files fill Session slots from the pointer down.
- Instrument and built-in effect cards have a **swap** key. Press it, then click Library sounds to replace that device in place, one undo step each. A drum pad or sampler keeps its current sound until the new sample is ready, and keeps it if the file cannot be read.

## 19 December 2026 · One-drop mastering chains (UX18-05)

- The Library has **mixing** and **mastering** categories next to effects. Mixing groups bus chains, measurement tools that do not change sound, and processing effects with role labels; Mastering offers Clean Finish, Punch and Acoustic first, then Warm Finish, Bass Control, Smooth Top and Stereo Check. Bus chains are Drum Glue, Even Level and Clear Centre.
- Drag a chain onto the master strip or its channel, or double-click a row or press Enter while the pointer is over the Library (Ctrl+Enter anywhere). Each chain inserts ordinary built-in effects with fresh IDs in one undo step; open devices below to edit every module. When a destination already has processing, a preview shows the combined order and flags an existing limiter; replacing it is explicit, and automation and MIDI mappings stay in the project (dormant until undo restores the old limiter).
- Master chains can be saved as variations using the existing `.rustypreset` rack format and recalled with the master selected. No project schema or grouping format changed.
- The master channel shows gain reduction, integrated loudness, the live true-peak estimate, peak margin, stereo correlation and chain latency. **before / after** plays a latency-aligned pre-chain tap or the chain output; **match** attenuates whichever audition is louder from live loudness; **mono** folds the live monitor. All three are monitoring-only and never affect exports.
- Export still defaults to unchanged gain. If a master chain is active and you turn normalization on, the dialog warns that extra gain applies after the chain and requires explicit confirmation; the exported file is measured again after resampling, dithering and encoding.
- Peak Guard is withheld: sample-peak dBFS limiting is offered, but true-peak control and dBTP guarantees have not been qualified. Bass Control keeps its multiband splits static at 200 Hz and 2.5 kHz.

## 19 December 2026 · CC-driven SFZ conditions and modulation

- The SFZ sampler now reads MIDI CC conditions (`loccN`/`hiccN`) for every controller, `set_ccN` starting values, and `amplitude_onccN`/`pan_onccN` modulation. A region with a controller condition plays only while that controller is in range, and its amplitude and pan follow the controllers as they move.
- Transport Stop and Seek restore the `set_ccN` controller defaults, while arrangement controller lanes still chase and override a controller they move. Repeated or inherited `amplitude_onccN`/`pan_onccN` declarations replace the earlier amount for the same controller, and extended amounts above 100 (such as 200) are played rather than clamped.
- The catalogue is unchanged at 290 playable candidates. Three patches that were previously played with their controller conditions ignored now correctly render silent until those controllers are moved, so the accepted catalogue keeps them out.

## 19 December 2026 · COUNT beside AUTO and automatic streaming

- The transport now spells COUNT in full, with its value (COUNT 1, 2 or 4), and AUTO sits immediately beside it. PUNCH, CLICK, Loop and RE-EN keep their places and hit regions.
- Auto Natural is not part of Rusty's offering. Its locally installed CLAP bundle stays out of the Library and the plug-in pickers by default; show or hide it again in Plug-ins → manager, and projects that already use it still open.
- Long audio streams from disk automatically. The Disk Streaming switch is gone from Settings → Audio; the media budget stays. An older saved resident preference is still honoured, and `RUSTIE_STREAMING=1` or removing that preference returns to automatic streaming.

## 18 December 2026 · Recover Session

- Select an interrupted session to see its project, path, age and available actions. If the newest autosave is damaged, Rusty identifies the earlier valid copy before you recover.
- Tab moves between rows and actions. Enter selects the focused row or activates the focused key. Escape closes the list for this run.
- Recover & Save As requires a fresh project destination. Cancelling leaves the selected session available. Opening a copy returns to the editor and leaves other sessions recoverable.

## 18 December 2026 · A first song from an empty start

- Without a configured default template, launch opens an empty project: no demo tracks, clips or notes, with Master ready. The demo song is an explicit choice (File → open demo song, or `--demo`), and a default template selected in Settings → General still opens at launch.
- File → New Project is the first File entry and has Ctrl+N, including while the computer MIDI keyboard is on. It always starts empty. Unsaved work gets Save / Discard / Cancel; a failed or cancelled save keeps everything, and a running take blocks the switch.
- Double-clicking empty space on a MIDI lane creates one empty one-bar MIDI clip in the local meter, selects it and opens the Piano Roll. It never overlaps existing clips: when a clip blocks the gesture, Rusty checks the next 256 bars and suggests the first available one if found. One undo removes it.
- The loading window offers SETTINGS next to RETRY and CONTINUE when the audio device will not open, and records startup timings in `~/.cache/rusty/startup.log`.
- Moving the pointer over an Arrangement lane selects that channel, but never during a drag, resize, take, menu, text entry or floating window.

## 18 December 2026 · PulseAudio playback at 44.1 kHz

- Rusty requests at least 256 frames for PulseAudio playback at 44.1 kHz to reduce dropouts during playback and seeks. If you selected 32, 64 or 128 frames, your preference stays saved and the larger request can add a few milliseconds of latency. If you calibrated recording at one of these smaller sizes, measure or set the offset again for the new period. Your earlier offset remains stored.

## 18 December 2026 · Audio routes and buffer sizes report the truth

- A failed audio start now leads with the reason from the driver you chose. The other drivers are listed as fallbacks, so an ALSA request no longer ends with a JACK remedy.
- Audio Settings and Devices show the saved buffer size, what was asked, the period the backend accepted and the callback sizes actually measured. A server that rounds or overrides the request is now visible instead of looking like your setting.
- The xrun log names the last callback size instead of calling it the buffer.

## 17 December 2026 · The Library indexes your folders and searches them

- Samples and MIDI files are indexed in the background, with no 2,400-file limit. Files you add, rename or delete show up without a restart, folders you add are remembered, and `~/Music/Rusty/User Library/` is created for you.
- Search ranks name matches first and pages through large libraries. Filter by one-shot or loop, tempo and key. Tempo and key are read from file names; files without them stay in the results, listed last.
- Right-click a row to favourite it, put it in one of six colour collections or tag it.
- With the song stopped, Space previews the selected sample while the pointer is over the Library.

## 17 December 2026 · Plug-ins no longer play dry with long audio buffers

- Sandboxed CLAP, VST3 and LV2 plug-ins now keep processing when the audio system asks for more audio at once than the plug-in bridge's delay, at any sample rate, with device callbacks up to 4096 frames. Rusty lengthens that delay to suit the device and compensates the other tracks to match. With long buffers, plug-in paths are a little later than before.

## 17 December 2026 · CLAP and VST3 plug-ins on PulseAudio

- At 48 kHz, sandboxed CLAP and VST3 plug-ins process audio again on the PulseAudio driver with PipeWire's Pulse server. The previous build asked for periods of 512 frames or more, so effects played dry and instruments could drop out. Rusty now asks for at least 256 frames at 48 kHz and passes other rates through unchanged.
- Still open: these plug-ins can still be missed at 44.1, 88.2 and 96 kHz, and with a chosen buffer of 512 frames or more.

## 17 December 2026 · ALSA and JACK playback

- Direct ALSA no longer underruns continuously at 128 and 256 frame buffers on the tested HD Audio card, and direct ALSA capture now keeps running past its first period. The fix is a one-call patch to CPAL, described in `third_party/cpal/RUSTY-PATCH.md`.
- Choosing an ALSA card that PulseAudio is holding now asks for it over the desktop's device reservation protocol and gives it back on close. If the holder refuses, Rusty says so.
- When PulseAudio holds the cards, the JACK driver on PipeWire has no outputs. Settings now says that and names the two ways out.
- 64 frame buffers still underrun on the tested card; `aplay` does too. The patch was not tested on a USB interface.

## 17 December 2026 · LV2 plug-in replies

- Rusty now tells an LV2 plug-in how much room its output event port has before every block. It reported 8 bytes before, so plug-ins that send data back (Spectra, for one) logged "comm-buffersize is insufficient" and sent nothing.

## 16 December 2026 · H09 toolbar display

- A small drawing follows the bar when the toolbar has space. The display yields to recording and stays still with reduced motion.

## 14 December 2026 · H02 playback routes

- ALSA startup respects the saved rate. Settings can switch a failed raw PCM to its matching plughw profile with explicit confirmation.
- The footer identifies backend fallback and missing JACK links. A stopped stereo stream can connect to a single named front pair in Settings → Audio.

## 14 December 2026 · LV2 insertion (H05)

- The track picker and Channel insertion gaps now accept LV2 alongside CLAP and VST3. Drag a bundle onto a track to add a compatible class. If you delete the track during inspection, Rusty explains why the insert stopped.
- Recording Session launches into Arrangement blocks plug-in insertion, including pending inspections and class choices. A disabled queued bundle now shows how to recover it. Opening another project closes the insertion picker.

## 13 December 2026: External clock rebases a running loop (brief 420 follow-up)

- A MIDI-clock tempo change now moves an active Arrangement loop to the same musical start and end on the incoming map, at the same pulse boundary as the shared transport update. The loop no longer keeps frames measured under the old tempo.
- The loop range travels with the prepared clock packet and is applied only when that packet is accepted at its exact frame. An active take-recorder loop pass keeps its own frames.
- No project schema change; the authored tempo map and saved loop are untouched.
## 13 December 2026: Final UI retouch, part 5: thirty different track colours (brief 310)

- Owner request: at least four variations of every colour, so a session with thirty channels still shows a different colour on each channel.
- Default track colours: the five colours (bone, ember, amber, cobalt, hot ember) now have six shades each, hand-picked and kept inside their own colour family (lighter, deeper, warmer, cooler, muted). That is thirty different colours before the cycle repeats.
- The five colours still cycle fastest, so neighbouring tracks always differ. The first five tracks keep their old colours. Group and return buses stay ash. Saved per-track colour choices are untouched.
- Applies to the arrangement rows and clips, mixer strips, the session grid and piano roll ghost notes.
- Test: `thirty_default_track_colours_are_all_different` checks all thirty are distinct and bright enough for the black clip names.
- Limits: the five-colour picker for markers and clips is a separate list and is unchanged.

## 13 December 2026: Final UI retouch, part 4: website, manual and material (brief 310)

- Owner request: bring the website, the manual and everything else that showed the old design in line with the new one.
- Every picture on the website tour, in the manual and in the architecture explainer is recaptured from the merged readability build (`be5cb5e`, merged as `c355e82`): the dot-matrix wordmark, bone text, boxed lamp-red keys, cobalt hover and knob rings, knobs and fader wheels. The 30 November images, which showed the earlier all-orange design, are removed.
- The tour video, the GIF, the social card and the icon are re-recorded from the same build.
- Website and manual: the design section, the page nav, the keys and the knob lab use the new rules (bone text, lamp-red boxed keys, ember for live, cobalt accent). The timeline gains a 13 December entry.
- README and docs: design wording updated (no more "orange text" or "OLED preset display"); `docs/SCREENSHOTS.md` leads with a dated 13 December set and marks older sets as historical.
- Explainer: pictures and captions refreshed and labelled with the capture build; its text stays pinned at the Edition 02 baseline, which is stated on each screen-tour page.
- Capture pipeline (`scripts/showcase/`): runs on a private display with a disposable home folder and a private audio sink, copies the project for each launch, and stops only the program it started. The showcase project generator now adds a Delay after the Bells reverb so the Channel pictures show a real chain.
- Limits: captured on a headless X display with a null audio sink. The pictures show appearance, not sound. The Settings status row is cropped out because a loaded capture machine counts dropouts into it.

## 13 December 2026: Final UI retouch, part 3: readability (brief 310)

- Owner feedback: all-orange text was hard to read. The theme no longer paints every default text orange.
  - Information text (labels, readouts, the status bar, typed text in fields, the project name) is bone white.
  - Text you can press (text buttons, menu titles, drop-down buttons, tabs) is a lamp red, redder than the ember, and set in the bold face.
  - Orange is kept for what is lit, playing or selected, and for big headings.
- Menu titles (file, edit, view, plug-ins, settings), the editor tabs and option choices (quantize part, strum and flam direction, export choices, device tabs, overdub) are boxed like keys.
- Rows inside menus and drop-down lists stay bone, so a long list does not shout red; the pointer row lights cobalt.
- Key legends and mono button legends use Red Hat Mono Medium, a step bolder.
- The RUSTY wordmark is the dot-matrix face again. The 26 px reading rule is for headings, not for the logo.

## 13 December 2026: Final UI retouch, part 2 (brief 310)

- Faders: the mixer channels, the master, the Session track headers, the transport seek bar, Arrangement zoom, piano-roll velocity, factory preview volume and stepped plug-in parameters are now hardware faders: a black slot with tick marks, a long tick exactly at unity, a black-glass cap whose centre line glows in the control colour, and a level fill. Drag moves the cap with the pointer (Shift is fine), the mouse wheel nudges it 2% a notch without scrolling the panel, and double-click returns to unity (100%, the default zoom, velocity 100, 70% preview, or the start of the song). No egui sliders are left.
- The seek bar still jumps to a click. A stepped plug-in parameter moves at least one step per wheel notch. Piano velocity keeps a typed 1 to 127 field beside the fader.
- A fader only reports an edit when the user moved it, so values that do not round-trip exactly never mark the project as changed.
- The bottom editor opens at 420 px (was 300) so a whole mixer strip, a dozen piano keys and more of each device face fit at the default window size. Drag the grip to change it; double-click resets.
- Mixer strips are tighter: number and kind share a row, the clip LED sits beside the level readout, and pan sits beside the routing label. The fader takes the height that is left, so the whole strip fits the panel.
- MIDI FX knobs take their colour by parameter position like every other device face (all were cobalt).

## 13 December 2026: Final UI retouch, part 1 (brief 310)

- Blue joins orange: the pack's cobalt (#4C7DFF) is the accent for the pointer (hover and focus rings on keys, buttons, combo boxes and library tiles), list selection brackets, links, the pan knobs and control 1 on every device face. Orange stays primary and white secondary.
- Knobs: every Rusty knob now turns with the mouse wheel (2% a notch, 0.5% with Shift) without scrolling the panel under it, Shift-drag is fine, and the glow stays inside the knob. Device-face knobs take their control colour by position (cobalt, amber, bone, ember), fixing design deviation 1. Pan knobs draw from the centre.
- Track headers in the Arrangement use volume and pan knobs instead of sliders (double-click resets to 100% and centre). The SoundFont tone, rack chain level and pan, chain selector, slice sensitivity, quantize, strum and arpeggiate controls are labelled knobs too.
- Keys and buttons are black glass with slightly stronger edges; a lit toggle glows from the inside and the Play key's bloom no longer spills past the key. LED blooms are tighter.
- No grey panels: library tiles, automation menus, mixer strips and clip bodies are black or tinted by their own colour. Clips get a hairline in their colour. The default track palette gains cobalt.
- Doto (dot matrix) is used from 26 px up; smaller headings use bold Familjen Grotesk.
- The output meter legend reads `out · peak` and no longer runs past the window edge.

## 13 December 2026: Recorded catalogue batch 1 (brief 400-C)

- Add 22 recorded-instrument sources (guitars, basses, brass, woodwinds, strings, pianos, world, body percussion), each pinned to a commit with its CC0 or CC BY 4.0 licence file read. Packs are built on the user's machine; no third-party audio is in Git.
- The catalogue lists 379 patches and 290 pass the audit as candidates (279 before). 61 need engine support for opcodes the multisampler does not play yet and 28 failed to load, so the 400 target is not reached.
- Fix: a patch the checker could not load (`"measured": null`) made the whole embedded catalogue fail to parse, which would have left REAL empty.

## 13 December 2026: Recorded catalogue baseline (brief 400-C)

- Add `docs/catalogue/recorded-baseline-v1.json`: every installed pack with its pinned revision, licence, hashes and candidate patch count (279 candidates; none is accepted until the 400-B sweeps pass), plus the nine excluded rows with reasons. `tools/content/rusty_baseline_ledger.py --check` keeps it in step with the catalogue.
- Add a dry run of 25 candidate repositories and the expansion status. Growth toward 400 patches waits on a source and size decision; nothing was downloaded.
## 13 December 2026: Real instruments browser (brief 400-B)

- The library opens on REAL: only recorded acoustic and electric patches that passed the catalogue audit (279 of 284 factory patches), filtered by instrument family. ALL still shows everything installed.
- Selecting a patch shows its family, recording kind, memory use and voices. LOAD ON TRACK assigns the existing MULTI-SAMPLER in one undoable step. Nothing is downloaded or substituted.
- Instrument loads now run one at a time under a shared memory budget (the smaller of 4 GiB and a quarter of RAM, or 1 GiB when RAM is unknown). A load that does not fit is refused before decoding, with a message, and instruments already on tracks are never evicted.
- A track that names a pack that is not installed keeps its reference and shows the pack, its size and the install command.
- No project schema change.

## 12 December 2026: Beats warp mode (brief 240 slice 7)

- Audio clips gain a `beats` warp mode. It cuts the clip at its transients and plays every slice at its original speed and pitch from its warped position, with 5 ms fades between cut slices and a looped, fading tail where a slice has time to spare. It follows the stretch ratio, follow tempo and saved warp maps. At ratio 1 it renders exactly like the unwarped clip.
- Slices are prepared before the graph is published. The callback reads a slice table without allocating; seek and loop need no pre-roll, and export equals playback.
- Project schema 18 adds the `Beats` mode value. The migration is an identity and the legacy `warped` flag is not converted. Beats plays on resident Arrangement clips; streamed and Session clips play it unwarped and say so.

## 11 December 2026: Mixer utility, meters and track colour (brief 270)

- Add the native UTILITY insert: gain, balance, stereo width, mono, bass mono, phase invert L/R/both, L/R swap and a DC filter. Every control is live and automatable, and defaults stay out of the project file.
- Mixer strips now show peak and RMS bars, an engine-latched CLIP LED that resets when clicked, an inserts summary, a REC arm key and collapsible INPUT/OUTPUT/SENDS sections.
- The master strip shows live momentary, short-term and integrated EBU R128 loudness plus 4x true peak and a latched clip. Integrated loudness resets on Play from stop. The realtime analysers are preallocated and allocation-free.
- Track colour (five Ember/Grid palette entries) is saved per track and used by clips, the mixer strip, the Arrangement lane and the Session column. Exclusive/additive solo and solo-safe returns keep their existing rules, now covered for nested groups.

## 11 December 2026: Device presets and A/B compare (brief 320)

- Every native effect, native instrument, MIDI effect and plug-in card has a preset LCD with previous/next, SAVE, SAVE AS and a favourite star. The Library gains a Presets category and `~/.local/share/rusty/presets/` user folder.
- `.rustypreset` documents carry a versioned device kind, name, author, tags and stable parameters. Native instruments store their full payload; plug-ins store the normalized parameter snapshot plus validated worker state. Writes are atomic, factory files are immutable, and broken or wrong-type files are skipped without touching a device.
- A|B and A→B compare complete device settings live. Native effects, native synths, MIDI effects and plug-ins switch through the existing live parameter/automation path without recompiling; SoundFont and multi-sampler payload changes still rebuild. Only the active side is saved.
- Project schema 11 adds the optional `Project.ab_sides` list. Schema 10 belongs to brief 210 take lanes. Older projects load every device on side A and write no entry until A/B is used.


## 11 December 2026: Project media collection and relink (brief 220)

- Save As now uses a `<Name>/<Name>.rusty` project folder with a `media/` directory and offers “Copy media into project”. Collect All and Save copies external audio, frozen renders and sampler/drum-rack/SFZ files, deduplicates identical content by full xxh3-128, verifies every byte and keeps the original files untouched.
- `manifest.json` records each asset's project-relative path, byte size, quick xxh3 and full xxh3-128. References inside the project save as relative paths; parent-directory and symlink escapes are rejected.
- Opening a project with missing media lists the files in MISSING MEDIA. Search folder finds candidates by size and both checksums, Locate verifies one file, and Skip keeps the reference. Skipped clips show MISSING and play silence; the project still opens, edits, saves and relinks after a checksum match.

## 2026-12-10 — launch 290: LV2 audio, MIDI and parameters

- The supervised `daw-plugin-host` now discovers LV2 bundles with Lilv and hosts their audio effects and MIDI instruments behind the existing isolated bridge. Atom MIDI, `time:Position` transport, URID/options/worker/log, control-port parameters and POD state are carried over the same block protocol as CLAP/VST3.
- Mono effects receive the stereo sum and duplicate their output; stereo keeps both channels; extra audio ports are ignored with a warning and unsupported required port classes are rejected explicitly.
- The Library and plug-in manager inspect `.lv2` bundles, list effect/instrument classes and allow live inserts. LV2 uses the pipe bridge for now; editors, file-backed state and export remain brief 300.

## 10 December 2026: MIDI controllers and external MIDI (brief 410)

- Settings > DEVICES lists every ALSA input with independent TRACK and REMOTE flags; the selected MIDI track can filter by port and channel, and vanished ports release their held notes.
- MIDI learn maps a control to the automation parameter space (mixer, native effect/instrument, send) or to play, stop, record, loop, tap, metronome, scene/clip launch and track arm/mute/solo/select. Modes are absolute, relative two's complement, relative binary offset, toggle and momentary, with pickup or jump takeover. Mappings save in the project; transport mappings save in the app.
- The generic 8-knob + 8-fader + transport template, computer-key MIDI (A-K, Z/X octave, C/V velocity) and per-track hardware MIDI out with an external-instrument return input and millisecond offset are available. Removing a route, disconnecting a port, or receiving a controller panic sends note-offs to external instruments.

## 11 December 2026: External plug-in sidechains (brief 280)

- Effect inserts now have a KEY selector that routes another track's post-effects signal into the plug-in's second CLAP input port or VST3 aux input bus, with the same cycle checks as native COMP keys.
- Primary audio and key stay separate through shared memory and pipe transport and in offline export; key frames use their own tag and never enter the main input slot.
- The current project schema stays at 9: the new insert field is optional and older projects load unchanged.

## 9 December 2026: MIDI effects (brief 170)

- Add ARP, CHORD, SCALE, NOTE LEN, RANDOM, VELOCITY and PITCH from the Library's MIDI category tile, and play them in order before the instrument in the Channel for Arrangement, live MIDI, Session and WAV export.
- Schema 9 preserves MIDI effect order, settings and automation targets. MIDI FX parameters support Arrangement Hold and Curve automation.
- Compatible live edits preserve held notes and scheduled releases. Device removal, stop and Arrangement loop wrap release generated notes. RANDOM produces identical sequences for playback and export of the same project.

## 8 December 2026: Plug-in transport and latency (brief 120)

- Live CLAP and VST3 workers receive block-start tempo, meter, playback and recording state, loop bounds, and position. Parameter gestures in native editors feed the last-touched automation action.
- When a plug-in changes latency, Rusty adjusts compensation while playback continues. The compensated export keeps impulses at their project frames in the dynamic CLAP fixture.

## 7 December 2026: Physical channel routing (brief 095)

- ALSA and JACK inputs expose mono channels and complete stereo pairs when the route reports them. The Mixer can route Master, tracks and returns to a verified physical output pair for the current project session.
- Stereo defaults, legacy input selections and stereo export remain available. Unassigned physical channels are silent.

## 7 December 2026: Direct device recovery (brief 092)

- Audio Settings can pin an ALSA output by PCM identity. Devices resolves saved ALSA inputs across card renumbering and shows the active input.
- JACK capture and playback detect lost connections independently. An interrupted take is finalized to its WAV and can be reopened in the project.
- The audio status distinguishes backend XRUN reports from inferred callback gaps.

## 7 December 2026: Recording input calibration (brief 090)

- Audio Settings measures the selected recording route's loopback and saves a per-route offset with a manual override.
- Hardware takes use that correction on the timeline. Live monitoring follows small input/output clock differences independently of the WAV.

## 6 December 2026: Standalone JACK stereo capture (brief 030)

- JACK playback and recording follow the running server's rate and period. Select JACK in Audio Settings and JACK capture in Devices. Restart playback to pick up a newly available server.

## 6 December 2026: Media budget and cached waveforms (brief 070)

- Settings > Audio stores the disk-streaming switch and the media budget. The live compiler streams the longest resident files when the budget is exceeded. Audio RAM shows shared PCM and prepared windows, and DISK shows read-ahead starvation.
- Arrangement, Session and the clip editor read zoom-appropriate mip levels from the cached peak pyramid.

## 6 December 2026: Session and recording disk streaming (brief 060)

- Long Session slots launch, loop, switch and stop from the shared disk media cache. The existing quantization and gain ramps apply to resident and streamed slots.
- Long takes start playback directly from the finalized WAV. The writer prepares hashes and waveform peaks during capture. Reopened projects use the usual media cache. A competing writer cannot overwrite an existing final WAV or claim another take’s partial file.

## 5 December 2026: Arrangement disk streaming (brief 050)

- Long Arrangement imports play from a session-rate disk cache with read-ahead for edited clips and loops. Set `RUSTIE_STREAMING=0` before launch to keep the resident playback path.

## 5 December 2026 — Opt-in stereo PipeWire audio

- The native PipeWire build offers stereo playback, monitoring and recording in Settings → Audio. If the native route fails to start, Rusty shows the active fallback and its reason.

## 5 December 2026: Count-in and punch recording (launch 12 PR A)

- CNT cycles through 1, 2 or 4 bars of count-in or off. The transport shows a negative bar count before the take begins.
- PUNCH enables a second Arrangement ruler bracket for bounded physical input, track-tap and MIDI recording.
- Project schema 6 saves count-in and punch settings. Projects from schema 5 and earlier load with both modes off.

## 5 December 2026: Retrospective MIDI capture (launch 12)

- Capture recent hardware MIDI with CAPTURE or Ctrl+Shift+R. The result is an editable Arrangement clip with its original playback timing, or it starts at the playhead when the performance was played while stopped.
- Estimate the tempo of a steady stopped performance in an empty project. One Undo removes the clip and restores the previous tempo.
- Use OVR during regular MIDI recording to add notes and controllers to the clip at the take start.

## 5 December 2026: Piano Roll and MIDI note tools (launch 14)

- Added a quantize dialog with remembered settings, adjustable note transforms, chord stamping, Euclidean rhythms, and chord detection.
- Edit several Arrangement MIDI clips on one timeline, display read-only ghosts from other clips, and toggle note names or velocity colors.
- Added Piano Roll shortcuts for quantize, nudging, octave shifts, duplication, and velocity. Note tools and generators use document undo and redo.

## 4 December 2026: Read-ahead transport (launch 24C)

- Added the per-voice read-ahead transport in `media`: one normal-priority
  reader thread services lock-free per-voice rings filled two seconds ahead in
  the playback direction, forward and reverse, through the checksummed cache
  reader. Seeks publish position, direction and generation together. Voices
  use shared RAM windows for prepared starts and separate ring cursors.
  Interpolated reads and loop seams use the same Hermite calculation as clip
  playback. Starvation counts one episode per gap, and recovery fades carry
  across render blocks. Arrangement, Session and export wiring follow in
  later stages.

## 4 December 2026: Track printing and Arrangement export (launch 13)

- Bounce a track, group, or selected time range to a new Arrangement audio track. Freeze replays a hidden render while the original clips and devices remain available to Unfreeze. Flatten replaces the chain with its printed audio.
- File → Export offers WAV, FLAC, MP3 and MIDI. Audio jobs can print the mix, selected channels or stems at a chosen rate, apply dither or normalization, and report true peak and integrated loudness from the written files.
- Default stems cover direct tracks, groups and returns. They keep the same frame count, including with the optional shared tail. The export can be cancelled before publication.

## 4 December 2026: Plug-in workers survive edits (launch 04, PR A)

- **Plug-ins keep running through structural edits.** While the Arrangement
  plays, adding a device, renaming a track or editing clips no longer respawns
  an unchanged plug-in's isolated worker: the running effect and its bridge
  move into the new graph at the live swap (`EffectRack::adopt_live_from`,
  keyed by the insert's stable identity). A held synth note keeps sounding;
  the child process keeps its PID. Changed bundles, classes or chain places
  respawn as before.
- Adoption is planned only for live swaps; stopped edits, Session playback and
  recording keep the full restart path. If a planned adoption misses, the UI
  rebuilds once so the insert respawns instead of staying dry.
- No project-format change; no new dependencies.
## 4 December 2026: Stereo track-input recording (launch 08A)

- Audio tracks can monitor and record another track at Pre FX, Post FX, or
  Post Mixer, or capture the master mix. WAV takes use the graph's latency
  compensation and retain their sample-aligned position when reopened.

## 4 December 2026: Nested mixer groups (launch 08A)

- Group buses can route into other groups. Arrangement fold arrows hide or
  reveal descendants without changing playback. Group moves reject routing
  cycles, and solo follows the selected channel through its parent buses.

- Launch 07A: Arrangement lanes for FILTER resonance and BITCRUSHER wet, with graph-local ramps and manual fallback.

## 3 December 2026: Stable native device IDs (launch 07A checkpoint)

- Project format 5 adds persistent native instrument IDs and space for device, send and master automation lanes. Projects from format 4 and earlier retain their existing volume, pan and plug-in lanes.
- Copying a channel gives its native devices new IDs and moves the copied lane links with them. Replacing a device of the same kind leaves the old lanes attached to their original ID.
- Master volume, send levels and FILTER cutoff run in Arrangement playback and WAV export. On a track or master FILTER card, **Show cutoff automation** creates or reveals a lane at the current manual cutoff. Right-click a mixer send knob and select **Show send automation** to create a send lane. Other native effect and instrument parameters remain in development.
- Saving an upgraded project retains tempo ramps and meter changes from brief 11 builds.

## 4 December 2026: Long-audio cache foundation (launch 24B)

- Added a standalone media loader with bounded decoding, reusable session-rate
  PCM cache files, shared playback windows and persistent waveform peaks. Disk
  playback and the Settings controls are later stages.
- Reject incomplete fixed-block audio and FLAC with a declared sample count
  during cache creation. Rebuild older cache manifests on access. Clips can
  keep prepared windows and registered resident PCM across asset reloads.

## 3 December 2026: Close the licensing guard gaps (launch 29, follow-up)

- Repository content now has its own explicit licence allowlist in `CONTENT_SOURCES.json` (`CC0-1.0`, `GPL-3.0-or-later`, `MIT`). The guard rejects any repository entry outside it, including `Unspecified`, and rejects an allowlist that contains non-commercial, proprietary, SSPL or BUSL terms. Previously only download sources were checked against a list.
- The content scan now covers every supported audio/content suffix, including FLAC, AIFF, M4A and MIDI, and includes the top-level `assets/` root. An unregistered FLAC can no longer pass.
- New negative fixture tests reproduce both review findings; the guard suite grows from 18 to 24 tests. This is still an engineering check, not legal advice, and it does not approve the existing Ubuntu Font Licence, advisory or BSD-1-Clause items.

## 2 December 2026: Plug-in windows (launch 03A)

- Every CLAP or VST3 plug-in card has an EDIT key: it opens the plug-in's own window, titled "<track> · <plug-in>", at the size the plug-in asks for (resizable when the plug-in allows it). Double-click the plug-in's name on the card for the same, or use Plug-ins > Show plug-in windows to open every window of the selected track. Instruments on MIDI tracks have the same key.
- The window runs inside the plug-in's own worker process, on a thread of its own. A test opened and closed a CLAP editor 20 times while audio streamed, with no late block. On a Wayland desktop the window runs through XWayland, as most Linux plug-in windows are X11 only.
- VST3 editor calls, state capture and parameter text run independently of processing. The Xvfb fixtures exercise dual- and single-component effects and instruments, including native-state restore and reopening an editor after a worker crash.
- Closing the window from its title bar is remembered; windows also open when the transport is stopped. Which windows are open is not saved in the project: a reopened song starts with them closed. If a plug-in crashes, its window goes with it and the card shows CRASHED with a RELOAD key; the track keeps playing dry (or silent for an instrument) meanwhile.
- No change to the project file format.

## 2 December 2026: Plug-in parameter automation (launch 02B)

- Any automatable plug-in parameter can now have an automation lane under its track, drawn and edited like volume and pan. Right-click a parameter knob in the plug-in card and choose Show automation, or use the track menu's Automation ▸ Show last-moved plug-in parameter.
- Automation reaches the plug-in on the exact sample, follows seeks and loops, and is in exported WAV files exactly as you hear it. The knob in the card follows the lane while it plays.
- The card's AUTOMATED key lists only the parameters that have a lane.
- Project files are now format version 4 (after launch 06's version 3): each plug-in, including plug-ins on Return and group tracks, gets a fixed id the lanes point at. Projects saved before this, with or without returns and sends, open normally; a version 4 project opens read-only in older Rusty builds.

## 2 December 2026: Factory sound previews and Library player (launch 22a)

- **Hear a factory sound before loading it.** Every factory instrument, drum kit, one-shot, loop and built-in PNO-1/EPN-1/SYN-1/FM-1 preset can have a short Ogg Vorbis demo. Single-clicking a Factory row starts it immediately; dragging still inserts the sound.
- **A real player under the factory credits panel.** PLAY/STOP, LOOP, a thin progress bar, the item name and the shared preview volume. Escape stops the preview when no text field has focus. Clicking another sound stops the previous voice.
- **Real renders, not mock audio.** Musical previews use the normal offline engine path and the actual native instrument, SFZ multisample or drum-rack engine. Lead/FX get an original melody, keys/harmony the Am–F–C–G chords, bass the matching bass line and kits the same beat. One-shots and loops use their own audio. The four two-bar phrases are original Rusty data in `tools/content/demo-phrases/`.
- **Bounded and reproducible.** Previews are stereo 48 kHz Ogg Vorbis at about 96 kbps, normalized to roughly −6 dBFS, with a manifest fingerprint over content/preset/phrase/renderer/codec inputs. The 9-item fixture batch is 503 KB; rerendering produced byte-identical files. One-shots are capped at 12 s; loops at two bars.
- **No project mutation.** The preview voice has its own output stream and never enters the project graph, undo history, master settings or export. A missing preview is reported explicitly instead of showing fake playback.
- **Content builds** generate preview files for installed packs and built-in presets; malformed packs or render failures stop the build instead of silently omitting previews.
- **Generation CLI:** `cargo run -p daw-engine --bin render-previews -- --set fixtures`, then `--set native`, or `--set factory --pack <id>`. Full-catalog runs require `--pack`/`--limit` or an explicit `--yes`. See `tools/content/PREVIEWS.md`.
- **New dependency:** `vorbis-enc` 0.1.1 (BSD-3-Clause, pure Rust, aoTuV port); notices regenerated. No project schema or `.slate.json` change.

## 2 December 2026: Approved layout phase 2 (launch 01a)

- **Library is drag-only for devices.** Single-clicking an instrument, native device, effect or plug-in row now only selects it; dragging inserts on the chosen track, group, return, master or the CHANNEL tab. Rows that used to say `+ ADD` say `DRAG`. A click never inserts, pushes an undo step or recompiles the graph. Sample rows audition through the real previewer on click; dragging a sample still places/imports it. MIDI-file rows select on click and import on drop.
- **Session drops and feedback.** Drop Library devices onto Session tracks; audio and MIDI files dropped on a slot go to that empty slot. MIDI imports no longer overwrite an occupied Session slot. VST2 drops keep the selected clip on that track for offline rendering, and failed sample decodes report the error.
- **Duplicate controls removed.** Session no longer repeats MIXER or `+ MIDI`/`+ AUDIO`/`+ GROUP`; Mixer no longer repeats the three add-track keys (its `+ RETURN` stays). The approved top-bar creation keys, `+ SCENE`, empty-slot creation, track context menus and mixer/master controls remain. The Arrangement header no longer repeats SNAP or LOOP; the top GRID/SNAP, transport LOOP and directly editable ruler loop bracket remain. File no longer repeats New MIDI/New Group; Edit no longer carries Import audio/Create MIDI; View no longer nests Settings (top-level Settings, Ctrl+, and F3 still work).
- **Less permanent prose.** The Arrangement seek/loop sentence and the piano-roll draw/move sentence are gone; the existing hover help, footer and context menus carry the same guidance.
- **Clip menu prioritises the clip.** Copy, Duplicate, Reverse/Slice (audio), Stretch (MIDI), Split and Delete come first; track-wide operations are under `Track ▸`.
- **1280 px MIDI lane.** The velocity tools move behind a local `TOOLS ▾` menu in narrow editors, so every tool stays reachable without clipping; wide windows keep them inline.
- **Top bar unchanged.** Row 1 and row 2 are pixel-identical at 1280×800 and 1920×1080 before/after this change; clip trim, GRID/SNAP and the approved positions did not move.
- No project-format, audio-engine or plug-in-host change. Focused UI tests cover selection vs insertion, duplicate removal, clip-menu order and the narrow tools menu.

### 3 December follow-up: Settings search (launch 01b)

- **Help lives in Settings.** F1 or Ctrl+/ opens and focuses the search field. Search settings, hover explanations, manual excerpts and keyboard shortcuts. Search tolerates one-letter typos; Enter jumps to the first result when it is a setting. The destination control briefly lights up.
- The standalone Help button and first-start quick-start window are gone. The top-bar hover readout and tooltip preferences remain.

## 2 December 2026: Licensing and compliance guard (launch 29, first pass)

- CI now runs `cargo deny check` against an explicit GPL-compatible licence allowlist, RustSec advisories, duplicate-version warnings and source restrictions.
- Every tracked Rust source has an SPDX GPL-3.0-or-later header. A repository content register and guard cover factory/demo audio, mda tables and the generated QA SoundFont fixture.
- Fixture tests negative-test the guard: uncovered and duplicate content, unsupported licences, lost mda attribution, unresolved metadata paths, malformed JSON and missing release notices all fail; the valid fixture passes.
- Generated notices now enumerate vendored non-Cargo source and dynamically linked Linux system interfaces. Release documentation requires licence files in archives and `/usr/share/licenses/rusty/`, corresponding source at the release tag and a CycloneDX SBOM.
- This is an engineering audit, not legal advice. The crate-scoped Ubuntu Font Licence exception, upstream maintenance advisories and the pre-existing RustyDAW/Rusty audio-name collisions remain explicit owner-review items.

## 2 December 2026: Audio clip tools: reverse, repitch, slice to Drum Rack (launch 09)

- **Reverse.** Right-click an audio clip, Reverse (or press R on selected audio clips; the audio editor has a Reverse box). The clip plays backwards, nothing is rewritten, and the clip shows a REV tag with a mirrored waveform. Fades stay at the same ends of the clip. Works in Session too.
- **Repitch.** The audio editor has PITCH (-24 to +24 semitones) and FINE (-50 to +50 cents); Ctrl+Up / Ctrl+Down change selected clips by a semitone, Ctrl+Shift by an octave. This is varispeed, like a tape speed change: higher is faster and shorter, so an Arrangement clip's length changes with it (+12 st halves it). A Session clip keeps its loop length. Pitch without length change is not part of this stage.
- **Trim and split** of a reversed or repitched clip work in source frames: trimming the right edge of a reversed clip cuts the end of what you hear.
- **Slice to Drum Rack.** Right-click an audio clip or a Library sample, Slice to Drum Rack: 4, 8 or 16 equal slices, by grid (1/8 or 1/16 at the project tempo), or by transients (up to 16 slices at least 50 ms apart, with a sensitivity slider). One new MIDI track appears with a DRUM RACK whose pads each play a span of the one source file (nothing is copied into the project), plus a MIDI clip that plays the slices in the original order and timing. Cuts are moved to the nearest MIDI tick so the notes land on the slice starts to the sample. Undo removes the whole track in one step. A clip that is reversed has to be un-reversed first.
- Playback, Session, export and offline plug-in rendering share the same reading code, so an export of a reversed or repitched clip is sample-identical to playback.
- **Project files:** no format change. The new clip fields (`reversed`, `pitch_semitones`, `fine_cents`) and the pad `region` are optional and left out when unused, so files saved before open unchanged and a clip you never touch saves exactly as before. Still format version 3.

## 2 December 2026: Sends, returns and master chain (launch 06)

- **Return tracks.** Mixer `+ RETURN` (or "Add return track" in any track menu) adds "A Return" … "H Return", at most eight, each starting with VOCAL REVERB 100% wet. Returns have effects, plug-ins, fader, pan, mute and solo, sit between the tracks and MASTER in the mixer, and stay at the bottom of the Arrangement as clipless tracks with volume/pan automation.
- **Sends.** Every Audio, MIDI and group strip has one small send knob per return (A, B, …) above its fader, -INF to 0 dB. Knob moves are live: the route glides at most 0.1 dB per sample and nothing recompiles. Right-click a knob for **Pre-fader**: the send then taps the channel after its effects and before its fader, so the fader no longer changes it (mute and solo still do).
- **Master chain.** Click MASTER on the mixer to show its chain in the CHANNEL tab; Library effects dropped on the MASTER strip or tab (or clicked while it is selected) go on the master, before the output clamp. The MASTER strip gains a fader and lists its effects.
- **Solo.** Returns are solo-safe: soloing a track keeps the returns, so you hear it with its reverb. Soloing a return silences the other returns and the tracks' direct outputs while their sends keep feeding it.
- Deleting a return removes the sends to it in the same undo step. Copy, paste and duplicate of a channel keep its sends. Undo of a send or master-fader move is live too.
- Playback, Session and WAV export share one graph; export stays sample-identical to playback with sends, pre-fader sends, group sends and a master chain.
- Project format version 3 (from ChatGPT/Codex's phase A): version 2 projects open with no returns, no sends and a unity master with no effects.

## 2 December 2026: Plug-in parameters (launch 02A)

- Each CLAP or VST3 plug-in card in the CHANNEL tab now lists the plug-in's parameters, with a search field. Continuous ones get a knob, stepped ones a step slider, and the value text comes from the plug-in itself ("-6.0 dB", "Saw"). Hidden or non-automatable parameters are listed but greyed. Double-click or right-click a knob to reset it.
- Turning a knob changes the sound while it plays, without restarting anything. When you let go, the plug-in's state is stored in the project, so Undo takes the change back and Save keeps it. Changes the plug-in makes on its own show up in the card within a frame or two.
- The card loads the plug-in by itself when the engine is idle, so the list is there as soon as you open it.
- Project files gain one optional field (`last_touched` on a plug-in insert); the format version stays 2 and older projects open unchanged.

## 1 December 2026: Export through plug-ins (maturity 3, stage 03c)

- Arrangement WAV export now processes every enabled CLAP/VST3 instrument and effect in the same track, group, sidechain and automation graph used by playback. Export asks running workers for their current opaque state, then restores that state into fresh isolated instances; it does not borrow or disturb the playback instances.
- Non-realtime workers wait for each fixed block off the audio callback. The WAV head is trimmed by the longest summed bridge plus plug-in latency path, parallel paths retain graph delay compensation, and each track-to-group path adds its reported plug-in tails. CLAP tail reporting is now read from `clap.tail`; an infinite tail or a missed/hung worker fails and removes the export instead of silently writing a dry fallback.
- The realtime bridge remains lock-free and unchanged in behavior. Real headless checks passed with the installed LSP Limiter Stereo CLAP and an official checksum-verified Surge XT 1.3.4 user-local test fixture as both CLAP and VST3 instruments. These checks prove rendered PCM and tail length, not speaker or perceptual audio parity.
- Plug-in parameters/automation, editor windows, richer host transport extensions and deep-clean profiling remain later gates.

## 1 December 2026: Several plug-ins on one track (maturity 3, first stage)

- Audio tracks and groups can now hold several CLAP or VST3 plug-ins in a row. Each plug-in you add goes after the last, and the CHANNEL tab shows one card per plug-in with its own power and Remove buttons. A MIDI track still has one plug-in instrument; a new one replaces it.
- Project files now carry format version 2. Projects saved before this open normally: the old single plug-in becomes the first item of the list with its saved state. A project saved by this version is read-only in older Rusty builds, which tell you so.
- Plug-in editor windows, parameters, automation and exporting through plug-ins are still to come.

## 1 December 2026: Live MIDI on time (maturity 2, third stage)

- Notes from a hardware MIDI keyboard now go straight from the keyboard to the audio engine, stamped with the time you pressed the key, and play exactly one audio buffer later. Before, they waited for the next window redraw and the next buffer, so timing wobbled by about 5 ms; now it is steady to about 0.04 ms (test with noisy audio callbacks).
- Recorded MIDI uses the same stamps, so recorded notes sit where you played them, even when the window is busy.

## 1 December 2026: Export matches playback, smooth loops, tight sidechain (maturity 2, second stage)

- WAV export now runs through the same audio engine as playback, so what you export is sample-for-sample what you hear: volume and pan automation, controller lanes and swing are all in the file. The 30-minute limit is gone (the file is written to disk as it renders; the only limit is the WAV format's 4 GB), and a 5-minute 40-track song exports in about half the time it took before on 4 cores.
- When the loop wraps in the middle of an audio clip, the last 5 ms before the loop end now crossfade into the loop start instead of cutting, so there is no click at the seam.
- A compressor keyed by another track stays on time when either track has plug-ins that add latency: the key signal is delayed to line up with the track it ducks.

## 1 December 2026: Notes play from inside the audio engine (maturity 2, first stage)

- Arrangement notes, controller lanes and automation are now played by the audio engine itself, on the exact sample, instead of being sent ahead from the window's redraw loop. Dragging the window, a slow dialog or a busy UI can no longer make notes late, drop them or leave them stuck, and there is no longer a limit of about 500 events a second.
- Editing automation or swing while the song plays no longer restarts the sound: the change takes over at the playhead and notes that are still held keep sounding.
- If the audio engine ever has to drop a command (for example a flood of live MIDI), the status bar shows DROPPED with a count instead of losing it silently.

## 1 December 2026: Multi-core rendering (maturity 1, fourth stage)

- Tracks now render on several CPU cores at once. Big projects use about a third of the CPU time on a 4-core machine (80 tracks with EQ and a compressor: 35% of one core before, 12% now). The sound is bit-identical.
- Multi-core turns on only when the system grants the extra audio threads real-time priority, as it does for the main audio thread. `RUSTIE_RENDER_THREADS=0` turns it off.

## 1 December 2026: Block rendering (maturity 1, third stage)

- The engine renders up to 128 frames at a time, track by track, instead of every track one frame at a time. The sound is unchanged (bit-identical in tests), and CPU use is about the same or slightly lower. This prepares rendering on several CPU cores.

## 1 December 2026: Bigger projects (maturity 1, second stage)

- The 48-clip and 48-track limits are gone from the Arrangement: projects now hold up to 4,096 clips and 128 tracks. The Session view keeps its 48-clip limit for now.
- Each audio track plays all its clips through one engine node, so a track's effects run once rather than once per clip. Effects now treat the track as one stream, so a compressor reacts to the whole track, as in other DAWs.

## 30 November 2026: Edits no longer stop playback (maturity 1, first stage)

- While the Arrangement plays, adding or moving clips, adding tracks, adding or removing effects, undo and redo no longer stop and restart playback. The sound crossfades to the edited version in about 5 ms and the playhead keeps going.
- Held notes are struck again from the edit point, and effect tails restart; live plug-ins still restart on each edit. Session playback and recording keep the old behaviour for now.

## 30 November 2026: Workflow and UI (maturity 6)

- Arm an audio track and you hear its input straight away, through the track's own effects, fader and pan, whether the song is stopped or playing. There is no monitoring checkbox any more. Arming no longer stops or restarts playback, and several audio tracks can be armed and heard at once (a MIDI track's arm stays one at a time).
- Every audio track has a small input drop-down right on the track (Arrangement header, Mixer strip, Session header and the empty-track panel), listing each input and channel, for example `AIR 192|6 · In 1`, plus Auto. A saved input that is not connected shows in red. Input discovery now runs in the background, so opening the menu never waits on the sound server.
- The Library moved to the right. Clicking an effect, instrument or plug-in adds it to the selected track; dragging works too. CLAP and VST3 plug-ins insert in one click (a small picker appears only when a bundle has several fitting parts).
- The bottom panel's DEVICE and FX CHAIN tabs are now one CHANNEL tab that shows only what is on the track, in signal order. The ADD DEVICE row and the plug-in section are gone from it.
- New Plug-ins menu in the top bar: Rescan, Insert plug-in on selected track, Render selected clip through a plug-in, and Plug-in folders and scan report. Audio / MIDI devices is in the View menu, and F3 still works.
- Old projects open unchanged.

## 30 November 2026: Safer saves and faster undo (maturity 5)

- Project files now carry a format version. Every older project opens through a migration step, and a project saved by a newer Rusty opens read-only with a message instead of losing data; Save won't overwrite it (Save As makes a copy).
- Save and autosave write on a background thread, so the window no longer pauses while a big project saves. Autosaves are compact and the last 5 are kept; File → Recover this project's autosave… lists them with their age.
- Undo history shares unchanged tracks between steps: on an 80-track test project 64 undo steps use about 1 MB instead of 92 MB, an undo takes about 0.2 ms instead of 1.3 ms, and idle frames do no history work. The history is limited by memory (256 MB) instead of 64 steps.
- Old projects load unchanged.

## 30 November 2026: Audio devices and reliability (maturity 4)

- An XRUN counter in the status bar shows dropouts (click to reset). Pick the buffer size in Audio / MIDI devices: 32 to 2048 frames, with the delay in ms; only the stream restarts.
- Unplugging the audio interface stops playback straight away with a clear message, keeps the take recorded so far, and Rusty notices when it is plugged back in.
- An internal error in the audio engine no longer kills sound silently: Rusty goes quiet, says so, and offers RESTART AUDIO.
- Pressing Play no longer asks PulseAudio for its rate first (that could take up to 2 seconds); the rate is read in the background.
- Files at a different sample rate are converted with a much cleaner band-limited resampler, and switching between 44.1 and 48 kHz and back no longer decodes everything again.

## 29 November 2026: Velocity editor, controller lanes and MIDI files

- New VELOCITY lane under the piano roll, with a resizable height. Drag a stem to set one note, or drag through the stems with DRAW on to paint. Shift-drag draws a ramp, and Alt-drag on a note in the grid sets its velocity with a VEL readout. Notes in a chord spread apart so each stem can be grabbed.
- Note selection: Ctrl- or Shift-click, a rubber band on empty grid, Ctrl+A, and Delete. The velocity tools act on the selection, or the whole clip when nothing is selected: SET, -10%/+10%, RAND within a range (repeatable), RAMP, COMP and EXP. Each gesture is one undo step. Note brightness follows velocity.
- Controller lanes in the same area with one selector: PITCH BEND, MOD CC1, EXPR CC11, SUSTAIN CC64, AFTERTOUCH and any CC. Draw freehand, add, move or delete points, and Shift-drag for lines. Pitch bend has a per-track RANGE (default ±2 semitones), sent as RPN 0.
- Controller lanes play in the Arrangement (also after a seek), in Session clips and in WAV export, and are never swung. Bend, mod and pedal return to rest at the clip end and on Stop. SAMPLER and SoundFont instruments respond to bend and mod wheel (the sampler adds vibrato), DRUM RACK responds to bend, and live plug-ins get CC, bend and aftertouch.
- MIDI recording now also captures pitch bend, mod wheel, sustain, aftertouch and CC into lanes.
- Standard MIDI files: import from File > Import MIDI file…, by dropping a .mid, or from the Library's midi files group. Drum and piano files open on new tracks with the file's tempo and meter, and channel 10 goes to a DRUM RACK. Export the selected clip or all MIDI tracks from the File menu. Uses `midly` (Unlicense).
- Old projects load unchanged.

## 29 November 2026: Groove and swing

- SWING in the top bar: a knob and readout from 50% (straight) to 75%, where 66% is a triplet feel, and a 1/16 or 1/8 grid key. It swings every MIDI clip: drum rack, sampler, LNF-1, SoundFonts and live plug-in instruments, because it moves note times, not sounds.
- Per-clip GROOVE in the piano roll: PROJECT (follow the knob) or Straight, Swing 8, Swing 16, Shuffle, Push, Lazy and Humanize (seeded, repeatable timing and velocity), with an amount knob. A clip's template wins over the project swing.
- Playback, Session clips and WAV export play the same swung timing; the stored notes stay where you drew them. Ember ghost markers in the piano roll show where each note plays. COMMIT GROOVE writes the timing into the notes and sets the clip to Straight; Ctrl+Z undoes it.
- Same-pitch notes never overlap after swing, so nothing double-triggers or drops at loop wraps and clip edges. Old projects load straight.

## 29 November 2026: DRUM RACK and SAMPLER

- New native DRUM RACK: 16 pads on notes 36-51 with factory kits (synthesized in memory) or Library samples, per-pad tune, decay, gain, pan, choke group and mute, a pad LED per hit, and pad names on piano-roll rows. Hi-hats share choke group 1 by default.
- New native SAMPLER: one sample across the keyboard with start/end and loop markers, ADSR, low-pass filter, velocity, mono/glide and a playable keyboard. Library samples open in it from the right-click menu.
- Both live in a new DEVICE tab of the bottom editor and in the Library's Instruments list. Samples decode off the audio thread; a missing file shows a warning on its pad and never breaks playback. Saved in projects (old projects load unchanged), undoable, and rendered by WAV export.

## Wave 1, lane B: hover-help readout — 29 November 2026

- New LCD readout in the top bar, just left of the output scope, at the scope's height. It describes whatever the pointer is over in two short mono lines: an ember UPPERCASE title and a plain sentence. Knobs show their live value while you turn them. With nothing under the pointer it reads "Point at anything for help."
- Generic source: `Response::help(TITLE, body)` for titled copy; any plain `.on_hover_text` tooltip is read back automatically (titled by the panel: TOP BAR, LIBRARY, ARRANGEMENT, SESSION, EDITOR, DEVICE, MIXER, DEVICES); buttons with no tooltip show their own label. The most specific widget wins.
- Copy written for the transport and top bar, track headers, clips, lanes, ruler, loop bracket, automation lanes, Session grid, mixer strips, Library rows, editor tabs and piano-roll tools, and every device knob (COMP incl. the sidechain row, EQ3, EQ8, reverbs, LNF-1).
- View menu (or right-click the readout): Readout, Tooltips or Readout and tooltips. In readout mode floating tooltips appear only when the text does not fit or the readout is hidden. Saved in `~/.config/rustie/hover-help`.
- Top bar fits narrower windows: the time signature is now set by clicking the 4/4 on the tempo LCD (the two drop-downs are gone), and below about 1480 px keys, LCDs and the scope shrink. The readout gives way first and hides below 168 px; nothing overlaps at 1280 px.

## Wave 1, lane B: small loading window — 29 November 2026

- Rusty now opens as a small 420 x 140 loading window (black, dot-matrix RUSTY wordmark, version and commit, one segmented ember progress bar, stage label and detail). It grows into the main window (saved size or 1540 x 940, decorations on, centred where the platform allows) only when every stage has finished: FONTS, AUDIO ENGINE (output stream open and delivering buffers), LIBRARY, PLUG-IN SCAN, PROJECT (`--project` parsed and its audio decoded), SOUNDFONTS (project banks and the default bank parsed), READY.
- Slow work runs on worker threads; the bar moves only when work completes. Each stage has a timeout; a failure shows the reason with RETRY and CONTINUE. CONTINUE opens Rusty without that step and repeats the reason in the main window's error bar.
- `pactl` sample-rate queries now time out after 2 s instead of blocking.
- The main window's size is remembered between launches (`~/.config/rustie/window-size`).
- CLI paths (`--check-project`, `--probe-*`, `--version`) are unchanged and stay headless.

## Wave 1, lane B: sidechain — 29 November 2026

- COMP can now be keyed from another track (KEY selector, KEY HPF, KEY GAIN, LISTEN, key LED). Typical use: put COMP on the bass, set KEY to the kick, lower THRESH until the needle moves.
- Engine: `GraphBuilder::sidechain` / `sidechain_slot` key routes, separate from audio routes; they take part in render ordering and cycle checks. `EffectRack::process_keyed` feeds the key to the compressor's detector (peak hold plus branching fall, then the existing attack/release ballistics), so gain moves smoothly with no zipper noise. Graphs without keys run the unchanged path.
- Model: `BuiltinEffect.sidechain: Option<SidechainConfig>` (serde default, omitted when unset); older projects load unchanged.
- Telemetry: per-node `node_key_level` for the key LED.

## Development snapshot — 22 November 2026

- Published the integrated native DAW source accumulated since the initial public scaffold: Arrangement editing, independent Session persistence/launches, recording, native effects, SoundFont support and tested isolated CLAP/VST3 paths.
- Included the mic-workflow follow-up and unfinished Arrangement seek working state with explicit acceptance status.
- Added current native screenshots, pitch, motivation, fair DAW/AI-assisted-development comparisons, development chronology, architecture, research context, evidence and roadmap.
- Preserved existing GitHub history and license texts. No personal audio, commercial sound banks or installed plug-in binaries included.
- Beta 1 remains NO-GO; see [status](docs/PROJECT_STATUS.md) and [verification](docs/VERIFICATION.md).

## Earlier development

- [21 November integration change log](docs/CHANGELOG_2026-11-21.md)
- [17 November UI change log](docs/CHANGELOG_2026-11-17.md)
- [Chronology and report index](docs/DEVELOPMENT_STORY.md)

- Manual 130: extend validated shared-memory live audio to VST3 effects and
  instruments, reject malformed transport/event slots as misses, and cover
  both VST3 component layouts plus worker retention and fault handling.

# Q07 second part, B44, B48: a moving hand, arrows in menus, name windows

Branch `claude/q07-notes-of-a-fast-hand`, on B28 (`58ebf86`).

## Q07

The owner failed the fast-entry check (6 of 10). His hand leaves for the next note while the button of the second click is still down. egui calls more than 6 points of movement a drag, so the piano roll opened a selection box and no note came.

Rusty now reads each press itself (`studio_clicks.rs`): on the widget where it went down, with its place. A second press soon after a click on one place, let go within 0.2 s (plus one frame of lateness), counts however far the hand went. A first click and a hand that holds still keep the rules they had: 6 points, and 0.3 s from one release to the next. A drag, a box or a clip drag waits while a press can still end as a click, and starts then.

A second cause turned up in the app: in tooltip mode the help of the grid can come up where the next note goes and take the first click of the pair (3 of 600 notes at 15 pictures a second). A help bubble no longer takes a press from what lies under it. Whether this is the one loss in his recording that no box explains is not known.

Not done: plug-in restarts on a note drawn while stopped (needs B27). The step grid already read its presses this way.

Seen and left alone: by the code, Escape during a selection box ends egui's drag, which selects what the box held.

## App proof (private display, moving hand, ten double-clicks a line)

Pointer away at release: 0, 10, 20, 40, 60, 90 points; 2, 4 and 6 double-clicks a second; pictures held to 60, 30 and 15 (measured medians about 23 to 35, 33.4 and 66.7 ms).

| | before (installed 9a7effa), still hand | before, moving | after, still | after, moving |
|:--|--:|--:|--:|--:|
| piano roll | 90 of 90 | 0 of 450 | 90 of 90 | 450 of 450 |
| empty MIDI lanes | 89 of 90 | 3 of 450 | 90 of 90 | 450 of 450 |

After the help bubble repair: roll 540 of 540, 500 of 500 more at 15, five runs of 40 points at 60, 30 and 15 pictures 150 of 150 for roll and lanes, and the same again with the display being recorded (ffmpeg) 150 and 150. Before it, one line of the first full run had 9 of 10.

Not proven: with a plug-in window open, on Xwayland, on the owner's computer and hand.

## B44

In a menu Up and Down now lead on out of a number box, and the arrow is spent on the walk, so no box counts with it. After Enter the walk goes on from the box. Seen in the app in the velocity menu: down through all rows and back up, velocity unchanged. The other four menus by test.

## B48

- "Save master chain" suggests the first free name ("master chain", "master chain 2", ...), refuses a name that is taken and stays open.
- Each window that asks for a name has its own field and a fresh undo history.
- In a window or menu Tab passes over window edges, scroll areas, scroll bars and the ground, one a frame.

The three are covered by tests only, not run in the app.

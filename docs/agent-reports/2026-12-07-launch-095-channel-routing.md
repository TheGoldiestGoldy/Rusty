# Brief 095 · Direct channel routing

Rusty validates JACK's numbered system connections before exposing higher physical slots. ALSA capture and playback use PCM capabilities at the current rate and constrain hardware plug profiles by the backing device. An unavailable explicit channel or pair fails visibly. Ambiguous devices retain a default stereo path.

The Mixer offers complete output pairs for Master, tracks and returns. The control thread builds the graph and its channel maps. The frame and block paths write assigned pairs, align the terminal buses and leave odd unassigned channels silent. Physical output selections and higher input selections apply for the current project session. The existing project fields and offline stereo export retain their behavior. The user deferred physical loopback and listening.

Private ALSA file PCMs and a standalone JACK2 dummy server exercised five-channel playback with distinct signals on the first two pairs and exact silence on the last channel. Each opened, recorded and finalized channel five as mono with a distinct sample value. A two-port JACK configuration refused the higher input and output choices, and an unavailable pinned ALSA PCM was rejected. The observed AIR inventory from 030 has two capture and two playback ports. The numbered handoff records exact test, review and integration evidence.

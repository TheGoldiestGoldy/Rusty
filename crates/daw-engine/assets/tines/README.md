# Rusty Tines 73 recordings

Samples from [jRhodes3d](https://github.com/sfzinstruments/jlearman.jRhodes3d) by Jeffrey Learman, [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/). See [the author's licence](LICENSE). The recordings retain their own licence.

This directory contains the 65 unmodified FLAC files used by [the stereo patch](https://github.com/sfzinstruments/jlearman.jRhodes3d/blob/4508215a0ec6613a2af19d6f4dc7b329e0e7bba0/jRhodes3d-st.sfz). To reproduce, check out that revision and copy `jRhodes3d-st/*.flac` and the top-level `LICENSE`. The top-level licence explicitly covers sample redistribution and dedicates the control files to CC0. Rusty adapts the stereo mapping in Rust, losslessly decodes to 16-bit stereo PCM at build time and adds native playback and effects. No demo recordings are included.


To regenerate `regions.txt` from the upstream tree, run the following command at the root of that checkout. Each line names one region in file order. Repeated names intentionally point at the same recording.

```sh
awk '/^<region>/{sub(/sample=/,"",$2);print $2}' jRhodes3d-st.sfz > regions.txt
```

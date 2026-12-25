// SPDX-License-Identifier: GPL-3.0-or-later
// A buffer change is a trial until a stream opens with it.

use super::*;

#[cfg(test)]
thread_local! {
    /// Fake backend: a stream asked for one of these buffer sizes does not open.
    static TEST_REJECT_BUFFERS: std::cell::RefCell<Vec<u32>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// The one place the control thread opens a playback stream.
pub(super) fn start_stream(
    graph: daw_engine::AudioGraph,
    config: &DriverConfig,
) -> Result<AudioDriver, String> {
    #[cfg(test)]
    if TEST_REJECT_BUFFERS.with(|sizes| sizes.borrow().contains(&config.buffer_frames)) {
        return Err(format!(
            "fake backend rejects {} frames",
            config.buffer_frames
        ));
    }
    AudioDriver::start(graph, config).map_err(|error| error.to_string())
}

#[cfg(test)]
#[path = "studio_buffer_change_tests.rs"]
mod buffer_change_tests;

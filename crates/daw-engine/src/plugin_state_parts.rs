// SPDX-License-Identifier: GPL-3.0-or-later
//! A saved plug-in state on its way from a worker to Rusty, in parts.
//!
//! The state shares its pipe with audio replies. One part per reply keeps the
//! audio on time however large the state is. A part is the number of state
//! bytes still to come (u32, this part included), then the next bytes, at most
//! [`STATE_PART_BYTES`]. A state that fits one part is its length and bytes.

use crate::live_plugin::MAX_PLUGIN_STATE_BYTES;

pub const STATE_PART_BYTES: usize = 256 * 1024;

fn too_large(length: usize) -> String {
    format!("plugin state is {length} bytes; limit is {MAX_PLUGIN_STATE_BYTES}")
}

/// Worker side.
pub struct OutgoingState {
    bytes: Vec<u8>,
    sent: usize,
}

impl OutgoingState {
    /// Refuses a state that a project cannot hold.
    pub fn new(bytes: Vec<u8>) -> Result<Self, String> {
        if bytes.len() > MAX_PLUGIN_STATE_BYTES {
            return Err(too_large(bytes.len()));
        }
        Ok(Self { bytes, sent: 0 })
    }

    /// Append the next part to `reply`. True when it was the last one.
    pub fn write_part(&mut self, reply: &mut Vec<u8>) -> bool {
        let left = &self.bytes[self.sent..];
        let part = &left[..left.len().min(STATE_PART_BYTES)];
        reply.reserve(4 + part.len());
        reply.extend_from_slice(&(left.len() as u32).to_le_bytes());
        reply.extend_from_slice(part);
        self.sent += part.len();
        self.sent == self.bytes.len()
    }
}

/// Rusty's side. The worker may be broken or hostile.
#[derive(Default)]
pub struct IncomingState {
    bytes: Vec<u8>,
    total: Option<usize>,
}

impl IncomingState {
    /// Whether the first part has arrived.
    pub fn started(&self) -> bool {
        self.total.is_some()
    }

    /// How many bytes follow a part's `left` field.
    pub fn part_len(&mut self, left: u32) -> Result<usize, String> {
        let left = left as usize;
        match self.total {
            None if left > MAX_PLUGIN_STATE_BYTES => return Err(too_large(left)),
            None => self.total = Some(left),
            Some(total) if left != total - self.bytes.len() => {
                return Err("a plugin state part does not follow the one before".into());
            }
            Some(_) => {}
        }
        Ok(left.min(STATE_PART_BYTES))
    }

    /// Room for the next `len` bytes, as given by `part_len`.
    pub fn room(&mut self, len: usize) -> &mut [u8] {
        let at = self.bytes.len();
        self.bytes.resize(at + len, 0);
        &mut self.bytes[at..]
    }

    /// The whole state, once its last part is in.
    pub fn take_whole(&mut self) -> Option<Vec<u8>> {
        (self.total == Some(self.bytes.len())).then(|| std::mem::take(&mut self.bytes))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn receive(state: &mut IncomingState, part: &[u8]) -> Result<Option<Vec<u8>>, String> {
        let len = state.part_len(u32::from_le_bytes(part[..4].try_into().unwrap()))?;
        state.room(len).copy_from_slice(&part[4..]);
        Ok(state.take_whole())
    }

    #[test]
    fn the_largest_state_arrives_whole_and_no_part_is_large() {
        let saved: Vec<u8> = (0..MAX_PLUGIN_STATE_BYTES)
            .map(|at| (at % 251) as u8)
            .collect();
        let mut outgoing = OutgoingState::new(saved.clone()).unwrap();
        let mut incoming = IncomingState::default();
        loop {
            let mut part = Vec::new();
            let last = outgoing.write_part(&mut part);
            assert!(part.len() <= STATE_PART_BYTES + 4);
            let whole = receive(&mut incoming, &part).unwrap();
            assert_eq!(whole.is_some(), last);
            if let Some(whole) = whole {
                assert!(whole == saved);
                return;
            }
        }
    }

    #[test]
    fn small_and_empty_states_keep_the_plain_length_and_bytes() {
        for (saved, wire) in [(&b"ok"[..], &b"\x02\0\0\0ok"[..]), (b"", b"\0\0\0\0")] {
            let mut part = Vec::new();
            assert!(
                OutgoingState::new(saved.to_vec())
                    .unwrap()
                    .write_part(&mut part)
            );
            assert_eq!(part, wire);
            let whole = receive(&mut IncomingState::default(), &part).unwrap();
            assert_eq!(whole.as_deref(), Some(saved));
        }
    }

    #[test]
    fn a_length_over_the_limit_or_out_of_step_is_refused() {
        assert!(OutgoingState::new(vec![0; MAX_PLUGIN_STATE_BYTES + 1]).is_err());
        let over = MAX_PLUGIN_STATE_BYTES as u32 + 1;
        assert!(IncomingState::default().part_len(over).is_err());
        let mut state = IncomingState::default();
        let total = STATE_PART_BYTES as u32 + 10;
        let len = state.part_len(total).unwrap();
        state.room(len);
        assert!(state.part_len(total).is_err(), "the same part twice");
    }
}

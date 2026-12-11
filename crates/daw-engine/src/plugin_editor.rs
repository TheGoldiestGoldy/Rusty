// SPDX-License-Identifier: GPL-3.0-or-later
//! Plug-in editor windows across the isolated worker boundary (launch 03).
//!
//! The editor runs in the worker process, on its own main thread, in an X11
//! top-level window the worker creates. Rusty only sends commands and hears
//! back what happened. Everything here is non-real-time: the audio callback
//! never touches it.
//!
//! Wire additions to the block protocol (little-endian):
//! - opcode bit [`OPCODE_COMMAND`]: a command follows the block's other
//!   payloads: `cmd:u8 len:u16 payload` ([`EditorCommand`]);
//! - opcode bit [`OPCODE_CONTROL`]: a control packet. No audio, MIDI or
//!   parameter payload follows (a command and a state request may), and the
//!   reply carries no audio. Lets Rusty reach a worker while the engine is
//!   not rendering (transport stopped);
//! - status bit [`STATUS_NOTICES`]: notices follow everything else in the
//!   reply: `count:u8` + `count` x (`kind:u8 value:u32`) ([`Notice`]);
//! - status bit [`STATUS_CONTROL`]: the reply answers a control packet.
//! - status bit [`STATUS_AUDIO_SUBSTITUTED`]: the audio payload is dry or
//!   silent because the processor was unavailable.
//!
//! A state snapshot (opcode bit 0) may now be answered on a later reply than
//! the one that asked: status bit 0 (saved) or 1 (failed) is the answer.
use std::io::Read;

/// Opcode bit: a second, separately tagged 128-frame input block follows the
/// primary audio payload. This is the plug-in's key/sidechain input.
pub const OPCODE_SIDECHAIN: u8 = 16;
/// Opcode bit: an editor command follows the block's other payloads.
pub const OPCODE_COMMAND: u8 = 8;
/// Opcode bit: a control packet with no audio.
pub const OPCODE_CONTROL: u8 = 128;
/// Status bit: notices follow the reply's other payloads.
pub const STATUS_NOTICES: u8 = 8;
/// Status bit: an on-time reply carried fallback audio instead of processor output.
pub const STATUS_AUDIO_SUBSTITUTED: u8 = 16;
/// Status bit: the reply answers a control packet (no audio in it).
pub const STATUS_CONTROL: u8 = 128;

/// Most notices one reply carries; the rest wait for the next reply.
pub const MAX_NOTICES: usize = 32;
pub const NOTICE_BYTES: usize = 5;
/// Longest window title sent to a worker, in bytes.
pub const MAX_TITLE_BYTES: usize = 512;

const CMD_OPEN: u8 = 1;
const CMD_CLOSE: u8 = 2;

/// What Rusty asks a worker to do with its editor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EditorCommand {
    /// Show the plug-in's editor in a window with this title.
    Open { title: String },
    /// Close the editor window.
    Close,
}

impl EditorCommand {
    /// Append the wire form to `out`.
    pub fn encode(&self, out: &mut Vec<u8>) {
        match self {
            Self::Open { title } => {
                let mut end = title.len().min(MAX_TITLE_BYTES);
                while !title.is_char_boundary(end) {
                    end -= 1;
                }
                out.push(CMD_OPEN);
                out.extend_from_slice(&(end as u16).to_le_bytes());
                out.extend_from_slice(&title.as_bytes()[..end]);
            }
            Self::Close => {
                out.push(CMD_CLOSE);
                out.extend_from_slice(&0_u16.to_le_bytes());
            }
        }
    }

    /// Read one command written by [`Self::encode`].
    pub fn read(input: &mut impl Read) -> Result<Self, String> {
        let mut head = [0_u8; 3];
        input
            .read_exact(&mut head)
            .map_err(|e| format!("Read editor command: {e}"))?;
        let len = usize::from(u16::from_le_bytes([head[1], head[2]]));
        if len > MAX_TITLE_BYTES {
            return Err("Editor command too long".into());
        }
        let mut payload = vec![0_u8; len];
        input
            .read_exact(&mut payload)
            .map_err(|e| format!("Read editor command payload: {e}"))?;
        match head[0] {
            CMD_OPEN => Ok(Self::Open {
                title: String::from_utf8_lossy(&payload).into_owned(),
            }),
            CMD_CLOSE => Ok(Self::Close),
            _ => Err("Unknown editor command".into()),
        }
    }
}

/// Notice kinds a worker reports.
pub mod notice {
    /// The editor window is open and mapped.
    pub const EDITOR_OPEN: u8 = 1;
    /// The editor window closed (by Rusty, by the user or by the plug-in).
    pub const EDITOR_CLOSED: u8 = 2;
    /// The editor could not open; `value` is a [`super::EditorFailure`].
    pub const EDITOR_FAILED: u8 = 3;
    /// The plug-in changed its opaque saved state.
    pub const STATE_DIRTY: u8 = 4;
    /// A native editor gesture began or ended for this parameter ID.
    pub const PARAM_TOUCHED: u8 = 5;
}

/// Why an editor could not open (the value of an `EDITOR_FAILED` notice).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum EditorFailure {
    /// The plug-in has no editor Rusty can show on X11.
    NoEditor = 1,
    /// No X11 display (not even XWayland) could be reached.
    NoDisplay = 2,
    /// The plug-in refused to create or show its editor.
    Refused = 3,
}

impl EditorFailure {
    pub fn from_value(value: u32) -> Self {
        match value {
            1 => Self::NoEditor,
            2 => Self::NoDisplay,
            _ => Self::Refused,
        }
    }

    pub fn message(self) -> &'static str {
        match self {
            Self::NoEditor => "This plug-in has no editor window",
            Self::NoDisplay => "No X11 display for the plug-in window (is XWayland running?)",
            Self::Refused => "The plug-in could not open its editor",
        }
    }
}

/// One thing that happened in a worker, reported with a reply.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Notice {
    pub kind: u8,
    pub value: u32,
}

/// Write `notices` (at most [`MAX_NOTICES`]) as a notice trailer.
pub fn encode_notices(notices: &[Notice], out: &mut Vec<u8>) {
    let count = notices.len().min(MAX_NOTICES);
    out.push(count as u8);
    for notice in &notices[..count] {
        out.push(notice.kind);
        out.extend_from_slice(&notice.value.to_le_bytes());
    }
}

/// Read a notice trailer.
pub fn read_notices(input: &mut impl Read) -> Result<Vec<Notice>, String> {
    let mut count = [0_u8; 1];
    input
        .read_exact(&mut count)
        .map_err(|e| format!("Read notice count: {e}"))?;
    let count = usize::from(count[0]);
    if count > MAX_NOTICES {
        return Err("Too many notices".into());
    }
    let mut bytes = vec![0_u8; count * NOTICE_BYTES];
    input
        .read_exact(&mut bytes)
        .map_err(|e| format!("Read notices: {e}"))?;
    Ok(bytes
        .as_chunks::<NOTICE_BYTES>()
        .0
        .iter()
        .map(|chunk| Notice {
            kind: chunk[0],
            value: u32::from_le_bytes(chunk[1..5].try_into().expect("four bytes")),
        })
        .collect())
}

/// Where an insert's editor window is, as Rusty last heard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum EditorState {
    Closed = 0,
    /// Asked to open; the worker has not answered yet.
    Opening = 1,
    Open = 2,
    /// The last open failed (see [`EditorFailure`]).
    Failed = 3,
}

impl EditorState {
    pub fn from_u8(value: u8) -> Self {
        match value {
            1 => Self::Opening,
            2 => Self::Open,
            3 => Self::Failed,
            _ => Self::Closed,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_and_notices_round_trip() {
        let mut bytes = Vec::new();
        EditorCommand::Open {
            title: "Bass · Surge XT".into(),
        }
        .encode(&mut bytes);
        EditorCommand::Close.encode(&mut bytes);
        let mut input = bytes.as_slice();
        assert_eq!(
            EditorCommand::read(&mut input).unwrap(),
            EditorCommand::Open {
                title: "Bass · Surge XT".into()
            }
        );
        assert_eq!(
            EditorCommand::read(&mut input).unwrap(),
            EditorCommand::Close
        );
        assert!(input.is_empty());

        let notices = [
            Notice {
                kind: notice::EDITOR_OPEN,
                value: 0,
            },
            Notice {
                kind: notice::EDITOR_FAILED,
                value: EditorFailure::NoDisplay as u32,
            },
        ];
        let mut bytes = Vec::new();
        encode_notices(&notices, &mut bytes);
        assert_eq!(read_notices(&mut bytes.as_slice()).unwrap(), notices);
    }

    #[test]
    fn a_long_title_is_cut_on_a_character_boundary() {
        let title = "é".repeat(MAX_TITLE_BYTES);
        let mut bytes = Vec::new();
        EditorCommand::Open { title }.encode(&mut bytes);
        let EditorCommand::Open { title } = EditorCommand::read(&mut bytes.as_slice()).unwrap()
        else {
            panic!("open command");
        };
        assert_eq!(title.len(), MAX_TITLE_BYTES);
        assert!(title.chars().all(|c| c == 'é'));
    }

    #[test]
    fn malformed_input_is_an_error_not_a_panic() {
        assert!(EditorCommand::read(&mut [9_u8, 0, 0].as_slice()).is_err());
        assert!(EditorCommand::read(&mut [1_u8, 0xff, 0xff].as_slice()).is_err());
        assert!(read_notices(&mut [200_u8].as_slice()).is_err());
        assert!(read_notices(&mut [1_u8, 1].as_slice()).is_err());
    }
}

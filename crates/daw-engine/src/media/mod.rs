// SPDX-License-Identifier: GPL-3.0-or-later
//! Off-audio-thread identity, resident sample accounting, decoded cache and
//! per-voice read-ahead transport.
//!
//! The media loader prepares resident or cached assets on the control thread.
//! The transport owns the single reader thread and each voice's lock-free
//! ring. Graph integration and release of retired assets belong to the caller.

mod cache;
mod pcm;
mod peaks;
mod recording;
mod transport;

pub use cache::{AudioAsset, MediaLoader, SampleWindow, StreamedAsset};
pub use pcm::BlockingReader;

#[cfg(feature = "test-gates")]
pub mod test_gates;
pub use peaks::{Peak, PeakFile};
pub use recording::{FinalizedRecording, RecordingIndex};
pub use transport::{
    Direction, FillReport, FrameStatus, MediaTransport, SeamReader, SeamStatus, VoiceControl,
    VoiceProducer, VoiceReader,
};

/// Unique controlled PCM retained by a candidate graph and its media cache.
/// Only used during preparation. The graph and cache keep the samples alive.
#[derive(Default)]
pub struct MediaMemory {
    buffers: std::collections::HashSet<usize>,
    bytes: usize,
}

impl MediaMemory {
    pub fn include_asset(&mut self, asset: &AudioAsset) {
        match asset {
            AudioAsset::Resident(asset) => self.include(&asset.frames),
            AudioAsset::Streamed(asset) => self.include(asset.head()),
        }
    }

    pub(crate) fn include(&mut self, samples: &[crate::graph::StereoFrame]) {
        if self.buffers.insert(samples.as_ptr() as usize) {
            self.bytes = self.bytes.saturating_add(size_of_val(samples));
        }
    }

    pub fn bytes(&self) -> usize {
        self.bytes
    }
}

use std::collections::HashMap;
use std::num::NonZeroU32;
use std::sync::{Arc, Mutex, OnceLock, Weak};

use crate::graph::StereoFrame;

/// Identifies source content decoded at one session sample rate.
///
/// Digests must be produced consistently by the caller; paths are not identity.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct AssetId {
    pub content_digest: [u8; 32],
    pub sample_rate: NonZeroU32,
}

/// Resident PCM shared by all users of an asset.
#[derive(Clone, Debug)]
pub struct ResidentAsset {
    pub id: AssetId,
    pub frames: Arc<[StereoFrame]>,
}

impl ResidentAsset {
    // Registration retains the exact caller allocation, including user-constructed
    // assets. A decode may reuse a registered allocation only if its PCM matches.
    fn shared(
        self,
        same_frames: impl Fn(&Arc<[StereoFrame]>, &Arc<[StereoFrame]>) -> bool,
    ) -> Arc<Self> {
        type Residents = HashMap<AssetId, Vec<Weak<ResidentAsset>>>;
        static RESIDENTS: OnceLock<Mutex<Residents>> = OnceLock::new();
        let mut residents = RESIDENTS
            .get_or_init(Mutex::default)
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(existing) = residents
            .get(&self.id)
            .into_iter()
            .flatten()
            .filter_map(Weak::upgrade)
            .find(|other| same_frames(&self.frames, &other.frames))
        {
            return existing;
        }
        residents.retain(|_, entries| {
            entries.retain(|entry| entry.strong_count() > 0);
            !entries.is_empty()
        });
        let asset = Arc::new(self);
        residents
            .entry(asset.id)
            .or_default()
            .push(Arc::downgrade(&asset));
        asset
    }

    fn from_decoded(id: AssetId, frames: Arc<[StereoFrame]>) -> Arc<Self> {
        Self { id, frames }.shared(|a, b| {
            a.len() == b.len()
                && (!crate::process::is_shared(Arc::as_ptr(a))
                    || crate::process::is_shared(Arc::as_ptr(b)))
                && a.iter().zip(b.iter()).all(|(a, b)| {
                    a.left.to_bits() == b.left.to_bits() && a.right.to_bits() == b.right.to_bits()
                })
        })
    }
}

/// Failure to register an asset without making the accounting ambiguous.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AccountingError {
    /// The same identity was registered with a different allocation.
    ConflictingAsset,
    /// The byte count cannot be represented by `usize`.
    Overflow,
}

/// Counts resident PCM payload bytes once per shared allocation, not per clip.
///
/// This is a compile-time bookkeeping tool, not an allocator or an RT API. It
/// excludes Arc headers, container overhead, streamed heads, and voice buffers.
/// Callers must remove assets when they stop belonging to the accounted set.
#[derive(Default, Debug)]
pub struct ResidentMemory {
    assets: HashMap<AssetId, Arc<ResidentAsset>>,
    bytes: usize,
}

impl ResidentMemory {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn bytes(&self) -> usize {
        self.bytes
    }

    /// Register an asset. Re-registering the same identity and allocation is a no-op.
    pub fn register(&mut self, asset: &ResidentAsset) -> Result<(), AccountingError> {
        if let Some(existing) = self.assets.get(&asset.id) {
            return if Arc::ptr_eq(&existing.frames, &asset.frames) {
                Ok(())
            } else {
                Err(AccountingError::ConflictingAsset)
            };
        }
        let shared = self
            .assets
            .values()
            .any(|existing| Arc::ptr_eq(&existing.frames, &asset.frames));
        let bytes = if shared {
            self.bytes
        } else {
            let payload = asset
                .frames
                .len()
                .checked_mul(std::mem::size_of::<StereoFrame>())
                .ok_or(AccountingError::Overflow)?;
            self.bytes
                .checked_add(payload)
                .ok_or(AccountingError::Overflow)?
        };
        self.assets
            .insert(asset.id, asset.clone().shared(Arc::ptr_eq));
        self.bytes = bytes;
        Ok(())
    }

    /// Remove one identity; shared PCM remains counted until its last identity is removed.
    pub fn remove(&mut self, id: &AssetId) -> bool {
        let Some(asset) = self.assets.remove(id) else {
            return false;
        };
        if !self
            .assets
            .values()
            .any(|other| Arc::ptr_eq(&other.frames, &asset.frames))
        {
            self.bytes -= std::mem::size_of_val(&*asset.frames);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(digest: u8, rate: u32) -> AssetId {
        AssetId {
            content_digest: [digest; 32],
            sample_rate: NonZeroU32::new(rate).unwrap(),
        }
    }

    fn asset(id: AssetId, count: usize) -> ResidentAsset {
        ResidentAsset {
            id,
            frames: vec![StereoFrame::ZERO; count].into(),
        }
    }

    #[test]
    fn identity_includes_content_and_session_rate() {
        assert_eq!(id(1, 48_000), id(1, 48_000));
        assert_ne!(id(1, 48_000), id(2, 48_000));
        assert_ne!(id(1, 48_000), id(1, 44_100));
        assert!(NonZeroU32::new(0).is_none());
    }

    #[test]
    fn shared_allocations_count_once_until_last_identity_is_removed() {
        let first = asset(id(1, 48_000), 100);
        let alias = ResidentAsset {
            id: id(2, 48_000),
            frames: Arc::clone(&first.frames),
        };
        let mut memory = ResidentMemory::new();
        memory.register(&first).unwrap();
        memory.register(&first).unwrap();
        memory.register(&alias).unwrap();
        assert_eq!(memory.bytes(), 100 * std::mem::size_of::<StereoFrame>());
        assert!(memory.remove(&first.id));
        assert_eq!(memory.bytes(), 100 * std::mem::size_of::<StereoFrame>());
        assert!(!memory.remove(&first.id));
        assert!(memory.remove(&alias.id));
        assert_eq!(memory.bytes(), 0);
    }

    #[test]
    fn distinct_allocations_count_separately_and_conflicts_are_atomic() {
        let first = asset(id(1, 48_000), 3);
        let second = asset(id(1, 44_100), 5);
        let conflict = asset(first.id, 7);
        let mut memory = ResidentMemory::new();
        memory.register(&first).unwrap();
        memory.register(&second).unwrap();
        let expected = 8 * std::mem::size_of::<StereoFrame>();
        assert_eq!(
            memory.register(&conflict),
            Err(AccountingError::ConflictingAsset)
        );
        assert_eq!(memory.bytes(), expected);
        assert!(memory.remove(&first.id));
        assert_eq!(memory.bytes(), 5 * std::mem::size_of::<StereoFrame>());
    }
}

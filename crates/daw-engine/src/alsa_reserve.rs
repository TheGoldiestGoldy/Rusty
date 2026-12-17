// SPDX-License-Identifier: GPL-3.0-or-later
//! Borrowing a sound card from the desktop sound server for direct ALSA.
//!
//! PulseAudio and WirePlumber hold the cards they manage and own the session
//! bus name `org.freedesktop.ReserveDevice1.Audio<card>`. A program that wants
//! the hardware PCM asks the holder to release it and takes the name over. The
//! sound server reclaims the card when the name is freed.
//!
//! Control thread only. These are blocking D-Bus calls.

use cpal::{DeviceId, HostId};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Duration;
use zbus::blocking::{Connection, connection::Builder};

const INTERFACE: &str = "org.freedesktop.ReserveDevice1";
/// Sound servers register at zero or below and only yield to a higher number.
const PRIORITY: i32 = 10;
/// `RequestName` flags: replace a holder that allows it, and never queue.
const REPLACE_AND_DO_NOT_QUEUE: u32 = 0x2 | 0x4;
const PRIMARY_OWNER: u32 = 1;
const ALREADY_OWNER: u32 = 4;
const CALL_TIMEOUT: Duration = Duration::from_secs(2);

/// Holds one card for direct access. Dropping the last handle returns it.
pub struct CardReservation {
    // Closing the connection releases the bus name.
    _bus: Connection,
}

/// The kernel card name in a hardware PCM address such as `hw:CARD=A6,DEV=0`.
fn card_name(id: &DeviceId) -> Option<&str> {
    if id.host() != HostId::Alsa {
        return None;
    }
    let (_, address) = id.id().split_once(':')?;
    let card = address.split(',').next()?.strip_prefix("CARD=")?;
    (!card.is_empty()).then_some(card)
}

fn card_index(name: &str) -> Option<u32> {
    if let Ok(index) = name.parse() {
        return Some(index);
    }
    let link = std::fs::read_link(format!("/proc/asound/{name}")).ok()?;
    link.to_str()?.strip_prefix("card")?.parse().ok()
}

/// Reserve the card behind a direct ALSA device. Software routes such as
/// `default` need nothing, and a host without a session bus opens as before.
/// An error means another program refused to give the card up.
pub fn reserve(id: &DeviceId) -> Result<Option<Arc<CardReservation>>, String> {
    static HELD: OnceLock<Mutex<BTreeMap<u32, Weak<CardReservation>>>> = OnceLock::new();
    let Some(index) = card_name(id).and_then(card_index) else {
        return Ok(None);
    };
    // Playback and capture on one card share a single reservation.
    let mut held = HELD
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(existing) = held.get(&index).and_then(Weak::upgrade) {
        return Ok(Some(existing));
    }
    let Ok(bus) = Builder::session().and_then(|b| b.method_timeout(CALL_TIMEOUT).build()) else {
        return Ok(None);
    };
    take_name(&bus, index)?;
    let reservation = Arc::new(CardReservation { _bus: bus });
    held.insert(index, Arc::downgrade(&reservation));
    Ok(Some(reservation))
}

fn take_name(bus: &Connection, index: u32) -> Result<(), String> {
    let name = format!("{INTERFACE}.Audio{index}");
    let path = format!("/org/freedesktop/ReserveDevice1/Audio{index}");
    let request = || -> Result<u32, String> {
        bus.call_method(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            Some("org.freedesktop.DBus"),
            "RequestName",
            &(name.as_str(), REPLACE_AND_DO_NOT_QUEUE),
        )
        .and_then(|reply| reply.body().deserialize())
        .map_err(|error| format!("reserve sound card {index}: {error}"))
    };
    if matches!(request()?, PRIMARY_OWNER | ALREADY_OWNER) {
        return Ok(());
    }
    let released: bool = bus
        .call_method(
            Some(name.as_str()),
            path.as_str(),
            Some(INTERFACE),
            "RequestRelease",
            &(PRIORITY),
        )
        .and_then(|reply| reply.body().deserialize())
        .map_err(|error| format!("ask for sound card {index}: {error}"))?;
    if released && matches!(request()?, PRIMARY_OWNER | ALREADY_OWNER) {
        return Ok(());
    }
    Err(format!("another program is keeping sound card {index}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn alsa(id: &str) -> DeviceId {
        DeviceId::new(HostId::Alsa, id)
    }

    #[test]
    fn only_direct_card_addresses_are_reserved() {
        assert_eq!(card_name(&alsa("hw:CARD=A6,DEV=0")), Some("A6"));
        assert_eq!(card_name(&alsa("plughw:CARD=PCH,DEV=2")), Some("PCH"));
        assert_eq!(card_name(&alsa("sysdefault:CARD=A6")), Some("A6"));
        assert_eq!(card_name(&alsa("default")), None);
        assert_eq!(card_name(&alsa("pipewire")), None);
        assert_eq!(
            card_name(&DeviceId::new(HostId::PulseAudio, "x:CARD=A6")),
            None
        );
    }

    /// Run against a private bus holding `tools/reserve-holder.py`.
    #[test]
    #[ignore = "requires a private session bus with a reservation holder"]
    fn a_holder_hands_over_and_a_refusal_is_reported() {
        let bus = Builder::session()
            .and_then(|b| b.method_timeout(CALL_TIMEOUT).build())
            .unwrap();
        take_name(&bus, 90).expect("the yielding holder releases card 90");
        assert!(
            take_name(&bus, 91)
                .unwrap_err()
                .contains("keeping sound card 91")
        );
        take_name(&bus, 92).expect("an unheld card needs no request");
    }
}

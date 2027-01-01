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
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Duration;
use zbus::{Connection, block_on, connection::Builder};

const INTERFACE: &str = "org.freedesktop.ReserveDevice1";
/// Sound servers register at zero or below and only yield to a higher number.
const PRIORITY: i32 = 10;
/// `RequestName` flags. Replacing is only for a holder that agreed to release:
/// sound servers allow replacement, so asking with it would take the card
/// without asking them.
const DO_NOT_QUEUE: u32 = 0x4;
const REPLACE_EXISTING: u32 = 0x2;
const PRIMARY_OWNER: u32 = 1;
const ALREADY_OWNER: u32 = 4;
const CALL_TIMEOUT: Duration = Duration::from_secs(2);

/// Answers other programs while a card is ours. The sound server asks for it
/// back straight away and only takes it again later if it gets an answer.
struct Held;

#[zbus::interface(name = "org.freedesktop.ReserveDevice1")]
impl Held {
    /// The card stays with the open stream.
    fn request_release(&self, _priority: i32) -> bool {
        false
    }

    #[zbus(property)]
    fn priority(&self) -> i32 {
        PRIORITY
    }

    #[zbus(property)]
    fn application_name(&self) -> &str {
        "Rusty"
    }
}

/// Holds one card for direct access. Dropping the last handle returns it.
pub struct CardReservation {
    // Closing the connection releases the bus name.
    _bus: Connection,
    /// Another program had the card and agreed to release it.
    pub(crate) was_asked_for: bool,
}

/// Why a card could not be reserved.
#[derive(Debug)]
pub struct Refusal {
    text: String,
    /// The holder answered and keeps the card. Otherwise nobody answered.
    pub(crate) kept: bool,
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.text)
    }
}

fn unanswered(text: String) -> Refusal {
    Refusal { text, kept: false }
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

/// The `status` texts of the card's PCMs. Their folders end in `p` for
/// playback and `c` for capture; an empty `direction` reads both.
fn pcm_statuses(index: u32, direction: &str) -> impl Iterator<Item = String> {
    std::fs::read_dir(format!("/proc/asound/card{index}"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(move |pcm| {
            let name = pcm.file_name();
            let name = name.to_string_lossy();
            name.starts_with("pcm") && name.ends_with(direction)
        })
        .filter_map(|pcm| std::fs::read_dir(pcm.path()).ok())
        .flatten()
        .flatten()
        .filter_map(|sub| std::fs::read_to_string(sub.path().join("status")).ok())
}

/// Wait briefly for every PCM on the card to close.
fn wait_until_closed(index: u32) {
    for _ in 0..50 {
        if pcm_statuses(index, "").all(|status| status.trim() == "closed") {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The thread that has a PCM open, from the PCM's `status` text.
fn owner_thread(status: &str) -> Option<u32> {
    field(status, "owner_pid")?
        .parse()
        .ok()
        .filter(|id| *id != 0)
}

/// The value of a `name : value` line.
fn field<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    text.lines()
        .filter_map(|line| line.split_once(':'))
        .find_map(|(key, value)| (key.trim() == name).then(|| value.trim()))
}

/// The program a thread belongs to.
fn program_of(thread: u32) -> Option<String> {
    let status = std::fs::read_to_string(format!("/proc/{thread}/status")).ok()?;
    let process: u32 = field(&status, "Tgid")?.parse().ok()?;
    let name = std::fs::read_to_string(format!("/proc/{process}/comm")).ok()?;
    let name = name.trim();
    (!name.is_empty()).then(|| name.to_owned())
}

/// The program that plays on this card now. `None` when there is no single
/// one to name.
pub(crate) fn user_of(id: &DeviceId) -> Option<String> {
    let index = card_name(id).and_then(card_index)?;
    let mut users: BTreeSet<String> = pcm_statuses(index, "p")
        .filter_map(|status| program_of(owner_thread(&status)?))
        .collect();
    let user = users.pop_first();
    user.filter(|_| users.is_empty())
}

/// A card's name from `/proc/asound/cards`.
fn listed_name(cards: &str, index: u32) -> Option<&str> {
    cards.lines().find_map(|line| {
        let (number, card) = line.trim_start().split_once(" [")?;
        if number.parse() != Ok(index) {
            return None;
        }
        let (_, name) = card.split_once("]: ")?.1.split_once(" - ")?;
        Some(name.trim())
    })
}

/// The name of the card behind a hardware PCM, such as `AIR 192 6`.
pub(crate) fn card_label(id: &DeviceId) -> Option<String> {
    let index = card_name(id).and_then(card_index)?;
    let cards = std::fs::read_to_string("/proc/asound/cards").ok()?;
    listed_name(&cards, index).map(str::to_owned)
}

/// The capture channel count a USB card declares, read without opening it, so
/// a card the sound server holds still lists all of its inputs.
pub fn declared_capture_channels(id: &DeviceId) -> Option<usize> {
    let index = card_name(id).and_then(card_index)?;
    let stream = std::fs::read_to_string(format!("/proc/asound/card{index}/stream0")).ok()?;
    capture_channels(&stream)
}

fn capture_channels(stream: &str) -> Option<usize> {
    let (_, capture) = stream.split_once("\nCapture:")?;
    capture
        .lines()
        .take_while(|line| !line.starts_with("Playback:"))
        .filter_map(|line| line.trim().strip_prefix("Channels:"))
        .filter_map(|count| count.trim().parse().ok())
        .max()
}

fn session_bus() -> zbus::Result<Connection> {
    block_on(Builder::session().method_timeout(CALL_TIMEOUT).build())
}

/// Reserve the card behind a direct ALSA device. Software routes such as
/// `default` need nothing, and a host without a session bus opens as before.
/// An error means another program refused to give the card up, or that the
/// request got no answer.
pub fn reserve(id: &DeviceId) -> Result<Option<Arc<CardReservation>>, Refusal> {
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
    let Ok(bus) = session_bus() else {
        return Ok(None);
    };
    let was_asked_for = take_name(&bus, index)?;
    let reservation = Arc::new(CardReservation {
        _bus: bus,
        was_asked_for,
    });
    held.insert(index, Arc::downgrade(&reservation));
    Ok(Some(reservation))
}

/// Returns whether another program had to be asked.
fn take_name(bus: &Connection, index: u32) -> Result<bool, Refusal> {
    let name = format!("{INTERFACE}.Audio{index}");
    let path = format!("/org/freedesktop/ReserveDevice1/Audio{index}");
    let request = |flags: u32| -> Result<u32, Refusal> {
        block_on(bus.call_method(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            Some("org.freedesktop.DBus"),
            "RequestName",
            &(name.as_str(), flags),
        ))
        .and_then(|reply| reply.body().deserialize())
        .map_err(|error| unanswered(format!("reserve sound card {index}: {error}")))
    };
    block_on(bus.object_server().at(path.as_str(), Held))
        .map_err(|error| unanswered(format!("reserve sound card {index}: {error}")))?;
    // Queue for the name, so that releasing it hands it straight to us.
    // WirePlumber asks for it again at once, and never reclaims the card if it
    // wins and is then replaced.
    if matches!(request(0)?, PRIMARY_OWNER | ALREADY_OWNER) {
        return Ok(false);
    }
    let released: bool = block_on(bus.call_method(
        Some(name.as_str()),
        path.as_str(),
        Some(INTERFACE),
        "RequestRelease",
        &(PRIORITY),
    ))
    .and_then(|reply| reply.body().deserialize())
    .map_err(|error| unanswered(format!("ask for sound card {index}: {error}")))?;
    // Already ours through the queue, or replace a holder that waits for that.
    if released
        && matches!(
            request(REPLACE_EXISTING | DO_NOT_QUEUE)?,
            PRIMARY_OWNER | ALREADY_OWNER
        )
    {
        // The holder can answer before its handle has finished closing.
        wait_until_closed(index);
        return Ok(true);
    }
    Err(Refusal {
        text: format!("another program is keeping sound card {index}"),
        kept: true,
    })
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

    #[test]
    fn capture_width_comes_from_the_usb_stream_description() {
        let stream = "Interface : USB Audio\n\nPlayback:\n  Interface 1\n    Channels: 8\n\n\
                      Capture:\n  Interface 2\n    Channels: 4\n  Interface 2\n    Channels: 6\n";
        assert_eq!(capture_channels(stream), Some(6));
        assert_eq!(capture_channels("x\n\nPlayback:\n    Channels: 2\n"), None);
    }

    #[test]
    fn the_program_using_a_card_is_read_from_its_status() {
        let running = "state: RUNNING\nowner_pid   : 1145\ntrigger_time: 188226.320136000\n";
        assert_eq!(owner_thread(running), Some(1145));
        for nobody in [
            "closed\n",
            "",
            "state: RUNNING\nowner_pid   : ",
            "owner_pid",
            "owner_pid   : 0\n",
            "owner_pid   : 99999999999\n",
            "owner_pid   : -3\n",
        ] {
            assert_eq!(owner_thread(nobody), None, "{nobody:?}");
        }
        // The status names a thread. The program is the process it runs in.
        let program = program_of(std::process::id()).expect("this program has a name");
        let from_a_thread = std::thread::Builder::new()
            .name("data-loop.0".into())
            // SAFETY: gettid takes no arguments and cannot fail.
            .spawn(|| program_of(unsafe { libc::gettid() } as u32))
            .unwrap()
            .join()
            .unwrap();
        assert_eq!(from_a_thread, Some(program));
        assert_eq!(program_of(u32::MAX), None);
    }

    #[test]
    fn a_card_is_called_by_the_name_the_system_lists() {
        let cards = " 1 [NVidia         ]: HDA-Intel - HDA NVidia\n\
                     \x20                     HDA NVidia at 0x53080000 irq 17\n\
                     \x203 [A6             ]: USB-Audio - AIR 192 6\n\
                     \x20                     M-Audio AIR 192 6 at usb-0000:00:14.0-4, high speed\n";
        assert_eq!(listed_name(cards, 3), Some("AIR 192 6"));
        assert_eq!(listed_name(cards, 1), Some("HDA NVidia"));
        assert_eq!(listed_name(cards, 2), None);
        assert_eq!(listed_name("--- no soundcards ---\n", 0), None);
    }

    #[test]
    #[ignore = "requires scripts/test-alsa-reservation.sh on a private bus"]
    fn reservation_outlives_its_creator_and_releases_on_another_thread() {
        assert_eq!(std::env::var("RUSTY_PRIVATE_BUS").as_deref(), Ok("1"));
        let reservation =
            std::thread::spawn(|| reserve(&alsa("hw:CARD=95,DEV=0")).unwrap().unwrap())
                .join()
                .unwrap();

        // Joining first leaves only the creator's runtime helper serving Held.
        let observer = session_bus().unwrap();
        let name = "org.freedesktop.ReserveDevice1.Audio95";
        let released: bool = block_on(observer.call_method(
            Some(name),
            "/org/freedesktop/ReserveDevice1/Audio95",
            Some(INTERFACE),
            "RequestRelease",
            &(PRIORITY + 1),
        ))
        .unwrap()
        .body()
        .deserialize()
        .unwrap();
        assert!(!released);
        let has_owner = || -> bool {
            block_on(observer.call_method(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                Some("org.freedesktop.DBus"),
                "NameHasOwner",
                &name,
            ))
            .unwrap()
            .body()
            .deserialize()
            .unwrap()
        };
        assert!(has_owner());
        drop(reservation);
        let deadline = std::time::Instant::now() + CALL_TIMEOUT;
        while has_owner() {
            assert!(std::time::Instant::now() < deadline, "reservation leaked");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Run against a private bus holding `tools/reserve-holder.py`.
    #[test]
    #[ignore = "requires a private session bus with a reservation holder"]
    fn a_holder_hands_over_and_a_refusal_is_reported() {
        let bus = session_bus().unwrap();
        take_name(&bus, 90).expect("the yielding holder releases card 90");
        assert!(
            take_name(&bus, 91)
                .unwrap_err()
                .to_string()
                .contains("keeping sound card 91")
        );
        take_name(&bus, 92).expect("an unheld card needs no request");
        assert!(
            take_name(&bus, 93)
                .expect_err("a replaceable holder is still asked first")
                .to_string()
                .contains("keeping sound card 93")
        );
    }

    /// A holder that asks for the name again the moment it lets go must still
    /// get the card back afterwards.
    #[test]
    #[ignore = "requires a private session bus with a reservation holder"]
    fn an_eager_holder_gets_the_card_back() {
        let connect = || session_bus().unwrap();
        let bus = connect();
        take_name(&bus, 94).expect("the eager holder releases card 94");
        // It asks for the card back while we still hold it.
        std::thread::sleep(Duration::from_millis(300));
        let ours = bus.unique_name().unwrap().to_string();
        drop(bus);
        let watcher = connect();
        let owner = || -> String {
            block_on(watcher.call_method(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                Some("org.freedesktop.DBus"),
                "GetNameOwner",
                &(format!("{INTERFACE}.Audio94").as_str()),
            ))
            .unwrap()
            .body()
            .deserialize()
            .unwrap()
        };
        // Both the disconnect and the reclaim happen on the bus's own time.
        std::thread::sleep(Duration::from_millis(500));
        assert_ne!(owner(), ours, "the card was never released");
    }
}

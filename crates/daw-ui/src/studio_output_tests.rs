// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;
use daw_engine::{OutputLoss, driver::JackRoute};

fn peers(names: [&str; 2]) -> Vec<Vec<String>> {
    names.map(|name| vec![name.to_owned()]).to_vec()
}

fn bridge() -> Vec<Vec<String>> {
    peers(["Bridge:send_FL", "Bridge:send_FR"])
}

/// A JACK server with the bridge's ports, where Rusty's two outputs are linked
/// to `links`.
fn server(links: &[Vec<String>], bridge_is_there: bool) -> JackGraph {
    let mut ports = serde_json::Map::new();
    for (index, links) in links.iter().enumerate() {
        ports.insert(format!("saved:in_{index}"), serde_json::json!(links));
    }
    if bridge_is_there {
        for port in bridge().concat() {
            ports.insert(port, serde_json::json!([]));
        }
    }
    serde_json::from_value(serde_json::json!({
        "sample_rate": 48_000, "ports": ports, "stereo_destination": null,
    }))
    .unwrap()
}

/// A song that is stopped, with its silent output posing as one on JACK.
fn parked_on_jack(links: &[Vec<String>]) -> (Studio, JackRoute) {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.backend = Backend::Alsa;
    studio.settings.alsa_output = None;
    studio.warm_output_once();
    let route = JackRoute::from_channel_peers(links);
    let parked = studio.parked_driver.as_mut().expect("private ALSA output");
    let links = Some(route.clone());
    parked
        .driver
        .pretend(Backend::Jack, "JACK Output", "output", links);
    studio.backend = Backend::Jack;
    (studio, route)
}

/// What Play asks for. True when it got the parked stream again.
fn play_reuses(studio: &mut Studio, server: JackGraph) -> bool {
    let parked = Arc::clone(studio.current_audio_driver().unwrap().telemetry());
    let graph = studio.compiled_graph().unwrap();
    let config = studio.driver_config();
    let acquired = studio.acquire_driver(graph, &config, Some(server));
    acquired.is_ok_and(|driver| Arc::ptr_eq(driver.telemetry(), &parked))
}

#[test]
fn a_parked_jack_stream_whose_port_was_replaced_is_not_reused() {
    let (mut studio, _) = parked_on_jack(&bridge());
    assert!(play_reuses(&mut studio, server(&bridge(), true)));

    // The cable was pulled and came back: the port is there, the links are not.
    let (mut studio, route) = parked_on_jack(&bridge());
    assert!(!play_reuses(&mut studio, server(&[vec![], vec![]], true)));
    let restore = studio.audio_health.jack_output_to_restore.as_ref();
    assert!(restore.is_some_and(|restore| restore.same_stream(&route)));

    // Still away: the probe says so, and nothing is linked elsewhere.
    let (mut studio, _) = parked_on_jack(&bridge());
    assert!(play_reuses(&mut studio, server(&[vec![], vec![]], false)));
    assert!(studio.audio_health.jack_output_to_restore.is_none());
}

/// Opened while JACK had nowhere to play. A new stream links itself to what has
/// come since. Links made by hand meanwhile are kept.
#[test]
fn a_parked_jack_stream_that_never_had_a_port_is_opened_again() {
    let nothing = [vec![], vec![]];
    let (mut studio, _) = parked_on_jack(&nothing);
    assert!(!play_reuses(&mut studio, server(&nothing, true)));
    assert!(studio.audio_health.jack_output_to_restore.is_none());

    let (mut studio, _) = parked_on_jack(&nothing);
    assert!(play_reuses(&mut studio, server(&bridge(), true)));
}

/// What the regular look at the JACK server finds, and what follows from it.
fn look_at(studio: &mut Studio, server: &JackGraph) {
    let driver = studio.current_audio_driver().unwrap();
    let route = driver.info().jack_route.as_ref().unwrap();
    let links = jack_links(route, server, !studio.playing);
    let output_links = Some((Arc::clone(driver.telemetry()), links));
    studio.apply_device_probe(DeviceProbe {
        output_links,
        ..DeviceProbe::default()
    });
    studio.poll_audio_health(&egui::Context::default());
}

#[test]
fn links_made_by_hand_while_stopped_are_kept() {
    let hand = peers(["Speakers:in_1", "Speakers:in_2"]);
    let (mut studio, route) = parked_on_jack(&bridge());
    assert!(play_reuses(&mut studio, server(&hand, true)));
    assert!(studio.audio_health.jack_output_to_restore.is_none());
    // The check during playback goes by the new links.
    assert!(route.connected(&server(&hand, true)));
    assert_eq!(route.peer_clients(), ["Speakers"]);

    // With Settings open or a keyboard connected Rusty looks while he patches:
    // the cord is out, then it is in elsewhere.
    let (mut studio, route) = parked_on_jack(&bridge());
    look_at(&mut studio, &server(&[vec![], vec![]], true));
    assert!(studio.current_audio_driver().is_some(), "the stream closed");
    assert_eq!(
        studio.status,
        "the link to \"Bridge\" is cut. play links it again."
    );
    look_at(&mut studio, &server(&hand, true));
    assert_eq!(studio.status, "ready", "the link is not cut any more");
    assert_eq!(route.peer_clients(), ["Speakers"]);
    assert!(play_reuses(&mut studio, server(&hand, true)));
}

#[test]
fn a_cord_taken_out_while_playing_is_not_called_a_port_that_left() {
    let (mut studio, _) = parked_on_jack(&bridge());
    studio.playing = true;
    look_at(&mut studio, &server(&[vec![], vec![]], true));
    assert!(!studio.playing);
    let words = [
        "the link to \"Bridge\" was cut. playback stopped.",
        "",
        "next: press play. that links it again.",
    ];
    assert_eq!(studio.loss_notice_text().unwrap(), words);
    studio.apply_device_probe(DeviceProbe {
        returned_output: Some(cpal::DeviceId::new(cpal::HostId::Jack, "output")),
        ..DeviceProbe::default()
    });
    assert_eq!(studio.loss_notice_text().unwrap(), words);
    assert_eq!(studio.status, "press play to link \"Bridge\" again.");
}

#[test]
fn of_two_outputs_only_the_one_that_left_is_named() {
    let both = [
        vec!["Bridge:send_FL".into(), "HDMI:l".into()],
        vec!["Bridge:send_FR".into(), "HDMI:r".into()],
    ];
    let (mut studio, _) = parked_on_jack(&both);
    studio.playing = true;
    look_at(&mut studio, &server(&bridge(), true));
    let headline = "\"HDMI\" left JACK. playback stopped.";
    assert_eq!(studio.loss_notice_text().unwrap()[0], headline);
}

#[test]
fn a_port_that_left_jack_is_named_wherever_rusty_speaks_of_it() {
    let (mut studio, _) = parked_on_jack(&bridge());
    look_at(&mut studio, &server(&[vec![], vec![]], false));
    let headline = "\"Bridge\" left JACK. playback stopped.";
    assert_eq!(studio.loss_notice_text().unwrap()[0], headline);
    assert_eq!(studio.error.as_deref(), Some(headline));

    let graph = studio.compiled_graph().unwrap();
    let config = studio.driver_config();
    let too_early = studio.acquire_driver(graph, &config, None).err();
    assert_eq!(
        too_early.as_deref(),
        Some("Bridge is not ready yet. press play when it is, or choose another output.")
    );

    studio.error = too_early;
    let lost = studio.audio_health.lost_device.clone();
    let comes_back = |studio: &mut Studio| {
        studio.audio_health.lost_device = lost.clone();
        studio.apply_device_probe(DeviceProbe {
            returned_output: lost.as_ref().and_then(|lost| lost.id.clone()),
            ..DeviceProbe::default()
        });
        assert!(studio.audio_health.lost_device.is_none());
        studio.status.clone()
    };
    assert_eq!(comes_back(&mut studio), "\"Bridge\" is back. press play.");
    assert_eq!(studio.error, None, "what the early Play was told is over");
    // Play does not help with a port that leaves over and over.
    studio.note_jack_loss("Bridge".into(), OutputLoss::LinkLost, false, Instant::now());
    assert_eq!(comes_back(&mut studio), "\"Bridge\" is back for now.");
}

#[test]
fn the_output_menu_says_before_the_click_that_alsa_silences_other_programs() {
    let menu = |output: Option<&str>| {
        let ctx = eg_test_context();
        let mut studio = Studio::with_sample_rate(48_000);
        studio.backend = Backend::PulseAudio;
        studio.settings.alsa_output = output.map(|id| cpal::DeviceId::new(cpal::HostId::Alsa, id));
        let rows = |output: egui::FullOutput| -> Vec<(String, Pos2)> {
            let text = |shape: &egui::epaint::ClippedShape| match &shape.shape {
                egui::Shape::Text(text) => Some((
                    text.galley.text().to_owned(),
                    text.pos + text.galley.rect.center().to_vec2(),
                )),
                _ => None,
            };
            output.shapes.iter().filter_map(text).collect()
        };
        top_bar_frame(&ctx, &mut studio, vec![]);
        let closed = rows(top_bar_frame(&ctx, &mut studio, vec![]));
        let (_, output) = closed.iter().find(|(text, _)| text == "PULSE").unwrap();
        top_bar_click(&ctx, &mut studio, *output);
        top_bar_frame(&ctx, &mut studio, vec![]);
        let open = top_bar_frame(&ctx, &mut studio, vec![]);
        // The line makes the menu taller. Its last row is still shown whole.
        let last_row = |shape: &egui::epaint::ClippedShape| match &shape.shape {
            egui::Shape::Text(text) if text.galley.text() == "pipewire / jack" => {
                let row = text.galley.rect.translate(text.pos.to_vec2());
                Some(shape.clip_rect.contains_rect(row))
            }
            _ => None,
        };
        assert_eq!(open.shapes.iter().find_map(last_row), Some(true));
        let mut open = rows(open);
        open.sort_by(|(_, a), (_, b)| a.y.total_cmp(&b.y));
        let names = open.into_iter().map(|(text, _)| text);
        names
            .skip_while(|text| text != "alsa · low latency")
            .filter(|text| text.contains(" · ") || text.starts_with("alsa: "))
            .take(2)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        menu(Some("sysdefault:CARD=A6,DEV=0")),
        [
            "alsa · low latency",
            "alsa: only for a sound card that no other program uses."
        ]
    );
    // ALSA's own default goes through the sound server and takes no card.
    assert_eq!(menu(None), ["alsa · low latency", "pulseaudio · buffered"]);
}

#[test]
fn the_status_line_says_that_the_card_is_rustys() {
    let line = |id: &str| {
        let ctx = eg_test_context();
        let (mut studio, _) = parked_on_jack(&bridge());
        let mut parked = studio.parked_driver.take().unwrap();
        parked
            .driver
            .pretend(Backend::Alsa, "AIR 192 6, USB Audio", id, None);
        studio.backend = Backend::Alsa;
        studio.driver = Some(parked.driver);
        studio.playing = true;
        studio.status = "playing through Alsa".into();
        let input = || egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(980.0, 640.0))),
            ..Default::default()
        };
        let _ = ctx.run(input(), |ctx| studio.status_bar(ctx));
        let shown = ctx.run(input(), |ctx| studio.status_bar(ctx));
        shown.shapes.iter().find_map(|shape| match &shape.shape {
            egui::Shape::Text(text)
                if text.galley.text() == "AIR 192 6 belongs to rusty while alsa is on." =>
            {
                Some(text.pos.x + text.galley.rect.right())
            }
            _ => None,
        })
    };
    let right = line("sysdefault:CARD=A6,DEV=0").expect("the words are missing");
    assert!(right < 980.0, "cut off in his window: {right}");
    // ALSA's own default goes through the sound server and takes no card.
    assert_eq!(line("default"), None);
}

/// Every state of the links: those Rusty plays through (all, some or none
/// there), others beside them (none, added before, or moved), stopped and
/// playing, with the missing port there or away.
#[test]
fn every_state_of_the_links_has_one_answer() {
    let links = |names: &str| -> Vec<Vec<String>> {
        ["l", "r"]
            .map(|side| {
                names
                    .split_whitespace()
                    .map(move |name| format!("{name}:{side}"))
            })
            .map(Iterator::collect)
            .to_vec()
    };
    let server = |linked: &str, there: &str| -> JackGraph {
        let mut ports = serde_json::Map::new();
        for (index, peers) in links(linked).into_iter().enumerate() {
            ports.insert(format!("saved:in_{index}"), serde_json::json!(peers));
        }
        for port in links(there).concat() {
            ports.insert(port, serde_json::json!([]));
        }
        serde_json::from_value(serde_json::json!({
            "sample_rate": 48_000, "ports": ports, "stereo_destination": null,
        }))
        .unwrap()
    };
    let answer = |links: JackLinks| match links {
        JackLinks::Hold => "holds".to_owned(),
        JackLinks::Moved(line) => line,
        JackLinks::Loose(clients) => format!("link {clients} again"),
        JackLinks::Broken(OutputLoss::LinkLost, clients) => format!("{clients} left"),
        JackLinks::Broken(_, clients) => format!("{clients} cut"),
    };
    for (route, seen, now, there, stopped, playing) in [
        // All there.
        ("A", "A", "A", "A R", "holds", "holds"),
        ("A", "A", "A R", "A R", "holds", "holds"),
        ("A", "A R", "A", "A", "holds", "holds"),
        // None there.
        ("A", "A", "", "A", "link A again", "A cut"),
        ("A", "A", "", "", "A left", "A left"),
        ("A", "A R", "R", "A R", "link A again", "A cut"),
        ("A", "A R", "R", "R", "A left", "A left"),
        (
            "A",
            "A",
            "R",
            "A R",
            "playing to \"R\", no longer to \"A\".",
            "A cut",
        ),
        (
            "A",
            "A",
            "R",
            "R",
            "playing to \"R\", no longer to \"A\".",
            "A left",
        ),
        // Some there.
        ("A B", "A B", "A", "A B", "link B again", "B cut"),
        ("A B", "A B", "A", "A", "B left", "B left"),
        ("A B", "A B R", "A R", "A B R", "link B again", "B cut"),
        ("A B", "A B R", "A R", "A R", "B left", "B left"),
        (
            "A B",
            "A B",
            "A R",
            "A B R",
            "playing to \"A, R\", no longer to \"B\".",
            "B cut",
        ),
        (
            "A B",
            "A B",
            "A R",
            "A R",
            "playing to \"A, R\", no longer to \"B\".",
            "B left",
        ),
    ] {
        for (stands, expected) in [(true, stopped), (false, playing)] {
            let peers = JackRoute::from_channel_peers(&links(route));
            let before = jack_links(&peers, &server(seen, "A B R"), false);
            assert!(matches!(before, JackLinks::Hold));
            let found = answer(jack_links(&peers, &server(now, there), stands));
            assert_eq!(
                found, expected,
                "{route} {seen} {now} {there} stopped {stands}"
            );
            if expected.starts_with("playing to") {
                let again = jack_links(&peers, &server(now, there), false);
                assert!(matches!(again, JackLinks::Hold), "the check would stop it");
            }
        }
    }
}

/// A recorder was added beside the output by hand. Then the output's port was
/// replaced while nothing played.
#[test]
fn an_added_output_does_not_hide_a_replaced_port() {
    let (mut studio, _) = parked_on_jack(&bridge());
    let both = [
        vec!["Bridge:send_FL".into(), "Rec:l".into()],
        vec!["Bridge:send_FR".into(), "Rec:r".into()],
    ];
    look_at(&mut studio, &server(&both, true));
    let only_rec = peers(["Rec:l", "Rec:r"]);
    assert!(!play_reuses(&mut studio, server(&only_rec, true)));
    assert!(studio.audio_health.jack_output_to_restore.is_some());
}

#[test]
fn play_says_where_the_sound_goes_after_a_cord_was_moved() {
    let hand = peers(["Speakers:in_1", "Speakers:in_2"]);
    let (mut studio, _) = parked_on_jack(&bridge());
    look_at(&mut studio, &server(&[vec![], vec![]], true));
    assert!(play_reuses(&mut studio, server(&hand, true)));
    let line = "playing to \"Speakers\", no longer to \"Bridge\".";
    assert_eq!(studio.status, line);
    assert_eq!(studio.audio_health.jack_line.as_deref(), Some(line));
}

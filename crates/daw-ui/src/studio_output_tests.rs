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
    parked.driver.pretend_jack(route.clone());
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

#[test]
fn a_port_that_left_jack_is_named_wherever_rusty_speaks_of_it() {
    let (mut studio, _) = parked_on_jack(&bridge());
    let output = Arc::clone(studio.current_audio_driver().unwrap().telemetry());
    output.health.lose_output(OutputLoss::LinkLost);
    studio.poll_audio_health(&egui::Context::default());
    let headline = "\"Bridge\" left JACK. playback stopped.";
    assert_eq!(studio.loss_notice_text().unwrap()[0], headline);
    assert_eq!(studio.error.as_deref(), Some(headline));

    let graph = studio.compiled_graph().unwrap();
    let config = studio.driver_config();
    let too_early = studio.acquire_driver(graph, &config, None).err();
    assert_eq!(
        too_early.as_deref(),
        Some("Bridge is not back yet. press play when it is, or choose another output.")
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
            .filter(|text| text.contains(" · ") || text.contains("silent"))
            .take(2)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        menu(Some("sysdefault:CARD=A6,DEV=0")),
        [
            "alsa · low latency",
            "alsa: other programs go silent while it is on."
        ]
    );
    // ALSA's own default goes through the sound server and takes no card.
    assert_eq!(menu(None), ["alsa · low latency", "pulseaudio · buffered"]);
}

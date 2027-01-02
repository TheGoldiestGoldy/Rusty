// SPDX-License-Identifier: GPL-3.0-or-later
//! Live graph swaps with running plug-ins: an edit that changes nothing that
//! is heard leaves every sample as it was without the edit.
use daw_engine::{
    EngineCommand, GraphBuilder, NodeSpec, Source, StereoFrame, create_engine,
    effects::BUILTIN_KEY_SLOTS,
    live_plugin::{
        LIVE_BLOCK, LivePluginEffect, LivePluginWorker, PluginTiming, SHARED_LIVE_DELAY_BLOCKS,
        live_plugin_pair,
    },
};
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

const DELAY: usize = SHARED_LIVE_DELAY_BLOCKS * LIVE_BLOCK;
const CALLBACKS: usize = 40;
const SWAP_AT: usize = 20;
const MASTER: u32 = 10;

/// White noise: a shift, a hole or a held value cannot pass for it.
fn noise(frame: u64, seed: u64) -> f32 {
    let mut x = (frame + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ seed;
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    ((x ^ (x >> 31)) >> 40) as f32 / (1_u64 << 24) as f32 - 0.5
}

fn noise_source(seed: u64) -> Source {
    Source::Samples {
        frames: (0..48_000)
            .map(|frame| {
                let value = noise(frame, seed);
                StereoFrame {
                    left: value,
                    right: value,
                }
            })
            .collect::<Vec<_>>()
            .into(),
        start_frame: 0,
    }
}

/// The worker halves and miss counters of one built project. The swapped-in
/// build's are dropped: it adopts the running plug-ins.
#[derive(Default)]
struct Plugins {
    workers: Vec<LivePluginWorker>,
    missed: Vec<Arc<AtomicU64>>,
}

impl Plugins {
    fn add(&mut self, key: u64) -> LivePluginEffect {
        let (mut effect, worker) = live_plugin_pair();
        effect.set_bridge_delay_blocks(SHARED_LIVE_DELAY_BLOCKS);
        effect.set_runtime_key(key);
        self.missed.push(effect.missed_counter());
        self.workers.push(worker);
        effect
    }

    fn insert(&mut self, node: &mut NodeSpec, key: u64) {
        let effect = self.add(key);
        node.latency_samples += DELAY;
        node.effects.add_live(effect);
    }

    /// Each plug-in halves its input, adds a quarter of its key and a sound of
    /// its own, and reports `latency`.
    fn serve(&mut self, latency: u32) {
        for (plugin, worker) in self.workers.iter_mut().enumerate() {
            while let Some(mut block) = worker.recv() {
                let first = block.sequence * LIVE_BLOCK as u64;
                for (index, frame) in block.frames.iter_mut().enumerate() {
                    let own = 0.25 * noise(first + index as u64, 100 + plugin as u64);
                    let key = block.sidechain[index];
                    frame.left = 0.5 * frame.left + 0.25 * key.left + own;
                    frame.right = 0.5 * frame.right + 0.25 * key.right + own;
                }
                block.timing = Some(PluginTiming { latency, tail: 0 });
                assert!(worker.send(block));
            }
        }
    }
}

/// `CALLBACKS` callbacks of `frames`. With `swap`, the same project is built
/// again and swapped in live halfway, as after an edit.
fn render(
    project: fn(&mut GraphBuilder, &mut Plugins),
    frames: usize,
    latency: u32,
    swap: bool,
) -> Vec<f32> {
    let build = || {
        let mut builder = GraphBuilder::new(48_000);
        let mut plugins = Plugins::default();
        project(&mut builder, &mut plugins);
        builder.add_node(NodeSpec::master(MASTER));
        (builder.build().unwrap(), plugins)
    };
    let (graph, mut plugins) = build();
    let (mut controller, mut engine) = create_engine(graph);
    controller.immediate(EngineCommand::Play).unwrap();
    let mut output = Vec::new();
    let mut data = vec![0.0; frames * 2];
    for callback in 0..CALLBACKS {
        if swap && callback == SWAP_AT {
            assert!(controller.replace_graph_live(build().0, 1).is_ok());
        }
        engine.note_device_callback(frames);
        engine.process_interleaved(&mut data, 2);
        output.extend_from_slice(&data);
        plugins.serve(latency);
    }
    for missed in &plugins.missed {
        assert_eq!(missed.load(Ordering::Relaxed), 0);
    }
    output
}

fn assert_swap_is_unheard(
    project: fn(&mut GraphBuilder, &mut Plugins),
    frames: usize,
    latency: u32,
) {
    let unswapped = render(project, frames, latency, false);
    let swapped = render(project, frames, latency, true);
    let swap = SWAP_AT * frames * 2;
    assert!(
        unswapped[swap..swap + 2 * DELAY]
            .iter()
            .any(|sample| sample.abs() > 0.01),
        "there is sound to lose at the swap"
    );
    let differing: Vec<usize> = (0..unswapped.len())
        .filter(|&n| (unswapped[n] - swapped[n]).abs() > 1e-6)
        .map(|n| n / 2)
        .collect();
    assert!(
        differing.is_empty(),
        "{} samples differ, from frame {:?} to {:?}; the swap is at {}",
        differing.len(),
        differing.first(),
        differing.last(),
        swap / 2
    );
}

/// A plug-in channel that is not heard, beside a plain one that is.
fn plain_channel_beside_a_plugin(builder: &mut GraphBuilder, plugins: &mut Plugins) {
    let mut bridged = NodeSpec::audio(1, noise_source(1));
    plugins.insert(&mut bridged, 7);
    builder
        .add_node(bridged)
        .add_node(NodeSpec::audio(2, noise_source(2)))
        .route(1, MASTER, 0.0)
        .route(2, MASTER, 0.5);
}

#[test]
fn a_live_swap_keeps_other_channels_in_time() {
    assert_swap_is_unheard(plain_channel_beside_a_plugin, 512, 0);
}

#[test]
fn a_live_swap_with_short_callbacks_keeps_other_channels_in_time() {
    assert_swap_is_unheard(plain_channel_beside_a_plugin, 256, 0);
}

#[test]
fn a_live_swap_keeps_other_channels_in_time_after_a_plugin_reports_a_new_delay() {
    assert_swap_is_unheard(plain_channel_beside_a_plugin, 256, 64);
}

fn insert(builder: &mut GraphBuilder, plugins: &mut Plugins) {
    let mut node = NodeSpec::audio(1, noise_source(1));
    plugins.insert(&mut node, 7);
    builder.add_node(node).route(1, MASTER, 0.5);
}

fn two_inserts_in_a_row(builder: &mut GraphBuilder, plugins: &mut Plugins) {
    let mut node = NodeSpec::audio(1, noise_source(1));
    plugins.insert(&mut node, 7);
    plugins.insert(&mut node, 8);
    builder.add_node(node).route(1, MASTER, 0.5);
}

fn plugin_on_a_group(builder: &mut GraphBuilder, plugins: &mut Plugins) {
    let mut group = NodeSpec::returns(2);
    plugins.insert(&mut group, 7);
    builder
        .add_node(NodeSpec::audio(1, noise_source(1)))
        .add_node(group)
        .route(1, 2, 1.0)
        .route(2, MASTER, 0.5);
}

fn keyed_insert(builder: &mut GraphBuilder, plugins: &mut Plugins) {
    let mut effect = plugins.add(7);
    effect.set_sidechain_slot(BUILTIN_KEY_SLOTS);
    let mut node = NodeSpec::audio(1, noise_source(1));
    node.latency_samples = DELAY;
    node.effects.add_live(effect);
    builder
        .add_node(node)
        .add_node(NodeSpec::audio(2, noise_source(2)))
        .route(1, MASTER, 0.5)
        .route(2, MASTER, 0.0)
        .sidechain_slot(2, 1, BUILTIN_KEY_SLOTS);
}

fn instrument(builder: &mut GraphBuilder, plugins: &mut Plugins) {
    let mut node = NodeSpec::audio(1, Source::Silence);
    node.latency_samples = DELAY;
    node.effects.set_input_instrument(plugins.add(7), DELAY);
    builder.add_node(node).route(1, MASTER, 0.5);
}

#[test]
fn a_live_swap_keeps_a_plugin_sounding() {
    assert_swap_is_unheard(insert, 256, 0);
}

#[test]
fn a_live_swap_keeps_two_plugins_in_a_row_sounding() {
    assert_swap_is_unheard(two_inserts_in_a_row, 256, 0);
}

#[test]
fn a_live_swap_keeps_a_plugin_on_a_group_sounding() {
    assert_swap_is_unheard(plugin_on_a_group, 256, 0);
}

#[test]
fn a_live_swap_keeps_a_keyed_plugin_sounding() {
    assert_swap_is_unheard(keyed_insert, 256, 0);
}

#[test]
fn a_live_swap_keeps_an_instrument_plugin_sounding() {
    assert_swap_is_unheard(instrument, 256, 0);
}

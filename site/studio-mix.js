// SPDX-License-Identifier: GPL-3.0-or-later
import { TRACKS } from "./studio-model.js";

function button(text, press) {
  const key = document.createElement("button");
  key.type = "button";
  key.className = "key";
  key.textContent = text;
  key.addEventListener("click", press);
  return key;
}

export class StudioMix {
  constructor() {
    this.fx = window.rustySiteFx;
    this.tracks = new Map(TRACKS.map((id) => [id, {
      id, devices: {}, bypass: false, reductions: {},
    }]));
  }

  async connect(context) {
    if (!this.context) {
      this.context = context;
      this.bus = context.createGain();
      const guard = context.createDynamicsCompressor();
      for (const [name, value] of Object.entries({
        threshold: -6, knee: 0, ratio: 20, attack: 0.002, release: 0.12,
      })) guard[name].value = value;
      this.output = context.createGain();
      this.output.gain.value = 0.8;
      this.scope = context.createAnalyser();
      this.scope.fftSize = 1024;
      this.bus.connect(guard).connect(this.output).connect(context.destination);
      this.output.connect(this.scope);
      for (const track of this.tracks.values()) {
        track.input = context.createGain();
        track.input.connect(this.bus);
      }
    }
    this.building ??= this.buildStrips(context).catch(() => {
      this.building = null;
      return false;
    });
    this.available = await this.building;
    return this.available;
  }

  async buildStrips(context) {
    await this.fx.loadWorklet(context);
    const fresh = new Map();
    try {
      for (const id of TRACKS) {
        const node = new AudioWorkletNode(context, "rusty-strip", {
          outputChannelCount: [2], processorOptions: { aligned: true },
        });
        fresh.set(id, node);
      }
    } catch (error) {
      for (const node of fresh.values()) node.port.close();
      throw error;
    }
    for (const [id, node] of fresh) {
      const track = this.tracks.get(id);
      track.strip = node;
      node.port.onmessage = ({ data }) => {
        track.reductions = data;
        if (this.showing === track) this.drawMeters(track);
      };
      for (const [device, state] of Object.entries(track.devices)) this.post(track, device, state, true);
      node.port.postMessage({ bypass: track.bypass, immediate: true });
      track.input.disconnect(this.bus);
      track.input.connect(node).connect(this.bus);
    }
    if (this.map) this.sync(this.map);
    return true;
  }

  input(id) { return this.tracks.get(id).input; }

  mute(muted) {
    if (!this.output) return;
    this.output.gain.setTargetAtTime(muted ? 0 : 0.8, this.context.currentTime, 0.003);
  }

  sync(map) {
    this.map = map;
    for (const { strip } of this.tracks.values()) {
      strip?.port.postMessage({ bpm: map.bpm, bar: map.ticks / 8 });
    }
  }

  post(track, id, state, immediate = false) {
    track.strip?.port.postMessage({ id, values: state.values, on: state.on, immediate });
  }

  drawMeters(track) {
    for (const id of ["comp", "limiter"]) track.devices[id]?.reduction(track.reductions[id] ?? 0);
  }

  hideEditor() { this.showing = null; }

  mount(id, container) {
    const track = this.tracks.get(id);
    track.panel ||= this.createPanel(track);
    this.showing = track;
    if (container.firstElementChild !== track.panel) container.replaceChildren(track.panel);
    this.drawMeters(track);
  }

  createPanel(track) {
    const panel = document.createElement("div");
    panel.className = "studio-fx-panel";
    const tabs = document.createElement("div");
    tabs.className = "studio-fx-tabs";
    tabs.setAttribute("role", "group");
    tabs.setAttribute("aria-label", "Effects on " + track.id);
    const deviceArea = document.createElement("div");
    deviceArea.className = "studio-fx-device";
    const moods = document.createElement("div");
    moods.className = "studio-fx-moods";
    const keys = new Map();
    const hosts = new Map();
    const select = (id) => {
      deviceArea.replaceChildren(hosts.get(id));
      for (const [key, element] of keys) element.setAttribute("aria-pressed", String(key === id));
    };
    for (const id of this.fx.order) {
      const host = document.createElement("div");
      host.dataset.trackEffect = id;
      const key = button(id, () => select(id));
      key.dataset.effect = id;
      const device = this.fx.makeDevice(host, id, (key, state) => {
        keys.get(key).classList.toggle("effect-on", state.on);
        this.post(track, key, state);
      });
      Object.assign(device.values, this.fx.moods.warm[id]);
      device.on = false;
      device.paint();
      track.devices[id] = device;
      hosts.set(id, host);
      keys.set(id, key);
      tabs.append(key);
    }
    const bypass = button("bypass track", () => {
      track.bypass = !track.bypass;
      bypass.setAttribute("aria-pressed", String(track.bypass));
      track.strip?.port.postMessage({ bypass: track.bypass });
    });
    bypass.setAttribute("aria-pressed", "false");
    moods.append(bypass);
    const picker = document.createElement("select");
    picker.setAttribute("aria-label", "Track effect mood");
    picker.add(new Option("mood", ""));
    for (const name of Object.keys(this.fx.moods)) picker.add(new Option(name, name));
    picker.addEventListener("change", () => {
      if (!picker.value) return;
      for (const id of this.fx.order) {
        track.devices[id].on = true;
        track.devices[id].go(this.fx.moods[picker.value][id]);
      }
    });
    moods.append(picker);
    panel.append(tabs, moods, deviceArea);
    select(this.fx.order[0]);
    return panel;
  }
}

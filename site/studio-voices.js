// SPDX-License-Identifier: GPL-3.0-or-later
import { TRACKS } from "./studio-model.js";

const DEFAULT_PRESETS = {
  ladder: "walnut bass", june: "Velvet Dusk", tines: "1977 Original", epiano: "Mellow",
  piano: "Dark Piano", syn: "5th Sweep Pad", fm: "Soft Chimes",
};
export const INSTRUMENT_NAMES = {
  ladder: "LDR-3", june: "JUNE-6", tines: "Tines 73", epiano: "EPN-1",
  piano: "PNO-1", syn: "SYN-1", fm: "FM-1",
};

export class StudioVoices {
  constructor(mix, onError) {
    this.mix = mix;
    this.onError = onError;
    this.parts = new Map(TRACKS.slice(1).map((id, i) => [id, {
      instrument: ["ladder", "june", "tines"][i], preset: null, overrides: {},
      live: null, song: null, loading: {}, generation: 0,
    }]));
  }

  load() {
    if (window.rustyStudioInstruments) return Promise.resolve(window.rustyStudioInstruments);
    this.catalogJob ??= new Promise((resolve, reject) => {
      const script = document.createElement("script");
      script.src = new URL("studio-instruments.js?v=studio-1", import.meta.url);
      script.onload = () => {
        script.remove();
        if (window.rustyStudioInstruments) resolve(window.rustyStudioInstruments);
        else reject(new Error("Instrument catalog unavailable"));
      };
      script.onerror = () => {
        script.remove();
        reject(new Error("Instrument catalog unavailable"));
      };
      document.head.append(script);
    }).catch((error) => { this.catalogJob = null; throw error; });
    return this.catalogJob;
  }

  part(id) { return this.parts.get(id); }

  spec(id) {
    return window.rustyStudioInstruments?.catalog.find(({ id: instrument }) => instrument === this.part(id).instrument);
  }

  preset(id) {
    const current = this.part(id);
    const list = this.spec(id)?.presets ?? [];
    return list.find((entry) => entry.id === current.preset) ??
      list.find((entry) => entry.label === DEFAULT_PRESETS[current.instrument]) ?? list[0];
  }

  configure(id, instrument, preset = null) {
    const part = this.part(id);
    if (part.instrument === instrument && (part.preset === preset || this.preset(id)?.id === preset)) return;
    this.dispose(id);
    part.instrument = instrument;
    part.preset = preset;
    part.overrides = {};
  }

  dispose(id) {
    const part = this.part(id);
    part.generation++;
    for (const role of ["live", "song"]) {
      part[role]?.dispose();
      part[role] = null;
    }
    part.loading = {};
  }

  params(id, key, value, time) {
    const part = this.part(id);
    part.overrides[key] = value;
    part.live?.setParam(key, value, time);
    part.song?.setParam(key, value, time);
  }

  async prepare(id, role, context) {
    const part = this.part(id);
    if (part[role]) return part[role];
    if (part.loading[role]) return part.loading[role];
    const generation = part.generation;
    part.loading[role] = (async () => {
      const engine = await this.load();
      if (generation !== part.generation) return null;
      const preset = this.preset(id);
      if (!preset) throw new Error("Preset unavailable");
      let voice;
      voice = await engine.create(context, this.mix.input(id), part.instrument, preset.id, {
        onError: (error) => {
          if (!voice || part[role] !== voice) return;
          if (error.code === "engine") {
            part[role] = null;
            voice.dispose();
          }
          this.onError?.(id, error);
        },
      });
      if (generation !== part.generation) {
        voice.dispose();
        return null;
      }
      for (const [key, value] of Object.entries(part.overrides)) voice.setParam(key, value, context.currentTime);
      part[role] = voice;
      return voice;
    })().finally(() => {
      if (generation === part.generation) delete part.loading[role];
    });
    return part.loading[role];
  }

  hush(time, role = null) {
    for (const part of this.parts.values()) {
      if (role !== "song") part.live?.allNotesOff(time);
      if (role !== "live") part.song?.allNotesOff(time);
    }
  }
}

// User settings: defaults, persistence and the settings dialog.
import { listDevices } from "./api";
import { readStore, writeStore } from "./store";
import { el } from "./widgets";

export interface Settings {
  // Audio
  device: string | null;
  routing: "auto" | "outputs34" | "split" | "off";
  // Decks
  pitchRange: number;
  hotcuePlays: boolean;
  loadLock: boolean;
  motorStart: number;
  motorStop: number;
  scratchSens: number;
  nudge: number;
  timeMode: "remaining" | "elapsed";
  // Display
  uiScale: number;
  waveZoom: number;
  waveSize: "s" | "m" | "l";
  showGrid: boolean;
  colorA: string;
  colorB: string;
  bottomLayout: "tabs" | "split";
  bottomSize: "s" | "m" | "l";
  showKeyHints: boolean;
  // Mixer
  xfCurve: "smooth" | "dipless" | "scratch";
  eqKill: boolean;
}

export const DEFAULTS: Settings = {
  device: null,
  routing: "auto",
  pitchRange: 8,
  hotcuePlays: true,
  loadLock: true,
  motorStart: 0.008,
  motorStop: 0.008,
  scratchSens: 1,
  nudge: 4,
  timeMode: "remaining",
  uiScale: 1,
  waveZoom: 7,
  waveSize: "m",
  showGrid: true,
  colorA: "#2fd6c3",
  colorB: "#ff9f2e",
  bottomLayout: "tabs",
  bottomSize: "m",
  showKeyHints: true,
  xfCurve: "smooth",
  eqKill: true,
};

/** Live settings object; modules read it directly. */
export const settings: Settings = { ...DEFAULTS };

type Listener = (key: keyof Settings) => void;
const listeners: Listener[] = [];
export const onSettingChange = (fn: Listener) => listeners.push(fn);

export async function loadSettings() {
  Object.assign(settings, await readStore("settings", DEFAULTS));
  // Migrate the audio device chosen in the first build.
  const old = localStorage.getItem("opendeck.audio");
  if (old) {
    const o = JSON.parse(old);
    if (o.device) settings.device = o.device;
    localStorage.removeItem("opendeck.audio");
    saveSettings();
  }
}

export function setSetting<K extends keyof Settings>(key: K, value: Settings[K]) {
  if (settings[key] === value) return;
  settings[key] = value;
  saveSettings();
  listeners.forEach((fn) => fn(key));
}

const saveSettings = () => writeStore("settings", settings);

// ---------- dialog ----------

type Opt = [value: string, label: string];
interface Field {
  key: keyof Settings;
  label: string;
  hint?: string;
  kind: "select" | "toggle" | "range" | "color";
  options?: Opt[] | (() => Promise<Opt[]>);
  min?: number;
  max?: number;
  step?: number;
  fmt?: (v: number) => string;
}

const ms = (v: number) => (v < 0.02 ? "Instant" : `${Math.round(v * 1000)} ms`);

const SECTIONS: { title: string; fields: Field[] }[] = [
  {
    title: "Audio",
    fields: [
      {
        key: "device", label: "Output device", kind: "select",
        hint: "Pick your DJ controller (e.g. DDJ-FLX2) or sound card.",
        options: async () => [["", "System default"], ...(await listDevices()).map((d) => [d.name, `${d.name} (${d.channels} ch, ${d.sample_rate / 1000} kHz)`] as Opt)],
      },
      {
        key: "routing", label: "Headphones (cue)", kind: "select",
        hint: "Controllers with a built-in sound card send headphones on outputs 3/4.",
        options: [["auto", "Automatic"], ["outputs34", "Outputs 3/4 (DJ controller)"], ["split", "Split: master left / cue right"], ["off", "Off"]],
      },
    ],
  },
  {
    title: "Decks",
    fields: [
      { key: "pitchRange", label: "Default pitch range", kind: "select", options: [["8", "±8%"], ["16", "±16%"], ["50", "±50%"]] },
      { key: "nudge", label: "Nudge amount", kind: "select", options: [["2", "2%"], ["4", "4%"], ["8", "8%"]] },
      { key: "hotcuePlays", label: "Hot cue starts playback when paused", kind: "toggle" },
      { key: "loadLock", label: "Block loading onto a playing deck", kind: "toggle", hint: "Protects you from replacing the track that is on air." },
      { key: "timeMode", label: "Time display", kind: "select", options: [["remaining", "Remaining"], ["elapsed", "Elapsed"]] },
      { key: "scratchSens", label: "Scratch sensitivity", kind: "range", min: 0.5, max: 2, step: 0.05, fmt: (v) => `${v.toFixed(2)}×` },
      { key: "motorStart", label: "Vinyl start time", kind: "range", min: 0.008, max: 1, step: 0.01, fmt: ms, hint: "How long the platter takes to reach speed when you press play." },
      { key: "motorStop", label: "Vinyl brake time", kind: "range", min: 0.008, max: 2, step: 0.01, fmt: ms, hint: "Longer values give a turntable power-down effect on pause." },
    ],
  },
  {
    title: "Mixer",
    fields: [
      { key: "xfCurve", label: "Crossfader curve", kind: "select", options: [["smooth", "Smooth (blends)"], ["dipless", "Dipless"], ["scratch", "Scratch (sharp cut)"]] },
      { key: "eqKill", label: "EQ knobs kill fully at minimum", kind: "toggle", hint: "Off: minimum is −26 dB instead of silence." },
    ],
  },
  {
    title: "Display",
    fields: [
      { key: "uiScale", label: "Interface size", kind: "select", options: [["0.8", "80%"], ["0.9", "90%"], ["1", "100%"], ["1.1", "110%"], ["1.25", "125%"]] },
      { key: "bottomLayout", label: "Tracklists & soundboard", kind: "select", options: [["tabs", "Tabs (one at a time)"], ["split", "Side by side"]] },
      { key: "bottomSize", label: "Bottom panel height", kind: "select", options: [["s", "Small"], ["m", "Medium"], ["l", "Large"]] },
      { key: "waveSize", label: "Waveform height", kind: "select", options: [["s", "Small"], ["m", "Medium"], ["l", "Large"]] },
      { key: "waveZoom", label: "Waveform zoom", kind: "range", min: 3, max: 16, step: 0.5, fmt: (v) => `${v} s visible` },
      { key: "showGrid", label: "Show beat grid", kind: "toggle" },
      { key: "showKeyHints", label: "Show keyboard hints", kind: "toggle" },
      { key: "colorA", label: "Deck A colour", kind: "color" },
      { key: "colorB", label: "Deck B colour", kind: "color" },
    ],
  },
];

export function initSettingsDialog() {
  const dlg = document.getElementById("settings") as HTMLDialogElement;
  const tabs = document.getElementById("set-tabs")!;
  const body = document.getElementById("set-body")!;
  let active = 0;

  const render = async () => {
    tabs.replaceChildren(
      ...SECTIONS.map((s, i) => {
        const b = el("button", i === active ? "on" : "", s.title);
        b.addEventListener("click", () => {
          active = i;
          render();
        });
        return b;
      }),
    );
    const rows = await Promise.all(SECTIONS[active].fields.map(fieldRow));
    body.replaceChildren(...rows);
  };

  document.getElementById("btn-settings")!.addEventListener("click", () => {
    render();
    dlg.showModal();
  });
  document.getElementById("set-close")!.addEventListener("click", () => dlg.close());
  document.getElementById("set-reset")!.addEventListener("click", () => {
    const device = settings.device;
    for (const k of Object.keys(DEFAULTS) as (keyof Settings)[]) {
      if (k !== "device") setSetting(k, DEFAULTS[k] as never);
    }
    settings.device = device;
    render();
  });
}

async function fieldRow(f: Field): Promise<HTMLElement> {
  const row = el("label", "set-row");
  const text = el("div", "set-text");
  text.append(el("div", "set-label", f.label));
  if (f.hint) text.append(el("div", "hint", f.hint));
  row.append(text);
  const cur = settings[f.key];

  if (f.kind === "toggle") {
    const t = el("input", "toggle");
    t.type = "checkbox";
    t.checked = Boolean(cur);
    t.addEventListener("change", () => setSetting(f.key, t.checked as never));
    row.append(t);
  } else if (f.kind === "select") {
    const s = el("select");
    const opts = typeof f.options === "function" ? await f.options() : f.options ?? [];
    for (const [v, l] of opts) s.add(new Option(l, v));
    s.value = cur === null ? "" : String(cur);
    s.addEventListener("change", () => {
      const v = s.value;
      const typed = typeof DEFAULTS[f.key] === "number" ? Number(v) : f.key === "device" ? v || null : v;
      setSetting(f.key, typed as never);
    });
    row.append(s);
  } else if (f.kind === "range") {
    const wrap = el("div", "set-range");
    const r = el("input");
    r.type = "range";
    r.min = String(f.min);
    r.max = String(f.max);
    r.step = String(f.step);
    r.value = String(cur);
    const out = el("span", "", f.fmt ? f.fmt(Number(cur)) : String(cur));
    r.addEventListener("input", () => {
      out.textContent = f.fmt ? f.fmt(Number(r.value)) : r.value;
      setSetting(f.key, Number(r.value) as never);
    });
    wrap.append(r, out);
    row.append(wrap);
  } else if (f.kind === "color") {
    const c = el("input");
    c.type = "color";
    c.value = String(cur);
    c.addEventListener("input", () => setSetting(f.key, c.value as never));
    row.append(c);
  }
  return row;
}

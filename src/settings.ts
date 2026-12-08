// User settings: defaults, persistence and the settings dialog.
import { listDevices } from "./api";
import { readStore, writeStore } from "./store";
import { el } from "./widgets";

export interface Settings {
  // Audio
  device: string | null;
  routing: "auto" | "outputs34" | "split" | "off";
  exclusive: boolean;
  // Decks
  pitchRange: number;
  hotcuePlays: boolean;
  loadLock: boolean;
  motorStart: number;
  motorStop: number;
  scratchSens: number;
  nudge: number;
  timeMode: "remaining" | "elapsed";
  autoGain: boolean;
  keylockDefault: boolean;
  quantizeDefault: boolean;
  slipDefault: boolean;
  padModeDefault: "cues" | "loop" | "roll" | "jump";
  // Controller
  jogTicks: number;
  jogScratchOnly: boolean;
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
  limiter: boolean;
  // Smart
  autoStems: boolean;
  stemEngine: "lite" | "neural";
  neuralCacheGB: number;
  autoCues: boolean;
  padQuant: number;
  transitionBars: number;
  autoMixStart: "outro" | "phrase" | "bar";
  autoMixStop: boolean;
}

export const DEFAULTS: Settings = {
  device: null,
  routing: "auto",
  exclusive: false,
  pitchRange: 8,
  hotcuePlays: true,
  loadLock: true,
  motorStart: 0.008,
  motorStop: 0.008,
  scratchSens: 1,
  nudge: 4,
  timeMode: "remaining",
  autoGain: true,
  keylockDefault: false,
  quantizeDefault: true,
  slipDefault: false,
  padModeDefault: "cues",
  jogTicks: 720,
  jogScratchOnly: false,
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
  limiter: true,
  autoStems: false,
  stemEngine: "lite",
  neuralCacheGB: 5,
  autoCues: true,
  padQuant: 0,
  transitionBars: 16,
  autoMixStart: "outro",
  autoMixStop: true,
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

interface Section {
  title: string;
  fields: Field[];
  /** Extra content under the fields (e.g. the MIDI learn table). */
  custom?: () => HTMLElement | Promise<HTMLElement>;
}

/** Let other modules add content to a section (avoids import cycles). */
export function addSettingsContent(title: string, render: () => HTMLElement | Promise<HTMLElement>) {
  const s = SECTIONS.find((x) => x.title === title);
  if (s) s.custom = render;
}

const SECTIONS: Section[] = [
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
      {
        key: "exclusive", label: "Exclusive mode (lowest latency)", kind: "toggle",
        hint: "About 3 ms instead of 10 ms, so jog and scratch feel tighter. Other apps go silent on this device while OpenDeck runs. Falls back to normal mode if the device is busy.",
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
      { key: "autoGain", label: "Auto-gain on load", kind: "toggle", hint: "Sets TRIM so every track plays at a similar loudness." },
      { key: "quantizeDefault", label: "Quantize on at start", kind: "toggle", hint: "Hot cues, loops and beat jumps snap to the beat grid." },
      { key: "keylockDefault", label: "Key lock on at start", kind: "toggle", hint: "Tempo changes keep the original pitch. Uses a little more CPU." },
      { key: "slipDefault", label: "Slip on at start", kind: "toggle" },
      { key: "padModeDefault", label: "Pad mode at start", kind: "select", options: [["cues", "Hot cues"], ["loop", "Auto loop"], ["roll", "Loop roll"], ["jump", "Beat jump"]] },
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
      { key: "limiter", label: "Master limiter", kind: "toggle", hint: "Catches peaks before they clip, so the master and recordings never distort. LIM lights up when it works." },
    ],
  },
  {
    title: "Smart",
    fields: [
      { key: "autoCues", label: "Automatic hot cues", kind: "toggle", hint: "Tracks without hot cues get them on Intro, Drop, Break and Outro, found from the beat grid." },
      { key: "autoStems", label: "Prepare stems on load", kind: "toggle", hint: "Splits each loaded track into vocals, drums, bass and melody in the background (10–25 s, about 3× the track's memory). Off: stems are prepared the first time you press a stem button. With AI stems this runs for minutes on every load, unless the track was prepared before." },
      { key: "stemEngine", label: "Stem quality", kind: "select", hint: "AI uses the HT-Demucs neural model: much cleaner vocals and drums, but it takes minutes per track (about real time on a fast laptop, slower on an i3) and ~1.1 GB of RAM while it runs. Results are saved, so each track is only split once: prepare a tracklist before your set (right-click it). Needs the download below; until then Lite is used.", options: [["lite", "Lite (seconds)"], ["neural", "AI (minutes, best)"]] },
      { key: "neuralCacheGB", label: "AI stem storage", kind: "select", hint: "Disk space for saved AI stems (about 150 MB per 5-minute track). The least recently used are deleted first.", options: [["2", "2 GB"], ["5", "5 GB"], ["10", "10 GB"], ["20", "20 GB"], ["50", "50 GB"]] },
      { key: "padQuant", label: "Soundboard timing", kind: "select", hint: "Pads wait for the next beat or bar of the playing deck.", options: [["0", "Instant"], ["1", "Next beat"], ["2", "Next bar"]] },
      { key: "autoMixStart", label: "Auto-mix starts", kind: "select", hint: "Outro / phrase: the new track starts on one of its own phrase lines (usually the intro) exactly on a phrase line of the playing track, and the blend is sized so its drop lands as the blend ends. Press AUTO again while waiting to mix on the next bar.", options: [["outro", "At the outro (else next phrase)"], ["phrase", "On the next 8-bar phrase"], ["bar", "On the next bar"]] },
      { key: "transitionBars", label: "Auto-mix length", kind: "select", hint: "Used when the new track has no clear intro-to-drop length (8–32 bars).", options: [["8", "8 bars"], ["16", "16 bars"], ["32", "32 bars"]] },
      { key: "autoMixStop", label: "Auto-mix pauses the old track", kind: "toggle" },
    ],
  },
  {
    title: "Controller",
    fields: [
      { key: "jogTicks", label: "Jog wheel resolution", kind: "select", hint: "Ticks per full turn. If scratching runs too fast or slow, change this.", options: [["360", "360"], ["720", "720 (DDJ series)"], ["1024", "1024"], ["2048", "2048"]] },
      { key: "jogScratchOnly", label: "Jog top always scratches", kind: "toggle", hint: "Off: touching the jog top scratches, turning the side bends the pitch." },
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
  let renderGen = 0;

  const render = async () => {
    const gen = ++renderGen;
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
    const sec = SECTIONS[active];
    const rows: HTMLElement[] = await Promise.all(sec.fields.map(fieldRow));
    if (sec.custom) rows.push(await sec.custom());
    if (gen !== renderGen) return; // a newer tab click won
    body.replaceChildren(...rows);
  };

  document.getElementById("btn-settings")!.addEventListener("click", () => {
    render();
    dlg.showModal();
  });
  document.getElementById("set-close")!.addEventListener("click", () => dlg.close());
  document.getElementById("set-reset")!.addEventListener("click", () => {
    // Change everything first, save once, then tell listeners (so audio restarts at most once).
    const changed = (Object.keys(DEFAULTS) as (keyof Settings)[]).filter((k) => k !== "device" && settings[k] !== DEFAULTS[k]);
    for (const k of changed) (settings as unknown as Record<string, unknown>)[k] = DEFAULTS[k];
    saveSettings();
    changed.forEach((k) => listeners.forEach((fn) => fn(k)));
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
    // A saved device that is unplugged right now: show it rather than pretending it's the default.
    if (f.key === "device" && cur && !opts.some(([v]) => v === cur)) s.add(new Option(`${cur} (not connected)`, String(cur)));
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

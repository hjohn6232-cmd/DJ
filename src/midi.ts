// MIDI controllers: input ports, learnable mapping, a starting layout for
// Pioneer DDJ / AlphaTheta controllers, jog wheels and dispatch to the UI.
import { listen } from "@tauri-apps/api/event";
import { ctl, midiInputs, midiOpen, midiSend, toast } from "./api";
import type { Deck } from "./deck";
import type { Library } from "./library";
import type { Mixer } from "./mixer";
import { addSettingsContent, settings } from "./settings";
import type { Soundboard } from "./soundboard";
import { readStore, writeStore } from "./store";
import { el, showMenu } from "./widgets";

/** button = press/release, abs = 0..1 knob/fader, rel = endless encoder / jog (±ticks). */
type Kind = "button" | "abs" | "rel";
interface Action {
  id: string;
  label: string;
  kind: Kind;
  group: string;
}
interface MidiData {
  ports: string[];
  /** "status:data1" -> action id. Note-off is stored as note-on. */
  map: Record<string, string>;
}

const REV_SEC = 1.8;

// ---------- action list ----------

const ACTIONS: Action[] = [];
const add = (group: string, id: string, label: string, kind: Kind = "button") => ACTIONS.push({ id, label, kind, group });
for (const d of [0, 1]) {
  const D = d === 0 ? "A" : "B";
  const g = `Deck ${D}`;
  add(g, `play:${d}`, "Play / pause");
  add(g, `cue:${d}`, "Cue");
  add(g, `sync:${d}`, "Sync");
  add(g, `load:${d}`, "Load selected track");
  add(g, `jogTouch:${d}`, "Jog wheel touch");
  add(g, `jogTop:${d}`, "Jog wheel top (scratch)", "rel");
  add(g, `jogSide:${d}`, "Jog wheel side (pitch bend)", "rel");
  add(g, `pitch:${d}`, "Tempo fader", "abs");
  for (let i = 0; i < 8; i++) add(g, `pad${i}:${d}`, `Pad ${i + 1} (current mode)`);
  for (let i = 0; i < 8; i++) add(g, `hotcue${i}:${d}`, `Hot cue ${i + 1}`);
  add(g, `modeCues:${d}`, "Pad mode: hot cues");
  add(g, `modeLoop:${d}`, "Pad mode: auto loop");
  add(g, `modeRoll:${d}`, "Pad mode: loop roll");
  add(g, `modeJump:${d}`, "Pad mode: beat jump");
  add(g, `loop4:${d}`, "Auto loop 4 beats");
  add(g, `loopIn:${d}`, "Loop in");
  add(g, `loopOut:${d}`, "Loop out");
  add(g, `reloop:${d}`, "Reloop / exit");
  add(g, `loopHalf:${d}`, "Loop ½");
  add(g, `loopDouble:${d}`, "Loop ×2");
  add(g, `jumpBack:${d}`, "Beat jump back 4");
  add(g, `jumpFwd:${d}`, "Beat jump forward 4");
  add(g, `quantize:${d}`, "Quantize on/off");
  add(g, `slip:${d}`, "Slip on/off");
  add(g, `keylock:${d}`, "Key lock on/off");
  add(g, `brake:${d}`, "Brake");
  add(g, `spin:${d}`, "Spin back");
  add(g, `fxOn:${d}`, "FX on/off");
  add(g, `fxAmount:${d}`, "FX amount", "abs");
  add(g, `pfl:${d}`, "Headphone cue");
  add(g, `trim:${d}`, "Trim", "abs");
  add(g, `eq2:${d}`, "EQ high", "abs");
  add(g, `eq1:${d}`, "EQ mid", "abs");
  add(g, `eq0:${d}`, "EQ low", "abs");
  add(g, `filter:${d}`, "Filter", "abs");
  add(g, `stemVocals:${d}`, "Stem: vocals on/off");
  add(g, `stemDrums:${d}`, "Stem: drums on/off");
  add(g, `stemBass:${d}`, "Stem: bass on/off");
  add(g, `stemMelody:${d}`, "Stem: melody on/off");
  add(g, `fader:${d}`, "Channel fader", "abs");
}
add("Mixer & browse", "xfader", "Crossfader", "abs");
add("Mixer & browse", "browse", "Browse knob (turn)", "rel");
add("Mixer & browse", "browseUp", "Browse up");
add("Mixer & browse", "browseDown", "Browse down");
for (let i = 0; i < 16; i++) add("Soundboard", `sb${i}`, `Soundboard pad ${i + 1}`);

// ---------- starting layout ----------
// Pioneer DDJ-400 / FLX4 style numbering (deck A on MIDI channel 1, deck B on channel 2,
// pads on channels 8/10, mixer extras on channel 7). The DDJ-FLX2 is expected to be
// similar but has NOT been tested on hardware: use Learn to fix anything that differs.
function ddjPreset(): Record<string, string> {
  const m: Record<string, string> = {};
  const note = (ch: number, n: number) => `${0x90 | ch}:${n}`;
  const cc = (ch: number, n: number) => `${0xb0 | ch}:${n}`;
  for (const d of [0, 1]) {
    m[note(d, 0x0b)] = `play:${d}`;
    m[note(d, 0x0c)] = `cue:${d}`;
    m[note(d, 0x58)] = `sync:${d}`;
    m[note(d, 0x36)] = `jogTouch:${d}`;
    m[cc(d, 0x22)] = `jogTop:${d}`;
    m[cc(d, 0x21)] = `jogSide:${d}`;
    m[cc(d, 0x00)] = `pitch:${d}`;
    m[note(d, 0x10)] = `loopIn:${d}`;
    m[note(d, 0x11)] = `loopOut:${d}`;
    m[note(d, 0x4d)] = `reloop:${d}`;
    m[note(d, 0x54)] = `pfl:${d}`;
    m[cc(d, 0x04)] = `trim:${d}`;
    m[cc(d, 0x07)] = `eq2:${d}`;
    m[cc(d, 0x0b)] = `eq1:${d}`;
    m[cc(d, 0x0f)] = `eq0:${d}`;
    m[cc(d, 0x13)] = `fader:${d}`;
    m[cc(6, 0x17 + d)] = `filter:${d}`;
    m[note(6, 0x46 + d)] = `load:${d}`;
    const padCh = d === 0 ? 7 : 9;
    for (let i = 0; i < 8; i++) {
      m[note(padCh, 0x00 + i)] = `hotcue${i}:${d}`; // hot cue mode
      m[note(padCh, 0x60 + i)] = `pad${i}:${d}`; // beat loop mode -> current pad mode
      m[note(padCh, 0x20 + i)] = `pad${i}:${d}`; // beat jump mode
      m[note(padCh, 0x30 + i)] = `sb${d * 8 + i}`; // sampler mode -> soundboard
    }
    m[note(d, 0x1b)] = `modeCues:${d}`;
    m[note(d, 0x6d)] = `modeLoop:${d}`;
    m[note(d, 0x20)] = `modeJump:${d}`;
  }
  m[cc(6, 0x1f)] = "xfader";
  m[cc(6, 0x40)] = "browse";
  return m;
}

// ---------- runtime ----------

interface Targets {
  decks: Deck[];
  mixer: Mixer;
  library: Library;
  pads: Soundboard;
}

let data: MidiData = { ports: [], map: {} };
let t: Targets;
let learning: { id: string; done: () => void } | null = null;
const touched = [false, false];
const bendTimers = [0, 0];
const lsb = new Map<string, number>();
let available: string[] = [];
let opened: string[] = [];

const save = () => writeStore("midi", data);
const keyOf = (status: number, d1: number) => {
  const type = status & 0xf0;
  const s = type === 0x80 ? 0x90 | (status & 0x0f) : status;
  return `${s}:${d1}`;
};
const actionOf = (id: string) => ACTIONS.find((a) => a.id === id);

export async function initMidi(targets: Targets) {
  t = targets;
  data = await readStore<MidiData>("midi", { ports: [], map: ddjPreset() });
  await listen<[number, number, number]>("midi", (e) => onMessage(...e.payload));
  await refreshPorts(true);
  addSettingsContent("Controller", panel);
  setInterval(updateLeds, 60);
}

// ---------- LED feedback ----------
// Pioneer-style controllers light a button when sent its own note with velocity 127.
const ledSent = new Map<string, boolean>();

function ledState(id: string): boolean | null {
  const [name, ds] = id.split(":");
  const deck = t.decks[Number(ds)];
  if (!deck) return null;
  const s = deck.snap;
  const m = /^(pad|hotcue)(\d)$/.exec(name);
  if (m) {
    const i = Number(m[2]);
    if (m[1] === "hotcue" || deck.mode === "cues") return s.hotcues[i] != null;
    return deck.mode === "jump" ? false : s.loopActive; // loop/roll pads light while a loop runs
  }
  switch (name) {
    case "play": return s.playing || (!!deck.path && Math.floor(Date.now() / 500) % 2 === 0); // blinks when paused
    case "cue": return !!deck.path && Math.abs(s.pos - s.cue) < 0.05;
    case "sync": return s.sync;
    case "quantize": return s.quantize;
    case "slip": return s.slip;
    case "keylock": return s.keylock;
    case "reloop": case "loop4": case "loopIn": case "loopOut": return s.loopActive;
    case "modeCues": return deck.mode === "cues";
    case "modeLoop": return deck.mode === "loop";
    case "modeRoll": return deck.mode === "roll";
    case "modeJump": return deck.mode === "jump";
    case "fxOn": return t.mixer.isFx(Number(ds));
    case "pfl": return t.mixer.isPfl(Number(ds));
    case "stemVocals": return deck.stemOn[0];
    case "stemDrums": return deck.stemOn[1];
    case "stemBass": return deck.stemOn[2];
    case "stemMelody": return deck.stemOn[3];
  }
  return null;
}

function updateLeds() {
  if (!opened.length) return;
  const out: [number, number, number][] = [];
  for (const [key, id] of Object.entries(data.map)) {
    const [st, d1] = key.split(":").map(Number);
    if ((st & 0xf0) !== 0x90) continue; // only note buttons have LEDs
    const on = ledState(id);
    if (on == null || ledSent.get(key) === on) continue;
    ledSent.set(key, on);
    out.push([st, d1, on ? 127 : 0]);
  }
  if (out.length) midiSend(out).catch(() => {});
}

async function refreshPorts(auto: boolean) {
  try {
    available = await midiInputs();
  } catch {
    available = [];
  }
  let want = data.ports.filter((p) => available.includes(p));
  // First run / nothing chosen: open anything that looks like a DJ controller.
  if (auto && !data.ports.length) want = available.filter((p) => /DDJ|FLX|Pioneer|AlphaTheta|DJ/i.test(p));
  try {
    opened = await midiOpen(want);
    ledSent.clear(); // re-send every LED to the freshly opened ports
    if (auto && opened.length) toast(`Controller connected: ${opened.join(", ")}`);
  } catch (e) {
    opened = [];
    toast(`MIDI: ${e}`);
  }
}

function onMessage(status: number, d1: number, d2: number) {
  const type = status & 0xf0;
  if (type !== 0x80 && type !== 0x90 && type !== 0xb0) return;
  const isNote = type !== 0xb0;
  const pressed = type === 0x90 && d2 > 0;
  const key = keyOf(status, d1);

  if (learning) {
    if (isNote && !pressed) return; // learn on press
    const a = actionOf(learning.id)!;
    if (a.kind !== "button" && isNote) {
      toast("That action needs a knob, fader or jog wheel. Move one.");
      return;
    }
    for (const k of Object.keys(data.map)) if (data.map[k] === a.id) delete data.map[k];
    data.map[key] = a.id;
    save();
    const done = learning.done;
    learning = null;
    done();
    return;
  }

  // 14-bit controls: CC 32..63 carry the low bits of CC 0..31.
  if (type === 0xb0 && d1 >= 32 && d1 < 64) {
    const hiKey = keyOf(status, d1 - 32);
    if (data.map[hiKey]) {
      lsb.set(hiKey, d2);
      return;
    }
  }

  const id = data.map[key];
  if (!id) return;
  const a = actionOf(id);
  if (!a) return;
  if (a.kind === "button") {
    if (isNote) button(id, pressed);
    else button(id, d2 > 0); // buttons sending CC
  } else if (a.kind === "abs") {
    const fine = lsb.get(key) ?? 0;
    lsb.delete(key);
    absolute(id, (d2 * 128 + fine) / 16383);
  } else {
    relative(id, d2);
  }
}

/** Relative encoders: DDJ jogs send 64 ± ticks. */
function relative(id: string, raw: number) {
  const delta = raw - 64;
  const [name, ds] = id.split(":");
  const d = Number(ds);
  if (name === "browse") {
    t.library.moveSelection(Math.sign(delta));
    return;
  }
  const deck = t.decks[d];
  const scratch = name === "jogTop" && (touched[d] || settings.jogScratchOnly);
  if (scratch) {
    ctl({ t: "scratch", deck: d, sec: (delta / settings.jogTicks) * REV_SEC });
  } else if (deck.snap.playing) {
    // Pitch bend while the jog turns, released shortly after it stops.
    ctl({ t: "nudge", deck: d, v: Math.max(-0.3, Math.min(0.3, delta * 0.01)) });
    clearTimeout(bendTimers[d]);
    bendTimers[d] = window.setTimeout(() => ctl({ t: "nudge", deck: d, v: 0 }), 70);
  } else {
    // Paused: turning the jog searches through the track.
    ctl({ t: "seek", deck: d, sec: Math.max(0, deck.snap.pos + (delta / settings.jogTicks) * REV_SEC) });
  }
}

function absolute(id: string, v: number) {
  const [name, ds] = id.split(":");
  const d = Number(ds);
  switch (name) {
    case "pitch":
      // DDJ tempo faders: top = minus, like the on-screen one.
      t.decks[d].setPitch(v * 2 - 1);
      break;
    case "xfader":
      t.mixer.midiSet("xfader", 0, v);
      break;
    default:
      t.mixer.midiSet(name, d, v);
  }
}

function button(id: string, down: boolean) {
  const [name, ds] = id.split(":");
  const d = Number(ds);
  const deck = t.decks[d];
  const m = /^(pad|hotcue)(\d)$/.exec(name);
  if (m) {
    const i = Number(m[2]);
    if (m[1] === "hotcue") {
      if (down) deck.hotCue(i);
    } else if (down) deck.padPress(i);
    else deck.padRelease(i);
    return;
  }
  const sb = /^sb(\d+)$/.exec(name);
  if (sb) {
    if (down) t.pads.press(Number(sb[1]));
    else t.pads.release(Number(sb[1]));
    return;
  }
  switch (name) {
    case "cue":
      ctl({ t: down ? "cuePress" : "cueRelease", deck: d });
      return;
    case "jogTouch":
      touched[d] = down;
      ctl({ t: "touch", deck: d, on: down });
      return;
  }
  if (!down) return;
  switch (name) {
    case "play": return ctl({ t: "play", deck: d });
    case "sync": return ctl({ t: "sync", deck: d, on: !deck.snap.sync });
    case "load": return t.library.loadSelected(d);
    case "modeCues": return deck.setMode("cues");
    case "modeLoop": return deck.setMode("loop");
    case "modeRoll": return deck.setMode("roll");
    case "modeJump": return deck.setMode("jump");
    case "loop4": return ctl({ t: "loopAuto", deck: d, beats: 4 });
    case "loopIn": return ctl({ t: "loopIn", deck: d });
    case "loopOut": return ctl({ t: "loopOut", deck: d });
    case "reloop": return ctl({ t: "reloop", deck: d });
    case "loopHalf": return ctl({ t: "loopScale", deck: d, f: 0.5 });
    case "loopDouble": return ctl({ t: "loopScale", deck: d, f: 2 });
    case "jumpBack": return ctl({ t: "beatJump", deck: d, beats: -4 });
    case "jumpFwd": return ctl({ t: "beatJump", deck: d, beats: 4 });
    case "quantize": return deck.setQuantize(!deck.snap.quantize);
    case "slip": return deck.setSlip(!deck.snap.slip);
    case "keylock": return deck.setKeylock(!deck.snap.keylock);
    case "brake": return ctl({ t: "brake", deck: d });
    case "spin": return ctl({ t: "spinback", deck: d });
    case "fxOn": return t.mixer.toggleFx(d);
    case "pfl": return t.mixer.togglePfl(d);
    case "stemVocals": return deck.toggleStem(0);
    case "stemDrums": return deck.toggleStem(1);
    case "stemBass": return deck.toggleStem(2);
    case "stemMelody": return deck.toggleStem(3);
    case "browseUp": return t.library.moveSelection(-1);
    case "browseDown": return t.library.moveSelection(1);
  }
}

// ---------- settings panel ----------

function describe(key: string) {
  const [s, d1] = key.split(":").map(Number);
  const ch = (s & 0x0f) + 1;
  const kind = (s & 0xf0) === 0xb0 ? "CC" : "Note";
  return `${kind} ${d1} · ch ${ch}`;
}

async function panel(): Promise<HTMLElement> {
  await refreshPorts(false);
  const root = el("div", "midi-panel");

  // Ports.
  const ports = el("div", "set-row midi-ports");
  const txt = el("div", "set-text");
  txt.append(el("div", "set-label", "MIDI inputs"), el("div", "hint", available.length ? "Tick your controller. Plug it in before starting OpenDeck, or press Rescan." : "No MIDI devices found. Plug in the controller and press Rescan."));
  const list = el("div", "midi-port-list");
  for (const p of available) {
    const lab = el("label", "midi-port");
    const cb = el("input");
    cb.type = "checkbox";
    cb.checked = opened.includes(p);
    cb.dataset.port = p;
    cb.addEventListener("change", async () => {
      data.ports = [...list.querySelectorAll<HTMLInputElement>("input:checked")].map((x) => x.dataset.port!);
      save();
      await refreshPorts(false);
    });
    lab.append(cb, document.createTextNode(" " + p));
    list.append(lab);
  }
  const rescan = el("button", "small ghost", "Rescan");
  rescan.addEventListener("click", async () => root.replaceWith(await panel()));
  list.append(rescan);
  ports.append(txt, list);

  // Mapping table.
  const head = el("div", "midi-head");
  const reset = el("button", "small ghost", "Load DDJ starting layout");
  reset.title = "Pioneer DDJ-400/FLX4-style numbering. Untested on the DDJ-FLX2: use Learn to fix anything that does not respond.";
  reset.addEventListener("click", () => {
    data.map = ddjPreset();
    save();
    render();
    toast("DDJ starting layout loaded (untested on hardware)");
  });
  const clear = el("button", "small ghost", "Clear all");
  clear.addEventListener("click", () => {
    data.map = {};
    save();
    render();
  });
  head.append(el("div", "hint", "Click Learn, then press or move the control on your controller. Right-click a row to unmap it."), reset, clear);

  const table = el("div", "midi-table");
  const render = () => {
    const byId = new Map<string, string[]>();
    for (const [k, id] of Object.entries(data.map)) byId.set(id, [...(byId.get(id) ?? []), k]);
    const rows: HTMLElement[] = [];
    let group = "";
    for (const a of ACTIONS) {
      if (a.group !== group) {
        group = a.group;
        rows.push(el("div", "midi-group", group));
      }
      const r = el("div", "midi-row");
      const keys = byId.get(a.id) ?? [];
      const b = el("button", "small ghost", "Learn");
      b.addEventListener("click", () => {
        if (learning) learning.done();
        b.textContent = "Waiting…";
        b.classList.add("on");
        learning = { id: a.id, done: render };
        if (!opened.length) toast("No controller input is open: tick one above first.");
      });
      r.append(el("span", "", a.label), el("span", "midi-src", keys.map(describe).join(", ") || "—"), b);
      r.addEventListener("contextmenu", (e) => {
        e.preventDefault();
        showMenu(e.clientX, e.clientY, [{ label: "Unmap", danger: true, action: () => {
          for (const k of keys) delete data.map[k];
          save();
          render();
        } }]);
      });
      rows.push(r);
    }
    table.replaceChildren(...rows);
  };
  render();
  root.append(ports, head, table);
  return root;
}

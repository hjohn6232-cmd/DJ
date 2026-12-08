// OpenDeck UI entry point.
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { listen } from "@tauri-apps/api/event";
import { AudioStatus, ctl, openFolder, remember, poll, resendSticky, startAudio, startRecording, stopRecording, takeCrashLog, toast, writeText } from "./api";
import { Deck } from "./deck";
import { Library } from "./library";
import { initMidi } from "./midi";
import { initNeural } from "./neural";
import { Mixer } from "./mixer";
import { initSettingsDialog, loadSettings, onSettingChange, setSetting, settings, Settings } from "./settings";
import { AutoMix, History } from "./smart";
import { Soundboard } from "./soundboard";
import { flushStores, readStore, writeStore } from "./store";
import { confirmBox, fmtTime, knob } from "./widgets";

const $ = <T extends HTMLElement = HTMLElement>(id: string) => document.getElementById(id) as T;

await loadSettings();

const decks = [0, 1].map((i) => new Deck(i, $(`deck-${i}`), $<HTMLCanvasElement>(`wave-${i}`)));
const mixer = new Mixer($("mixer"));
const pads = new Soundboard($("pads"));
const history = new History();
await history.init();
const library = new Library($("library"), history);
const automix = new AutoMix(decks, mixer);
decks[0].other = decks[1];
decks[1].other = decks[0];
decks.forEach((d) => {
  d.setQuantize(settings.quantizeDefault);
  d.setKeylock(settings.keylockDefault);
  d.setSlip(settings.slipDefault);
  d.setMode(settings.padModeDefault);
});
$("sb-vol").append(knob({ label: "VOL", value: 1, max: 1.5, reset: 1, small: true, onChange: (v) => ctl({ t: "padsVolume", v }) }).el);
$("sb-stop").addEventListener("click", () => pads.stopAll());
const sbQuant = $<HTMLSelectElement>("sb-quant");
sbQuant.addEventListener("change", () => {
  setSetting("padQuant", Number(sbQuant.value));
  sbQuant.blur();
});

// ---------- smart: auto-mix, history, suggestions, stems ----------
mixer.autoBtn.addEventListener("click", () => {
  mixer.autoBtn.blur();
  automix.start();
});
mixer.onManualXfader = () => automix.cancel();
automix.onProgress = (p, waitSec) => {
  mixer.autoBtn.classList.toggle("on", p !== null);
  mixer.autoBtn.textContent =
    p === null ? "AUTO ⇄"
    : waitSec !== undefined ? `−${Math.floor(waitSec / 60)}:${String(Math.floor(waitSec % 60)).padStart(2, "0")}`
    : `${Math.round(p * 100)}%`;
};
library.nowPlaying = () => {
  const d = automix.onAirDeck();
  const deck = d === null ? null : decks[d];
  return deck?.path ? { path: deck.path, bpm: deck.snap.bpm * deck.snap.rate } : null;
};
history.onChange = () => library.refreshSuggestions();
let lastOnAir: number | null = null;
listen<[number, number]>("stems", (e) => decks[e.payload[0]]?.stemProgress(e.payload[1]));
$("btn-help").addEventListener("click", () => $<HTMLDialogElement>("help").showModal());
initSettingsDialog();

// ---------- tracklist <-> decks ----------
library.onLoad = (deck, path) => {
  if (deck === null) {
    // Double-click: prefer an empty deck, then any deck that is not playing.
    deck = decks.find((d) => !d.info && !d.snap.playing)?.idx ?? decks.find((d) => !d.snap.playing)?.idx ?? null;
    if (deck === null) {
      toast("Both decks are playing. Pause one first, or use the A/B buttons.");
      return;
    }
  }
  decks[deck].load(path);
};
decks.forEach(
  (d) =>
    (d.onLoaded = (path, info) => {
      library.trackLoaded(d.idx, path, info);
      const m = library.meta(path);
      history.loadedOn(d.idx, { path, title: info.title || m?.title || path, artist: info.artist, bpm: info.bpm });
      library.refreshSuggestions();
      if (settings.autoGain && info.gain_db !== undefined) mixer.setTrimDb(d.idx, info.gain_db);
      saveSession();
    }),
);

// ---------- recording ----------
const recBtn = $<HTMLButtonElement>("btn-rec");
const recTime = $("rec-time");
let recording = false;
recBtn.addEventListener("click", async () => {
  recBtn.blur();
  try {
    if (!recording) {
      const n = new Date();
      const p2 = (v: number) => String(v).padStart(2, "0");
      const name = `OpenDeck mix ${n.getFullYear()}-${p2(n.getMonth() + 1)}-${p2(n.getDate())} ${p2(n.getHours())}-${p2(n.getMinutes())}`;
      await startRecording(name);
      recording = true;
      recStart = Date.now();
      toast("Recording the master output");
    } else {
      recording = false;
      const path = await stopRecording();
      await saveSetlist(path);
      toast(`Saved ${path.split(/[\\/]/).pop()} with its setlist and CUE sheet. Click REC FOLDER to open it.`, 5000);
      lastRecording = path;
    }
  } catch (e) {
    recording = false;
    toast(String(e));
  }
  recBtn.classList.toggle("on", recording);
});
let lastRecording: string | null = null;
let recStart = 0;

async function finishRecording() {
  recording = false;
  recBtn.classList.remove("on");
  try {
    const p = await stopRecording();
    await saveSetlist(p);
    lastRecording = p;
    toast(`Recording saved before the audio restart: ${p.split(/[\\/]/).pop()}`, 6000);
  } catch (e) {
    toast(String(e));
  }
}

/** Write "<mix>.cue" (track markers for players and uploads) and "<mix>.txt" next to a recording. */
async function saveSetlist(wav: string) {
  const base = wav.replace(/\.wav$/i, "");
  const name = wav.split(/[\\/]/).pop()!;
  if (!history.current.plays.length) return;
  try {
    await writeText(`${base}.cue`, history.cueSheet(recStart, Date.now(), name));
    await writeText(`${base}.txt`, History.text(history.current, recStart, Date.now()));
  } catch (e) {
    toast(`Could not save the setlist: ${e}`);
  }
}
$("btn-recdir").addEventListener("click", () => openFolder(lastRecording).catch((e) => toast(String(e))));

// ---------- audio device ----------
let status: AudioStatus | null = null;

async function bootAudio() {
  const el = $("audio-status");
  try {
    status = await startAudio(settings.device, settings.exclusive);
    el.classList.remove("err");
    el.textContent = `${status.device} · ${status.sample_rate / 1000} kHz · ${status.channels} ch · ~${status.buffer_ms.toFixed(1)} ms buffer${status.exclusive ? " · exclusive" : ""}`;
    if (status.note) toast(`Exclusive mode unavailable, using normal mode: ${status.note}`, 6000);
    applyRouting();
    // Replay the decks as they are now (a new track resets key shift; sync moves the rate).
    const synced = decks.filter((d) => d.snap.sync).map((d) => d.idx);
    decks.forEach((d) => {
      remember({ t: "rate", deck: d.idx, v: d.snap.rate });
      remember({ t: "keyShift", deck: d.idx, semis: d.snap.keyShift });
    });
    await resendSticky();
    synced.forEach((deck) => ctl({ t: "sync", deck, on: true }));
    // Reloaded tracks start fresh in the new engine: restore their saved cues and grid.
    decks.forEach((d) => d.path && d.info && library.trackLoaded(d.idx, d.path, d.info));
  } catch (e) {
    status = null;
    el.classList.add("err");
    el.textContent = `Audio error: ${e}. Open ⚙ Settings → Audio to pick another device.`;
  }
}

function applyRouting() {
  const mode = settings.routing === "auto" ? (status && status.channels >= 4 ? "outputs34" : "off") : settings.routing;
  ctl({ t: "cueRouting", mode });
}

// ---------- settings → UI ----------
const SIZES = { s: 0.7, m: 1, l: 1.35 };
function applySetting(k: keyof Settings) {
  const root = document.documentElement.style;
  switch (k) {
    case "device":
    case "exclusive":
      // Restarting audio ends a recording: finish it properly first (with its setlist).
      (recording ? finishRecording() : Promise.resolve()).then(() => bootAudio()).then(() => pads.applyPreset());
      break;
    case "routing":
      applyRouting();
      break;
    case "limiter":
      ctl({ t: "limiter", on: settings.limiter });
      break;
    case "padQuant":
      sbQuant.value = String(settings.padQuant);
      ctl({ t: "padQuant", mode: settings.padQuant });
      break;
    case "pitchRange":
      decks.forEach((d) => d.setRange(settings.pitchRange));
      break;
    case "hotcuePlays":
      ctl({ t: "hotCuePlays", on: settings.hotcuePlays });
      break;
    case "motorStart":
    case "motorStop":
      ctl({ t: "motor", start: settings.motorStart, stop: settings.motorStop });
      break;
    case "colorA":
    case "colorB":
      root.setProperty("--a", settings.colorA);
      root.setProperty("--b", settings.colorB);
      decks.forEach((d) => d.invalidate());
      break;
    case "waveSize":
      root.setProperty("--wave-scale", String(SIZES[settings.waveSize]));
      break;
    case "bottomSize":
      root.setProperty("--bottom-scale", String(SIZES[settings.bottomSize]));
      break;
    case "bottomLayout":
      document.body.classList.toggle("split", settings.bottomLayout === "split");
      break;
    case "showKeyHints":
      document.body.classList.toggle("no-hints", !settings.showKeyHints);
      break;
    case "uiScale":
      getCurrentWebview().setZoom(settings.uiScale).catch(() => {});
      break;
  }
}
onSettingChange(applySetting);
for (const k of ["limiter", "padQuant", "pitchRange", "hotcuePlays", "motorStart", "colorA", "waveSize", "bottomSize", "bottomLayout", "showKeyHints", "uiScale"] as const) {
  applySetting(k);
}

// ---------- bottom panel tabs ----------
function showTab(tab: string) {
  $("bottom").dataset.tab = tab;
  document.querySelectorAll<HTMLElement>("#bottom-tabs button").forEach((b) => b.classList.toggle("on", b.dataset.tab === tab));
}
document.querySelectorAll<HTMLElement>("#bottom-tabs button").forEach((b) =>
  b.addEventListener("click", () => showTab(b.dataset.tab!)),
);
showTab("library");

// ---------- window buttons ----------
const win = getCurrentWindow();
$("win-min").addEventListener("click", () => win.minimize());
$("win-close").addEventListener("click", async () => {
  if (decks.some((d) => d.snap.playing) && !(await confirmBox("A deck is still playing. Quit OpenDeck?", "Quit"))) return;
  if (recording) {
    try {
      const p = await stopRecording();
      await saveSetlist(p);
      toast(`Recording saved: ${p}`);
    } catch {}
  }
  saveSession(true);
  await flushStores();
  await win.destroy();
});

// ---------- session & crash recovery ----------
interface Session {
  clean: boolean;
  decks: ({ path: string; pos: number } | null)[];
}
function saveSession(clean = false) {
  const s: Session = { clean, decks: decks.map((d) => (d.path ? { path: d.path, pos: Math.round(d.snap.pos * 100) / 100 } : null)) };
  writeStore("session", s, clean ? 0 : 1000);
}
setInterval(() => saveSession(), 5000);

async function recoverSession() {
  const crash = await takeCrashLog().catch(() => null);
  const last = await readStore<Session>("session", { clean: true, decks: [] });
  saveSession(); // this run is now "not cleanly closed" until quit
  const toRestore = last.decks.map((d, i) => (d ? { ...d, i } : null)).filter((d) => d !== null);
  if (last.clean || !toRestore.length) {
    if (crash) toast("OpenDeck crashed last time. A crash report was saved in its data folder (crash.log.old).", 7000);
    return;
  }
  const msg = (crash ? "OpenDeck crashed last time." : "OpenDeck did not close normally last time.") + " Reload the tracks that were on the decks?";
  if (!(await confirmBox(msg, "Restore"))) return;
  for (const d of toRestore) {
    if (await decks[d.i].load(d.path)) ctl({ t: "seek", deck: d.i, sec: d.pos });
  }
}

// ---------- state polling + drawing ----------
const dspEl = $("dsp");
let lastFrame = performance.now();
async function loop() {
  for (;;) {
    try {
      const s = await poll();
      if (s) {
        decks.forEach((d, i) => {
          d.update(s.decks[i]);
          if (!d.isLoading) library.observe(i, s.decks[i]);
        });
        mixer.meters([s.decks[0].level, s.decks[1].level]);
        pads.update(s.pads, s.pads_pending);
        mixer.limiting(s.limit_db);
        const now = performance.now();
        const dt = Math.min(0.5, (now - lastFrame) / 1000);
        lastFrame = now;
        history.tick(dt, [mixer.onAir(0), mixer.onAir(1)], [s.decks[0].playing, s.decks[1].playing]);
        const air = automix.onAirDeck();
        if (air !== lastOnAir) {
          lastOnAir = air;
          library.refreshSuggestions();
        }
        $("vu-ml").style.setProperty("--v", `${Math.min(100, s.master[0] * 100)}%`);
        $("vu-mr").style.setProperty("--v", `${Math.min(100, s.master[1] * 100)}%`);
        if (recording && s.rec === null) {
          // The recorder stopped by itself (e.g. disk full).
          recording = false;
          recBtn.classList.remove("on");
          stopRecording().then(async (p) => (await saveSetlist(p), toast(`Recording stopped: ${p}`))).catch((e) => toast(String(e), 8000));
        }
        recTime.textContent = s.rec !== null ? fmtTime(s.rec).replace(/\.\d$/, "") : "";
        dspEl.textContent = `DSP ${Math.round(s.dsp * 100)}%`;
        dspEl.classList.toggle("hot", s.dsp > 0.7);
      }
      decks.forEach((d) => d.draw());
    } catch (e) {
      console.error(e);
    }
    await new Promise(requestAnimationFrame);
  }
}

// ---------- keyboard ----------
type KeyAction = { down: () => void; up?: () => void };
const keys: Record<string, KeyAction> = {};
const deckKeys = (d: number, cue: string, play: string, sync: string, nl: string, nr: string, pfl: string) => {
  keys[cue] = { down: () => ctl({ t: "cuePress", deck: d }), up: () => ctl({ t: "cueRelease", deck: d }) };
  keys[play] = { down: () => ctl({ t: "play", deck: d }) };
  keys[sync] = { down: () => ctl({ t: "sync", deck: d, on: !decks[d].snap.sync }) };
  keys[nl] = { down: () => decks[d].nudge(-1), up: () => decks[d].nudge(0) };
  keys[nr] = { down: () => decks[d].nudge(1), up: () => decks[d].nudge(0) };
  keys[pfl] = { down: () => mixer.togglePfl(d) };
};
deckKeys(0, "KeyQ", "KeyW", "KeyE", "KeyA", "KeyS", "KeyZ");
deckKeys(1, "KeyI", "KeyO", "KeyP", "KeyK", "KeyL", "KeyM");
for (let i = 0; i < 4; i++) {
  keys[`F${i + 1}`] = { down: () => decks[0].hotCue(i) };
  keys[`F${i + 5}`] = { down: () => decks[1].hotCue(i) };
}
// Loops, jumps, FX.
const deckExtra = (d: number, loop: string, back: string, fwd: string, fx: string) => {
  keys[loop] = { down: () => ctl({ t: "loopAuto", deck: d, beats: 4 }) };
  keys[back] = { down: () => ctl({ t: "beatJump", deck: d, beats: -4 }) };
  keys[fwd] = { down: () => ctl({ t: "beatJump", deck: d, beats: 4 }) };
  keys[fx] = { down: () => mixer.toggleFx(d) };
};
deckExtra(0, "KeyR", "KeyD", "KeyF", "KeyC");
deckExtra(1, "KeyU", "KeyH", "KeyJ", "KeyN");
keys.ArrowLeft = { down: () => mixer.setXfader(0) };
keys.ArrowDown = { down: () => mixer.setXfader(0.5) };
keys.ArrowRight = { down: () => mixer.setXfader(1) };
keys.KeyT = { down: () => automix.start() };
const shiftKeys: Record<string, () => void> = {
  ArrowLeft: () => library.loadSelected(0),
  ArrowRight: () => library.loadSelected(1),
  ArrowUp: () => library.moveSelection(-1),
  ArrowDown: () => library.moveSelection(1),
};

const padOf = (e: KeyboardEvent) => {
  const m = /^Digit([1-8])$/.exec(e.code);
  return m ? Number(m[1]) - 1 + (e.shiftKey ? 8 : 0) : -1;
};
const heldPads = new Map<string, number>();

addEventListener("keydown", (e) => {
  if (/^F([5-9]|1[0-2])$/.test(e.code) || e.code === "F1") e.preventDefault(); // no reload / browser help
  if (e.ctrlKey || e.altKey || e.metaKey) return;
  if (document.querySelector("dialog[open]")) return;
  const tag = (e.target as HTMLElement).tagName;
  if (tag === "SELECT" || tag === "INPUT" && (e.target as HTMLInputElement).type !== "range") return;
  if (e.shiftKey && shiftKeys[e.code]) {
    shiftKeys[e.code]();
    e.preventDefault();
    return;
  }
  if (e.repeat) return;
  const pad = padOf(e);
  if (pad >= 0) {
    heldPads.set(e.code, pad);
    pads.press(pad);
    e.preventDefault();
    return;
  }
  const k = keys[e.code];
  if (k) {
    k.down();
    e.preventDefault();
  }
});
addEventListener("keyup", (e) => {
  const pad = heldPads.get(e.code);
  if (pad !== undefined) {
    heldPads.delete(e.code);
    pads.release(pad);
    return;
  }
  keys[e.code]?.up?.();
});
// Don't leave a deck in cue-preview or nudge if the window loses focus mid-press.
addEventListener("blur", () => {
  for (const k of Object.values(keys)) k.up?.();
  heldPads.forEach((p) => pads.release(p));
  heldPads.clear();
});
addEventListener("contextmenu", (e) => e.preventDefault());

// ---------- drag & drop files from Explorer ----------
type Target = { deck?: number; pad?: number; library?: boolean };
function dropTarget(x: number, y: number): Target {
  const dpr = devicePixelRatio || 1;
  const el = document.elementFromPoint(x / dpr, y / dpr);
  const deckEl = el?.closest<HTMLElement>(".deck");
  if (deckEl) return { deck: Number(deckEl.dataset.deck) };
  const wave = el?.closest("canvas.wave");
  if (wave) return { deck: wave.id === "wave-0" ? 0 : 1 };
  for (let i = 0; i < 16; i++) if (pads.padElement(i).contains(el)) return { pad: i };
  if (library.contains(el)) return { library: true };
  return {};
}
function clearDropHighlights() {
  decks.forEach((d) => d.setDropHighlight(false));
  document.querySelectorAll(".pad.drop, #library.drop").forEach((p) => p.classList.remove("drop"));
}
getCurrentWebview().onDragDropEvent(async (ev) => {
  const p = ev.payload;
  clearDropHighlights();
  if (p.type === "over" || p.type === "enter") {
    const t = dropTarget(p.position.x, p.position.y);
    if (t.deck !== undefined) decks[t.deck].setDropHighlight(true);
    if (t.pad !== undefined) pads.padElement(t.pad).classList.add("drop");
    if (t.library) $("library").classList.add("drop");
  } else if (p.type === "drop") {
    const t = dropTarget(p.position.x, p.position.y);
    if (!p.paths.length) return;
    if (t.library) await library.addPaths(p.paths);
    else if (t.deck !== undefined) await decks[t.deck].load(p.paths[0]);
    else if (t.pad !== undefined) await pads.load(t.pad, p.paths[0]);
    else toast("Drop onto a deck, a soundboard pad or the tracklist");
  }
});

// ---------- start ----------
await bootAudio();
await Promise.all([pads.restore(), library.init()]);
loop();
initNeural();
initMidi({ decks, mixer, library, pads }).catch((e) => console.error("midi", e));
recoverSession();

// OpenDeck UI entry point.
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { AudioStatus, ctl, listDevices, poll, resendSticky, startAudio, toast } from "./api";
import { Deck } from "./deck";
import { Mixer } from "./mixer";
import { Soundboard } from "./soundboard";
import { knob } from "./widgets";

const $ = <T extends HTMLElement = HTMLElement>(id: string) => document.getElementById(id) as T;

const decks = [0, 1].map((i) => new Deck(i, $(`deck-${i}`), $<HTMLCanvasElement>(`wave-${i}`)));
const mixer = new Mixer($("mixer"));
const pads = new Soundboard($("pads"));
$("sb-vol").append(knob({ label: "VOL", value: 1, max: 1.5, reset: 1, small: true, onChange: (v) => ctl({ t: "padsVolume", v }) }).el);
$("sb-stop").addEventListener("click", () => pads.stopAll());

// ---------- audio device ----------
const SETTINGS = "opendeck.audio";
interface AudioSettings { device: string | null; routing: string | null }
const settings: AudioSettings = { device: null, routing: null, ...JSON.parse(localStorage.getItem(SETTINGS) ?? "{}") };
let status: AudioStatus | null = null;

async function bootAudio() {
  const el = $("audio-status");
  try {
    status = await startAudio(settings.device);
    el.classList.remove("err");
    el.textContent = `${status.device} · ${status.sample_rate / 1000} kHz · ${status.channels} ch · ~${status.buffer_ms.toFixed(1)} ms buffer`;
    if (settings.routing) ctl({ t: "cueRouting", mode: settings.routing });
    await resendSticky();
  } catch (e) {
    status = null;
    el.classList.add("err");
    el.textContent = `Audio error: ${e}. Open settings (⚙) to pick another device.`;
  }
}

const dlg = $<HTMLDialogElement>("settings");
$("btn-settings").addEventListener("click", async () => {
  const sel = $<HTMLSelectElement>("set-device");
  sel.replaceChildren(new Option("System default", ""));
  for (const d of await listDevices()) {
    sel.add(new Option(`${d.name} (${d.channels} ch, ${d.sample_rate / 1000} kHz)`, d.name));
  }
  sel.value = settings.device ?? "";
  const routing = $<HTMLSelectElement>("set-routing");
  routing.value = settings.routing ?? (status && status.channels >= 4 ? "outputs34" : "off");
  $("set-info").textContent = status
    ? `Current: ${status.device}, ${status.channels} output channels. Controllers like the DDJ-FLX2 have 4 channels: master on 1/2 and headphones on 3/4.`
    : "";
  dlg.showModal();
});
$("btn-help").addEventListener("click", () => $<HTMLDialogElement>("help").showModal());
dlg.addEventListener("close", async () => {
  if (dlg.returnValue !== "apply") return;
  settings.device = $<HTMLSelectElement>("set-device").value || null;
  settings.routing = $<HTMLSelectElement>("set-routing").value;
  localStorage.setItem(SETTINGS, JSON.stringify(settings));
  await bootAudio();
});

// ---------- state polling + drawing ----------
async function loop() {
  for (;;) {
    try {
      const s = await poll();
      if (s) {
        decks.forEach((d, i) => d.update(s.decks[i]));
        mixer.meters([s.decks[0].level, s.decks[1].level]);
        pads.update(s.pads);
        $("vu-ml").style.setProperty("--v", `${Math.min(100, s.master[0] * 100)}%`);
        $("vu-mr").style.setProperty("--v", `${Math.min(100, s.master[1] * 100)}%`);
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
  keys[nl] = { down: () => ctl({ t: "nudge", deck: d, v: -0.04 }), up: () => ctl({ t: "nudge", deck: d, v: 0 }) };
  keys[nr] = { down: () => ctl({ t: "nudge", deck: d, v: 0.04 }), up: () => ctl({ t: "nudge", deck: d, v: 0 }) };
  keys[pfl] = { down: () => mixer.togglePfl(d) };
};
deckKeys(0, "KeyQ", "KeyW", "KeyE", "KeyA", "KeyS", "KeyZ");
deckKeys(1, "KeyI", "KeyO", "KeyP", "KeyK", "KeyL", "KeyM");
keys.ArrowLeft = { down: () => mixer.setXfader(0) };
keys.ArrowDown = { down: () => mixer.setXfader(0.5) };
keys.ArrowRight = { down: () => mixer.setXfader(1) };

const padOf = (e: KeyboardEvent) => {
  const m = /^Digit([1-8])$/.exec(e.code);
  return m ? Number(m[1]) - 1 + (e.shiftKey ? 8 : 0) : -1;
};
const heldPads = new Map<string, number>();

addEventListener("keydown", (e) => {
  if (e.repeat || e.ctrlKey || e.altKey || e.metaKey) return;
  if (document.querySelector("dialog[open]")) return;
  if ((e.target as HTMLElement).tagName === "SELECT") return;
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

// ---------- drag & drop files ----------
function dropTarget(x: number, y: number): { deck?: number; pad?: number } {
  const dpr = devicePixelRatio || 1;
  const el = document.elementFromPoint(x / dpr, y / dpr);
  const deckEl = el?.closest<HTMLElement>(".deck");
  if (deckEl) return { deck: Number(deckEl.dataset.deck) };
  for (let i = 0; i < 16; i++) if (pads.padElement(i).contains(el)) return { pad: i };
  const wave = el?.closest("canvas.wave");
  if (wave) return { deck: wave.id === "wave-0" ? 0 : 1 };
  return {};
}
function clearDropHighlights() {
  decks.forEach((d) => d.setDropHighlight(false));
  document.querySelectorAll(".pad.drop").forEach((p) => p.classList.remove("drop"));
}
getCurrentWebview().onDragDropEvent(async (ev) => {
  const p = ev.payload;
  clearDropHighlights();
  if (p.type === "over" || p.type === "enter") {
    const t = dropTarget(p.position.x, p.position.y);
    if (t.deck !== undefined) decks[t.deck].setDropHighlight(true);
    if (t.pad !== undefined) pads.padElement(t.pad).classList.add("drop");
  } else if (p.type === "drop") {
    const t = dropTarget(p.position.x, p.position.y);
    const file = p.paths[0];
    if (!file) return;
    if (t.deck !== undefined) await decks[t.deck].load(file);
    else if (t.pad !== undefined) await pads.load(t.pad, file);
    else toast("Drop onto a deck or a soundboard pad");
  }
});

// ---------- start ----------
(async () => {
  await bootAudio();
  await pads.restore();
  loop();
})();

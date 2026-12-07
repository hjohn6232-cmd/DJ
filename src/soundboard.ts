// Soundboard: 16 pads playing the user's own sounds. Pad setup is remembered.
import { ctl, padLoad, toast } from "./api";
import { el } from "./widgets";

type Mode = "oneShot" | "loop" | "gate";
interface PadCfg {
  path: string | null;
  name: string;
  mode: Mode;
  volume: number;
}

const COUNT = 16;
const STORE = "opendeck.pads";
const MODE_BADGE: Record<Mode, string> = { oneShot: "1×", loop: "∞", gate: "hold" };
const AUDIO_EXT = ["mp3", "wav", "flac", "m4a", "aac", "mp4", "ogg"];

export class Soundboard {
  private cfg: PadCfg[];
  private els: HTMLElement[] = [];
  private held = new Set<number>();

  constructor(root: HTMLElement) {
    const saved = JSON.parse(localStorage.getItem(STORE) ?? "[]") as Partial<PadCfg>[];
    this.cfg = Array.from({ length: COUNT }, (_, i) => ({
      path: null, name: "", mode: "oneShot" as Mode, volume: 1, ...saved[i],
    }));
    for (let i = 0; i < COUNT; i++) {
      const p = el("div", "pad");
      p.addEventListener("pointerdown", (e) => {
        if (e.button !== 0) return;
        p.setPointerCapture(e.pointerId);
        this.press(i);
      });
      p.addEventListener("pointerup", () => this.release(i));
      p.addEventListener("pointercancel", () => this.release(i));
      p.addEventListener("contextmenu", (e) => {
        e.preventDefault();
        this.menu(i, e.clientX, e.clientY);
      });
      this.els.push(p);
      root.append(p);
      this.render(i);
    }
  }

  /** Load saved sounds into the engine (call after audio starts). */
  async restore() {
    for (let i = 0; i < COUNT; i++) {
      const c = this.cfg[i];
      ctl({ t: "padMode", pad: i, mode: c.mode });
      ctl({ t: "padVolume", pad: i, v: c.volume });
      if (c.path) {
        try {
          await padLoad(i, c.path);
        } catch {
          // File moved or deleted: keep the slot, mark it missing.
          c.name = `${c.name} (missing)`;
          c.path = null;
          this.render(i);
        }
      }
    }
  }

  press(i: number) {
    if (this.held.has(i)) return;
    this.held.add(i);
    if (!this.cfg[i].path) {
      this.pick(i);
      return;
    }
    ctl({ t: "padTrigger", pad: i });
  }

  release(i: number) {
    if (!this.held.delete(i)) return;
    ctl({ t: "padRelease", pad: i });
  }

  stopAll() {
    ctl({ t: "padStopAll" });
  }

  async pick(i: number) {
    const { open } = await import("@tauri-apps/plugin-dialog");
    const path = await open({ multiple: false, filters: [{ name: "Audio", extensions: AUDIO_EXT }] });
    this.held.delete(i);
    if (typeof path === "string") await this.load(i, path);
  }

  async load(i: number, path: string) {
    try {
      const info = await padLoad(i, path);
      this.cfg[i].path = path;
      this.cfg[i].name = info?.name ?? "";
      this.save();
      this.render(i);
    } catch (e) {
      toast(String(e));
    }
  }

  private async clear(i: number) {
    await padLoad(i, null);
    this.cfg[i] = { path: null, name: "", mode: "oneShot", volume: 1 };
    ctl({ t: "padMode", pad: i, mode: "oneShot" });
    ctl({ t: "padVolume", pad: i, v: 1 });
    this.save();
    this.render(i);
  }

  private set(i: number, patch: Partial<PadCfg>) {
    Object.assign(this.cfg[i], patch);
    if (patch.mode) ctl({ t: "padMode", pad: i, mode: patch.mode });
    if (patch.volume !== undefined) ctl({ t: "padVolume", pad: i, v: patch.volume });
    this.save();
    this.render(i);
  }

  private menu(i: number, x: number, y: number) {
    document.querySelector(".menu")?.remove();
    const m = el("div", "menu");
    const item = (label: string, fn: () => void, sel = false) => {
      const d = el("div", sel ? "sel" : "", label);
      d.addEventListener("click", () => {
        m.remove();
        fn();
      });
      m.append(d);
    };
    const c = this.cfg[i];
    item(c.path ? "Replace sound…" : "Load sound…", () => this.pick(i));
    m.append(el("hr"));
    item("One-shot", () => this.set(i, { mode: "oneShot" }), c.mode === "oneShot");
    item("Loop (press to toggle)", () => this.set(i, { mode: "loop" }), c.mode === "loop");
    item("Gate (plays while held)", () => this.set(i, { mode: "gate" }), c.mode === "gate");
    m.append(el("hr"));
    for (const v of [0.25, 0.5, 0.75, 1, 1.25]) item(`Volume ${v * 100}%`, () => this.set(i, { volume: v }), c.volume === v);
    if (c.path) {
      m.append(el("hr"));
      item("Clear pad", () => this.clear(i));
    }
    document.body.append(m);
    const r = m.getBoundingClientRect();
    m.style.left = `${Math.min(x, innerWidth - r.width - 4)}px`;
    m.style.top = `${Math.min(y, innerHeight - r.height - 4)}px`;
    setTimeout(() => addEventListener("pointerdown", (e) => !m.contains(e.target as Node) && m.remove(), { once: true }));
  }

  private render(i: number) {
    const c = this.cfg[i];
    const p = this.els[i];
    p.className = "pad " + (c.path ? "loaded" : "empty");
    const key = i < 8 ? `${i + 1}` : `⇧${i - 7}`;
    const top = el("div", "n");
    top.append(el("span", "", key), el("span", "", c.path ? `${MODE_BADGE[c.mode]} ${Math.round(c.volume * 100)}%` : ""));
    p.replaceChildren(top, el("div", "nm", c.name || "empty"));
    p.title = c.path ?? "Click or right-click to load your own sound";
  }

  private save() {
    localStorage.setItem(STORE, JSON.stringify(this.cfg));
  }

  /** Light up pads that are playing (bitmask from the engine). */
  update(bits: number) {
    for (let i = 0; i < COUNT; i++) this.els[i].classList.toggle("playing", !!(bits & (1 << i)));
  }

  padElement(i: number) {
    return this.els[i];
  }
}

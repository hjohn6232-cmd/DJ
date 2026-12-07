// Soundboard: 16 pads playing the user's own sounds, organised in presets.
// Edits save into the selected preset automatically.
import { ctl, padLoad, toast } from "./api";
import { readStore, writeStore } from "./store";
import { confirmBox, el, promptText, showMenu } from "./widgets";

type Mode = "oneShot" | "loop" | "gate";
interface PadCfg {
  path: string | null;
  name: string;
  mode: Mode;
  volume: number;
}
interface Preset {
  id: string;
  name: string;
  pads: PadCfg[];
}
interface SbData {
  current: string;
  presets: Preset[];
}

const COUNT = 16;
const MODE_BADGE: Record<Mode, string> = { oneShot: "1×", loop: "∞", gate: "hold" };
const AUDIO_EXT = ["mp3", "wav", "flac", "m4a", "aac", "mp4", "ogg"];
const NEW = "__new__";
const emptyPad = (): PadCfg => ({ path: null, name: "", mode: "oneShot", volume: 1 });
const emptyPads = () => Array.from({ length: COUNT }, emptyPad);
const newId = () => Math.random().toString(36).slice(2, 10);

export class Soundboard {
  private data: SbData = { current: "", presets: [] };
  private els: HTMLElement[] = [];
  private held = new Set<number>();
  private sel = document.getElementById("sb-preset") as HTMLSelectElement;

  constructor(root: HTMLElement) {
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
    }
    this.sel.addEventListener("change", () => {
      const v = this.sel.value;
      this.sel.blur();
      if (v === NEW) this.saveAs(true);
      else this.switchTo(v);
    });
    document.getElementById("sb-save")!.addEventListener("click", () => this.rename());
    document.getElementById("sb-saveas")!.addEventListener("click", () => this.saveAs(false));
    document.getElementById("sb-delete")!.addEventListener("click", () => this.remove());
  }

  private get preset(): Preset {
    return this.data.presets.find((p) => p.id === this.data.current) ?? this.data.presets[0];
  }
  private get cfg(): PadCfg[] {
    return this.preset.pads;
  }

  /** Read presets and load the current one into the engine (call after audio starts). */
  async restore() {
    this.data = await readStore<SbData>("soundboard", { current: "", presets: [] });
    if (!this.data.presets.length) {
      // Migrate pads from the first build.
      const old = JSON.parse(localStorage.getItem("opendeck.pads") ?? "[]") as Partial<PadCfg>[];
      const pads = emptyPads().map((p, i) => ({ ...p, ...old[i] }));
      this.data.presets.push({ id: newId(), name: "Default", pads });
      localStorage.removeItem("opendeck.pads");
    }
    if (!this.data.presets.some((p) => p.id === this.data.current)) this.data.current = this.data.presets[0].id;
    this.save();
    await this.applyPreset();
  }

  /** Re-send every pad of the current preset to the engine (also after an audio restart). */
  async applyPreset() {
    this.renderPresets();
    ctl({ t: "padStopAll" });
    for (let i = 0; i < COUNT; i++) {
      const c = this.cfg[i];
      ctl({ t: "padMode", pad: i, mode: c.mode });
      ctl({ t: "padVolume", pad: i, v: c.volume });
      try {
        await padLoad(i, c.path);
      } catch {
        // File moved or deleted: keep the slot, mark it missing (not saved, so it recovers if the file returns).
        // Clear the engine slot so the previous preset's sound can't play from it.
        await padLoad(i, null).catch(() => {});
        this.render(i, true);
        continue;
      }
      this.render(i);
    }
  }

  private async switchTo(id: string) {
    if (id === this.data.current) return;
    this.data.current = id;
    this.save();
    await this.applyPreset();
  }

  private async saveAs(empty: boolean) {
    const name = await promptText(empty ? "New empty preset" : "Save pads as a new preset", empty ? `Preset ${this.data.presets.length + 1}` : `${this.preset.name} (copy)`, "Create");
    if (!name) {
      this.renderPresets();
      return;
    }
    const pads = empty ? emptyPads() : this.cfg.map((p) => ({ ...p }));
    const p = { id: newId(), name, pads };
    this.data.presets.push(p);
    this.data.current = p.id;
    this.save();
    await this.applyPreset();
  }

  private async rename() {
    const name = await promptText("Rename preset", this.preset.name, "Rename");
    if (!name) return;
    this.preset.name = name;
    this.save();
    this.renderPresets();
  }

  private async remove() {
    if (this.data.presets.length <= 1) {
      toast("This is the only preset. Use “Clear pad” on each pad, or create another preset first.");
      return;
    }
    if (!(await confirmBox(`Delete the preset “${this.preset.name}”? Your sound files are not touched.`, "Delete"))) return;
    this.data.presets = this.data.presets.filter((p) => p !== this.preset);
    this.data.current = this.data.presets[0].id;
    this.save();
    await this.applyPreset();
  }

  private renderPresets() {
    this.sel.replaceChildren(
      ...this.data.presets.map((p) => new Option(p.name, p.id)),
      new Option("+ New empty preset…", NEW),
    );
    this.sel.value = this.data.current;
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
    this.cfg[i] = emptyPad();
    ctl({ t: "padMode", pad: i, mode: "oneShot" });
    ctl({ t: "padVolume", pad: i, v: 1 });
    this.save();
    this.render(i);
  }

  private async rename1(i: number) {
    const name = await promptText("Pad name", this.cfg[i].name, "Rename");
    if (name) this.set(i, { name });
  }

  private set(i: number, patch: Partial<PadCfg>) {
    Object.assign(this.cfg[i], patch);
    if (patch.mode) ctl({ t: "padMode", pad: i, mode: patch.mode });
    if (patch.volume !== undefined) ctl({ t: "padVolume", pad: i, v: patch.volume });
    this.save();
    this.render(i);
  }

  private menu(i: number, x: number, y: number) {
    const c = this.cfg[i];
    showMenu(x, y, [
      { label: c.path ? "Replace sound…" : "Load sound…", action: () => this.pick(i) },
      ...(c.path ? [{ label: "Rename…", action: () => this.rename1(i) }] : []),
      "-",
      { label: "One-shot", selected: c.mode === "oneShot", action: () => this.set(i, { mode: "oneShot" }) },
      { label: "Loop (press to toggle)", selected: c.mode === "loop", action: () => this.set(i, { mode: "loop" }) },
      { label: "Gate (plays while held)", selected: c.mode === "gate", action: () => this.set(i, { mode: "gate" }) },
      "-",
      ...[0.25, 0.5, 0.75, 1, 1.25].map((v) => ({ label: `Volume ${v * 100}%`, selected: c.volume === v, action: () => this.set(i, { volume: v }) })),
      ...(c.path ? ["-" as const, { label: "Clear pad", danger: true, action: () => this.clear(i) }] : []),
    ]);
  }

  private render(i: number, missing = false) {
    const c = this.cfg[i];
    const p = this.els[i];
    p.className = "pad " + (c.path && !missing ? "loaded" : "empty");
    const key = i < 8 ? `${i + 1}` : `⇧${i - 7}`;
    const top = el("div", "n");
    top.append(el("span", "", key), el("span", "", c.path ? `${MODE_BADGE[c.mode]} ${Math.round(c.volume * 100)}%` : ""));
    p.replaceChildren(top, el("div", "nm", missing ? `${c.name} (missing)` : c.name || "empty"));
    p.title = c.path ?? "Click or right-click to load your own sound";
  }

  private save() {
    writeStore("soundboard", this.data);
  }

  /** Light up pads that are playing (bitmask from the engine). */
  update(bits: number, pending = 0) {
    for (let i = 0; i < COUNT; i++) {
      this.els[i].classList.toggle("playing", !!(bits & (1 << i)));
      this.els[i].classList.toggle("pending", !!(pending & (1 << i)));
    }
  }

  padElement(i: number) {
    return this.els[i];
  }
}

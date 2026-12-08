// One deck: header, overview, performance pads (hot cues / loops / rolls / beat jump),
// spinning platter (scratch), pitch fader, loop & mode tools, transport, plus its
// scrolling waveform in the top strip.
import { ctl, DeckSnap, keyName, loadTrack, prepareStems, toast, trackWaveform, TrackInfo } from "./api";
import { settings } from "./settings";
import { el, fitCanvas, fmtTime, MenuItem, promptText, showMenu, vslider } from "./widgets";

/** Seconds of audio per platter revolution (33⅓ rpm). */
const REV_SEC = 1.8;
export const HOTCUE_COLORS = ["#ff4d6d", "#ff9f2e", "#ffd23f", "#7ee07e", "#2fd6c3", "#4da3ff", "#a77bff", "#ff6ad5"];

export type PadMode = "cues" | "loop" | "roll" | "jump";
export const PAD_MODES: PadMode[] = ["cues", "loop", "roll", "jump"];
const MODE_LABEL: Record<PadMode, string> = { cues: "CUES", loop: "LOOP", roll: "ROLL", jump: "JUMP" };
const LOOP_SIZES = [1 / 4, 1 / 2, 1, 2, 4, 8, 16, 32];
const ROLL_SIZES = [1 / 16, 1 / 8, 1 / 4, 1 / 2, 1, 2, 4, 8];
const JUMP_SIZES = [-16, -8, -4, -1, 1, 4, 8, 16];
export const STEMS = ["VOC", "DRUM", "BASS", "MEL"] as const;
const STEM_FULL = ["vocals", "drums", "bass", "melody"];
const beatsLabel = (b: number) => (b >= 1 ? String(b) : `1/${Math.round(1 / b)}`);

/** Mix a hex colour towards black (f<0) or white (f>0). */
function shade(hex: string, f: number) {
  const n = parseInt(hex.slice(1), 16);
  const ch = [(n >> 16) & 255, (n >> 8) & 255, n & 255].map((c) => Math.round(f < 0 ? c * (1 + f) : c + (255 - c) * f));
  return `rgb(${ch.join(",")})`;
}

export const emptySnap = (): DeckSnap => ({
  pos: 0, speed: 0, rate: 1, cue: 0, playing: false, sync: false, level: 0, hotcues: [],
  bpm: 0, firstBeat: 0, loopIn: null, loopOut: null, loopActive: false, slip: false, slipPos: null,
  quantize: false, keylock: false, keyShift: 0,
});

export class Deck {
  info: TrackInfo | null = null;
  path: string | null = null;
  snap: DeckSnap = emptySnap();
  mode: PadMode = "cues";
  /** Called after a track has loaded (main wires this to the library). */
  onLoaded: (path: string, info: TrackInfo) => void = () => {};
  /** Set by main: the other deck, for "match key". */
  other: Deck | null = null;

  private wf: Uint8Array | null = null;
  private overviewImg: HTMLCanvasElement | null = null;
  private range = settings.pitchRange;
  private draggingPitch = false;
  private loading = false;
  /** Bumped on every load; stem splits started for an older load give up. */
  private loadGen = 0;
  private taps: number[] = [];
  private heldRoll = new Set<number>();

  private titleEl = el("div", "t", "No track loaded");
  private artistEl = el("div", "ar", "Load from a tracklist, drop a file here, or press LOAD");
  private bpmEl = el("div", "bpm", "--.-");
  private keyEl = el("div", "key", "");
  private tempoEl = el("div", "tempo", "0.00%");
  private timeEl = el("div", "time", "-0:00.0");
  private overview = el("canvas", "overview");
  private platter = el("canvas", "platter");
  private modeBtn = el("button", "padmode", "CUES");
  private padBtns: HTMLButtonElement[] = [];
  private pitch!: HTMLInputElement;
  private rangeSel = el("select");
  private pitchVal = el("div", "val", "0.00%");
  private btnCue = el("button", "cue", "CUE");
  private btnPlay = el("button", "play", "▶ ❚❚");
  private btnSync = el("button", "sync", "SYNC");
  private tools: Record<string, HTMLButtonElement> = {};
  private stemBtns: HTMLButtonElement[] = [];
  private stemStatus = el("span", "stem-status");
  /** Stem on/off (vocals, drums, bass, melody). */
  stemOn = [true, true, true, true];
  stemsReady = false;
  /** Load generation whose stems are being split right now (null = idle). */
  private stemsBusy: number | null = null;

  get isLoading() {
    return this.loading;
  }

  constructor(public readonly idx: number, public readonly root: HTMLElement, private wave: HTMLCanvasElement) {
    this.build();
    this.setMode("cues");
  }

  private get color() {
    const main = this.idx === 0 ? settings.colorA : settings.colorB;
    return { main, low: shade(main, -0.4), mid: shade(main, 0.35) };
  }

  /** Beat length in seconds at the track's own tempo (0 = unknown). */
  private get beatSec() {
    return this.snap.bpm > 0 ? 60 / this.snap.bpm : 0;
  }

  private build() {
    const d = this.idx;
    const head = el("div", "deck-head");
    const letter = el("div", "deck-letter", d === 0 ? "A" : "B");
    const title = el("div", "deck-title");
    title.append(this.titleEl, this.artistEl);
    const stats = el("div", "deck-stats");
    const bpmRow = el("div", "bpm-row");
    bpmRow.append(this.keyEl, this.bpmEl);
    stats.append(bpmRow, this.tempoEl, this.timeEl);
    head.append(letter, title, stats);
    this.bpmEl.title = "Click in time with the beat to tap the tempo";
    this.bpmEl.addEventListener("pointerdown", () => this.tap());
    this.keyEl.title = "Musical key (Camelot). Use GRID ▾ to shift or match it.";

    // Overview: click to jump.
    this.overview.addEventListener("pointerdown", (e) => {
      if (!this.info) return;
      const r = this.overview.getBoundingClientRect();
      ctl({ t: "seek", deck: d, sec: ((e.clientX - r.left) / r.width) * this.info.duration });
    });

    // Performance pads with a mode switch.
    const pads = el("div", "hotcues");
    this.modeBtn.title = "Pad mode: hot cues, auto loops, loop rolls, beat jump (click to change, right-click for the list)";
    this.modeBtn.addEventListener("click", () => this.setMode(PAD_MODES[(PAD_MODES.indexOf(this.mode) + 1) % PAD_MODES.length]));
    this.modeBtn.addEventListener("contextmenu", (e) => {
      e.preventDefault();
      showMenu(e.clientX, e.clientY, PAD_MODES.map((m) => ({ label: MODE_LABEL[m], selected: m === this.mode, action: () => this.setMode(m) })));
    });
    pads.append(this.modeBtn);
    for (let i = 0; i < 8; i++) {
      const b = el("button", "hc", String(i + 1));
      b.addEventListener("pointerdown", (e) => {
        if (e.button !== 0) return;
        b.setPointerCapture(e.pointerId);
        if (e.shiftKey && this.mode === "cues") ctl({ t: "hotCueClear", deck: d, idx: i });
        else this.padPress(i);
      });
      b.addEventListener("pointerup", () => this.padRelease(i));
      b.addEventListener("pointercancel", () => this.padRelease(i));
      b.addEventListener("contextmenu", (e) => {
        e.preventDefault();
        if (this.mode === "cues") ctl({ t: "hotCueClear", deck: d, idx: i });
      });
      this.padBtns.push(b);
      pads.append(b);
    }

    // Platter: drag to scratch.
    const pw = el("div", "platter-wrap");
    pw.append(this.platter);
    let lastAngle = 0;
    const angleOf = (e: PointerEvent) => {
      const r = this.platter.getBoundingClientRect();
      return Math.atan2(e.clientY - (r.top + r.height / 2), e.clientX - (r.left + r.width / 2));
    };
    this.platter.addEventListener("pointerdown", (e) => {
      if (!this.info) return;
      const r = this.platter.getBoundingClientRect();
      const dist = Math.hypot(e.clientX - (r.left + r.width / 2), e.clientY - (r.top + r.height / 2));
      if (dist > Math.min(r.width, r.height) / 2) return; // outside the record
      this.platter.setPointerCapture(e.pointerId);
      lastAngle = angleOf(e);
      ctl({ t: "touch", deck: d, on: true });
    });
    this.platter.addEventListener("pointermove", (e) => {
      if (!this.platter.hasPointerCapture(e.pointerId)) return;
      const a = angleOf(e);
      let delta = a - lastAngle;
      if (delta > Math.PI) delta -= 2 * Math.PI;
      if (delta < -Math.PI) delta += 2 * Math.PI;
      lastAngle = a;
      ctl({ t: "scratch", deck: d, sec: (delta / (2 * Math.PI)) * REV_SEC * settings.scratchSens });
    });
    const release = () => ctl({ t: "touch", deck: d, on: false });
    this.platter.addEventListener("pointerup", release);
    this.platter.addEventListener("pointercancel", release);

    // Pitch fader: top = slower, like a CDJ.
    const pitchCol = el("div", "pitch");
    this.pitch = vslider(-1, 1, 0.0005, 0, false);
    this.pitch.addEventListener("input", () => {
      this.draggingPitch = true;
      this.sendRate();
    });
    this.pitch.addEventListener("change", () => (this.draggingPitch = false));
    this.pitch.addEventListener("dblclick", () => {
      this.pitch.value = "0";
      this.sendRate();
    });
    for (const r of [8, 16, 50]) this.rangeSel.add(new Option(`±${r}%`, String(r)));
    this.rangeSel.value = String(this.range);
    this.rangeSel.addEventListener("change", () => {
      this.setRange(Number(this.rangeSel.value));
      this.rangeSel.blur();
    });
    pitchCol.append(this.rangeSel, this.pitch, this.pitchVal);

    const body = el("div", "deck-body");
    body.append(pw, pitchCol);

    // Loop and mode tools.
    const tools = el("div", "tools");
    const tool = (key: string, label: string, title: string, fn: (e: MouseEvent) => void) => {
      const b = el("button", "tool", label);
      b.title = title;
      b.addEventListener("click", (e) => {
        fn(e);
        b.blur();
      });
      this.tools[key] = b;
      return b;
    };
    tools.append(
      tool("in", "IN", "Loop in: mark the loop start here", () => ctl({ t: "loopIn", deck: d })),
      tool("out", "OUT", "Loop out: close the loop here and start looping", () => ctl({ t: "loopOut", deck: d })),
      tool("reloop", "⟲", "Exit the loop, or jump back into the last loop", () => ctl({ t: "reloop", deck: d })),
      tool("half", "½", "Halve the loop", () => ctl({ t: "loopScale", deck: d, f: 0.5 })),
      tool("double", "×2", "Double the loop", () => ctl({ t: "loopScale", deck: d, f: 2 })),
      el("span", "sep"),
      tool("q", "Q", "Quantize: hot cues, loops and jumps snap to the beat grid", () => this.setQuantize(!this.snap.quantize)),
      tool("slip", "SLIP", "Slip: after a scratch, loop or roll the track carries on where it would have been", () => this.setSlip(!this.snap.slip)),
      tool("keylock", "KEY", "Key lock: change the tempo without changing the pitch", () => this.setKeylock(!this.snap.keylock)),
      tool("grid", "GRID ▾", "Beat grid and key tools", (e) => this.gridMenu(e)),
    );

    // Transport.
    const tr = el("div", "transport");
    // Release only what this button pressed, so hovering doesn't cancel a key or controller hold.
    let cueHeld = false;
    const cueUp = () => {
      if (cueHeld) ctl({ t: "cueRelease", deck: d });
      cueHeld = false;
    };
    this.btnCue.addEventListener("pointerdown", () => {
      cueHeld = true;
      ctl({ t: "cuePress", deck: d });
    });
    this.btnCue.addEventListener("pointerup", cueUp);
    this.btnCue.addEventListener("pointerleave", cueUp);
    this.btnPlay.addEventListener("click", () => ctl({ t: "play", deck: d }));
    this.btnSync.addEventListener("click", () => ctl({ t: "sync", deck: d, on: !this.snap.sync }));
    const nudge = (label: string, sign: number) => {
      const b = el("button", "small", label);
      b.title = "Nudge (pitch bend)";
      let held = false;
      const up = () => {
        if (held) this.nudge(0);
        held = false;
      };
      b.addEventListener("pointerdown", () => {
        held = true;
        this.nudge(sign);
      });
      b.addEventListener("pointerup", up);
      b.addEventListener("pointerleave", up);
      return b;
    };
    const small = (label: string, title: string, fn: () => void) => {
      const b = el("button", "small", label);
      b.title = title;
      b.addEventListener("click", fn);
      return b;
    };
    tr.append(
      this.btnCue, this.btnPlay, this.btnSync, nudge("◀", -1), nudge("▶", 1),
      el("div", "spacer"),
      small("BRAKE", "Vinyl brake: slow to a stop", () => ctl({ t: "brake", deck: d })),
      small("SPIN", "Spin back: throw the record backwards", () => ctl({ t: "spinback", deck: d })),
      small("LOAD", "Open a file on this deck", () => this.pickFile()),
    );

    // Stems: mute or solo vocals / drums / bass / melody.
    const stems = el("div", "stems");
    const lbl = el("span", "stem-lbl", "STEMS");
    lbl.title = "Stems: click to mute a part, right-click (or Shift-click) to hear it alone. The first press splits the track (10–25 s).";
    stems.append(lbl);
    STEMS.forEach((name, i) => {
      const b = el("button", "stem on", name);
      b.title = `${STEM_FULL[i]}: click to mute, right-click to solo`;
      b.addEventListener("click", (e) => {
        if (e.shiftKey) this.soloStem(i);
        else this.toggleStem(i);
        b.blur();
      });
      b.addEventListener("contextmenu", (e) => {
        e.preventDefault();
        this.soloStem(i);
      });
      this.stemBtns.push(b);
      stems.append(b);
    });
    stems.append(this.stemStatus);

    this.root.append(head, this.overview, pads, body, stems, tools, tr);
  }

  // ---------- performance pads ----------

  setMode(m: PadMode) {
    for (const i of this.heldRoll) this.padRelease(i);
    this.mode = m;
    this.modeBtn.textContent = MODE_LABEL[m];
    this.root.dataset.mode = m;
    this.padBtns.forEach((b, i) => {
      b.classList.remove("set", "on");
      if (m === "cues") {
        b.textContent = String(i + 1);
        b.style.setProperty("--hc", HOTCUE_COLORS[i]);
      } else {
        const c = m === "jump" ? "#4da3ff" : m === "roll" ? "#a77bff" : "#7ee07e";
        b.style.setProperty("--hc", c);
        b.textContent = m === "loop" ? beatsLabel(LOOP_SIZES[i]) : m === "roll" ? beatsLabel(ROLL_SIZES[i]) : (JUMP_SIZES[i] > 0 ? "+" : "−") + Math.abs(JUMP_SIZES[i]);
        b.title =
          m === "loop" ? `Auto loop ${b.textContent} beat${LOOP_SIZES[i] === 1 ? "" : "s"} (press again to exit)`
          : m === "roll" ? `Loop roll ${b.textContent} beat while held; the track carries on underneath`
          : `Jump ${b.textContent} beat${Math.abs(JUMP_SIZES[i]) === 1 ? "" : "s"}`;
      }
    });
    this.update(this.snap);
  }

  padPress(i: number) {
    const d = this.idx;
    switch (this.mode) {
      case "cues":
        return this.hotCue(i);
      case "loop":
        return ctl({ t: "loopAuto", deck: d, beats: LOOP_SIZES[i] });
      case "roll":
        this.heldRoll.add(i);
        return ctl({ t: "loopRoll", deck: d, beats: ROLL_SIZES[i], on: true });
      case "jump":
        return ctl({ t: "beatJump", deck: d, beats: JUMP_SIZES[i] });
    }
  }

  padRelease(i: number) {
    if (!this.heldRoll.delete(i)) return;
    if (this.heldRoll.size) {
      // Another roll pad is still held: switch back to it.
      const j = [...this.heldRoll].pop()!;
      ctl({ t: "loopRoll", deck: this.idx, beats: ROLL_SIZES[j], on: true });
    } else {
      ctl({ t: "loopRoll", deck: this.idx, beats: ROLL_SIZES[i], on: false });
    }
  }

  hotCue(i: number) {
    ctl({ t: "hotCue", deck: this.idx, idx: i });
  }

  // ---------- stems ----------

  toggleStem(i: number) {
    this.setStems(this.stemOn.map((on, j) => (j === i ? !on : on)));
  }

  /** Solo one part; soloing the part that is already alone brings everything back. */
  soloStem(i: number) {
    const alone = this.stemOn.every((on, j) => on === (j === i));
    this.setStems(this.stemOn.map((_, j) => alone || j === i));
  }

  async setStems(on: boolean[]) {
    if (!this.info) return;
    const before = this.stemOn;
    this.stemOn = on;
    this.renderStems();
    if (!this.stemsReady && on.some((x) => !x)) {
      const ok = await this.prepareStems();
      if (!ok) {
        // Couldn't split: show what is really playing.
        if (this.stemOn === on) {
          this.stemOn = before.every((x) => x) ? before : [true, true, true, true];
          this.renderStems();
        }
        return;
      }
    }
    this.sendStems();
  }

  private sendStems() {
    this.stemOn.forEach((on, stem) => ctl({ t: "stemGain", deck: this.idx, stem, v: on ? 1 : 0 }));
  }

  private renderStems() {
    this.stemBtns.forEach((b, i) => b.classList.toggle("on", this.stemOn[i]));
    this.root.classList.toggle("stems-cut", this.stemOn.some((x) => !x));
  }

  /** Split the loaded track into stems in the background. */
  async prepareStems(): Promise<boolean> {
    if (this.stemsReady) return true;
    if (!this.path) return false;
    const gen = this.loadGen;
    if (this.stemsBusy === gen) {
      // Already splitting this load: wait for that run.
      while (this.stemsBusy === gen) await new Promise((r) => setTimeout(r, 200));
      return this.stemsReady && this.loadGen === gen;
    }
    this.stemsBusy = gen;
    this.stemStatus.textContent = settings.stemEngine === "neural" ? "AI…" : "splitting…";
    try {
      for (let tries = 0; ; tries++) {
        try {
          const ok = await prepareStems(this.idx, settings.stemEngine === "neural");
          if (this.loadGen !== gen) return false;
          this.stemsReady = ok;
          this.stemStatus.textContent = "";
          if (ok) this.sendStems();
          return ok;
        } catch (e) {
          // The previous track's split may still be winding down.
          if (tries < 10 && String(e).includes("already")) await new Promise((r) => setTimeout(r, 300));
          else throw e;
        }
      }
    } catch (e) {
      this.stemStatus.textContent = "";
      toast(`Stems: ${e}`);
      return false;
    } finally {
      if (this.stemsBusy === gen) this.stemsBusy = null;
    }
  }

  /** Progress from the "stems" event, 0..1. */
  stemProgress(p: number) {
    if (this.stemsBusy !== this.loadGen) return;
    const ai = settings.stemEngine === "neural";
    // AI splits run one at a time: 0 % while another track (or a tracklist) is being done.
    this.stemStatus.textContent = p >= 1 ? "" : ai && p === 0 ? "AI: waiting…" : `${ai ? "AI" : "splitting"} ${Math.round(p * 100)}%`;
  }

  // ---------- modes ----------

  setQuantize(on: boolean) {
    ctl({ t: "quantize", deck: this.idx, on });
  }
  setSlip(on: boolean) {
    ctl({ t: "slip", deck: this.idx, on });
  }
  setKeylock(on: boolean) {
    ctl({ t: "keyLock", deck: this.idx, on });
  }
  setKeyShift(semis: number) {
    ctl({ t: "keyShift", deck: this.idx, semis: Math.max(-12, Math.min(12, semis)) });
  }

  // ---------- beat grid & key ----------

  private setGrid(bpm: number, firstBeat: number) {
    ctl({ t: "grid", deck: this.idx, bpm, beat: firstBeat });
  }

  /** Tap tempo on the BPM display: sets the grid tempo (at the track's own speed). */
  private tap() {
    if (!this.info) return;
    const now = performance.now();
    if (this.taps.length && now - this.taps[this.taps.length - 1] > 2000) this.taps = [];
    this.taps.push(now);
    if (this.taps.length > 8) this.taps.shift();
    if (this.taps.length < 4) {
      this.bpmEl.textContent = `TAP ${this.taps.length}`;
      return;
    }
    const iv = (this.taps[this.taps.length - 1] - this.taps[0]) / (this.taps.length - 1);
    const played = 60000 / iv; // tempo heard, including the pitch fader
    const bpm = Math.round((played / Math.max(0.05, this.snap.rate)) * 100) / 100;
    this.setGrid(bpm, this.snap.firstBeat);
  }

  /** Semitones the listener hears relative to the track's own key. */
  heardShift() {
    return this.snap.keyShift + (this.snap.keylock ? 0 : 12 * Math.log2(Math.max(0.05, this.snap.rate)));
  }

  private matchKey() {
    const o = this.other;
    if (!this.info || this.info.key < 0 || !o?.info || o.info.key < 0) {
      toast("Both decks need a track with a detected key.");
      return;
    }
    // Compare as relative-major pitch classes so e.g. Am and C count as a match.
    const maj = (k: number) => (k >= 12 ? (k - 12 + 3) % 12 : k);
    // With key lock on, what we hear is simply our key + our shift.
    let shift = Math.round(maj(o.info.key) + o.heardShift() - maj(this.info.key)) % 12;
    if (shift > 6) shift -= 12;
    if (shift < -6) shift += 12;
    if (!this.snap.keylock) this.setKeylock(true);
    this.setKeyShift(shift);
    toast(shift ? `Deck ${this.idx === 0 ? "A" : "B"} shifted ${shift > 0 ? "+" : ""}${shift} semitone${Math.abs(shift) === 1 ? "" : "s"} to match` : "Keys already match");
  }

  private async gridMenu(e: MouseEvent) {
    if (!this.info) return;
    // Labels use the state now; actions read the live state when clicked.
    const s = this.snap;
    const live = () => this.snap;
    const beat = this.beatSec;
    const items: MenuItem[] = [
      { label: "Set beat 1 here", action: () => this.setGrid(live().bpm, live().pos) },
      { label: "Move grid earlier (−10 ms)", action: () => this.setGrid(live().bpm, live().firstBeat - 0.01) },
      { label: "Move grid later (+10 ms)", action: () => this.setGrid(live().bpm, live().firstBeat + 0.01) },
      ...(beat ? [{ label: "Move grid by half a beat", action: () => this.setGrid(live().bpm, live().firstBeat + beat / 2) }] : []),
      "-",
      { label: `Double BPM (${(s.bpm * 2).toFixed(1)})`, action: () => this.setGrid(live().bpm * 2, live().firstBeat) },
      { label: `Halve BPM (${(s.bpm / 2).toFixed(1)})`, action: () => this.setGrid(live().bpm / 2, live().firstBeat) },
      {
        label: "Type the BPM…",
        action: async () => {
          const v = Number((await promptText("Track BPM (at 0% pitch)", live().bpm.toFixed(2), "Set"))?.replace(",", "."));
          if (v > 20 && v < 400) this.setGrid(v, live().firstBeat);
          else if (v) toast("BPM must be between 20 and 400");
        },
      },
      { label: "Tap tempo: click the BPM number in time", action: () => toast("Click the BPM number at the top of the deck 4+ times in time with the beat") },
      { label: "Reset to the detected grid", action: () => this.setGrid(this.info!.bpm, this.info!.first_beat) },
      "-",
      { label: "Key +1 semitone", action: () => this.setKeyShift(live().keyShift + 1) },
      { label: "Key −1 semitone", action: () => this.setKeyShift(live().keyShift - 1) },
      { label: "Match key to the other deck", action: () => this.matchKey() },
      ...(s.keyShift ? [{ label: "Reset key", action: () => this.setKeyShift(0) }] : []),
    ];
    const r = (e.currentTarget as HTMLElement | null)?.getBoundingClientRect();
    showMenu(r ? r.left : e.clientX, r ? r.bottom + 2 : e.clientY, items);
  }

  // ---------- transport ----------

  nudge(sign: number) {
    ctl({ t: "nudge", deck: this.idx, v: (sign * settings.nudge) / 100 });
  }

  /** Change the pitch range. The tempo stays where it is: the fader moves instead. */
  setRange(r: number) {
    const pct = (this.snap.rate - 1) * 100;
    this.range = r;
    this.rangeSel.value = String(r);
    this.pitch.value = String(Math.max(-1, Math.min(1, pct / r)));
    // Synced decks keep following the leader; only re-send when the old tempo doesn't fit the new range.
    if (!this.snap.sync && Math.abs(pct) > r) this.sendRate();
  }

  /** Pitch fader position −1..1 (for MIDI). */
  setPitch(v: number) {
    this.pitch.value = String(Math.max(-1, Math.min(1, v)));
    this.sendRate();
  }

  private sendRate() {
    ctl({ t: "rate", deck: this.idx, v: 1 + (Number(this.pitch.value) * this.range) / 100 });
  }

  async pickFile() {
    const { open } = await import("@tauri-apps/plugin-dialog");
    const path = await open({
      multiple: false,
      filters: [{ name: "Audio", extensions: ["mp3", "wav", "flac", "m4a", "aac", "mp4", "ogg"] }],
    });
    if (typeof path === "string") await this.load(path);
  }

  async load(path: string) {
    const name = this.idx === 0 ? "A" : "B";
    if (this.snap.playing && settings.loadLock) {
      toast(`Deck ${name} is playing. Pause it first (or turn off load protection in Settings → Decks).`);
      return false;
    }
    if (this.loading) return false;
    this.loading = true;
    this.loadGen++;
    this.titleEl.textContent = "Loading…";
    this.artistEl.textContent = path.split(/[\\/]/).pop() ?? "";
    try {
      const info = await loadTrack(this.idx, path);
      this.info = info;
      this.path = path;
      this.wf = await trackWaveform(this.idx);
      this.overviewImg = null;
      this.taps = [];
      this.titleEl.textContent = info.title;
      this.artistEl.textContent = info.artist || "Unknown artist";
      // New track: all stems back on (the engine keeps the levels per deck).
      this.stemsReady = false;
      this.stemOn = [true, true, true, true];
      this.renderStems();
      this.sendStems();
      this.stemStatus.textContent = "";
      this.onLoaded(path, info);
      if (settings.autoStems) this.prepareStems();
      return true;
    } catch (e) {
      this.titleEl.textContent = this.info?.title ?? "No track loaded";
      this.artistEl.textContent = this.info?.artist ?? "";
      toast(String(e));
      return false;
    } finally {
      this.loading = false;
    }
  }

  update(s: DeckSnap) {
    this.snap = s;
    this.btnPlay.classList.toggle("on", s.playing);
    this.btnSync.classList.toggle("on", s.sync);
    this.btnCue.classList.toggle("on", !s.playing && Math.abs(s.pos - s.cue) < 0.01 && !!this.info);
    const pct = (s.rate - 1) * 100;
    if (s.sync && !this.draggingPitch) {
      this.pitch.value = String(Math.max(-1, Math.min(1, pct / this.range)));
    }
    const sign = pct >= 0 ? "+" : "";
    this.pitchVal.textContent = `${sign}${pct.toFixed(2)}%`;
    this.tempoEl.textContent = `${sign}${pct.toFixed(2)}%`;

    // Pads.
    const loopBeats = s.loopActive && s.loopIn !== null && s.loopOut !== null && this.beatSec ? (s.loopOut - s.loopIn) / this.beatSec : 0;
    this.padBtns.forEach((b, i) => {
      if (this.mode === "cues") {
        const h = s.hotcues[i] ?? null;
        b.classList.toggle("set", h !== null);
        const label = h !== null ? this.phraseAt(h) : "";
        const text = label ? `${i + 1} ${label}` : String(i + 1);
        if (b.textContent !== text) b.textContent = text;
        b.title = h !== null ? `Hot cue ${i + 1}${label ? ` (${label})` : ""} at ${fmtTime(h)} (right-click to clear)` : `Hot cue ${i + 1}: click to set`;
      } else if (this.mode === "loop") {
        b.classList.toggle("on", loopBeats > 0 && Math.abs(loopBeats - LOOP_SIZES[i]) < 0.01);
      } else if (this.mode === "roll") {
        b.classList.toggle("on", this.heldRoll.has(i));
      }
    });

    // Tools.
    const t = this.tools;
    t.reloop.classList.toggle("on", s.loopActive);
    t.in.classList.toggle("set", s.loopIn !== null);
    t.out.classList.toggle("set", s.loopOut !== null);
    t.q.classList.toggle("on", s.quantize);
    t.slip.classList.toggle("on", s.slip);
    t.keylock.classList.toggle("on", s.keylock);
    t.slip.classList.toggle("engaged", s.slipPos !== null);

    if (this.info) {
      const bpm = s.bpm > 0 ? s.bpm : this.info.bpm;
      if (!this.taps.length || performance.now() - this.taps[this.taps.length - 1] > 2000) {
        this.bpmEl.textContent = bpm > 0 ? (bpm * s.rate).toFixed(1) : "--.-";
      }
      this.timeEl.textContent =
        settings.timeMode === "elapsed" ? fmtTime(s.pos) : "-" + fmtTime(this.info.duration - s.pos);
      const shift = this.heardShift();
      const k = keyName(this.info.key, shift);
      const off = Math.round(shift);
      this.keyEl.textContent = k ? `${k.name} · ${k.camelot}${off ? ` (${off > 0 ? "+" : ""}${off})` : ""}` : "";
      this.keyEl.classList.toggle("shifted", off !== 0);
    }
  }

  /** Section name if a time sits on a detected phrase (auto hot cues). */
  private phraseAt(sec: number) {
    return this.info?.phrases?.find(([t]) => Math.abs(t - sec) < 0.05)?.[1].toUpperCase() ?? "";
  }

  /** Force the overview to be redrawn (e.g. after a colour change). */
  invalidate() {
    this.overviewImg = null;
  }

  draw() {
    this.drawWave();
    this.drawOverview();
    this.drawPlatter();
  }

  // ---------- scrolling 3-band waveform ----------
  private drawWave() {
    const c = this.wave;
    fitCanvas(c);
    const g = c.getContext("2d")!;
    const { width: W, height: H } = c;
    const color = this.color;
    g.clearRect(0, 0, W, H);
    const info = this.info;
    const wf = this.wf;
    // Centre line + deck tag so each lane is identifiable even when empty.
    g.fillStyle = "rgba(255,255,255,0.06)";
    g.fillRect(0, Math.floor(H / 2), W, 1);
    const dpr = devicePixelRatio || 1;
    g.font = `700 ${12 * dpr}px Segoe UI, sans-serif`;
    g.fillStyle = color.main;
    g.fillText(this.idx === 0 ? "A" : "B", 8 * dpr, 16 * dpr);
    if (!info || !wf) {
      g.fillStyle = "rgba(255,255,255,0.25)";
      g.fillText("No track", 24 * dpr, 16 * dpr);
      return;
    }
    const s = this.snap;
    const span = settings.waveZoom * Math.max(0.1, s.rate);
    const secPerPx = span / W;
    const binsPerSec = info.sample_rate / info.waveform_bin;
    const nBins = wf.length / 4;
    const mid = H / 2;
    const scale = (H / 2 - 2) / 255;
    const start = s.pos - span / 2;
    const xOf = (t: number) => (t - start) / secPerPx;

    // Loop region behind the waveform.
    if (s.loopIn !== null) {
      const x0 = xOf(s.loopIn);
      const x1 = s.loopOut !== null ? xOf(s.loopOut) : x0 + 2 * dpr;
      g.fillStyle = s.loopActive ? "rgba(126,224,126,0.22)" : "rgba(126,224,126,0.08)";
      g.fillRect(x0, 0, x1 - x0, H);
      g.fillStyle = "#7ee07e";
      g.fillRect(x0, 0, 2 * dpr, H);
      if (s.loopOut !== null) g.fillRect(x1 - 2 * dpr, 0, 2 * dpr, H);
    }

    const layers: [number, string][] = [
      [1, color.low],
      [2, color.mid],
      [3, "#f2f5ff"],
    ];
    for (const [band, col] of layers) {
      g.fillStyle = col;
      g.beginPath();
      for (let x = 0; x < W; x++) {
        const t = start + x * secPerPx;
        let b0 = Math.floor(t * binsPerSec);
        const b1 = Math.max(b0 + 1, Math.floor((t + secPerPx) * binsPerSec));
        if (b1 <= 0 || b0 >= nBins) continue;
        b0 = Math.max(0, b0);
        let v = 0;
        for (let b = b0; b < Math.min(b1, nBins); b++) v = Math.max(v, wf[b * 4 + band]);
        if (band === 3) v *= 0.6;
        const h = v * scale;
        if (h >= 0.5) g.rect(x, mid - h, 1, h * 2);
      }
      g.fill();
    }

    // Beat grid (the deck's own, including corrections): every beat faint, every bar brighter.
    if (settings.showGrid && s.bpm > 0) {
      const beat = 60 / s.bpm;
      let k = Math.ceil((start - s.firstBeat) / beat);
      for (let t = s.firstBeat + k * beat; t < start + span; t += beat, k++) {
        const x = Math.round(xOf(t));
        g.fillStyle = k % 4 === 0 ? "rgba(255,255,255,0.55)" : "rgba(255,255,255,0.18)";
        g.fillRect(x, 0, 1, k % 4 === 0 ? H : H * 0.15);
      }
    }
    // Hot cue flags.
    g.font = `700 ${10 * dpr}px Segoe UI, sans-serif`;
    s.hotcues.forEach((h, i) => {
      if (h === null) return;
      const x = xOf(h);
      if (x < -20 || x > W) return;
      g.fillStyle = HOTCUE_COLORS[i];
      g.fillRect(x, 0, 2 * dpr, H);
      g.fillRect(x, H - 14 * dpr, 14 * dpr, 14 * dpr);
      g.fillStyle = "#000";
      g.fillText(String(i + 1), x + 3.5 * dpr, H - 3 * dpr);
    });
    // Cue marker.
    const cx = xOf(s.cue);
    if (cx >= 0 && cx < W) {
      g.fillStyle = "#ffd23f";
      g.beginPath();
      g.moveTo(cx - 6 * dpr, 0);
      g.lineTo(cx + 6 * dpr, 0);
      g.lineTo(cx, 8 * dpr);
      g.fill();
    }
    // Slip ghost: where the track will continue from.
    if (s.slipPos !== null) {
      const x = xOf(s.slipPos);
      g.strokeStyle = "rgba(255,255,255,0.8)";
      g.setLineDash([4 * dpr, 4 * dpr]);
      g.lineWidth = dpr;
      g.beginPath();
      g.moveTo(x, 0);
      g.lineTo(x, H);
      g.stroke();
      g.setLineDash([]);
    }
  }

  // ---------- full-track overview ----------
  private drawOverview() {
    const c = this.overview;
    const resized = fitCanvas(c);
    const g = c.getContext("2d")!;
    const { width: W, height: H } = c;
    g.clearRect(0, 0, W, H);
    if (!this.info || !this.wf) return;
    if (!this.overviewImg || resized) this.overviewImg = this.renderOverview(W, H);
    g.drawImage(this.overviewImg, 0, 0);
    const s = this.snap;
    const dur = this.info.duration;
    const x = (s.pos / dur) * W;
    g.fillStyle = "rgba(0,0,0,0.45)";
    g.fillRect(0, 0, x, H); // played part dimmed
    if (s.loopIn !== null && s.loopOut !== null) {
      g.fillStyle = s.loopActive ? "rgba(126,224,126,0.5)" : "rgba(126,224,126,0.2)";
      g.fillRect((s.loopIn / dur) * W, 0, Math.max(2, ((s.loopOut - s.loopIn) / dur) * W), H);
    }
    s.hotcues.forEach((h, i) => {
      if (h === null) return;
      g.fillStyle = HOTCUE_COLORS[i];
      g.fillRect((h / dur) * W - 1, 0, 3, H * 0.4);
    });
    g.fillStyle = "#ffd23f";
    g.fillRect((s.cue / dur) * W, 0, 2, H);
    g.fillStyle = "#fff";
    g.fillRect(x - 1, 0, 2, H);
  }

  private renderOverview(W: number, H: number) {
    const img = document.createElement("canvas");
    img.width = W;
    img.height = H;
    const g = img.getContext("2d")!;
    const wf = this.wf!;
    const n = wf.length / 4;
    const per = n / W;
    for (const [band, col] of [[0, this.color.low], [3, "#e9edf7"]] as [number, string][]) {
      g.fillStyle = col;
      g.beginPath();
      for (let x = 0; x < W; x++) {
        let v = 0;
        for (let b = Math.floor(x * per); b < Math.floor((x + 1) * per); b++) v = Math.max(v, wf[b * 4 + band]);
        const h = (v / 255) * (H / 2) * (band === 3 ? 0.6 : 1);
        g.rect(x, H / 2 - h, 1, h * 2);
      }
      g.fill();
    }
    // Song sections: ticks along the bottom, coloured by kind.
    const kind: Record<string, string> = { Intro: "#9aa4b8", Drop: "#ff4d6d", Break: "#4da3ff", Outro: "#9aa4b8" };
    for (const [t, label] of this.info?.phrases ?? []) {
      g.fillStyle = kind[label] ?? "#fff";
      g.fillRect(Math.round((t / this.info!.duration) * W), H * 0.7, 2, H * 0.3);
    }
    return img;
  }

  // ---------- platter ----------
  private drawPlatter() {
    const c = this.platter;
    fitCanvas(c);
    const g = c.getContext("2d")!;
    const S = Math.min(c.width, c.height);
    const r = S / 2 - 2;
    const color = this.color;
    g.clearRect(0, 0, c.width, c.height);
    g.save();
    g.translate(c.width / 2, c.height / 2);

    // Record.
    g.fillStyle = "#0b0d11";
    g.beginPath();
    g.arc(0, 0, r, 0, Math.PI * 2);
    g.fill();
    g.strokeStyle = "rgba(255,255,255,0.04)";
    for (let rr = r * 0.4; rr < r * 0.95; rr += 4) {
      g.beginPath();
      g.arc(0, 0, rr, 0, Math.PI * 2);
      g.stroke();
    }

    // Progress ring (flashes red in the last 30 s).
    if (this.info) {
      const f = this.snap.pos / this.info.duration;
      g.lineWidth = 4;
      g.strokeStyle = "#262c38";
      g.beginPath();
      g.arc(0, 0, r - 3, 0, Math.PI * 2);
      g.stroke();
      g.strokeStyle = this.info.duration - this.snap.pos < 30 && Math.floor(this.snap.pos * 2) % 2 ? "#ff4d6d" : color.main;
      g.beginPath();
      g.arc(0, 0, r - 3, -Math.PI / 2, -Math.PI / 2 + f * Math.PI * 2);
      g.stroke();
      g.lineWidth = 1;
    }

    // Label + rotating marker.
    const angle = ((this.snap.pos / REV_SEC) % 1) * Math.PI * 2;
    g.rotate(angle);
    g.fillStyle = this.info ? color.main : "#2a303c";
    g.beginPath();
    g.arc(0, 0, r * 0.32, 0, Math.PI * 2);
    g.fill();
    g.fillStyle = "#0b0d11";
    g.beginPath();
    g.arc(0, 0, r * 0.04, 0, Math.PI * 2);
    g.fill();
    g.fillStyle = "#fff";
    g.fillRect(-1.5, -r + 8, 3, r * 0.5);
    g.restore();
  }

  setDropHighlight(on: boolean) {
    this.root.classList.toggle("drop", on);
  }
}

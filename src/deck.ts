// One deck: header, overview, hot cues, spinning platter (scratch), pitch fader,
// transport, plus its scrolling waveform in the top strip.
import { ctl, DeckSnap, loadTrack, toast, trackWaveform, TrackInfo } from "./api";
import { settings } from "./settings";
import { el, fitCanvas, fmtTime, vslider } from "./widgets";

/** Seconds of audio per platter revolution (33⅓ rpm). */
const REV_SEC = 1.8;
export const HOTCUE_COLORS = ["#ff4d6d", "#ff9f2e", "#ffd23f", "#7ee07e", "#2fd6c3", "#4da3ff", "#a77bff", "#ff6ad5"];

/** Mix a hex colour towards black (f<0) or white (f>0). */
function shade(hex: string, f: number) {
  const n = parseInt(hex.slice(1), 16);
  const ch = [(n >> 16) & 255, (n >> 8) & 255, n & 255].map((c) => Math.round(f < 0 ? c * (1 + f) : c + (255 - c) * f));
  return `rgb(${ch.join(",")})`;
}

export class Deck {
  info: TrackInfo | null = null;
  path: string | null = null;
  snap: DeckSnap = { pos: 0, speed: 0, rate: 1, cue: 0, playing: false, sync: false, level: 0, hotcues: [] };
  /** Called after a track has loaded (main wires this to the library). */
  onLoaded: (path: string, info: TrackInfo) => void = () => {};

  private wf: Uint8Array | null = null;
  private overviewImg: HTMLCanvasElement | null = null;
  private range = settings.pitchRange;
  private draggingPitch = false;
  private loading = false;

  private titleEl = el("div", "t", "No track loaded");
  private artistEl = el("div", "ar", "Load from a tracklist, drop a file here, or press LOAD");
  private bpmEl = el("div", "bpm", "--.-");
  private tempoEl = el("div", "tempo", "0.00%");
  private timeEl = el("div", "time", "-0:00.0");
  private overview = el("canvas", "overview");
  private platter = el("canvas", "platter");
  private hotBtns: HTMLButtonElement[] = [];
  private pitch!: HTMLInputElement;
  private rangeSel = el("select");
  private pitchVal = el("div", "val", "0.00%");
  private btnCue = el("button", "cue", "CUE");
  private btnPlay = el("button", "play", "▶ ❚❚");
  private btnSync = el("button", "sync", "SYNC");

  constructor(public readonly idx: number, public readonly root: HTMLElement, private wave: HTMLCanvasElement) {
    this.build();
  }

  private get color() {
    const main = this.idx === 0 ? settings.colorA : settings.colorB;
    return { main, low: shade(main, -0.4), mid: shade(main, 0.35) };
  }

  private build() {
    const d = this.idx;
    const head = el("div", "deck-head");
    const letter = el("div", "deck-letter", d === 0 ? "A" : "B");
    const title = el("div", "deck-title");
    title.append(this.titleEl, this.artistEl);
    const stats = el("div", "deck-stats");
    stats.append(this.bpmEl, this.tempoEl, this.timeEl);
    head.append(letter, title, stats);

    // Overview: click to jump.
    this.overview.addEventListener("pointerdown", (e) => {
      if (!this.info) return;
      const r = this.overview.getBoundingClientRect();
      ctl({ t: "seek", deck: d, sec: ((e.clientX - r.left) / r.width) * this.info.duration });
    });

    // Hot cues: click empty = set, click set = jump, right-click / shift-click = clear.
    const hot = el("div", "hotcues");
    for (let i = 0; i < 8; i++) {
      const b = el("button", "hc", String(i + 1));
      b.style.setProperty("--hc", HOTCUE_COLORS[i]);
      b.addEventListener("pointerdown", (e) => {
        if (e.button !== 0) return;
        if (e.shiftKey) ctl({ t: "hotCueClear", deck: d, idx: i });
        else this.hotCue(i);
      });
      b.addEventListener("contextmenu", (e) => {
        e.preventDefault();
        ctl({ t: "hotCueClear", deck: d, idx: i });
      });
      this.hotBtns.push(b);
      hot.append(b);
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

    // Transport.
    const tr = el("div", "transport");
    this.btnCue.addEventListener("pointerdown", () => ctl({ t: "cuePress", deck: d }));
    this.btnCue.addEventListener("pointerup", () => ctl({ t: "cueRelease", deck: d }));
    this.btnCue.addEventListener("pointerleave", () => ctl({ t: "cueRelease", deck: d }));
    this.btnPlay.addEventListener("click", () => ctl({ t: "play", deck: d }));
    this.btnSync.addEventListener("click", () => ctl({ t: "sync", deck: d, on: !this.snap.sync }));
    const nudge = (label: string, sign: number) => {
      const b = el("button", "small", label);
      b.title = "Nudge (pitch bend)";
      b.addEventListener("pointerdown", () => this.nudge(sign));
      b.addEventListener("pointerup", () => this.nudge(0));
      b.addEventListener("pointerleave", () => this.nudge(0));
      return b;
    };
    const load = el("button", "small load", "LOAD");
    load.title = "Open a file on this deck";
    load.addEventListener("click", () => this.pickFile());
    tr.append(this.btnCue, this.btnPlay, this.btnSync, nudge("◀", -1), nudge("▶", 1), el("div", "spacer"), load);

    this.root.append(head, this.overview, hot, body, tr);
  }

  hotCue(i: number) {
    ctl({ t: "hotCue", deck: this.idx, idx: i });
  }

  nudge(sign: number) {
    ctl({ t: "nudge", deck: this.idx, v: (sign * settings.nudge) / 100 });
  }

  setRange(r: number) {
    this.range = r;
    this.rangeSel.value = String(r);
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
      return;
    }
    if (this.loading) return;
    this.loading = true;
    this.titleEl.textContent = "Loading…";
    this.artistEl.textContent = path.split(/[\\/]/).pop() ?? "";
    try {
      const info = await loadTrack(this.idx, path);
      this.info = info;
      this.path = path;
      this.wf = await trackWaveform(this.idx);
      this.overviewImg = null;
      this.titleEl.textContent = info.title;
      this.artistEl.textContent = info.artist || "Unknown artist";
      this.onLoaded(path, info);
    } catch (e) {
      this.titleEl.textContent = this.info?.title ?? "No track loaded";
      this.artistEl.textContent = this.info?.artist ?? "";
      toast(String(e));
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
    s.hotcues.forEach((h, i) => {
      const b = this.hotBtns[i];
      if (!b) return;
      b.classList.toggle("set", h !== null);
      b.title = h !== null ? `Hot cue ${i + 1} at ${fmtTime(h)} (right-click to clear)` : `Hot cue ${i + 1}: click to set`;
    });
    if (this.info) {
      this.bpmEl.textContent = this.info.bpm > 0 ? (this.info.bpm * s.rate).toFixed(1) : "--.-";
      this.timeEl.textContent =
        settings.timeMode === "elapsed" ? fmtTime(s.pos) : "-" + fmtTime(this.info.duration - s.pos);
    }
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
    const span = settings.waveZoom * Math.max(0.1, this.snap.rate);
    const secPerPx = span / W;
    const binsPerSec = info.sample_rate / info.waveform_bin;
    const nBins = wf.length / 4;
    const mid = H / 2;
    const scale = (H / 2 - 2) / 255;
    const start = this.snap.pos - span / 2;
    const xOf = (t: number) => (t - start) / secPerPx;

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

    // Beat grid: every beat faint, every 4th (bar) brighter.
    if (settings.showGrid && info.bpm > 0) {
      const beat = 60 / info.bpm;
      let k = Math.ceil((start - info.first_beat) / beat);
      for (let t = info.first_beat + k * beat; t < start + span; t += beat, k++) {
        const x = Math.round(xOf(t));
        g.fillStyle = k % 4 === 0 ? "rgba(255,255,255,0.55)" : "rgba(255,255,255,0.18)";
        g.fillRect(x, 0, 1, k % 4 === 0 ? H : H * 0.15);
      }
    }
    // Hot cue flags.
    g.font = `700 ${10 * dpr}px Segoe UI, sans-serif`;
    this.snap.hotcues.forEach((h, i) => {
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
    const cx = xOf(this.snap.cue);
    if (cx >= 0 && cx < W) {
      g.fillStyle = "#ffd23f";
      g.beginPath();
      g.moveTo(cx - 6 * dpr, 0);
      g.lineTo(cx + 6 * dpr, 0);
      g.lineTo(cx, 8 * dpr);
      g.fill();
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
    const dur = this.info.duration;
    const x = (this.snap.pos / dur) * W;
    g.fillStyle = "rgba(0,0,0,0.45)";
    g.fillRect(0, 0, x, H); // played part dimmed
    this.snap.hotcues.forEach((h, i) => {
      if (h === null) return;
      g.fillStyle = HOTCUE_COLORS[i];
      g.fillRect((h / dur) * W - 1, 0, 3, H * 0.4);
    });
    g.fillStyle = "#ffd23f";
    g.fillRect((this.snap.cue / dur) * W, 0, 2, H);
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

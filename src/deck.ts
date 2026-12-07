// One deck: header, overview, spinning platter (scratch), pitch fader, transport,
// plus its scrolling waveform in the top strip.
import { ctl, DeckSnap, loadTrack, toast, trackWaveform, TrackInfo } from "./api";
import { el, fitCanvas, fmtTime, vslider } from "./widgets";

/** Seconds of audio per platter revolution (33⅓ rpm). */
const REV_SEC = 1.8;
/** Seconds of (real) time visible in the scrolling waveform. */
const WAVE_SPAN = 7;

const COLORS = [
  { main: "#2fd6c3", low: "#1b8f84", mid: "#58e8d8" },
  { main: "#ff9f2e", low: "#b4651a", mid: "#ffc27a" },
];

export class Deck {
  info: TrackInfo | null = null;
  snap: DeckSnap = { pos: 0, speed: 0, rate: 1, cue: 0, playing: false, sync: false, level: 0 };
  private wf: Uint8Array | null = null;
  private overviewImg: HTMLCanvasElement | null = null;
  private range = 8; // pitch range in %
  private draggingPitch = false;
  private loading = false;

  private titleEl = el("div", "t", "No track loaded");
  private artistEl = el("div", "ar", "Drop a file here or press LOAD");
  private bpmEl = el("div", "bpm", "--.-");
  private tempoEl = el("div", "tempo", "0.00%");
  private timeEl = el("div", "time", "-0:00.0");
  private overview = el("canvas", "overview");
  private platter = el("canvas", "platter");
  private pitch!: HTMLInputElement;
  private pitchVal = el("div", "val", "0.00%");
  private btnCue = el("button", "cue", "CUE");
  private btnPlay = el("button", "play", "▶ ❚❚");
  private btnSync = el("button", "sync", "SYNC");
  private color;

  constructor(public readonly idx: number, public readonly root: HTMLElement, private wave: HTMLCanvasElement) {
    this.color = COLORS[idx];
    this.build();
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
      ctl({ t: "scratch", deck: d, sec: (delta / (2 * Math.PI)) * REV_SEC });
    });
    const release = () => ctl({ t: "touch", deck: d, on: false });
    this.platter.addEventListener("pointerup", release);
    this.platter.addEventListener("pointercancel", release);

    // Pitch fader: top = slower, like a CDJ.
    const pitchCol = el("div", "pitch");
    this.pitch = vslider(-1, 1, 0.0005, 0, false);
    this.pitch.addEventListener("input", () => {
      this.draggingPitch = true;
      ctl({ t: "rate", deck: d, v: 1 + (Number(this.pitch.value) * this.range) / 100 });
    });
    this.pitch.addEventListener("change", () => (this.draggingPitch = false));
    this.pitch.addEventListener("dblclick", () => {
      this.pitch.value = "0";
      ctl({ t: "rate", deck: d, v: 1 });
    });
    const rangeSel = el("select");
    for (const r of [8, 16, 50]) rangeSel.add(new Option(`±${r}%`, String(r)));
    rangeSel.addEventListener("change", () => {
      this.range = Number(rangeSel.value);
      ctl({ t: "rate", deck: d, v: 1 + (Number(this.pitch.value) * this.range) / 100 });
      rangeSel.blur();
    });
    pitchCol.append(rangeSel, this.pitch, this.pitchVal);

    const body = el("div", "deck-body");
    body.append(pw, pitchCol);

    // Transport.
    const tr = el("div", "transport");
    this.btnCue.addEventListener("pointerdown", () => ctl({ t: "cuePress", deck: d }));
    this.btnCue.addEventListener("pointerup", () => ctl({ t: "cueRelease", deck: d }));
    this.btnCue.addEventListener("pointerleave", () => ctl({ t: "cueRelease", deck: d }));
    this.btnPlay.addEventListener("click", () => ctl({ t: "play", deck: d }));
    this.btnSync.addEventListener("click", () => ctl({ t: "sync", deck: d, on: !this.snap.sync }));
    const nudge = (label: string, v: number) => {
      const b = el("button", "small", label);
      b.title = "Nudge (pitch bend)";
      b.addEventListener("pointerdown", () => ctl({ t: "nudge", deck: d, v }));
      const stop = () => ctl({ t: "nudge", deck: d, v: 0 });
      b.addEventListener("pointerup", stop);
      b.addEventListener("pointerleave", stop);
      return b;
    };
    const load = el("button", "small", "LOAD");
    load.addEventListener("click", () => this.pickFile());
    tr.append(this.btnCue, this.btnPlay, this.btnSync, nudge("◀", -0.04), nudge("▶", 0.04), el("div", "spacer"), load);

    this.root.append(head, this.overview, body, tr);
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
    if (this.snap.playing) {
      toast(`Deck ${this.idx === 0 ? "A" : "B"} is playing. Pause it before loading a new track.`);
      return;
    }
    if (this.loading) return;
    this.loading = true;
    this.titleEl.textContent = "Loading…";
    this.artistEl.textContent = path.split(/[\\/]/).pop() ?? "";
    try {
      const info = await loadTrack(this.idx, path);
      this.info = info;
      this.wf = await trackWaveform(this.idx);
      this.overviewImg = null;
      this.titleEl.textContent = info.title;
      this.artistEl.textContent = info.artist || "Unknown artist";
    } catch (e) {
      this.titleEl.textContent = this.info?.title ?? "No track loaded";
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
    if (this.info) {
      this.bpmEl.textContent = this.info.bpm > 0 ? (this.info.bpm * s.rate).toFixed(1) : "--.-";
      this.timeEl.textContent = "-" + fmtTime(this.info.duration - s.pos);
    }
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
    g.clearRect(0, 0, W, H);
    const info = this.info;
    const wf = this.wf;
    // Centre line + deck tag so each lane is identifiable even when empty.
    g.fillStyle = "rgba(255,255,255,0.06)";
    g.fillRect(0, Math.floor(H / 2), W, 1);
    const dpr = devicePixelRatio || 1;
    g.font = `700 ${12 * dpr}px Segoe UI, sans-serif`;
    g.fillStyle = this.color.main;
    g.fillText(this.idx === 0 ? "A" : "B", 8 * dpr, 16 * dpr);
    if (!info || !wf) {
      g.fillStyle = "rgba(255,255,255,0.25)";
      g.fillText("No track", 24 * dpr, 16 * dpr);
      return;
    }
    const span = WAVE_SPAN * Math.max(0.1, this.snap.rate);
    const secPerPx = span / W;
    const binsPerSec = info.sample_rate / info.waveform_bin;
    const nBins = wf.length / 4;
    const mid = H / 2;
    const scale = (H / 2 - 2) / 255;
    const start = this.snap.pos - span / 2;

    const layers: [number, string][] = [
      [1, this.color.low],
      [2, this.color.mid],
      [3, "#f2f5ff"],
    ];
    for (const [band, color] of layers) {
      g.fillStyle = color;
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
    if (info.bpm > 0) {
      const beat = 60 / info.bpm;
      let k = Math.ceil((start - info.first_beat) / beat);
      for (let t = info.first_beat + k * beat; t < start + span; t += beat, k++) {
        const x = Math.round((t - start) / secPerPx);
        g.fillStyle = k % 4 === 0 ? "rgba(255,255,255,0.55)" : "rgba(255,255,255,0.18)";
        g.fillRect(x, 0, 1, k % 4 === 0 ? H : H * 0.15);
      }
    }
    // Cue marker.
    const cx = (this.snap.cue - start) / secPerPx;
    if (cx >= 0 && cx < W) {
      g.fillStyle = "#ffd23f";
      g.beginPath();
      g.moveTo(cx - 6, 0);
      g.lineTo(cx + 6, 0);
      g.lineTo(cx, 8);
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
    const x = (this.snap.pos / this.info.duration) * W;
    g.fillStyle = "rgba(0,0,0,0.45)";
    g.fillRect(0, 0, x, H); // played part dimmed
    g.fillStyle = "#ffd23f";
    g.fillRect((this.snap.cue / this.info.duration) * W, 0, 2, H);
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
    for (const [band, color] of [[0, this.color.low], [3, "#e9edf7"]] as [number, string][]) {
      g.fillStyle = color;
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

    // Progress ring.
    if (this.info) {
      const f = this.snap.pos / this.info.duration;
      g.lineWidth = 4;
      g.strokeStyle = "#262c38";
      g.beginPath();
      g.arc(0, 0, r - 3, 0, Math.PI * 2);
      g.stroke();
      g.strokeStyle = this.info.duration - this.snap.pos < 30 && Math.floor(this.snap.pos * 2) % 2 ? "#ff4d6d" : this.color.main;
      g.beginPath();
      g.arc(0, 0, r - 3, -Math.PI / 2, -Math.PI / 2 + f * Math.PI * 2);
      g.stroke();
      g.lineWidth = 1;
    }

    // Label + rotating marker.
    const angle = ((this.snap.pos / REV_SEC) % 1) * Math.PI * 2;
    g.rotate(angle);
    g.fillStyle = this.info ? this.color.main : "#2a303c";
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

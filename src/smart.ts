// Smart helpers: harmonic "play next" suggestions, BPM/key-aware search,
// set history with setlist / CUE export, and automatic beat-matched transitions.
import { ctl, keyName, toast } from "./api";
import type { Deck } from "./deck";
import type { Mixer } from "./mixer";
import { settings } from "./settings";
import { type PlanDeck, planTransition } from "./transition";
import { readStore, writeStore } from "./store";

/** Minimal track shape these helpers need (the library's TrackMeta fits). */
export interface SmartTrack {
  path: string;
  title: string;
  artist: string;
  bpm: number;
  key?: number;
  gainDb?: number;
  grid?: { bpm: number; firstBeat: number } | null;
}

const bpmOf = (t: SmartTrack) => t.grid?.bpm ?? t.bpm;

// ---------- keys ----------

const NOTE_PC: Record<string, number> = { C: 0, "C#": 1, Db: 1, D: 2, "D#": 3, Eb: 3, E: 4, F: 5, "F#": 6, Gb: 6, G: 7, "G#": 8, Ab: 8, A: 9, "A#": 10, Bb: 10, B: 11 };

/** "Am", "F#", "Ebm", "8A" -> 0..11 major / 12..23 minor, or -1. */
export function parseKey(s: string): number {
  s = (s || "").trim();
  const cam = /^(\d{1,2})([AB])$/i.exec(s);
  if (cam) {
    const want = `${Number(cam[1])}${cam[2].toUpperCase()}`;
    for (let k = 0; k < 24; k++) if (keyName(k)?.camelot === want) return k;
    return -1;
  }
  const m = /^([A-Ga-g][#b]?)\s*(m|min|minor)?$/.exec(s);
  if (!m) return -1;
  const note = m[1][0].toUpperCase() + m[1].slice(1);
  if (NOTE_PC[note] == null) return -1;
  return NOTE_PC[note] + (m[2] ? 12 : 0);
}

function camelot(key: number | undefined): { n: number; minor: boolean } | null {
  const k = keyName(key ?? -1);
  if (!k) return null;
  return { n: parseInt(k.camelot, 10), minor: k.camelot.endsWith("A") };
}

/** How well two keys mix (Camelot wheel), 0..1, plus a short reason. */
export function keyFit(a: number | undefined, b: number | undefined): { score: number; why: string; step: number } {
  const x = camelot(a);
  const y = camelot(b);
  if (!x || !y) return { score: 0.3, why: "", step: 0 };
  const step = (((y.n - x.n) % 12) + 12) % 12; // clockwise steps
  const signed = step > 6 ? step - 12 : step;
  if (x.minor === y.minor) {
    if (step === 0) return { score: 1, why: "same key", step: 0 };
    if (Math.abs(signed) === 1) return { score: 0.9, why: signed > 0 ? "key +1" : "key −1", step: signed };
    if (signed === 2) return { score: 0.6, why: "energy boost +2", step: 2 };
    if (step === 7) return { score: 0.5, why: "semitone up", step: 7 };
    return { score: 0, why: "", step: signed };
  }
  if (step === 0) return { score: 0.85, why: y.minor ? "relative minor" : "relative major", step: 0 };
  if ((x.minor && signed === 1) || (!x.minor && signed === -1)) return { score: 0.5, why: "diagonal mix", step: signed };
  return { score: 0, why: "", step: signed };
}

/** Tempo match 0..1, allowing half/double time. `pct` is the pitch change needed. */
export function bpmFit(from: number, to: number): { score: number; pct: number } {
  if (from <= 0 || to <= 0) return { score: 0.3, pct: 0 };
  let best = Infinity;
  for (const m of [0.5, 1, 2]) {
    const pct = (from / (to * m) - 1) * 100;
    if (Math.abs(pct) < Math.abs(best)) best = pct;
  }
  return { score: Math.max(0, 1 - Math.abs(best) / 8), pct: best };
}

export type Energy = "keep" | "up" | "down";

/** Rank tracks that would mix well after `cur`, playing at `curBpm`. */
export function suggest(all: SmartTrack[], cur: SmartTrack, curBpm: number, energy: Energy, avoid: Set<string>) {
  const loud = (t: SmartTrack) => -(t.gainDb ?? 0); // tracks that need less gain are louder
  const out: { t: SmartTrack; score: number; why: string }[] = [];
  for (const t of all) {
    if (t.path === cur.path) continue;
    const k = keyFit(cur.key, t.key);
    const b = bpmFit(curBpm, bpmOf(t));
    let e = 0.5;
    if (energy !== "keep") {
      const dir = energy === "up" ? 1 : -1;
      const tempo = Math.sign(bpmOf(t) - bpmOf(cur)) * dir;
      const level = Math.sign(loud(t) - loud(cur)) * dir;
      const wheel = Math.sign(k.step) * dir;
      e = 0.5 + 0.2 * tempo + 0.15 * level + 0.15 * wheel;
    }
    let score = 0.55 * k.score + 0.35 * b.score + 0.1 * e;
    if (avoid.has(t.path)) score -= 0.4;
    if (score < 0.45) continue;
    const parts = [k.why, b.pct ? `${b.pct > 0 ? "+" : ""}${b.pct.toFixed(1)}%` : "same tempo"];
    if (avoid.has(t.path)) parts.push("played already");
    out.push({ t, score, why: parts.filter(Boolean).join(" · ") });
  }
  return out.sort((a, b) => b.score - a.score).slice(0, 40);
}

// ---------- smart search ----------

export interface Query {
  words: string[];
  bpm: [number, number] | null;
  keys: Set<number> | null;
}

/**
 * Plain words match title/artist. Also understood:
 * "128" (± 3 %), "120-126", "8A" / "Am" (that key), "8A~" (keys that mix with 8A).
 */
export function parseQuery(q: string): Query {
  const out: Query = { words: [], bpm: null, keys: null };
  for (const tok of q.toLowerCase().split(/\s+/).filter(Boolean)) {
    const range = /^(\d{2,3})-(\d{2,3})$/.exec(tok);
    if (range) {
      out.bpm = [Number(range[1]), Number(range[2])];
      continue;
    }
    if (/^\d{2,3}(\.\d+)?$/.test(tok) && Number(tok) >= 50 && Number(tok) <= 220) {
      const v = Number(tok);
      out.bpm = [v * 0.97, v * 1.03];
      continue;
    }
    const compat = tok.endsWith("~");
    const bare = compat ? tok.slice(0, -1) : tok;
    // Keys: "8a", "am", "f#m", "eb", "cmaj". A lone "a" or "c" stays a word.
    const looksKey = /^\d{1,2}[ab]$/.test(bare) || /^[a-g][#b]?m$/.test(bare) || /^[a-g][#b]$/.test(bare) || /^[a-g][#b]?maj$/.test(bare);
    const k = looksKey ? parseKey(bare.replace(/maj$/, "")) : -1;
    if (k >= 0) {
      out.keys ??= new Set();
      if (compat) {
        for (let j = 0; j < 24; j++) if (keyFit(k, j).score >= 0.85) out.keys.add(j);
      } else out.keys.add(k);
      continue;
    }
    out.words.push(tok);
  }
  return out;
}

export function matches(t: SmartTrack, q: Query): boolean {
  const text = `${t.title} ${t.artist}`.toLowerCase();
  if (!q.words.every((w) => text.includes(w))) return false;
  if (q.bpm) {
    const b = bpmOf(t);
    if (!(b > 0) || ![b, b * 2, b / 2].some((x) => x >= q.bpm![0] && x <= q.bpm![1])) return false;
  }
  if (q.keys && !q.keys.has(t.key ?? -1)) return false;
  return true;
}

// ---------- set history ----------

export interface Played {
  /** ms since epoch when the track became audible. */
  at: number;
  path: string;
  title: string;
  artist: string;
  deck: number;
}
export interface SetLog {
  start: number;
  plays: Played[];
}

/** A track counts as played once it has been audible for this long. */
const PLAYED_AFTER = 20;

export class History {
  sessions: SetLog[] = [];
  current: SetLog = { start: Date.now(), plays: [] };
  private heard = [0, 0];
  private firstHeard = [0, 0];
  private logged = [false, false];
  private loaded: (SmartTrack | null)[] = [null, null];
  onChange: () => void = () => {};

  async init() {
    this.sessions = (await readStore<{ sessions: SetLog[] }>("history", { sessions: [] })).sessions;
    this.sessions.unshift(this.current);
  }

  private save() {
    // Only sessions with plays are worth keeping; keep the last 60.
    writeStore("history", { sessions: this.sessions.filter((s) => s.plays.length).slice(0, 60) });
  }

  loadedOn(deck: number, t: SmartTrack | null) {
    this.loaded[deck] = t;
    this.heard[deck] = 0;
    this.logged[deck] = false;
  }

  /** Call every frame with how loud each deck is on the master (0..1) and whether it plays. */
  tick(dt: number, onAir: number[], playing: boolean[]) {
    for (const d of [0, 1]) {
      const t = this.loaded[d];
      if (!t || this.logged[d] || !playing[d] || onAir[d] < 0.3) continue;
      if (this.heard[d] === 0) this.firstHeard[d] = Date.now();
      this.heard[d] += dt;
      if (this.heard[d] >= PLAYED_AFTER) {
        this.logged[d] = true;
        this.current.plays.push({ at: this.firstHeard[d], path: t.path, title: t.title, artist: t.artist, deck: d });
        this.save();
        this.onChange();
      }
    }
  }

  playedPaths(): Set<string> {
    return new Set(this.current.plays.map((p) => p.path));
  }

  /** Setlist as text. With `from`/`to` (ms): only that span (a recording), timed from `from`. */
  static text(s: SetLog, from?: number, to?: number): string {
    const start = from ?? s.start;
    let plays = s.plays;
    if (from !== undefined) {
      // Keep the track that was already playing when the recording started.
      const before = plays.filter((p) => p.at <= from).pop();
      plays = plays.filter((p) => (p.at > from || p === before) && (to === undefined || p.at < to));
    }
    const head = `OpenDeck ${from !== undefined ? "mix" : "set"}, ${new Date(start).toLocaleString()}`;
    const lines = plays.map((p, i) => {
      const m = Math.max(0, Math.round((p.at - start) / 1000));
      const ts = `${Math.floor(m / 3600)}:${String(Math.floor(m / 60) % 60).padStart(2, "0")}:${String(m % 60).padStart(2, "0")}`;
      return `${String(i + 1).padStart(2, " ")}. ${ts}  ${p.artist ? `${p.artist} – ` : ""}${p.title}`;
    });
    return [head, "", ...lines].join("\r\n");
  }

  /** CUE sheet for a recording that started at `recStart` (ms). */
  cueSheet(recStart: number, recEnd: number, wavName: string): string {
    const q = (s: string) => s.replace(/"/g, "'");
    const plays = this.current.plays.filter((p) => p.at < recEnd);
    // The track already playing when the recording started begins at 0.
    const lines = [`TITLE "OpenDeck mix ${new Date(recStart).toLocaleDateString()}"`, `PERFORMER "OpenDeck"`, `FILE "${q(wavName)}" WAVE`];
    let n = 0;
    let lastAt = -1;
    for (const p of plays) {
      const off = Math.max(0, (p.at - recStart) / 1000);
      if (off === 0 && plays.some((o) => o !== p && o.at > p.at && o.at <= recStart)) continue; // superseded before the start
      if (off <= lastAt) continue;
      lastAt = off;
      n++;
      const f = Math.round(off * 75);
      const idx = `${String(Math.floor(f / 4500)).padStart(2, "0")}:${String(Math.floor(f / 75) % 60).padStart(2, "0")}:${String(f % 75).padStart(2, "0")}`;
      lines.push(`  TRACK ${String(n).padStart(2, "0")} AUDIO`, `    TITLE "${q(p.title)}"`, `    PERFORMER "${q(p.artist || "Unknown")}"`, `    INDEX 01 ${idx}`);
    }
    return lines.join("\r\n") + "\r\n";
  }
}

// ---------- automatic transition ----------

const smooth = (x: number) => x * x * (3 - 2 * x);

const clock = (sec: number) => `${Math.floor(sec / 60)}:${String(Math.floor(sec % 60)).padStart(2, "0")}`;

export class AutoMix {
  running = false;
  private cancelFlag = false;
  private nowFlag = false;
  private waiting = false;
  /** Blend progress 0..1, or null when idle; `waitSec` while waiting for the start line. */
  onProgress: (p: number | null, waitSec?: number) => void = () => {};

  constructor(private decks: Deck[], private mixer: Mixer) {}

  /** The deck that is on air now (loudest on the master), or null. */
  onAirDeck(): number | null {
    const air = [0, 1].map((d) => (this.decks[d].snap.playing ? this.mixer.onAir(d) : 0));
    if (air[0] < 0.05 && air[1] < 0.05) return null;
    return air[0] >= air[1] ? 0 : 1;
  }

  cancel() {
    if (this.running) this.cancelFlag = true;
  }

  async start(bars = settings.transitionBars) {
    // Pressed again while waiting for the phrase line: mix on the next bar instead.
    if (this.running && this.waiting && !this.nowFlag) {
      this.nowFlag = true;
      return toast("Auto-mix: mixing on the next bar.");
    }
    if (this.running) return this.cancel();
    const from = this.onAirDeck();
    if (from === null) return toast("Auto-mix: start playing a track first.");
    const to = 1 - from;
    const a = this.decks[from];
    const b = this.decks[to];
    if (!b.info) return toast(`Auto-mix: load the next track on deck ${to === 0 ? "A" : "B"} first.`);
    const bpm = a.snap.bpm > 0 ? a.snap.bpm * a.snap.rate : 0;
    if (!(bpm > 0) || !(b.snap.bpm > 0)) return toast("Auto-mix needs a BPM on both decks.");

    const deckPlan = (d: Deck): PlanDeck => ({
      pos: d.snap.pos, bpm: d.snap.bpm, firstBeat: d.snap.firstBeat,
      duration: d.info?.duration ?? 0, phrases: d.info?.phrases ?? [],
    });
    let plan = planTransition(deckPlan(a), deckPlan(b), settings.autoMixStart, bars, b.snap.playing);

    this.running = true;
    this.cancelFlag = false;
    this.nowFlag = false;
    const lowB = this.mixer.getEq(to, 0);
    const lowA = this.mixer.getEq(from, 0);
    const syncWas = b.snap.sync;
    let done = false;
    try {
      // Incoming deck: tempo-locked, bass out, fader up, started on the planned line.
      if (!syncWas) ctl({ t: "sync", deck: to, on: true });
      this.mixer.midiSet("eq0", to, 0);
      this.mixer.setFaderIfDown(to);
      if (!b.snap.playing) {
        const ahead = (plan.startA - a.snap.pos) / a.snap.rate;
        if (ahead > 8) {
          const where = plan.reason === "outro" ? "at the outro" : "on the next phrase";
          toast(`Auto-mix ${where}, in ${clock(ahead)}. Press AUTO again to mix now.`);
        }
        // Follow the real playhead, so tempo changes while waiting don't matter.
        this.waiting = true;
        for (;;) {
          await new Promise(requestAnimationFrame);
          if (this.cancelFlag) return;
          if (!a.snap.playing) {
            toast("Auto-mix stopped: the playing deck was paused.");
            return;
          }
          if (this.nowFlag && plan.reason !== "bar") {
            plan = { ...planTransition(deckPlan(a), deckPlan(b), "bar", bars, false), seekB: plan.seekB };
          }
          const left = plan.startA - a.snap.pos;
          if (left <= 0) break;
          this.onProgress(0, left / a.snap.rate);
        }
        this.waiting = false;
        // "play" toggles: only press it if the user hasn't started the deck meanwhile.
        if (!b.snap.playing) {
          if (plan.seekB !== null) ctl({ t: "seek", deck: to, sec: plan.seekB });
          ctl({ t: "play", deck: to });
          // Re-sync now both run: snaps the beat phase so the phrase lines meet exactly.
          ctl({ t: "sync", deck: to, on: true });
        }
      }
      // Blend: crossfader across, bass swap halfway.
      const x0 = Number(this.mixer.xfader.value);
      const x1 = this.mixer.xfaderFull(to);
      const dur = plan.bars * 4 * (60 / bpm);
      const t0 = performance.now();
      let swapped = false;
      for (;;) {
        await new Promise(requestAnimationFrame);
        if (this.cancelFlag) return;
        const p = Math.min(1, (performance.now() - t0) / 1000 / dur);
        this.mixer.setXfader(x0 + (x1 - x0) * smooth(p), true);
        if (!swapped && p >= 0.5) {
          swapped = true;
          this.mixer.midiSet("eq0", to, lowB);
          this.mixer.midiSet("eq0", from, 0);
        }
        this.onProgress(p);
        if (p >= 1) break;
      }
      if (settings.autoMixStop && a.snap.playing) ctl({ t: "play", deck: from }); // pause the old track
      this.mixer.midiSet("eq0", from, lowA);
      ctl({ t: "sync", deck: to, on: false }); // the new track leads now
      done = true;
    } finally {
      if (!done) {
        // Cancelled: hand the mixer back the way the user had it.
        this.mixer.midiSet("eq0", to, lowB);
        this.mixer.midiSet("eq0", from, lowA);
        if (!syncWas) ctl({ t: "sync", deck: to, on: false });
      }
      this.running = false;
      this.waiting = false;
      this.onProgress(null);
    }
  }
}

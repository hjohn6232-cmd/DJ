// Thin typed wrappers around the Rust commands.
import { invoke } from "@tauri-apps/api/core";

export interface TrackInfo {
  title: string;
  artist: string;
  duration: number;
  bpm: number;
  first_beat: number;
  sample_rate: number;
  waveform_bin: number;
  /** 0..11 major (C..B), 12..23 minor, -1 unknown. */
  key: number;
  gain_db: number;
  /** Song sections: [seconds, "Intro" | "Drop" | "Break" | "Outro"]. */
  phrases: [number, string][];
}
export interface DeckSnap {
  pos: number;
  speed: number;
  rate: number;
  cue: number;
  playing: boolean;
  sync: boolean;
  level: number;
  hotcues: (number | null)[];
  bpm: number;
  firstBeat: number;
  loopIn: number | null;
  loopOut: number | null;
  loopActive: boolean;
  slip: boolean;
  slipPos: number | null;
  quantize: boolean;
  keylock: boolean;
  keyShift: number;
}
export interface Snapshot {
  decks: [DeckSnap, DeckSnap];
  master: [number, number];
  pads: number;
  /** Seconds recorded, while recording. */
  rec: number | null;
  /** Audio thread load 0..1. */
  dsp: number;
  /** Master limiter gain reduction in dB (0 = idle). */
  limit_db: number;
  /** Bit mask of pads waiting for the next beat / bar. */
  pads_pending: number;
}
export interface DeviceInfo {
  name: string;
  channels: number;
  sample_rate: number;
  is_default: boolean;
}
export interface AudioStatus {
  device: string;
  sample_rate: number;
  channels: number;
  buffer_ms: number;
  exclusive: boolean;
  note: string | null;
}
export interface PadInfo {
  name: string;
  duration: number;
}

export type Ctl = { t: string; [k: string]: unknown };

// Mixer settings are remembered so they can be re-sent when the audio device restarts.
const STICKY = new Set([
  "rate", "gain", "eq", "filter", "fader", "pfl", "xfader", "xfCurve", "xfReverse",
  "master", "phones", "cueMix", "cueRouting", "padVolume", "padMode", "padsVolume", "motor", "hotCuePlays",
  "quantize", "slip", "keyLock", "keyShift", "fxKind", "fxOn", "fxAmount", "fxBeats",
  "stemGain", "padQuant", "limiter",
]);
const sticky = new Map<string, Ctl>();

export function ctl(msg: Ctl) {
  if (STICKY.has(msg.t)) sticky.set(`${msg.t}:${msg.deck ?? ""}:${msg.band ?? ""}:${msg.pad ?? ""}:${msg.stem ?? ""}`, msg);
  invoke("control", { msg }).catch((e) => console.error("control", msg, e));
}

/** Update what gets replayed after an audio restart, without sending it now. */
export function remember(msg: Ctl) {
  if (STICKY.has(msg.t)) sticky.set(`${msg.t}:${msg.deck ?? ""}:${msg.band ?? ""}:${msg.pad ?? ""}:${msg.stem ?? ""}`, msg);
}

export async function resendSticky() {
  for (const msg of sticky.values()) await invoke("control", { msg });
}

export const listDevices = () => invoke<DeviceInfo[]>("list_audio_devices");
export const midiSend = (msgs: [number, number, number][]) => invoke<void>("midi_send", { msgs });
export const startAudio = (device: string | null, exclusive = false) => invoke<AudioStatus>("start_audio", { device, exclusive });
export const loadTrack = (deck: number, path: string) => invoke<TrackInfo>("load_track", { deck, path });
export const trackWaveform = async (deck: number) =>
  new Uint8Array(await invoke<ArrayBuffer>("track_waveform", { deck }));
export const padLoad = (pad: number, path: string | null) => invoke<PadInfo | null>("pad_load", { pad, path });
export const startRecording = (name: string) => invoke<string>("start_recording", { name });
export const stopRecording = () => invoke<string>("stop_recording");
export const openFolder = (path: string | null = null) => invoke("open_folder", { path });
export const midiInputs = () => invoke<string[]>("midi_inputs");
export const midiOpen = (names: string[]) => invoke<string[]>("midi_open", { names });
export const takeCrashLog = () => invoke<string | null>("take_crash_log");
export const prepareStems = (deck: number, neural = false) => invoke<boolean>("prepare_stems", { deck, neural });
export interface NeuralStatus {
  installed: boolean;
  downloading: boolean;
  download_bytes: number;
  cache_bytes: number;
  cache_tracks: number;
  queue_left: number;
  folder: string;
}
export const neural = {
  status: () => invoke<NeuralStatus>("neural_status"),
  download: () => invoke<void>("neural_download"),
  cancelDownload: () => invoke<void>("neural_cancel_download"),
  remove: (cacheToo: boolean) => invoke<void>("neural_remove", { cacheToo }),
  cacheLimit: (gb: number) => invoke<void>("neural_cache_limit", { gb }),
  queue: (paths: string[]) => invoke<number>("neural_queue", { paths }),
  cancelQueue: () => invoke<void>("neural_queue_cancel"),
};
export const writeText = (path: string, text: string) => invoke<void>("write_text", { path, text });
export const poll = () => invoke<Snapshot | null>("poll");

const NOTES = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];
/** Key name and Camelot code, transposed by `semis` (rounded). */
export function keyName(key: number, semis = 0): { name: string; camelot: string } | null {
  if (key < 0) return null;
  const minor = key >= 12;
  const pc = (((key % 12) + Math.round(semis)) % 12 + 12) % 12;
  const num = ((minor ? 7 * pc + 5 : 7 * pc + 8) % 12) || 12;
  return { name: NOTES[pc] + (minor ? "m" : ""), camelot: `${num}${minor ? "A" : "B"}` };
}

export function toast(msg: string, ms = 3500) {
  const el = document.createElement("div");
  el.className = "toast";
  el.textContent = msg;
  document.body.append(el);
  setTimeout(() => el.remove(), ms);
}

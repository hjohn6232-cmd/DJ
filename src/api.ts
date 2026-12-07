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
}
export interface Snapshot {
  decks: [DeckSnap, DeckSnap];
  master: [number, number];
  pads: number;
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
]);
const sticky = new Map<string, Ctl>();

export function ctl(msg: Ctl) {
  if (STICKY.has(msg.t)) sticky.set(`${msg.t}:${msg.deck ?? ""}:${msg.band ?? ""}:${msg.pad ?? ""}`, msg);
  invoke("control", { msg }).catch((e) => console.error("control", msg, e));
}

export async function resendSticky() {
  for (const msg of sticky.values()) await invoke("control", { msg });
}

export const listDevices = () => invoke<DeviceInfo[]>("list_audio_devices");
export const startAudio = (device: string | null) => invoke<AudioStatus>("start_audio", { device });
export const loadTrack = (deck: number, path: string) => invoke<TrackInfo>("load_track", { deck, path });
export const trackWaveform = async (deck: number) =>
  new Uint8Array(await invoke<ArrayBuffer>("track_waveform", { deck }));
export const padLoad = (pad: number, path: string | null) => invoke<PadInfo | null>("pad_load", { pad, path });
export const poll = () => invoke<Snapshot | null>("poll");

export function toast(msg: string) {
  const el = document.createElement("div");
  el.className = "toast";
  el.textContent = msg;
  document.body.append(el);
  setTimeout(() => el.remove(), 3500);
}

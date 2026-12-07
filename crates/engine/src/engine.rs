//! Real-time engine: owns the audio device and runs the mix in the audio callback.
//!
//! Other threads talk to it only through a lock-free command queue and read
//! its state from atomics, so the audio thread never blocks or allocates.

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed},
        Mutex, mpsc,
    },
    path::PathBuf,
    thread::JoinHandle,
    time::{Duration, Instant},
};

use cpal::{
    FromSample, SampleFormat, SizedSample,
    traits::{DeviceTrait, HostTrait, StreamTrait},
};
use rtrb::{Consumer, Producer, RingBuffer};
use serde::{Deserialize, Serialize};

use crate::{
    deck::{Deck, HOTCUES},
    dsp::{Param, soft_clip},
    fx::{FxKind, FxUnit},
    mixer::{Channel, XfCurve, xfade_gains},
    soundboard::{PADS, Pad, PadMode},
    track::Track,
};

const MAX_BLOCK: usize = 256;

/// Where the headphone (cue) signal goes.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub enum CueRouting {
    /// Master on outputs 1/2, headphones on 3/4 (DJ controllers such as the DDJ-FLX2).
    Outputs34,
    /// Master in the left ear, cue in the right (single stereo output).
    Split,
    /// No headphone output.
    Off,
}

/// Control messages, deserialised straight from the UI or a controller mapping.
#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(tag = "t", rename_all = "camelCase")]
pub enum Ctl {
    Play { deck: usize },
    CuePress { deck: usize },
    CueRelease { deck: usize },
    Seek { deck: usize, sec: f64 },
    Rate { deck: usize, v: f64 },
    Nudge { deck: usize, v: f64 },
    Sync { deck: usize, on: bool },
    Touch { deck: usize, on: bool },
    /// Platter movement in seconds of audio (1 revolution = 1.8 s at 33⅓ rpm).
    Scratch { deck: usize, sec: f64 },
    Gain { deck: usize, v: f32 },
    Eq { deck: usize, band: u8, v: f32 },
    Filter { deck: usize, v: f32 },
    Fader { deck: usize, v: f32 },
    Pfl { deck: usize, on: bool },
    Xfader { v: f32 },
    XfCurve { curve: XfCurve },
    XfReverse { on: bool },
    Master { v: f32 },
    Phones { v: f32 },
    CueMix { v: f32 },
    CueRouting { mode: CueRouting },
    PadTrigger { pad: usize },
    PadRelease { pad: usize },
    PadVolume { pad: usize, v: f32 },
    PadMode { pad: usize, mode: PadMode },
    PadsVolume { v: f32 },
    PadStopAll,
    /// Hot cue pad press: set if empty, jump if set.
    HotCue { deck: usize, idx: usize },
    HotCueClear { deck: usize, idx: usize },
    /// Restore a saved hot cue (sec < 0 clears it).
    HotCueSet { deck: usize, idx: usize, sec: f64 },
    /// Restore a saved main cue point.
    CueSet { deck: usize, sec: f64 },
    /// Motor start / brake time constants in seconds.
    Motor { start: f64, stop: f64 },
    /// Whether a hot cue pressed while paused starts playback.
    HotCuePlays { on: bool },
    LoopAuto { deck: usize, beats: f64 },
    LoopIn { deck: usize },
    LoopOut { deck: usize },
    /// Exit the active loop, or re-enable the last one.
    Reloop { deck: usize },
    LoopExit { deck: usize },
    /// Multiply the loop length (0.5 = halve, 2 = double).
    LoopScale { deck: usize, f: f64 },
    /// Momentary loop with slip (held pad).
    LoopRoll { deck: usize, beats: f64, on: bool },
    BeatJump { deck: usize, beats: f64 },
    Quantize { deck: usize, on: bool },
    Slip { deck: usize, on: bool },
    KeyLock { deck: usize, on: bool },
    /// Key shift in semitones.
    KeyShift { deck: usize, semis: f64 },
    /// Beat grid override: tempo and first beat (seconds).
    Grid { deck: usize, bpm: f64, beat: f64 },
    Brake { deck: usize },
    Spinback { deck: usize },
    FxKind { deck: usize, kind: FxKind },
    FxOn { deck: usize, on: bool },
    FxAmount { deck: usize, v: f32 },
    FxBeats { deck: usize, v: f32 },
    /// Stem level: 0 vocals, 1 drums, 2 bass, 3 melody; 0..1.
    StemGain { deck: usize, stem: usize, v: f32 },
    /// Soundboard timing: 0 = instant, 1 = next beat, 2 = next bar of the playing deck.
    PadQuant { mode: u8 },
    /// Master limiter on/off.
    Limiter { on: bool },
}

pub enum Command {
    Ctl(Ctl),
    Load(usize, Arc<Track>),
    PadLoad(usize, Option<Arc<Track>>),
}

// ---------- shared state (audio thread -> UI) ----------

#[derive(Default)]
pub struct AtomicF64(AtomicU64);
impl AtomicF64 {
    pub fn set(&self, v: f64) {
        self.0.store(v.to_bits(), Relaxed)
    }
    pub fn get(&self) -> f64 {
        f64::from_bits(self.0.load(Relaxed))
    }
}

/// Peak meter: audio thread raises it, reader takes and resets it.
#[derive(Default)]
pub struct Peak(AtomicU32);
impl Peak {
    fn raise(&self, v: f32) {
        self.0.fetch_max(v.abs().to_bits(), Relaxed); // non-negative floats order like u32
    }
    pub fn take(&self) -> f32 {
        f32::from_bits(self.0.swap(0, Relaxed))
    }
}

#[derive(Default)]
pub struct DeckShared {
    pub pos_sec: AtomicF64,
    pub speed: AtomicF64,
    pub rate: AtomicF64,
    pub cue_sec: AtomicF64,
    pub playing: AtomicBool,
    pub sync: AtomicBool,
    pub level: Peak,
    pub hotcues: [AtomicF64; HOTCUES],
    pub bpm: AtomicF64,
    pub first_beat: AtomicF64,
    pub loop_in: AtomicF64,
    pub loop_out: AtomicF64,
    pub loop_active: AtomicBool,
    pub slip: AtomicBool,
    pub slip_pos: AtomicF64,
    pub quantize: AtomicBool,
    pub keylock: AtomicBool,
    pub key_shift: AtomicF64,
}

#[derive(Default)]
pub struct Shared {
    pub decks: [DeckShared; 2],
    pub master: [Peak; 2],
    pub pads_playing: AtomicU32,
    pub sample_rate: AtomicU32,
    pub channels: AtomicU32,
    pub recording: AtomicBool,
    pub rec_frames: AtomicU64,
    /// Audio callback time / buffer time (peak, decaying).
    pub dsp_load: AtomicF64,
    /// Peak limiter gain reduction since the last snapshot, 0..1.
    pub limit: Peak,
    /// Pads waiting for the next beat / bar.
    pub pads_pending: AtomicU32,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeckSnapshot {
    pub pos: f64,
    pub speed: f64,
    pub rate: f64,
    pub cue: f64,
    pub playing: bool,
    pub sync: bool,
    pub level: f32,
    /// Hot cue positions in seconds (null = empty).
    pub hotcues: Vec<Option<f64>>,
    pub bpm: f64,
    pub first_beat: f64,
    pub loop_in: Option<f64>,
    pub loop_out: Option<f64>,
    pub loop_active: bool,
    pub slip: bool,
    /// Where slip mode will return to (while scratching / looping).
    pub slip_pos: Option<f64>,
    pub quantize: bool,
    pub keylock: bool,
    pub key_shift: f64,
}

#[derive(Serialize)]
pub struct Snapshot {
    pub decks: [DeckSnapshot; 2],
    pub master: [f32; 2],
    pub pads: u32,
    /// Seconds recorded, while recording.
    pub rec: Option<f64>,
    /// Audio processing load, 0..1 of the available time.
    pub dsp: f64,
    /// Limiter gain reduction in dB (0 = not limiting).
    pub limit_db: f32,
    pub pads_pending: u32,
}

impl Shared {
    pub fn snapshot(&self) -> Snapshot {
        let fin = |v: f64| Some(v).filter(|v| v.is_finite());
        let d = |s: &DeckShared| DeckSnapshot {
            pos: s.pos_sec.get(),
            speed: s.speed.get(),
            rate: s.rate.get(),
            cue: s.cue_sec.get(),
            playing: s.playing.load(Relaxed),
            sync: s.sync.load(Relaxed),
            level: s.level.take(),
            hotcues: s.hotcues.iter().map(|h| fin(h.get())).collect(),
            bpm: s.bpm.get(),
            first_beat: s.first_beat.get(),
            loop_in: fin(s.loop_in.get()),
            loop_out: fin(s.loop_out.get()),
            loop_active: s.loop_active.load(Relaxed),
            slip: s.slip.load(Relaxed),
            slip_pos: fin(s.slip_pos.get()),
            quantize: s.quantize.load(Relaxed),
            keylock: s.keylock.load(Relaxed),
            key_shift: s.key_shift.get(),
        };
        Snapshot {
            decks: [d(&self.decks[0]), d(&self.decks[1])],
            master: [self.master[0].take(), self.master[1].take()],
            pads: self.pads_playing.load(Relaxed),
            rec: self.recording.load(Relaxed).then(|| {
                self.rec_frames.load(Relaxed) as f64 / self.sample_rate.load(Relaxed).max(1) as f64
            }),
            dsp: self.dsp_load.get(),
            limit_db: { let g = 1.0 - self.limit.take(); if g < 0.999 { 20.0 * g.max(1e-3).log10() } else { 0.0 } },
            pads_pending: self.pads_pending.load(Relaxed),
        }
    }
}

// ---------- audio-thread state ----------

struct Mix {
    rate: f64,
    decks: [Deck; 2],
    channels: [Channel; 2],
    fx: [FxUnit; 2],
    pads: Vec<Pad>,
    xfader: Param,
    curve: XfCurve,
    xf_reverse: bool,
    master: Param,
    phones: Param,
    cue_mix: Param,
    pads_volume: Param,
    routing: CueRouting,
    deck_buf: [Vec<f32>; 2],
    pad_buf: Vec<f32>,
    commands: Consumer<Command>,
    trash: Producer<Arc<Track>>,
    rec: Producer<f32>,
    shared: Arc<Shared>,
    pad_quant: u8,
    pads_pending: u32,
    limiter: bool,
    lim_env: f32,
    /// Lowest gain needed by any sample still inside the look-ahead, and how long to hold it.
    lim_hold: f32,
    lim_timer: usize,
    lim_delay: Vec<f32>,
    lim_idx: usize,
}

/// Limiter look-ahead in frames (~1.3 ms at 48 kHz).
const LIM_LOOKAHEAD: usize = 64;
/// Limiter ceiling, about -1 dBFS.
const LIM_CEIL: f32 = 0.89;

impl Mix {
    fn retire(&mut self, t: Option<Arc<Track>>) {
        if let Some(t) = t {
            // Freeing a track can take milliseconds: hand it back to a normal thread.
            if let Err(rtrb::PushError::Full(t)) = self.trash.push(t) {
                drop(t); // only if the UI thread has stalled for a long time
            }
        }
    }

    fn handle_commands(&mut self) {
        while let Ok(cmd) = self.commands.pop() {
            match cmd {
                // Out-of-range indices are ignored: a panic here would kill the audio stream.
                Command::Load(d, t) => {
                    let Some(deck) = self.decks.get_mut(d) else { continue };
                    let old = deck.load(t);
                    deck.sync = false;
                    self.retire(old);
                }
                Command::PadLoad(p, t) => {
                    let Some(pad) = self.pads.get_mut(p) else { continue };
                    pad.playing = false;
                    let old = std::mem::replace(&mut pad.sound, t);
                    self.retire(old);
                }
                Command::Ctl(c) => self.control(c),
            }
        }
    }

    fn control(&mut self, c: Ctl) {
        let deck_ok = |d: usize| d < 2;
        let pad_ok = |p: usize| p < PADS;
        match c {
            Ctl::Play { deck } if deck_ok(deck) => self.decks[deck].toggle_play(),
            Ctl::CuePress { deck } if deck_ok(deck) => self.decks[deck].cue_press(),
            Ctl::CueRelease { deck } if deck_ok(deck) => self.decks[deck].cue_release(),
            Ctl::Seek { deck, sec } if deck_ok(deck) => self.decks[deck].seek(sec),
            Ctl::Rate { deck, v } if deck_ok(deck) => {
                self.decks[deck].rate = v.clamp(0.0, 4.0);
                self.decks[deck].sync = false;
            }
            Ctl::Nudge { deck, v } if deck_ok(deck) => self.decks[deck].nudge = v.clamp(-0.5, 0.5),
            Ctl::Sync { deck, on } if deck_ok(deck) => self.set_sync(deck, on),
            Ctl::Touch { deck, on } if deck_ok(deck) => self.decks[deck].touch(on),
            Ctl::Scratch { deck, sec } if deck_ok(deck) => self.decks[deck].scratch_move(sec),
            Ctl::Gain { deck, v } if deck_ok(deck) => self.channels[deck].gain.target = v.clamp(0.0, 4.0),
            Ctl::Eq { deck, band, v } if deck_ok(deck) => {
                let ch = &mut self.channels[deck];
                let p = match band {
                    0 => &mut ch.low,
                    1 => &mut ch.mid,
                    _ => &mut ch.high,
                };
                p.target = v.clamp(0.0, 4.0);
            }
            Ctl::Filter { deck, v } if deck_ok(deck) => self.channels[deck].filter = v.clamp(-1.0, 1.0),
            Ctl::Fader { deck, v } if deck_ok(deck) => self.channels[deck].fader.target = v.clamp(0.0, 1.0),
            Ctl::Pfl { deck, on } if deck_ok(deck) => self.channels[deck].pfl = on,
            Ctl::Xfader { v } => self.xfader.target = v.clamp(0.0, 1.0),
            Ctl::XfCurve { curve } => self.curve = curve,
            Ctl::XfReverse { on } => self.xf_reverse = on,
            Ctl::Master { v } => self.master.target = v.clamp(0.0, 2.0),
            Ctl::Phones { v } => self.phones.target = v.clamp(0.0, 2.0),
            Ctl::CueMix { v } => self.cue_mix.target = v.clamp(0.0, 1.0),
            Ctl::CueRouting { mode } => self.routing = mode,
            Ctl::PadTrigger { pad } if pad_ok(pad) => {
                let p = &self.pads[pad];
                // Gate pads and stopping a running loop act at once; the rest wait for the beat.
                let wait = self.pad_quant > 0 && self.leader().is_some() && p.mode != PadMode::Gate && !(p.mode == PadMode::Loop && p.playing);
                if self.pads_pending & (1 << pad) != 0 {
                    self.pads_pending &= !(1 << pad); // pressed again while waiting: cancel
                } else if wait {
                    self.pads_pending |= 1 << pad;
                } else {
                    self.pads[pad].trigger();
                }
            }
            Ctl::PadRelease { pad } if pad_ok(pad) => self.pads[pad].release(),
            Ctl::PadVolume { pad, v } if pad_ok(pad) => self.pads[pad].volume.target = v.clamp(0.0, 2.0),
            Ctl::PadMode { pad, mode } if pad_ok(pad) => {
                self.pads[pad].mode = mode;
                self.pads[pad].stop();
            }
            Ctl::PadsVolume { v } => self.pads_volume.target = v.clamp(0.0, 2.0),
            Ctl::PadStopAll => {
                self.pads_pending = 0; // waiting pads are cancelled too
                self.pads.iter_mut().for_each(Pad::stop);
            }
            Ctl::HotCue { deck, idx } if deck_ok(deck) => self.decks[deck].hot_cue(idx),
            Ctl::HotCueClear { deck, idx } if deck_ok(deck) => self.decks[deck].hot_cue_clear(idx),
            Ctl::HotCueSet { deck, idx, sec } if deck_ok(deck) => self.decks[deck].hot_cue_set(idx, sec),
            Ctl::CueSet { deck, sec } if deck_ok(deck) => self.decks[deck].set_cue(sec),
            Ctl::Motor { start, stop } => {
                for d in &mut self.decks {
                    d.start_tau = start.clamp(0.001, 3.0);
                    d.stop_tau = stop.clamp(0.001, 3.0);
                }
            }
            Ctl::HotCuePlays { on } => self.decks.iter_mut().for_each(|d| d.hotcue_plays = on),
            Ctl::LoopAuto { deck, beats } if deck_ok(deck) => self.decks[deck].auto_loop(beats),
            Ctl::LoopIn { deck } if deck_ok(deck) => self.decks[deck].loop_in_here(),
            Ctl::LoopOut { deck } if deck_ok(deck) => self.decks[deck].loop_out_here(),
            Ctl::Reloop { deck } if deck_ok(deck) => self.decks[deck].reloop(),
            Ctl::LoopExit { deck } if deck_ok(deck) => self.decks[deck].loop_exit(),
            Ctl::LoopScale { deck, f } if deck_ok(deck) => self.decks[deck].loop_scale(f.clamp(0.25, 4.0)),
            Ctl::LoopRoll { deck, beats, on } if deck_ok(deck) => self.decks[deck].loop_roll(beats, on),
            Ctl::BeatJump { deck, beats } if deck_ok(deck) => self.decks[deck].beat_jump(beats),
            Ctl::Quantize { deck, on } if deck_ok(deck) => self.decks[deck].quantize = on,
            Ctl::Slip { deck, on } if deck_ok(deck) => self.decks[deck].slip = on,
            Ctl::KeyLock { deck, on } if deck_ok(deck) => self.decks[deck].keylock = on,
            Ctl::KeyShift { deck, semis } if deck_ok(deck) => self.decks[deck].key_shift = semis.clamp(-12.0, 12.0),
            Ctl::Grid { deck, bpm, beat } if deck_ok(deck) => self.decks[deck].set_grid(bpm, beat),
            Ctl::Brake { deck } if deck_ok(deck) => {
                let t = self.decks[deck].stop_tau.max(1.2);
                self.decks[deck].brake(t)
            }
            Ctl::Spinback { deck } if deck_ok(deck) => self.decks[deck].spinback(),
            Ctl::FxKind { deck, kind } if deck_ok(deck) => self.fx[deck].set_kind(kind),
            Ctl::FxOn { deck, on } if deck_ok(deck) => self.fx[deck].on = on,
            Ctl::FxAmount { deck, v } if deck_ok(deck) => self.fx[deck].amount = v.clamp(0.0, 1.0),
            Ctl::FxBeats { deck, v } if deck_ok(deck) => self.fx[deck].beats = v.clamp(1.0 / 16.0, 8.0),
            Ctl::StemGain { deck, stem, v } if deck_ok(deck) && stem < 4 => self.decks[deck].stem_target[stem] = v.clamp(0.0, 1.0),
            Ctl::PadQuant { mode } => {
                self.pad_quant = mode.min(2);
                if mode == 0 {
                    self.fire_pending();
                }
            }
            Ctl::Limiter { on } => {
                if on && !self.limiter {
                    // Start with no leftover gain reduction. (The delay line keeps running
                    // while the limiter is off, so switching it never glitches.)
                    self.lim_env = 1.0;
                    self.lim_hold = 1.0;
                    self.lim_timer = 0;
                }
                self.limiter = on;
            }
            _ => {}
        }
    }

    /// The deck the soundboard follows: a playing deck with a tempo, preferring the sync master.
    fn leader(&self) -> Option<usize> {
        let ok = |d: &Deck| d.playing && d.bpm() > 0.0 && d.track.is_some();
        (0..2).find(|&i| ok(&self.decks[i]) && !self.decks[i].sync).or_else(|| (0..2).find(|&i| ok(&self.decks[i])))
    }

    fn fire_pending(&mut self) {
        self.fire_pending_at(0);
    }

    /// Fire waiting pads, starting `offset` frames into the block being rendered.
    fn fire_pending_at(&mut self, offset: usize) {
        let mut bits = std::mem::take(&mut self.pads_pending);
        while bits != 0 {
            let p = bits.trailing_zeros() as usize;
            bits &= bits - 1;
            self.pads[p].trigger_after(offset);
        }
    }

    fn set_sync(&mut self, d: usize, on: bool) {
        let o = 1 - d;
        self.decks[d].sync = false;
        if !on {
            return;
        }
        let (b_self, b_other) = (self.decks[d].bpm(), self.decks[o].bpm());
        if b_self <= 0.0 || b_other <= 0.0 {
            return;
        }
        self.decks[o].sync = false; // the other deck becomes the tempo master
        self.decks[d].sync = true;
        self.follow_tempo(d);

        // Align beat phase if the master deck is running.
        if self.decks[d].track.is_none() || self.decks[o].track.is_none() || !self.decks[o].playing {
            return;
        }
        // Each deck's own (possibly user-corrected) beat grid.
        let (po, ps) = (self.decks[o].beat_phase(), self.decks[d].beat_phase());
        let mut diff = po - ps;
        if diff > 0.5 {
            diff -= 1.0;
        } else if diff < -0.5 {
            diff += 1.0;
        }
        let p = self.decks[d].period();
        self.decks[d].shift_pos(diff * p);
    }

    fn follow_tempo(&mut self, d: usize) {
        let o = 1 - d;
        let (b_self, b_other) = (self.decks[d].bpm(), self.decks[o].bpm());
        if b_self <= 0.0 || b_other <= 0.0 {
            return;
        }
        let mut r = b_other * (self.decks[o].rate + self.decks[o].nudge) / b_self;
        // Match half/double tempo when closer (e.g. 87 vs 174 BPM).
        if r > 1.5 {
            r /= 2.0;
        } else if r < 0.75 {
            r *= 2.0;
        }
        self.decks[d].rate = r;
    }

    fn process<T: SizedSample + FromSample<f32>>(&mut self, data: &mut [T], out_ch: usize) {
        self.handle_commands();
        for d in 0..2 {
            if self.decks[d].sync {
                self.follow_tempo(d);
            }
        }
        let frames = data.len() / out_ch;
        let mut done = 0;
        while done < frames {
            let n = (frames - done).min(MAX_BLOCK);
            self.render_block(&mut data[done * out_ch..(done + n) * out_ch], n, out_ch);
            done += n;
        }
        self.publish();
    }

    fn render_block<T: SizedSample + FromSample<f32>>(&mut self, out: &mut [T], n: usize, out_ch: usize) {
        let mut levels = [0f32; 2];
        let leader = if self.pads_pending != 0 { self.leader() } else { None };
        let beat_before = leader.map(|l| self.decks[l].beat_now());
        for d in 0..2 {
            let buf = &mut self.deck_buf[d][..n * 2];
            self.decks[d].render(buf, self.rate);
            let dk = &self.decks[d];
            let beat_sec = if dk.bpm() > 0.0 { 60.0 / (dk.bpm() * dk.rate.max(0.05)) } else { 0.0 };
            self.channels[d].process(buf);
            self.fx[d].process(buf, beat_sec as f32);
            levels[d] = buf.iter().fold(0f32, |m, v| m.max(v.abs()));
        }
        if self.pads_pending != 0 {
            let fire = match (leader, beat_before) {
                (Some(l), Some(b0)) => {
                    let unit = if self.pad_quant == 2 { 4.0 } else { 1.0 };
                    let b1 = self.decks[l].beat_now();
                    if (b1 - b0).abs() > 2.0 {
                        Some(0) // the deck jumped: fire now
                    } else if (b1 / unit).floor() != (b0 / unit).floor() {
                        // Crossed a beat (or bar) line in this block: start the pad exactly there.
                        let line = (b1.max(b0) / unit).floor() * unit;
                        let frac = if (b1 - b0).abs() > 1e-9 { ((line - b0) / (b1 - b0)).clamp(0.0, 1.0) } else { 0.0 };
                        Some(((frac * n as f64) as usize).min(n.saturating_sub(1)))
                    } else {
                        None
                    }
                }
                _ => Some(0), // nothing playing any more: don't keep pads waiting
            };
            if let Some(offset) = fire {
                self.fire_pending_at(offset);
            }
        }
        let pb = &mut self.pad_buf[..n * 2];
        pb.fill(0.0);
        for pad in &mut self.pads {
            pad.render_add(pb, self.rate);
        }

        let (pfl_a, pfl_b) = (self.channels[0].pfl, self.channels[1].pfl);
        let recording = self.shared.recording.load(Relaxed);
        let mut peak = [0f32; 2];
        for i in 0..n {
            let (xa, xb) = xfade_gains(self.xfader.next(), self.curve, self.xf_reverse);
            let fa = self.channels[0].fader.next() * xa;
            let fb = self.channels[1].fader.next() * xb;
            let (mv, pv, hv, cm) = (self.master.next(), self.pads_volume.next(), self.phones.next(), self.cue_mix.next());
            let mut m = [0f32; 2];
            let mut cue = [0f32; 2];
            for c in 0..2 {
                let a = self.deck_buf[0][i * 2 + c];
                let b = self.deck_buf[1][i * 2 + c];
                m[c] = (a * fa + b * fb + self.pad_buf[i * 2 + c] * pv) * mv;
            }
            {
                // Look-ahead peak limiter: the gain starts falling before a peak arrives.
                // The delay line always runs (constant ~1.3 ms latency); off = unity gain.
                let pk = if self.limiter { m[0].abs().max(m[1].abs()) } else { 0.0 };
                let want = if pk > LIM_CEIL { LIM_CEIL / pk } else { 1.0 };
                // Attack settles within the look-ahead (0.08/frame ≈ 99% after 64 frames); release ~100 ms.
                if want <= self.lim_hold {
                    self.lim_hold = want;
                    self.lim_timer = LIM_LOOKAHEAD;
                } else if self.lim_timer > 0 {
                    self.lim_timer -= 1;
                } else {
                    self.lim_hold = want;
                }
                let coef = if self.lim_hold < self.lim_env { 0.08 } else { 0.0002 };
                self.lim_env += (self.lim_hold - self.lim_env) * coef;
                let k = self.lim_idx * 2;
                let delayed = [self.lim_delay[k], self.lim_delay[k + 1]];
                self.lim_delay[k] = m[0];
                self.lim_delay[k + 1] = m[1];
                self.lim_idx = (self.lim_idx + 1) % LIM_LOOKAHEAD;
                let g = if self.limiter { self.lim_env } else { 1.0 };
                m = [delayed[0] * g, delayed[1] * g];
                self.shared.limit.raise(1.0 - g);
            }
            for c in 0..2 {
                let a = self.deck_buf[0][i * 2 + c];
                let b = self.deck_buf[1][i * 2 + c];
                m[c] = soft_clip(m[c]);
                if pfl_a {
                    cue[c] += a;
                }
                if pfl_b {
                    cue[c] += b;
                }
                peak[c] = peak[c].max(m[c].abs());
            }
            if recording {
                let _ = self.rec.push(m[0]);
                let _ = self.rec.push(m[1]);
            }
            let ph = [
                soft_clip((cue[0] * (1.0 - cm) + m[0] * cm) * hv),
                soft_clip((cue[1] * (1.0 - cm) + m[1] * cm) * hv),
            ];
            let frame = &mut out[i * out_ch..(i + 1) * out_ch];
            let mut write = |ch: usize, v: f32| {
                if ch < out_ch {
                    frame[ch] = T::from_sample(v);
                }
            };
            for ch in 0..out_ch {
                write(ch, 0.0);
            }
            match self.routing {
                CueRouting::Split if out_ch >= 2 => {
                    write(0, (m[0] + m[1]) * 0.5);
                    write(1, (ph[0] + ph[1]) * 0.5);
                }
                _ => {
                    write(0, m[0]);
                    write(1, if out_ch > 1 { m[1] } else { m[0] });
                    if self.routing == CueRouting::Outputs34 {
                        write(2, ph[0]);
                        write(3, ph[1]);
                    }
                }
            }
        }
        for d in 0..2 {
            self.shared.decks[d].level.raise(levels[d]);
        }
        self.shared.master[0].raise(peak[0]);
        self.shared.master[1].raise(peak[1]);
    }

    fn publish(&self) {
        for (d, s) in self.decks.iter().zip(&self.shared.decks) {
            let sr = d.src_rate();
            s.pos_sec.set(d.pos / sr);
            s.cue_sec.set(d.cue / sr);
            s.speed.set(d.speed);
            s.rate.set(d.rate);
            s.playing.store(d.playing, Relaxed);
            s.sync.store(d.sync, Relaxed);
            for (h, v) in s.hotcues.iter().zip(d.hotcues) {
                h.set(v / sr);
            }
            s.bpm.set(d.bpm);
            s.first_beat.set(d.first_beat);
            s.loop_in.set(d.loop_in / sr);
            s.loop_out.set(d.loop_out / sr);
            s.loop_active.store(d.loop_active, Relaxed);
            s.slip.store(d.slip, Relaxed);
            s.slip_pos.set(d.slip_position().map_or(f64::NAN, |p| p / sr));
            s.quantize.store(d.quantize, Relaxed);
            s.keylock.store(d.keylock, Relaxed);
            s.key_shift.set(d.key_shift);
        }
        let mut bits = 0u32;
        for (i, p) in self.pads.iter().enumerate() {
            if p.playing {
                bits |= 1 << i;
            }
        }
        self.shared.pads_playing.store(bits, Relaxed);
        self.shared.pads_pending.store(self.pads_pending, Relaxed);
    }
}

// ---------- public handle ----------

#[derive(Serialize, Clone)]
pub struct DeviceInfo {
    pub name: String,
    pub channels: u16,
    pub sample_rate: u32,
    pub is_default: bool,
}

#[derive(Serialize, Clone)]
pub struct AudioStatus {
    pub device: String,
    pub sample_rate: u32,
    pub channels: u16,
    pub buffer_ms: f32,
    /// True when the device is held in WASAPI exclusive mode.
    pub exclusive: bool,
    /// Why exclusive mode was asked for but not used, if it was.
    pub note: Option<String>,
}

pub fn list_devices() -> Vec<DeviceInfo> {
    let host = cpal::default_host();
    let default_name = host.default_output_device().and_then(|d| d.name().ok());
    let Ok(devices) = host.output_devices() else { return vec![] };
    devices
        .filter_map(|d| {
            let name = d.name().ok()?;
            let cfg = d.default_output_config().ok()?;
            Some(DeviceInfo {
                is_default: Some(&name) == default_name.as_ref(),
                name,
                channels: cfg.channels(),
                sample_rate: cfg.sample_rate().0,
            })
        })
        .collect()
}

pub struct EngineHandle {
    commands: Producer<Command>,
    trash: Consumer<Arc<Track>>,
    rec_rx: Arc<Mutex<Consumer<f32>>>,
    rec_thread: Option<JoinHandle<Result<PathBuf, String>>>,
    pub shared: Arc<Shared>,
    pub status: AudioStatus,
    stop: Option<mpsc::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl EngineHandle {
    pub fn send(&mut self, cmd: Command) {
        self.collect_garbage();
        let _ = self.commands.push(cmd);
    }

    pub fn ctl(&mut self, c: Ctl) {
        self.send(Command::Ctl(c));
    }

    pub fn is_recording(&self) -> bool {
        self.rec_thread.is_some()
    }

    /// Start recording the master output to a 16-bit WAV file.
    pub fn start_recording(&mut self, path: PathBuf) -> Result<(), String> {
        if self.rec_thread.is_some() {
            return Err("Already recording".into());
        }
        let spec = hound::WavSpec {
            channels: 2,
            sample_rate: self.status.sample_rate,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut writer = hound::WavWriter::create(&path, spec).map_err(|e| format!("Cannot create recording: {e}"))?;
        let rx = self.rec_rx.clone();
        let shared = self.shared.clone();
        {
            // Drop anything left over from an earlier take.
            let mut r = rx.lock().unwrap();
            let n = r.slots();
            if let Ok(c) = r.read_chunk(n) {
                c.commit_all();
            }
        }
        shared.rec_frames.store(0, Relaxed);
        shared.recording.store(true, Relaxed);
        let t = std::thread::Builder::new()
            .name("opendeck-recorder".into())
            .spawn(move || {
                let mut samples = 0u64;
                loop {
                    let active = shared.recording.load(Relaxed);
                    let n = {
                        let mut r = rx.lock().unwrap();
                        let n = r.slots();
                        if n > 0 {
                            let chunk = r.read_chunk(n).map_err(|e| e.to_string())?;
                            let (a, b) = chunk.as_slices();
                            for v in a.iter().chain(b) {
                                if let Err(e) = writer.write_sample((v.clamp(-1.0, 1.0) * 32767.0) as i16) {
                                    shared.recording.store(false, Relaxed);
                                    return Err(format!("Recording stopped (disk full?): {e}"));
                                }
                            }
                            chunk.commit_all();
                        }
                        n
                    };
                    samples += n as u64;
                    shared.rec_frames.store(samples / 2, Relaxed);
                    if !active && n == 0 {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(25));
                }
                writer.finalize().map_err(|e| e.to_string())?;
                Ok(path)
            })
            .map_err(|e| e.to_string())?;
        self.rec_thread = Some(t);
        Ok(())
    }

    /// Stop recording; returns the finished file.
    pub fn stop_recording(&mut self) -> Result<PathBuf, String> {
        self.shared.recording.store(false, Relaxed);
        let t = self.rec_thread.take().ok_or("Not recording")?;
        t.join().map_err(|_| "Recorder crashed".to_string())?
    }

    /// Free tracks the audio thread has finished with.
    pub fn collect_garbage(&mut self) {
        while self.trash.pop().is_ok() {}
    }
}

impl Drop for EngineHandle {
    fn drop(&mut self) {
        if self.rec_thread.is_some() {
            let _ = self.stop_recording();
        }
        drop(self.stop.take());
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Open an output device (by name, or the system default) and start the engine.
/// With `exclusive`, try WASAPI exclusive mode first and fall back to shared mode.
pub fn start(device_name: Option<&str>, exclusive: bool) -> Result<EngineHandle, String> {
    let (cmd_tx, cmd_rx) = RingBuffer::<Command>::new(4096);
    let (trash_tx, trash_rx) = RingBuffer::<Arc<Track>>::new(64);
    // 4 s of stereo at up to 96 kHz between the audio thread and the recorder.
    let (rec_tx, rec_rx) = RingBuffer::<f32>::new(96_000 * 2 * 4);
    let shared = Arc::new(Shared::default());
    let (stop_tx, stop_rx) = mpsc::channel::<()>();
    let (ready_tx, ready_rx) = mpsc::channel::<Result<AudioStatus, String>>();
    let name = device_name.map(str::to_owned);
    let shared2 = shared.clone();

    // cpal streams are not Send, so the stream lives on its own thread.
    let thread = std::thread::Builder::new()
        .name("opendeck-audio".into())
        .spawn(move || {
            let (mut cmd_rx, mut trash_tx, mut rec_tx, mut shared2) = (cmd_rx, trash_tx, rec_tx, shared2);
            let mut note = None;
            if exclusive {
                match exclusive::run(name.as_deref(), cmd_rx, trash_tx, rec_tx, shared2, &ready_tx, &stop_rx) {
                    Ok(()) => return,
                    Err((mix, why)) => {
                        eprintln!("exclusive mode unavailable: {why}");
                        note = Some(why);
                        let Mix { commands, trash, rec, shared, .. } = *mix;
                        (cmd_rx, trash_tx, rec_tx, shared2) = (commands, trash, rec, shared);
                    }
                }
            }
            let result = open_stream(name.as_deref(), cmd_rx, trash_tx, rec_tx, shared2)
                .map(|(s, mut st)| { st.note = note; (s, st) });
            match result {
                Ok((stream, status)) => {
                    let _ = ready_tx.send(Ok(status));
                    let _ = stop_rx.recv(); // park until the handle is dropped
                    drop(stream);
                }
                Err(e) => {
                    let _ = ready_tx.send(Err(e));
                }
            }
        })
        .map_err(|e| e.to_string())?;

    let status = ready_rx.recv().map_err(|_| "Audio thread failed".to_string())??;
    Ok(EngineHandle {
        commands: cmd_tx,
        trash: trash_rx,
        rec_rx: Arc::new(Mutex::new(rec_rx)),
        rec_thread: None,
        shared,
        status,
        stop: Some(stop_tx),
        thread: Some(thread),
    })
}

fn open_stream(
    name: Option<&str>,
    commands: Consumer<Command>,
    trash: Producer<Arc<Track>>,
    rec: Producer<f32>,
    shared: Arc<Shared>,
) -> Result<(cpal::Stream, AudioStatus), String> {
    let host = cpal::default_host();
    let device = match name {
        Some(n) => host
            .output_devices()
            .map_err(|e| e.to_string())?
            .find(|d| d.name().map(|x| x == n).unwrap_or(false))
            .ok_or_else(|| format!("Audio device not found: {n}"))?,
        None => host.default_output_device().ok_or("No audio output device")?,
    };
    let dev_name = device.name().unwrap_or_else(|_| "Unknown".into());
    let cfg = device.default_output_config().map_err(|e| e.to_string())?;
    let format = cfg.sample_format();
    let mut config: cpal::StreamConfig = cfg.into();
    let sr = config.sample_rate.0;
    let out_ch = config.channels as usize;

    // Ask for a small buffer (~5 ms) when the device allows it.
    let want = (sr / 200).max(64);
    let buffer_frames = match device.default_output_config().ok().map(|c| *c.buffer_size()) {
        Some(cpal::SupportedBufferSize::Range { min, max }) if min <= max && max > 0 => {
            let b = want.clamp(min, max);
            config.buffer_size = cpal::BufferSize::Fixed(b);
            b
        }
        _ => sr / 100, // WASAPI shared mode: typically 10 ms
    };

    let mix = new_mix(sr, out_ch, commands, trash, rec, shared);

    let stream = match format {
        SampleFormat::F32 => build::<f32>(&device, &config, mix, out_ch),
        SampleFormat::I16 => build::<i16>(&device, &config, mix, out_ch),
        SampleFormat::I32 => build::<i32>(&device, &config, mix, out_ch),
        SampleFormat::U16 => build::<u16>(&device, &config, mix, out_ch),
        f => return Err(format!("Unsupported sample format {f:?}")),
    }?;
    stream.play().map_err(|e| e.to_string())?;
    let status = AudioStatus {
        device: dev_name,
        sample_rate: sr,
        channels: out_ch as u16,
        buffer_ms: buffer_frames as f32 * 1000.0 / sr as f32,
        exclusive: false,
        note: None,
    };
    Ok((stream, status))
}

fn new_mix(
    sr: u32,
    out_ch: usize,
    commands: Consumer<Command>,
    trash: Producer<Arc<Track>>,
    rec: Producer<f32>,
    shared: Arc<Shared>,
) -> Mix {
    shared.sample_rate.store(sr, Relaxed);
    shared.channels.store(out_ch as u32, Relaxed);
    let fs = sr as f32;
    Mix {
        rate: sr as f64,
        decks: [Deck::default(), Deck::default()],
        channels: [Channel::new(fs), Channel::new(fs)],
        fx: [FxUnit::new(fs), FxUnit::new(fs)],
        pads: (0..PADS).map(|_| Pad::default()).collect(),
        xfader: Param::new(0.5),
        curve: XfCurve::Smooth,
        xf_reverse: false,
        master: Param::new(0.8),
        phones: Param::new(0.8),
        cue_mix: Param::new(0.0),
        pads_volume: Param::new(1.0),
        routing: if out_ch >= 4 { CueRouting::Outputs34 } else { CueRouting::Off },
        deck_buf: [vec![0.0; MAX_BLOCK * 2], vec![0.0; MAX_BLOCK * 2]],
        pad_buf: vec![0.0; MAX_BLOCK * 2],
        commands,
        trash,
        rec,
        shared,
        pad_quant: 0,
        pads_pending: 0,
        limiter: true,
        lim_env: 1.0,
        lim_hold: 1.0,
        lim_timer: 0,
        lim_delay: vec![0.0; LIM_LOOKAHEAD * 2],
        lim_idx: 0,
    }
}

fn build<T: SizedSample + FromSample<f32>>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    mix: Mix,
    out_ch: usize,
) -> Result<cpal::Stream, String> {
    // The mix is parked in a slot and taken by the first callback, so it
    // survives a failed attempt and can be reused for the retry below.
    let slot = Arc::new(Mutex::new(Some(mix)));
    let make = |cfg: &cpal::StreamConfig| {
        let slot = slot.clone();
        let mut local: Option<Mix> = None;
        device.build_output_stream(
            cfg,
            move |data: &mut [T], _| {
                if local.is_none() {
                    if let Ok(mut g) = slot.try_lock() {
                        local = g.take();
                    }
                }
                match local.as_mut() {
                    Some(m) => {
                        let t0 = Instant::now();
                        m.process(data, out_ch);
                        // Load = time spent / time available for this buffer.
                        let avail = (data.len() / out_ch) as f64 / m.rate;
                        let load = t0.elapsed().as_secs_f64() / avail.max(1e-6);
                        let s = &m.shared.dsp_load;
                        s.set(load.max(s.get() * 0.995));
                    }
                    None => data.fill(T::EQUILIBRIUM),
                }
            },
            |e| eprintln!("audio stream error: {e}"),
            None,
        )
    };
    match make(config) {
        Ok(s) => Ok(s),
        // Some drivers reject a fixed buffer size; fall back to the default.
        Err(_) if config.buffer_size != cpal::BufferSize::Default => {
            let mut cfg = config.clone();
            cfg.buffer_size = cpal::BufferSize::Default;
            make(&cfg).map_err(|e| e.to_string())
        }
        Err(e) => Err(e.to_string()),
    }
}

#[path = "exclusive.rs"]
mod exclusive;

#[cfg(test)]
mod perf_tests {
    use super::*;
    use crate::analysis::Analysis;

    fn offline_mix(fs: f32) -> (Mix, Consumer<f32>) {
        let (_ctx, crx) = RingBuffer::<Command>::new(16);
        let (ttx, _trx) = RingBuffer::<Arc<Track>>::new(16);
        let (rtx, rrx) = RingBuffer::<f32>::new(fs as usize * 2 * 4);
        let mix = new_mix(fs as u32, 2, crx, ttx, rtx, Arc::new(Shared::default()));
        (mix, rrx)
    }

    fn noise_track(secs: usize) -> Arc<Track> {
        let sr = 44100usize;
        let frames = sr * secs;
        let mut x = 12345u32;
        let samples = (0..frames * 2)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                (x >> 18) as i16 - 8192
            })
            .collect();
        let analysis = Analysis { bpm: 124.0, first_beat: 0.1, ..Analysis::default() };
        Arc::new(Track { samples, sample_rate: sr as u32, frames, title: String::new(), artist: String::new(), analysis, stems: Default::default() })
    }

    /// Worst-case load: both decks playing off-speed with key lock, a loop, FX on
    /// both channels, a looping pad and recording. Run with
    /// `cargo test -p opendeck-engine --release perf -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn perf_worst_case_mix() {
        let fs = 48000.0;
        let (mut m, mut rrx) = offline_mix(fs);
        let t = noise_track(60);
        for d in 0..2 {
            m.decks[d].load(t.clone());
            m.decks[d].rate = 1.06;
            m.decks[d].keylock = true;
            m.decks[d].toggle_play();
            m.fx[d].on = true;
        }
        m.fx[1].set_kind(FxKind::Reverb);
        m.fx[1].on = true;
        m.decks[0].auto_loop(4.0);
        m.pads[0].sound = Some(noise_track(2));
        m.control(Ctl::PadMode { pad: 0, mode: PadMode::Loop });
        m.control(Ctl::PadTrigger { pad: 0 });
        m.shared.recording.store(true, Relaxed);

        let block = 480; // 10 ms, like WASAPI shared mode
        let mut out = vec![0f32; block * 2];
        let secs = 20.0;
        let blocks = (secs * fs as f64 / block as f64) as usize;
        let t0 = Instant::now();
        let mut worst = 0f64;
        for _ in 0..blocks {
            let b0 = Instant::now();
            m.process(&mut out, 2);
            worst = worst.max(b0.elapsed().as_secs_f64());
            let n = rrx.slots();
            rrx.read_chunk(n).unwrap().commit_all();
        }
        let el = t0.elapsed().as_secs_f64();
        let avg_load = el / secs;
        let worst_load = worst / (block as f64 / fs as f64);
        println!("rendered {secs} s in {el:.3} s: average DSP load {:.1}%, worst block {:.1}%", avg_load * 100.0, worst_load * 100.0);
        assert!(avg_load < 0.25, "average load too high for low-spec laptops");
    }

    #[test]
    fn soundboard_pad_waits_for_the_next_beat() {
        let fs = 44100.0;
        let (mut m, _r) = offline_mix(fs);
        let t = noise_track(10); // 124 BPM, first beat 0.1 s
        m.decks[0].load(t);
        m.decks[0].toggle_play();
        m.pads[0].sound = Some(noise_track(1));
        m.control(Ctl::PadQuant { mode: 1 });
        let mut out = vec![0f32; 64 * 2];
        // Run until just after a beat line, then press.
        while m.decks[0].beat_now().rem_euclid(1.0) < 0.2 || m.decks[0].speed < 0.99 {
            m.process(&mut out, 2);
        }
        m.control(Ctl::PadTrigger { pad: 0 });
        assert!(!m.pads[0].playing, "pad must wait");
        let start = m.decks[0].beat_now();
        while !m.pads[0].playing {
            m.process(&mut out, 2);
            assert!(m.decks[0].beat_now() - start < 1.0, "fired late");
        }
        let at = m.decks[0].beat_now().rem_euclid(1.0);
        // Fired within one 64-frame block after the beat line.
        assert!(at < 64.0 / (fs as f64 * 60.0 / 124.0) + 1e-6, "fired at beat phase {at}");
    }

    #[test]
    fn quantized_pad_starts_on_the_beat_line_inside_the_block() {
        let fs = 44100.0;
        let (mut m, _r) = offline_mix(fs);
        m.decks[0].load(noise_track(10)); // 124 BPM
        m.decks[0].toggle_play();
        m.pads[0].sound = Some(noise_track(1));
        m.control(Ctl::PadQuant { mode: 1 });
        let n = 128; // one render block
        let mut out = vec![0f32; n * 2];
        while m.decks[0].beat_now().rem_euclid(1.0) < 0.2 || m.decks[0].speed < 0.999 {
            m.process(&mut out, 2);
        }
        m.control(Ctl::PadTrigger { pad: 0 });
        while !m.pads[0].playing {
            m.process(&mut out, 2);
        }
        // Frames between the beat line and the end of the block that crossed it.
        let beat_frames = fs as f64 * 60.0 / 124.0;
        let after = m.decks[0].beat_now().rem_euclid(1.0) * beat_frames;
        let expect = n as f64 - after;
        let first = m.pad_buf[..n * 2].iter().position(|v| *v != 0.0).unwrap() / 2;
        assert!((first as f64 - expect).abs() <= 2.0, "pad started at frame {first}, beat line at {expect:.1}");
    }

    #[test]
    fn stop_all_cancels_pads_waiting_for_the_beat() {
        let (mut m, _r) = offline_mix(44100.0);
        m.decks[0].load(noise_track(10));
        m.decks[0].toggle_play();
        m.pads[0].sound = Some(noise_track(1));
        m.control(Ctl::PadQuant { mode: 2 });
        let mut out = vec![0f32; 256 * 2];
        for _ in 0..20 {
            m.process(&mut out, 2);
        }
        m.control(Ctl::PadTrigger { pad: 0 });
        m.control(Ctl::PadStopAll);
        for _ in 0..800 {
            m.process(&mut out, 2); // > 2 bars
            assert!(!m.pads[0].playing, "cancelled pad fired");
        }
        assert_eq!(m.pads_pending, 0);
    }

    #[test]
    fn limiter_keeps_master_below_full_scale() {
        let (mut m, _r) = offline_mix(44100.0);
        let t = noise_track(4);
        for d in 0..2 {
            m.decks[d].load(t.clone());
            m.decks[d].toggle_play();
            m.channels[d].gain.target = 4.0; // trim way up: would clip hard
        }
        m.master.target = 2.0;
        let mut out = vec![0f32; 256 * 2];
        let mut peak = 0f32;
        for i in 0..400 {
            m.process(&mut out, 2);
            if i > 20 {
                peak = out.iter().fold(peak, |p, v| p.max(v.abs()));
            }
        }
        assert!(peak <= 0.905, "peak {peak}");
        assert!(m.shared.snapshot().limit_db < -3.0);
    }

    #[test]
    fn muting_all_stems_silences_the_deck() {
        let (mut m, _r) = offline_mix(44100.0);
        let t = noise_track(3);
        let st = crate::stems::separate(&t, |_| true).unwrap();
        let _ = t.stems.set(st);
        m.decks[0].load(t);
        m.decks[0].toggle_play();
        for s in 0..4 {
            m.control(Ctl::StemGain { deck: 0, stem: s, v: 0.0 });
        }
        let mut buf = vec![0f32; 512];
        for _ in 0..200 {
            m.decks[0].render(&mut buf, 44100.0);
        }
        let peak = buf.iter().fold(0f32, |p, v| p.max(v.abs()));
        assert!(peak < 1e-4, "peak {peak}");
    }
}

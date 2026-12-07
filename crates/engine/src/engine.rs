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
    thread::JoinHandle,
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
}

#[derive(Default)]
pub struct Shared {
    pub decks: [DeckShared; 2],
    pub master: [Peak; 2],
    pub pads_playing: AtomicU32,
    pub sample_rate: AtomicU32,
    pub channels: AtomicU32,
}

#[derive(Serialize)]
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
}

#[derive(Serialize)]
pub struct Snapshot {
    pub decks: [DeckSnapshot; 2],
    pub master: [f32; 2],
    pub pads: u32,
}

impl Shared {
    pub fn snapshot(&self) -> Snapshot {
        let d = |s: &DeckShared| DeckSnapshot {
            pos: s.pos_sec.get(),
            speed: s.speed.get(),
            rate: s.rate.get(),
            cue: s.cue_sec.get(),
            playing: s.playing.load(Relaxed),
            sync: s.sync.load(Relaxed),
            level: s.level.take(),
            hotcues: s.hotcues.iter().map(|h| Some(h.get()).filter(|v| v.is_finite())).collect(),
        };
        Snapshot {
            decks: [d(&self.decks[0]), d(&self.decks[1])],
            master: [self.master[0].take(), self.master[1].take()],
            pads: self.pads_playing.load(Relaxed),
        }
    }
}

// ---------- audio-thread state ----------

struct Mix {
    rate: f64,
    decks: [Deck; 2],
    channels: [Channel; 2],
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
    shared: Arc<Shared>,
}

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
                Command::Load(d, t) => {
                    let old = self.decks[d].load(t);
                    self.decks[d].sync = false;
                    self.retire(old);
                }
                Command::PadLoad(p, t) => {
                    let pad = &mut self.pads[p];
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
            Ctl::PadTrigger { pad } if pad_ok(pad) => self.pads[pad].trigger(),
            Ctl::PadRelease { pad } if pad_ok(pad) => self.pads[pad].release(),
            Ctl::PadVolume { pad, v } if pad_ok(pad) => self.pads[pad].volume.target = v.clamp(0.0, 2.0),
            Ctl::PadMode { pad, mode } if pad_ok(pad) => {
                self.pads[pad].mode = mode;
                self.pads[pad].stop();
            }
            Ctl::PadsVolume { v } => self.pads_volume.target = v.clamp(0.0, 2.0),
            Ctl::PadStopAll => self.pads.iter_mut().for_each(Pad::stop),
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
            _ => {}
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
        let (td, to) = match (&self.decks[d].track, &self.decks[o].track) {
            (Some(a), Some(b)) => (a.clone(), b.clone()),
            _ => return,
        };
        if !self.decks[o].playing {
            return;
        }
        let period = |t: &Track| 60.0 / t.analysis.bpm * t.sample_rate as f64;
        let phase = |pos: f64, t: &Track| ((pos - t.analysis.first_beat * t.sample_rate as f64) / period(t)).rem_euclid(1.0);
        let (po, ps) = (phase(self.decks[o].pos, &to), phase(self.decks[d].pos, &td));
        let mut diff = po - ps;
        if diff > 0.5 {
            diff -= 1.0;
        } else if diff < -0.5 {
            diff += 1.0;
        }
        self.decks[d].pos += diff * period(&td);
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
        for d in 0..2 {
            let buf = &mut self.deck_buf[d][..n * 2];
            self.decks[d].render(buf, self.rate);
            levels[d] = self.channels[d].process(buf);
        }
        let pb = &mut self.pad_buf[..n * 2];
        pb.fill(0.0);
        for pad in &mut self.pads {
            pad.render_add(pb, self.rate);
        }

        let (pfl_a, pfl_b) = (self.channels[0].pfl, self.channels[1].pfl);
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
                m[c] = soft_clip((a * fa + b * fb + self.pad_buf[i * 2 + c] * pv) * mv);
                if pfl_a {
                    cue[c] += a;
                }
                if pfl_b {
                    cue[c] += b;
                }
                peak[c] = peak[c].max(m[c].abs());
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
        }
        let mut bits = 0u32;
        for (i, p) in self.pads.iter().enumerate() {
            if p.playing {
                bits |= 1 << i;
            }
        }
        self.shared.pads_playing.store(bits, Relaxed);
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

    /// Free tracks the audio thread has finished with.
    pub fn collect_garbage(&mut self) {
        while self.trash.pop().is_ok() {}
    }
}

impl Drop for EngineHandle {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Open an output device (by name, or the system default) and start the engine.
pub fn start(device_name: Option<&str>) -> Result<EngineHandle, String> {
    let (cmd_tx, cmd_rx) = RingBuffer::<Command>::new(4096);
    let (trash_tx, trash_rx) = RingBuffer::<Arc<Track>>::new(64);
    let shared = Arc::new(Shared::default());
    let (stop_tx, stop_rx) = mpsc::channel::<()>();
    let (ready_tx, ready_rx) = mpsc::channel::<Result<AudioStatus, String>>();
    let name = device_name.map(str::to_owned);
    let shared2 = shared.clone();

    // cpal streams are not Send, so the stream lives on its own thread.
    let thread = std::thread::Builder::new()
        .name("opendeck-audio".into())
        .spawn(move || {
            let result = open_stream(name.as_deref(), cmd_rx, trash_tx, shared2);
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
    Ok(EngineHandle { commands: cmd_tx, trash: trash_rx, shared, status, stop: Some(stop_tx), thread: Some(thread) })
}

fn open_stream(
    name: Option<&str>,
    commands: Consumer<Command>,
    trash: Producer<Arc<Track>>,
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
        Some(cpal::SupportedBufferSize::Range { min, max }) => {
            let b = want.clamp(min, max);
            config.buffer_size = cpal::BufferSize::Fixed(b);
            b
        }
        _ => sr / 100, // WASAPI shared mode: typically 10 ms
    };

    shared.sample_rate.store(sr, Relaxed);
    shared.channels.store(out_ch as u32, Relaxed);
    let fs = sr as f32;
    let mix = Mix {
        rate: sr as f64,
        decks: [Deck::default(), Deck::default()],
        channels: [Channel::new(fs), Channel::new(fs)],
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
        shared,
    };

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
    };
    Ok((stream, status))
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
                    Some(m) => m.process(data, out_ch),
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

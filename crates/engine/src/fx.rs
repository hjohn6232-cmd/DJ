//! Per-deck effects unit: echo, reverb, flanger, bitcrush. Beat-synced to the deck tempo.
//!
//! Echo and reverb are "send" effects: turning them off stops new input but
//! lets the tail ring out, like hardware DJ mixers.

use serde::Deserialize;

use crate::dsp::Param;

#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub enum FxKind {
    Echo,
    Reverb,
    Flanger,
    Crush,
}

/// Longest echo time we keep memory for.
const MAX_DELAY_SEC: f32 = 3.0;

pub struct FxUnit {
    pub kind: FxKind,
    pub on: bool,
    /// Dry/wet or send amount, 0..1.
    pub amount: f32,
    /// Echo time / flanger sweep length in beats.
    pub beats: f32,
    mix: Param,
    fs: f32,
    // echo
    delay: Vec<f32>,
    widx: usize,
    delay_len: Param,
    // reverb (Freeverb-style: 4 combs + 2 allpasses per channel)
    combs: [[Comb; 4]; 2],
    allpasses: [[Allpass; 2]; 2],
    // flanger
    flange: Vec<f32>,
    fidx: usize,
    phase: f32,
    // crush
    hold: [f32; 2],
    hold_n: u32,
}

struct Comb {
    buf: Vec<f32>,
    i: usize,
    store: f32,
}
impl Comb {
    fn new(len: usize) -> Self {
        Self { buf: vec![0.0; len.max(1)], i: 0, store: 0.0 }
    }
    #[inline]
    fn process(&mut self, x: f32, feedback: f32, damp: f32) -> f32 {
        let y = self.buf[self.i];
        self.store = y * (1.0 - damp) + self.store * damp;
        self.buf[self.i] = x + self.store * feedback;
        self.i = (self.i + 1) % self.buf.len();
        y
    }
}

struct Allpass {
    buf: Vec<f32>,
    i: usize,
}
impl Allpass {
    fn new(len: usize) -> Self {
        Self { buf: vec![0.0; len.max(1)], i: 0 }
    }
    #[inline]
    fn process(&mut self, x: f32) -> f32 {
        let b = self.buf[self.i];
        let y = b - x;
        self.buf[self.i] = x + b * 0.5;
        self.i = (self.i + 1) % self.buf.len();
        y
    }
}

impl FxUnit {
    pub fn new(fs: f32) -> Self {
        let scale = fs / 44100.0;
        let len = |n: f32| (n * scale) as usize;
        let combs = |spread: f32| [1116.0, 1277.0, 1422.0, 1617.0].map(|n| Comb::new(len(n + spread)));
        let aps = |spread: f32| [556.0, 341.0].map(|n| Allpass::new(len(n + spread)));
        Self {
            kind: FxKind::Echo,
            on: false,
            amount: 0.5,
            beats: 0.5,
            mix: Param::new(0.0),
            fs,
            delay: vec![0.0; (fs * MAX_DELAY_SEC) as usize * 2],
            widx: 0,
            delay_len: Param::new(fs * 0.25),
            combs: [combs(0.0), combs(23.0)],
            allpasses: [aps(0.0), aps(23.0)],
            flange: vec![0.0; (fs * 0.02) as usize * 2],
            fidx: 0,
            phase: 0.0,
            hold: [0.0; 2],
            hold_n: 0,
        }
    }

    pub fn set_kind(&mut self, kind: FxKind) {
        if kind != self.kind {
            self.kind = kind;
            self.clear();
        }
    }

    fn clear(&mut self) {
        self.delay.fill(0.0);
        self.flange.fill(0.0);
        for ch in &mut self.combs {
            for c in ch {
                c.buf.fill(0.0);
                c.store = 0.0;
            }
        }
        for ch in &mut self.allpasses {
            for a in ch {
                a.buf.fill(0.0);
            }
        }
    }

    /// Process a stereo buffer in place. `beat_sec` is the deck's current beat length.
    pub fn process(&mut self, buf: &mut [f32], beat_sec: f32) {
        self.mix.target = if self.on { self.amount } else { 0.0 };
        // Nothing to do (and no tail) when off and settled, for insert effects.
        let insert = matches!(self.kind, FxKind::Flanger | FxKind::Crush);
        if insert && !self.on && self.mix.cur.abs() < 1e-4 {
            return;
        }
        let beat = if beat_sec.is_finite() && beat_sec > 0.05 { beat_sec } else { 0.5 };
        match self.kind {
            FxKind::Echo => self.echo(buf, beat),
            FxKind::Reverb => self.reverb(buf),
            FxKind::Flanger => self.flanger(buf, beat),
            FxKind::Crush => self.crush(buf),
        }
    }

    fn echo(&mut self, buf: &mut [f32], beat: f32) {
        let max = self.delay.len() / 2 - 2;
        self.delay_len.target = (beat * self.beats * self.fs).clamp(64.0, max as f32);
        let n = self.delay.len() / 2;
        for f in buf.chunks_exact_mut(2) {
            let send = self.mix.next();
            let d = self.delay_len.next();
            let ri = (self.widx as f32 + n as f32 - d) % n as f32;
            let i0 = ri as usize;
            let t = ri - i0 as f32;
            let i1 = (i0 + 1) % n;
            for ch in 0..2 {
                let y = self.delay[i0 * 2 + ch] * (1.0 - t) + self.delay[i1 * 2 + ch] * t;
                // Feedback 0.55 gives ~4 audible repeats; cross-feed for a little width.
                self.delay[self.widx * 2 + ch] = f[ch] * send + y * 0.55;
                f[ch] += y;
            }
            self.widx = (self.widx + 1) % n;
        }
    }

    fn reverb(&mut self, buf: &mut [f32]) {
        for f in buf.chunks_exact_mut(2) {
            let send = self.mix.next();
            let input = (f[0] + f[1]) * 0.5 * send * 0.3;
            for ch in 0..2 {
                let mut y = 0.0;
                for c in &mut self.combs[ch] {
                    y += c.process(input, 0.84, 0.2);
                }
                for a in &mut self.allpasses[ch] {
                    y = a.process(y);
                }
                f[ch] += y * 0.6;
            }
        }
    }

    fn flanger(&mut self, buf: &mut [f32], beat: f32) {
        let n = self.flange.len() / 2;
        let rate = 1.0 / (beat * self.beats.max(0.25) * 4.0); // one sweep per (beats × 4) beats
        let inc = rate / self.fs;
        for f in buf.chunks_exact_mut(2) {
            let mix = self.mix.next();
            self.phase = (self.phase + inc) % 1.0;
            let lfo = 0.5 - 0.5 * (2.0 * std::f32::consts::PI * self.phase).cos();
            let d = (0.0008 + lfo * 0.006) * self.fs; // 0.8..6.8 ms
            let ri = (self.fidx as f32 + n as f32 - d) % n as f32;
            let i0 = ri as usize;
            let t = ri - i0 as f32;
            let i1 = (i0 + 1) % n;
            for ch in 0..2 {
                let y = self.flange[i0 * 2 + ch] * (1.0 - t) + self.flange[i1 * 2 + ch] * t;
                self.flange[self.fidx * 2 + ch] = f[ch] + y * 0.6;
                f[ch] = f[ch] * (1.0 - mix * 0.5) + y * mix * 0.7;
            }
            self.fidx = (self.fidx + 1) % n;
        }
    }

    fn crush(&mut self, buf: &mut [f32]) {
        for f in buf.chunks_exact_mut(2) {
            let mix = self.mix.next();
            // Amount sets both sample-rate reduction (1..24x) and bit depth (12..4 bits).
            let a = self.amount.clamp(0.0, 1.0);
            let hold = 1 + (a * 23.0) as u32;
            let levels = 2f32.powf(12.0 - a * 8.0);
            if self.hold_n == 0 {
                self.hold = [(f[0] * levels).round() / levels, (f[1] * levels).round() / levels];
            }
            self.hold_n = (self.hold_n + 1) % hold;
            for ch in 0..2 {
                f[ch] = f[ch] * (1.0 - mix) + self.hold[ch] * mix;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn echo_repeats_after_one_beat_and_rings_out_when_off() {
        let fs = 48000.0;
        let mut fx = FxUnit::new(fs);
        fx.on = true;
        fx.amount = 1.0;
        fx.beats = 1.0;
        let beat = 0.5; // 120 BPM
        // Let the send fade in, then an impulse.
        let mut warm = vec![0.0f32; 4800];
        fx.process(&mut warm, beat);
        let mut buf = vec![0.0f32; 48000 * 2];
        buf[0] = 1.0;
        fx.on = false; // tail must still come out
        fx.process(&mut buf, beat);
        let echo_at = buf.iter().step_by(2).skip(10).position(|v| v.abs() > 0.1).map(|i| i + 10);
        assert_eq!(echo_at.map(|i| (i as f32 / fs * 100.0).round() / 100.0), Some(0.5), "echo should land on the beat");
    }
}

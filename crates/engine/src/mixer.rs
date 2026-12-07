//! Channel strips (gain, 3-band isolator EQ, filter) and crossfader curves.

use serde::Deserialize;

use crate::dsp::{Biquad, Kind, Lr4, Param};

const EQ_LOW_HZ: f32 = 250.0;
const EQ_HIGH_HZ: f32 = 2800.0;

pub struct Channel {
    pub gain: Param,
    pub low: Param,
    pub mid: Param,
    pub high: Param,
    pub fader: Param,
    /// -1 = full low-pass, 0 = off, +1 = full high-pass.
    pub filter: f32,
    pub pfl: bool,
    lp: Lr4,
    hp: Lr4,
    filt: Biquad,
    filt_applied: f32,
    fs: f32,
}

impl Channel {
    pub fn new(fs: f32) -> Self {
        Self {
            gain: Param::new(1.0),
            low: Param::new(1.0),
            mid: Param::new(1.0),
            high: Param::new(1.0),
            fader: Param::new(1.0),
            filter: 0.0,
            pfl: false,
            lp: Lr4::low(fs, EQ_LOW_HZ),
            hp: Lr4::high(fs, EQ_HIGH_HZ),
            filt: Biquad::default(),
            filt_applied: 0.0,
            fs,
        }
    }

    /// Apply gain, EQ and filter in place. Returns the peak level (pre-fader).
    pub fn process(&mut self, buf: &mut [f32]) -> f32 {
        let filter_on = self.filter.abs() > 0.02;
        if filter_on && (self.filter - self.filt_applied).abs() > 1e-4 {
            let x = self.filter.abs();
            let (kind, freq) = if self.filter < 0.0 {
                (Kind::LowPass, 20000.0 * (80.0f32 / 20000.0).powf(x)) // 20 kHz -> 80 Hz
            } else {
                (Kind::HighPass, 20.0 * (8000.0f32 / 20.0).powf(x)) // 20 Hz -> 8 kHz
            };
            if self.filt_applied.abs() <= 0.02 || self.filt_applied.signum() != self.filter.signum() {
                self.filt.reset();
            }
            self.filt.set(kind, self.fs, freq, 1.2);
            self.filt_applied = self.filter;
        } else if !filter_on {
            self.filt_applied = 0.0;
        }

        let mut peak = 0f32;
        for f in buf.chunks_exact_mut(2) {
            let g = self.gain.next();
            let (gl, gm, gh) = (self.low.next(), self.mid.next(), self.high.next());
            for ch in 0..2 {
                let x = f[ch] * g;
                let low = self.lp.process(x, ch);
                let high = self.hp.process(x, ch);
                let mid = x - low - high;
                let mut y = low * gl + mid * gm + high * gh;
                if filter_on {
                    y = self.filt.process(y, ch);
                }
                peak = peak.max(y.abs());
                f[ch] = y;
            }
        }
        peak
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub enum XfCurve {
    /// Constant power, for blends.
    Smooth,
    /// Both channels at full volume in the middle.
    Dipless,
    /// Very sharp cut at the edges, for scratching.
    Scratch,
}

/// Returns (gain A, gain B) for crossfader position 0..1 (0 = full A).
#[inline]
pub fn xfade_gains(x: f32, curve: XfCurve, reverse: bool) -> (f32, f32) {
    let x = if reverse { 1.0 - x } else { x }.clamp(0.0, 1.0);
    match curve {
        XfCurve::Smooth => {
            let a = x * std::f32::consts::FRAC_PI_2;
            (a.cos(), a.sin())
        }
        XfCurve::Dipless => ((2.0 * (1.0 - x)).min(1.0), (2.0 * x).min(1.0)),
        XfCurve::Scratch => {
            const CUT: f32 = 0.04;
            (((1.0 - x) / CUT).min(1.0), (x / CUT).min(1.0))
        }
    }
}

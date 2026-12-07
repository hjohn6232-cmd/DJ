//! Small DSP building blocks used on the audio thread (no allocation).

use std::f32::consts::PI;

/// A parameter that glides to its target to avoid clicks ("zipper noise").
#[derive(Clone, Copy)]
pub struct Param {
    pub cur: f32,
    pub target: f32,
}

impl Param {
    pub const fn new(v: f32) -> Self {
        Self { cur: v, target: v }
    }
    /// Advance one sample. ~5 ms glide at 48 kHz.
    #[inline]
    pub fn next(&mut self) -> f32 {
        self.cur += (self.target - self.cur) * 0.004;
        self.cur
    }
}

/// Stereo biquad, transposed direct form II.
#[derive(Clone, Copy, Default)]
pub struct Biquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1: [f32; 2],
    z2: [f32; 2],
}

pub enum Kind {
    LowPass,
    HighPass,
}

impl Biquad {
    pub fn new(kind: Kind, fs: f32, freq: f32, q: f32) -> Self {
        let mut b = Self::default();
        b.set(kind, fs, freq, q);
        b
    }

    /// RBJ cookbook coefficients. Keeps filter state so it can be swept live.
    pub fn set(&mut self, kind: Kind, fs: f32, freq: f32, q: f32) {
        let w0 = 2.0 * PI * freq.clamp(10.0, fs * 0.45) / fs;
        let (sin, cos) = w0.sin_cos();
        let alpha = sin / (2.0 * q);
        let a0 = 1.0 + alpha;
        let (b0, b1, b2) = match kind {
            Kind::LowPass => ((1.0 - cos) / 2.0, 1.0 - cos, (1.0 - cos) / 2.0),
            Kind::HighPass => ((1.0 + cos) / 2.0, -(1.0 + cos), (1.0 + cos) / 2.0),
        };
        self.b0 = b0 / a0;
        self.b1 = b1 / a0;
        self.b2 = b2 / a0;
        self.a1 = -2.0 * cos / a0;
        self.a2 = (1.0 - alpha) / a0;
    }

    #[inline]
    pub fn process(&mut self, x: f32, ch: usize) -> f32 {
        let y = self.b0 * x + self.z1[ch];
        self.z1[ch] = self.b1 * x - self.a1 * y + self.z2[ch];
        self.z2[ch] = self.b2 * x - self.a2 * y;
        y
    }

    pub fn reset(&mut self) {
        self.z1 = [0.0; 2];
        self.z2 = [0.0; 2];
    }
}

/// 4th-order Linkwitz-Riley section (two cascaded Butterworth biquads).
#[derive(Clone, Copy, Default)]
pub struct Lr4 {
    a: Biquad,
    b: Biquad,
}

impl Lr4 {
    pub fn low(fs: f32, f: f32) -> Self {
        let q = std::f32::consts::FRAC_1_SQRT_2;
        Self { a: Biquad::new(Kind::LowPass, fs, f, q), b: Biquad::new(Kind::LowPass, fs, f, q) }
    }
    pub fn high(fs: f32, f: f32) -> Self {
        let q = std::f32::consts::FRAC_1_SQRT_2;
        Self { a: Biquad::new(Kind::HighPass, fs, f, q), b: Biquad::new(Kind::HighPass, fs, f, q) }
    }
    #[inline]
    pub fn process(&mut self, x: f32, ch: usize) -> f32 {
        let y = self.a.process(x, ch);
        self.b.process(y, ch)
    }
}

/// Gentle soft clipper to protect speakers from overs.
#[inline]
pub fn soft_clip(x: f32) -> f32 {
    if x.abs() < 0.9 {
        x
    } else {
        let s = x.signum();
        s * (0.9 + 0.1 * ((x.abs() - 0.9) * 10.0).tanh())
    }
}

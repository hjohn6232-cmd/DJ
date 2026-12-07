//! Key lock / key shift: WSOLA time-stretch.
//!
//! Grains of the source are read at the wanted pitch and overlap-added with a
//! Hann window. Each grain's start is nudged (within Â±SEARCH frames) to where
//! it best continues the previous grain, which avoids most phasing artefacts.
//! Cheap enough for low-end laptops: about 2 interpolated reads per output
//! sample plus a small decimated correlation search per grain.

use crate::track::Frames;

/// Grain length in output frames (~43 ms at 48 kHz).
const GRAIN: usize = 2048;
const HOP: usize = GRAIN / 2;
/// Search range around the nominal grain start, in source frames.
const SEARCH: isize = 480;

pub struct Stretcher {
    acc: Vec<f32>,
    window: Vec<f32>,
    out_idx: usize,
    last_src: f64,
    last_step: f64,
    primed: bool,
}

impl Default for Stretcher {
    fn default() -> Self {
        Self {
            acc: vec![0.0; GRAIN * 2],
            window: (0..GRAIN)
                .map(|i| 0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / GRAIN as f32).cos())
                .collect(),
            out_idx: HOP,
            last_src: 0.0,
            last_step: 1.0,
            primed: false,
        }
    }
}

impl Stretcher {
    pub fn reset(&mut self) {
        self.acc.fill(0.0);
        self.out_idx = HOP;
        self.primed = false;
    }

    /// Next output frame. `pos` is the deck playhead in source frames and
    /// `step` the source frames read per output frame (pitch Ã— rate ratio).
    #[inline]
    pub fn next<S: Frames>(&mut self, track: &S, pos: f64, step: f64) -> (f32, f32) {
        if self.out_idx >= HOP {
            self.grain(track, pos, step);
        }
        let i = self.out_idx * 2;
        self.out_idx += 1;
        (self.acc[i], self.acc[i + 1])
    }

    fn grain<S: Frames>(&mut self, track: &S, pos: f64, step: f64) {
        // Slide the accumulator by one hop.
        self.acc.copy_within(HOP * 2.., 0);
        self.acc[GRAIN..].fill(0.0);
        self.out_idx = 0;

        let mut start = pos;
        let natural = self.last_src + HOP as f64 * self.last_step;
        if self.primed && (start - natural).abs() < (SEARCH * 8) as f64 {
            start += self.best_offset(track, natural, start, step) as f64;
        }
        for (j, w) in self.window.iter().enumerate() {
            let (l, r) = track.frame_at(start + j as f64 * step);
            self.acc[j * 2] += l * w;
            self.acc[j * 2 + 1] += r * w;
        }
        self.last_src = start;
        self.last_step = step;
        self.primed = true;
    }

    /// Offset (source frames) for which the grain at `nominal` best matches the
    /// natural continuation of the previous grain. Decimated for speed.
    fn best_offset<S: Frames>(&self, track: &S, natural: f64, nominal: f64, step: f64) -> isize {
        const PTS: usize = 96;
        let stride = HOP as f64 * step / PTS as f64;
        let mono = |p: f64| {
            let (l, r) = track.frame(p as isize);
            l + r
        };
        let reference: Vec<f32> = (0..PTS).map(|k| mono(natural + k as f64 * stride)).collect();
        let (mut best, mut best_score) = (0isize, f32::MIN);
        let mut off = -SEARCH;
        while off <= SEARCH {
            let base = nominal + off as f64;
            let (mut c, mut e) = (0f32, 1e-6f32);
            for (k, r) in reference.iter().enumerate() {
                let v = mono(base + k as f64 * stride);
                c += r * v;
                e += v * v;
            }
            let score = c / e.sqrt();
            if score > best_score {
                (best, best_score) = (off, score);
            }
            off += 6;
        }
        best
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::Analysis;
    use crate::track::Track;

    /// A 440 Hz tone stretched to 80% speed must stay at 440 Hz (key lock).
    #[test]
    fn keeps_pitch_when_slowed() {
        let sr = 44100usize;
        let frames = sr * 4;
        let mut samples = Vec::with_capacity(frames * 2);
        for i in 0..frames {
            let v = ((2.0 * std::f64::consts::PI * 440.0 * i as f64 / sr as f64).sin() * 16000.0) as i16;
            samples.push(v);
            samples.push(v);
        }
        let t = Track { samples, sample_rate: sr as u32, frames, title: String::new(), artist: String::new(), analysis: Analysis::default(), stems: Default::default() };
        let mut s = Stretcher::default();
        let mut pos = sr as f64 * 0.5;
        let mut out = Vec::new();
        for _ in 0..sr {
            out.push(s.next(&t, pos, 1.0).0);
            pos += 0.8;
        }
        // Count zero crossings over the last half second: 440 Hz -> ~440 rising crossings.
        let tail = &out[sr / 2..];
        let rising = tail.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count();
        assert!((rising as i32 - 220).abs() <= 4, "pitch drifted: {rising} rising crossings in 0.5 s");
    }
}

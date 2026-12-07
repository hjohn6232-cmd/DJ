//! Musical key detection: chroma from FFT frames, matched against
//! Krumhansl-Schmuckler key profiles.

use rustfft::{FftPlanner, num_complex::Complex32};

const N: usize = 8192;
const TARGET_RATE: u32 = 11025;

const MAJOR: [f32; 12] = [6.35, 2.23, 3.48, 2.33, 4.38, 4.09, 2.52, 5.19, 2.39, 3.66, 2.29, 2.88];
const MINOR: [f32; 12] = [6.33, 2.68, 3.52, 5.38, 2.60, 3.53, 2.54, 4.75, 3.98, 2.69, 3.34, 3.17];

/// Returns 0..11 for C..B major, 12..23 for C..B minor, or -1 if unknown.
pub fn detect_key(samples: &[i16], sample_rate: u32) -> i8 {
    // Mono, decimated to about 11 kHz (box filter is enough for a chroma estimate).
    let dec = (sample_rate / TARGET_RATE).max(1) as usize;
    let fs = sample_rate as f32 / dec as f32;
    let mono: Vec<f32> = samples
        .chunks(dec * 2)
        .map(|c| c.iter().map(|&v| v as f32).sum::<f32>() / (c.len() as f32 * 32768.0))
        .collect();
    if mono.len() < N * 4 {
        return -1;
    }

    let fft = FftPlanner::<f32>::new().plan_fft_forward(N);
    let window: Vec<f32> = (0..N).map(|i| 0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / N as f32).cos()).collect();
    // Pitch class of each FFT bin in the useful range (about C2..C7).
    let bin_pc: Vec<Option<usize>> = (0..N / 2)
        .map(|k| {
            let f = k as f32 * fs / N as f32;
            if !(65.0..=2100.0).contains(&f) {
                return None;
            }
            let midi = 69.0 + 12.0 * (f / 440.0).log2();
            Some((midi.round() as i32).rem_euclid(12) as usize)
        })
        .collect();

    let mut chroma = [0f32; 12];
    let mut buf = vec![Complex32::default(); N];
    let mut start = 0;
    while start + N <= mono.len() {
        for (i, b) in buf.iter_mut().enumerate() {
            *b = Complex32::new(mono[start + i] * window[i], 0.0);
        }
        fft.process(&mut buf);
        let mut frame = [0f32; 12];
        for (k, pc) in bin_pc.iter().enumerate() {
            if let Some(pc) = pc {
                frame[*pc] += buf[k].norm().sqrt();
            }
        }
        // Normalise per frame so loud sections don't dominate.
        let total: f32 = frame.iter().sum();
        if total > 1e-3 {
            for (c, f) in chroma.iter_mut().zip(frame) {
                *c += f / total;
            }
        }
        start += N / 2;
    }

    let corr = |profile: &[f32; 12], tonic: usize| {
        let mp = profile.iter().sum::<f32>() / 12.0;
        let mc = chroma.iter().sum::<f32>() / 12.0;
        let (mut num, mut dp, mut dc) = (0.0, 0.0, 0.0);
        for i in 0..12 {
            let p = profile[(i + 12 - tonic) % 12] - mp;
            let c = chroma[i] - mc;
            num += p * c;
            dp += p * p;
            dc += c * c;
        }
        num / (dp * dc).sqrt().max(1e-9)
    };
    let mut best = (-1i8, f32::MIN);
    for tonic in 0..12 {
        for (minor, profile) in [(false, &MAJOR), (true, &MINOR)] {
            let r = corr(profile, tonic);
            if r > best.1 {
                best = (tonic as i8 + if minor { 12 } else { 0 }, r);
            }
        }
    }
    if best.1 < 0.3 { -1 } else { best.0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A minor chord progression (Am - F - C - G pattern reduced to Am triad + C) should read as A minor or C major.
    #[test]
    fn detects_a_minor_triad() {
        let sr = 44100u32;
        let secs = 12;
        let notes = [220.0f32, 261.63, 329.63, 440.0, 110.0]; // A3 C4 E4 A4 A2
        let mut s = Vec::with_capacity(sr as usize * secs * 2);
        for i in 0..sr as usize * secs {
            let t = i as f32 / sr as f32;
            let v: f32 = notes.iter().map(|f| (2.0 * std::f32::consts::PI * f * t).sin()).sum::<f32>() * 0.15;
            let q = (v * 32767.0) as i16;
            s.push(q);
            s.push(q);
        }
        let k = detect_key(&s, sr);
        assert_eq!(k, 9 + 12, "expected A minor, got {k}");
    }
}

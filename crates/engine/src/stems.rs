//! Stem separation: split a track into vocals / drums / bass (melody is the rest).
//!
//! Classic signal processing rather than a neural network, so it runs in a few
//! seconds on a Core i3 with little memory:
//! - drums: percussive part of a harmonic/percussive split (median filtering of
//!   the spectrogram across time vs across frequency),
//! - bass: harmonic content below ~150 Hz,
//! - vocals: harmonic, centre-panned content in the voice range,
//! - melody: everything else.
//!
//! The masks of all four parts add up to 1, so playing every stem at full level
//! gives back the original track exactly. It streams frame by frame, so memory is
//! the three output stems plus a few spectra.

use std::sync::Arc;

use rustfft::{Fft, FftPlanner, num_complex::Complex32};

use crate::track::Track;

/// FFT size and hop (75 % overlap).
const N: usize = 2048;
const HOP: usize = N / 4;
const BINS: usize = N / 2 + 1;
/// Median filter lengths: frames across time, bins across frequency.
const MED_T: usize = 17;
const MED_F: usize = 17;

/// Vocals, drums, bass as interleaved stereo i16, same length as the track.
pub struct Stems {
    pub parts: [Vec<i16>; 3],
}

pub const STEM_NAMES: [&str; 4] = ["vocals", "drums", "bass", "melody"];

struct Frame {
    l: Vec<Complex32>,
    r: Vec<Complex32>,
    mag: Vec<f32>,
}

/// Separate a track. `progress` gets 0..1 now and then; return false from it to cancel.
pub fn separate(track: &Track, mut progress: impl FnMut(f32) -> bool) -> Option<Stems> {
    let frames = track.frames;
    let fs = track.sample_rate as f32;
    let mut planner = FftPlanner::<f32>::new();
    let fwd: Arc<dyn Fft<f32>> = planner.plan_fft_forward(N);
    let inv: Arc<dyn Fft<f32>> = planner.plan_fft_inverse(N);

    // sqrt-Hann analysis and synthesis windows: their product is a Hann window,
    // which sums to 2 at 75 % overlap.
    let win: Vec<f32> = (0..N)
        .map(|i| (0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / N as f32).cos()).sqrt())
        .collect();
    let ola_scale = 1.0 / (2.0 * N as f32); // window sum and the unnormalised inverse FFT

    // Per-bin weights.
    let hz = |b: usize| b as f32 * fs / N as f32;
    let ramp = |x: f32, a: f32, b: f32| ((x - a) / (b - a)).clamp(0.0, 1.0);
    let low: Vec<f32> = (0..BINS).map(|b| 1.0 - ramp(hz(b), 120.0, 220.0)).collect();
    let voice: Vec<f32> = (0..BINS).map(|b| ramp(hz(b), 160.0, 320.0) * (1.0 - ramp(hz(b), 7000.0, 11000.0))).collect();

    // Frame t starts at sample t*HOP - (N - HOP), so every sample is covered by 4 frames.
    let first = -((N - HOP) as isize);
    let n_frames = (frames + N - HOP).div_ceil(HOP);
    let half = MED_T / 2;

    let mut parts: [Vec<i16>; 3] = std::array::from_fn(|_| vec![0i16; frames * 2]);
    // Overlap-add accumulators per stem, interleaved stereo, aligned to the current output frame.
    let mut acc: [Vec<f32>; 3] = std::array::from_fn(|_| vec![0f32; N * 2]);
    let mut ring: Vec<Frame> = Vec::with_capacity(MED_T);
    let mut buf = vec![Complex32::default(); N];
    let mut scratch = vec![Complex32::default(); fwd.get_inplace_scratch_len().max(inv.get_inplace_scratch_len())];
    let mut tmp = [0f32; MED_T + MED_F];

    let analyse = |t: usize, buf: &mut Vec<Complex32>, scratch: &mut Vec<Complex32>| -> Frame {
        let start = first + (t * HOP) as isize;
        let spec = |ch: usize, buf: &mut Vec<Complex32>, scratch: &mut Vec<Complex32>| {
            for (i, c) in buf.iter_mut().enumerate() {
                let (l, r) = track.frame(start + i as isize);
                *c = Complex32::new(if ch == 0 { l } else { r } * win[i], 0.0);
            }
            fwd.process_with_scratch(buf, scratch);
            buf[..BINS].to_vec()
        };
        let l = spec(0, buf, scratch);
        let r = spec(1, buf, scratch);
        let mag = l.iter().zip(&r).map(|(a, b)| (a.norm() + b.norm()) * 0.5).collect();
        Frame { l, r, mag }
    };

    // `c` is the frame being separated; frames c-half..=c+half are in the ring.
    for c in 0..n_frames {
        if c % 64 == 0 && !progress(c as f32 / n_frames as f32) {
            return None;
        }
        // Keep the ring filled with frames [c-half, c+half] (clamped to the track).
        if ring.is_empty() {
            for t in 0..=half.min(n_frames - 1) {
                ring.push(analyse(t, &mut buf, &mut scratch));
            }
        } else {
            let next = c + half;
            if next < n_frames {
                ring.push(analyse(next, &mut buf, &mut scratch));
            }
            if c > half {
                ring.remove(0);
            }
        }
        let lo = c.saturating_sub(half);
        let cur = &ring[c - lo];

        // Masks for this frame.
        let mut masks = [[0f32; BINS]; 3];
        for b in 0..BINS {
            // Harmonic estimate: median over time.
            let k = ring.len();
            for (j, f) in ring.iter().enumerate() {
                tmp[j] = f.mag[b];
            }
            let h = median(&mut tmp[..k]);
            // Percussive estimate: median over frequency.
            let (b0, b1) = (b.saturating_sub(MED_F / 2), (b + MED_F / 2 + 1).min(BINS));
            tmp[..b1 - b0].copy_from_slice(&cur.mag[b0..b1]);
            let p = median(&mut tmp[..b1 - b0]);
            let (h2, p2) = (h * h, p * p);
            let mh = if h2 + p2 > 1e-12 { h2 / (h2 + p2) } else { 0.5 };
            let mp = 1.0 - mh;
            // How centre-panned this bin is (1 = identical left and right).
            let (l, r) = (cur.l[b], cur.r[b]);
            let e = l.norm_sqr() + r.norm_sqr();
            let centre = if e > 1e-12 { (2.0 * (l * r.conj()).norm() / e).min(1.0) } else { 0.0 };
            let bass = mh * low[b];
            let vocals = mh * (1.0 - low[b]) * voice[b] * centre.powi(6);
            masks[0][b] = vocals;
            masks[1][b] = mp;
            masks[2][b] = bass;
        }

        // Inverse FFT each stem and overlap-add.
        for s in 0..3 {
            for ch in 0..2 {
                let src = if ch == 0 { &cur.l } else { &cur.r };
                for b in 0..BINS {
                    buf[b] = src[b] * masks[s][b];
                }
                for b in BINS..N {
                    buf[b] = buf[N - b].conj();
                }
                inv.process_with_scratch(&mut buf, &mut scratch);
                for i in 0..N {
                    acc[s][i * 2 + ch] += buf[i].re * win[i] * ola_scale;
                }
            }
        }
        // The first HOP samples of the accumulator are now final.
        let start = first + (c * HOP) as isize;
        for s in 0..3 {
            for i in 0..HOP {
                let pos = start + i as isize;
                if pos >= 0 && (pos as usize) < frames {
                    let k = pos as usize * 2;
                    parts[s][k] = to_i16(acc[s][i * 2]);
                    parts[s][k + 1] = to_i16(acc[s][i * 2 + 1]);
                }
            }
            acc[s].copy_within(HOP * 2.., 0);
            let len = acc[s].len();
            acc[s][len - HOP * 2..].fill(0.0);
        }
    }
    progress(1.0);
    Some(Stems { parts })
}

fn median(v: &mut [f32]) -> f32 {
    let m = v.len() / 2;
    *v.select_nth_unstable_by(m, |a, b| a.total_cmp(b)).1
}

#[inline]
fn to_i16(x: f32) -> i16 {
    (x * 32768.0).round().clamp(-32768.0, 32767.0) as i16
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::Analysis;

    fn track(samples: Vec<i16>) -> Track {
        let frames = samples.len() / 2;
        Track { samples, sample_rate: 44100, frames, title: String::new(), artist: String::new(), analysis: Analysis::default(), stems: Default::default() }
    }

    fn energy(v: &[i16], from: usize, to: usize) -> f64 {
        v[from * 2..to * 2].iter().map(|&x| (x as f64).powi(2)).sum()
    }

    #[test]
    fn splits_bass_drums_and_centre_voice() {
        let sr = 44100.0;
        let frames = 44100 * 4;
        let mut s = vec![0i16; frames * 2];
        for i in 0..frames {
            let t = i as f32 / sr;
            let bass = (2.0 * std::f32::consts::PI * 55.0 * t).sin() * 0.25;
            // Centre-panned "voice": steady 440 Hz tone with harmonics.
            let voice = ((2.0 * std::f32::consts::PI * 440.0 * t).sin() + 0.4 * (2.0 * std::f32::consts::PI * 880.0 * t).sin()) * 0.12;
            // Wide "pad": different in each channel.
            let pad_l = (2.0 * std::f32::consts::PI * 660.0 * t).sin() * 0.1;
            // Clicks every 0.5 s.
            let click = if i % 22050 < 40 { 0.6 * (1.0 - (i % 22050) as f32 / 40.0) * if i % 2 == 0 { 1.0 } else { -1.0 } } else { 0.0 };
            s[i * 2] = ((bass + voice + pad_l + click) * 32767.0) as i16;
            s[i * 2 + 1] = ((bass + voice - pad_l + click) * 32767.0) as i16;
        }
        let t = track(s.clone());
        let st = separate(&t, |_| true).unwrap();
        let [voc, drm, bas] = &st.parts;
        let mid = (frames / 4, frames * 3 / 4);
        let total = |v: &[i16]| energy(v, mid.0, mid.1);
        let orig = total(&s);
        // Most of the energy goes to bass and vocals; drums stay small between clicks.
        assert!(total(bas) > 0.2 * orig, "bass {}", total(bas) / orig);
        assert!(total(voc) > 0.05 * orig, "vocals {}", total(voc) / orig);
        // Drums: energy right at a click is far above the energy between clicks.
        let at = energy(drm, 44100, 44100 + 400);
        let between = energy(drm, 44100 + 8000, 44100 + 8400);
        assert!(at > 20.0 * between.max(1.0), "click {at} vs gap {between}");
    }

    #[test]
    fn stems_sum_back_to_the_original() {
        let frames = 44100 * 2;
        let s: Vec<i16> = (0..frames * 2).map(|i| (((i * 7919) % 20000) as i32 - 10000) as i16).collect();
        let t = track(s.clone());
        let st = separate(&t, |_| true).unwrap();
        // vocals + drums + bass + melody = original, with melody = original - others:
        // so check the three masks never exceed the signal (no blow-up) and the
        // full-gain StemMix reproduces the original.
        let mix = crate::track::StemMix { track: &t, stems: &st, gains: [1.0; 4] };
        use crate::track::Frames;
        for i in (1000..frames - 1000).step_by(997) {
            let (a, b) = mix.frame(i as isize);
            let (x, y) = t.frame(i as isize);
            assert!((a - x).abs() < 1e-6 && (b - y).abs() < 1e-6);
        }
        // Each stem stays within the original's level.
        let e = energy(&s, 1000, frames - 1000);
        for p in &st.parts {
            assert!(energy(p, 1000, frames - 1000) <= e * 1.05);
        }
    }

    /// `cargo test -p opendeck-engine --release stems_perf -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn stems_perf_five_minutes() {
        let frames = 44100 * 300;
        let mut x = 1u32;
        let s: Vec<i16> = (0..frames * 2).map(|_| { x ^= x << 13; x ^= x >> 17; x ^= x << 5; (x >> 18) as i16 - 8192 }).collect();
        let t = track(s);
        let t0 = std::time::Instant::now();
        separate(&t, |_| true).unwrap();
        println!("5-minute track separated in {:.1} s", t0.elapsed().as_secs_f64());
    }
}

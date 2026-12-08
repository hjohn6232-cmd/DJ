//! Neural stem separation with HT-Demucs (Meta, MIT licence), run through ONNX Runtime.
//!
//! The model takes 7.8 s of 44.1 kHz stereo and returns drums, bass, other and
//! vocals; the STFT is inside the graph. Longer audio goes through in windows that
//! overlap by a quarter and are cross-faded linearly (as the export's reference
//! `infer.py` does). Output is streamed into the finished i16 stems window by
//! window, so memory is the model (about 1.1 GB while running) plus the stems.
//!
//! Melody is not stored: the engine plays it as "original − vocals − drums − bass",
//! so with every stem up the track is bit-exact, whatever the model does.

mod pack;

use std::{path::Path, sync::OnceLock};

use opendeck_engine::{Stems, Track};
use ort::{
    environment::Environment,
    session::{Session, builder::GraphOptimizationLevel},
    value::Tensor,
};
pub use pack::{DOWNLOAD_BYTES, Pack};

/// ONNX Runtime can be loaded once per process.
static ENV: OnceLock<Result<Environment, String>> = OnceLock::new();

fn environment(dll: &Path) -> Result<&'static Environment, String> {
    ENV.get_or_init(|| {
        if !dll.exists() {
            return Err("Neural stems are not installed (Settings → Smart → Download).".into());
        }
        let builder = ort::init_from(dll).map_err(|e| {
            let msg = e.to_string();
            // The DLL is there, so a missing module is one of its own dependencies: the C++ runtime.
            if msg.contains("126") || msg.to_lowercase().contains("module could not be found") {
                "Neural stems need the Microsoft Visual C++ Redistributable (x64). Install it from \
                 https://aka.ms/vs/17/release/vc_redist.x64.exe and restart OpenDeck."
                    .to_string()
            } else {
                format!("Could not load ONNX Runtime: {msg}")
            }
        })?;
        builder.with_name("opendeck").build().map_err(|e| format!("Could not start ONNX Runtime: {e}"))
    })
    .as_ref()
    .map_err(Clone::clone)
}

/// The model file the app downloads, and what it should be.
pub const MODEL_FILE: &str = "htdemucs_fp16weights.onnx";
pub const MODEL_URL: &str = "https://huggingface.co/StemSplitio/htdemucs-onnx/resolve/main/htdemucs_fp16weights.onnx";
pub const MODEL_SIZE: u64 = 165_612_636;
pub const MODEL_SHA256: &str = "d05c269d0178d2a72ad484b10b11dd370193fc923201c3b27a99f848745db70a";

const SR: u32 = 44_100;
/// Samples per model window (7.8 s) and the overlap between windows.
const WIN: usize = 343_980;
const OVERLAP: usize = WIN / 4;
const STRIDE: usize = WIN - OVERLAP;
/// Model output order is drums, bass, other, vocals; we keep vocals, drums, bass.
const KEEP: [usize; 3] = [3, 0, 1];

pub struct Separator {
    session: Session,
}

impl Separator {
    /// Load the model. Uses about half the CPU threads, so the audio thread and
    /// the UI stay responsive while it runs.
    pub fn load(pack: &Pack) -> Result<Self, String> {
        let env = environment(&pack.runtime())?;
        let model = pack.model();
        if !model.exists() {
            return Err("The stem model is missing: download neural stems again in Settings → Smart.".into());
        }
        let threads = std::thread::available_parallelism().map_or(2, |n| (n.get() / 2).max(1));
        let err = |e: &dyn std::fmt::Display| format!("Could not load the stem model: {e}");
        let session = Session::builder(env)
            .map_err(|e| err(&e))?
            .with_optimization_level(GraphOptimizationLevel::Level3)
            .map_err(|e| err(&e))?
            .with_intra_threads(threads)
            .map_err(|e| err(&e))?
            .with_inter_threads(1)
            .map_err(|e| err(&e))?
            .commit_from_file(&model)
            .map_err(|e| err(&e))?;
        Ok(Self { session })
    }

    /// Separate a track. `progress` gets 0..1 after each window; return false to cancel.
    pub fn separate(&mut self, track: &Track, mut progress: impl FnMut(f32) -> bool) -> Result<Option<Stems>, String> {
        if track.frames == 0 {
            return Ok(Some(Stems { parts: Default::default() }));
        }
        // Mix as planar f32 at 44.1 kHz, normalised like Demucs does (zero mean, unit std).
        let (mut l, mut r) = planar(track);
        let (mean, std) = mean_std(&l, &r);
        for x in l.iter_mut().chain(r.iter_mut()) {
            *x = (*x - mean) / std;
        }
        if track.sample_rate != SR {
            l = resample(&l, track.sample_rate, SR);
            r = resample(&r, track.sample_rate, SR);
        }
        let total = l.len();

        // Finished stems at 44.1 kHz, interleaved i16, plus the cross-fade tail of the last window.
        let mut out: [Vec<i16>; 3] = std::array::from_fn(|_| vec![0i16; total * 2]);
        let mut tail: [Vec<f32>; 3] = std::array::from_fn(|_| vec![0f32; OVERLAP * 2]);
        let n_win = total.saturating_sub(OVERLAP).div_ceil(STRIDE).max(1);
        let mut input = vec![0f32; 2 * WIN];

        for w in 0..n_win {
            if !progress(w as f32 / n_win as f32) {
                return Ok(None);
            }
            let start = w * STRIDE;
            let len = WIN.min(total - start);
            input.fill(0.0);
            input[..len].copy_from_slice(&l[start..start + len]);
            input[WIN..WIN + len].copy_from_slice(&r[start..start + len]);
            let tensor = Tensor::from_array(([1usize, 2, WIN], input.clone())).map_err(|e| e.to_string())?;
            let outputs = self.session.run(ort::inputs!["mix" => tensor]).map_err(|e| format!("Stem model failed: {e}"))?;
            let (_, y) = outputs["stems"].try_extract_tensor::<f32>().map_err(|e| e.to_string())?;
            if y.len() < 4 * 2 * WIN {
                return Err("The stem model returned an unexpected shape".into());
            }
            let last = w + 1 == n_win;
            for (k, &src) in KEEP.iter().enumerate() {
                for ch in 0..2 {
                    let s = &y[(src * 2 + ch) * WIN..][..WIN];
                    for i in 0..len {
                        // Linear fade-in over the overlap (not for the first window), fade-out for
                        // the part the next window covers again (not for the last).
                        let mut v = s[i] * std;
                        if w > 0 && i < OVERLAP {
                            let g = i as f32 / OVERLAP as f32;
                            v = v * g + tail[k][i * 2 + ch];
                        }
                        if !last && i >= STRIDE {
                            let g = (WIN - i) as f32 / OVERLAP as f32;
                            tail[k][(i - STRIDE) * 2 + ch] = v * g;
                            continue; // finished by the next window
                        }
                        out[k][(start + i) * 2 + ch] = to_i16(v);
                    }
                }
            }
        }
        progress(1.0);

        // Back to the track's own rate, one stem at a time.
        if track.sample_rate != SR {
            for part in out.iter_mut() {
                let (a, b): (Vec<f32>, Vec<f32>) = part.chunks_exact(2).map(|f| (f[0] as f32, f[1] as f32)).unzip();
                let (a, b) = (resample(&a, SR, track.sample_rate), resample(&b, SR, track.sample_rate));
                let mut v = vec![0i16; track.frames * 2];
                for i in 0..track.frames.min(a.len()) {
                    v[i * 2] = a[i].round().clamp(-32768.0, 32767.0) as i16;
                    v[i * 2 + 1] = b[i].round().clamp(-32768.0, 32767.0) as i16;
                }
                *part = v;
            }
        }
        Ok(Some(Stems { parts: out }))
    }
}

/// The track as two f32 channels (-1..1).
fn planar(track: &Track) -> (Vec<f32>, Vec<f32>) {
    let n = track.frames;
    let (mut l, mut r) = (Vec::with_capacity(n), Vec::with_capacity(n));
    for f in track.samples.chunks_exact(2).take(n) {
        l.push(f[0] as f32 / 32768.0);
        r.push(f[1] as f32 / 32768.0);
    }
    (l, r)
}

/// Mean and standard deviation of the mono mix (std floored so silence doesn't blow up).
fn mean_std(l: &[f32], r: &[f32]) -> (f32, f32) {
    let n = l.len().max(1) as f64;
    let mono = || l.iter().zip(r).map(|(a, b)| (*a as f64 + *b as f64) * 0.5);
    let mean = mono().sum::<f64>() / n;
    let var = mono().map(|m| (m - mean).powi(2)).sum::<f64>() / n;
    (mean as f32, (var.sqrt() as f32).max(1e-4))
}

#[inline]
fn to_i16(x: f32) -> i16 {
    (x * 32768.0).round().clamp(-32768.0, 32767.0) as i16
}

/// Windowed-sinc resampler (Blackman window, 32 zero crossings each side), with the
/// cut-off at the lower of the two Nyquist frequencies. Plenty for stems.
pub fn resample(x: &[f32], from: u32, to: u32) -> Vec<f32> {
    if from == to || x.is_empty() {
        return x.to_vec();
    }
    const ZC: f64 = 32.0;
    let ratio = to as f64 / from as f64;
    let cutoff = ratio.min(1.0) * 0.97; // fraction of the input Nyquist
    let half = (ZC / cutoff).ceil() as isize; // input taps each side
    let n_out = ((x.len() as f64) * ratio).round() as usize;
    let mut y = Vec::with_capacity(n_out);
    for j in 0..n_out {
        let t = j as f64 / ratio; // position in input samples
        let c = t.floor() as isize;
        let mut acc = 0.0f64;
        for k in (c - half + 1)..=(c + half) {
            if k < 0 || k as usize >= x.len() {
                continue;
            }
            let d = t - k as f64;
            let arg = d * cutoff;
            let sinc = if arg.abs() < 1e-9 { 1.0 } else { (std::f64::consts::PI * arg).sin() / (std::f64::consts::PI * arg) };
            let wpos = d / (half as f64); // -1..1
            if wpos.abs() >= 1.0 {
                continue;
            }
            let p = std::f64::consts::PI * (wpos + 1.0);
            let win = 0.42 - 0.5 * p.cos() + 0.08 * (2.0 * p).cos();
            acc += x[k as usize] as f64 * cutoff * sinc * win;
        }
        y.push(acc as f32);
    }
    y
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resample_keeps_a_tone_and_its_length() {
        let (from, to) = (48_000u32, 44_100u32);
        let x: Vec<f32> = (0..48_000).map(|i| (2.0 * std::f32::consts::PI * 1000.0 * i as f32 / from as f32).sin() * 0.5).collect();
        let y = resample(&x, from, to);
        assert_eq!(y.len(), 44_100);
        // Compare with the ideal tone away from the edges.
        let err = (2000..42_000)
            .map(|i| (y[i] - (2.0 * std::f32::consts::PI * 1000.0 * i as f32 / to as f32).sin() * 0.5).abs())
            .fold(0f32, f32::max);
        assert!(err < 0.01, "max error {err}");
        let back = resample(&y, to, from);
        assert_eq!(back.len(), 48_000);
    }

    /// Needs the model: `OPENDECK_MODEL=path\to\htdemucs_fp16weights.onnx cargo test -p opendeck-neural --release -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn separates_a_synthetic_mix() {
        let Ok(path) = std::env::var("OPENDECK_PACK") else { return };
        let sr = 44_100usize;
        let frames = sr * 20; // 20 s: three windows, so the cross-fades are exercised
        let mut s = vec![0i16; frames * 2];
        for i in 0..frames {
            let t = i as f32 / sr as f32;
            let bass = (2.0 * std::f32::consts::PI * 55.0 * t).sin() * 0.3;
            let beat = i % (sr / 2);
            let kick = if beat < 2000 { (2.0 * std::f32::consts::PI * 60.0 * beat as f32 / sr as f32).sin() * 0.6 * (1.0 - beat as f32 / 2000.0) } else { 0.0 };
            let v = bass + kick;
            s[i * 2] = (v * 32767.0) as i16;
            s[i * 2 + 1] = (v * 32767.0) as i16;
        }
        let track = Track { samples: s, sample_rate: sr as u32, frames, title: String::new(), artist: String::new(), analysis: Default::default(), stems: Default::default() };
        let t0 = std::time::Instant::now();
        let mut sep = Separator::load(&Pack::new(path)).unwrap();
        println!("model loaded in {:.1} s", t0.elapsed().as_secs_f64());
        let t1 = std::time::Instant::now();
        let st = sep.separate(&track, |p| { println!("  {:.0} %", p * 100.0); true }).unwrap().unwrap();
        let secs = t1.elapsed().as_secs_f64();
        println!("20 s separated in {secs:.1} s ({:.2}× real time)", secs / 20.0);
        let e = |v: &[i16]| v.iter().map(|&x| (x as f64).powi(2)).sum::<f64>();
        let total = e(&track.samples);
        let [voc, drm, bas] = &st.parts;
        println!("energy share: vocals {:.3}, drums {:.3}, bass {:.3}", e(voc) / total, e(drm) / total, e(bas) / total);
        assert_eq!(bas.len(), track.samples.len());
        // A sine bass and a sine kick: nearly nothing should be called vocals.
        assert!(e(voc) < 0.05 * total);
        assert!(e(bas) + e(drm) > 0.5 * total);
    }
}

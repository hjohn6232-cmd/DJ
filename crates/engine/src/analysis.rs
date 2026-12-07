//! Offline track analysis: 3-band waveform data, BPM and first-beat position.

/// Source frames per waveform bin.
pub const BIN: usize = 128;

#[derive(Clone)]
pub struct Analysis {
    /// 4 bytes per bin: overall peak, low, mid, high (0..255).
    pub waveform: Vec<u8>,
    /// Detected tempo; 0 if unknown.
    pub bpm: f64,
    /// Position of the first downbeat-ish beat, in seconds.
    pub first_beat: f64,
    /// Musical key: 0..11 = C..B major, 12..23 = C..B minor, -1 = unknown.
    pub key: i8,
    /// Gain that brings the track to a common loudness (auto-gain), in dB.
    pub gain_db: f32,
}

impl Default for Analysis {
    fn default() -> Self {
        Self { waveform: Vec::new(), bpm: 0.0, first_beat: 0.0, key: -1, gain_db: 0.0 }
    }
}

pub fn analyze(samples: &[i16], sample_rate: u32) -> Analysis {
    let fs = sample_rate as f32;
    let coef = |fc: f32| 1.0 - (-2.0 * std::f32::consts::PI * fc / fs).exp();
    let (a_low, a_mid) = (coef(200.0), coef(2000.0));
    let (mut lp_low, mut lp_mid) = (0.0f32, 0.0f32);

    let frames = samples.len() / 2;
    let bins = frames.div_ceil(BIN);
    let mut waveform = Vec::with_capacity(bins * 4);
    let mut onset_low = Vec::with_capacity(bins);
    let mut onset_high = Vec::with_capacity(bins);

    for chunk in samples.chunks(BIN * 2) {
        let (mut pk, mut pl, mut pm, mut ph) = (0f32, 0f32, 0f32, 0f32);
        let (mut el, mut eh) = (0f32, 0f32);
        for f in chunk.chunks_exact(2) {
            let m = (f[0] as f32 + f[1] as f32) * (0.5 / 32768.0);
            lp_low += a_low * (m - lp_low);
            lp_mid += a_mid * (m - lp_mid);
            let low = lp_low;
            let mid = lp_mid - lp_low;
            let high = m - lp_mid;
            pk = pk.max(m.abs());
            pl = pl.max(low.abs());
            pm = pm.max(mid.abs());
            ph = ph.max(high.abs());
            el += low * low;
            eh += high * high;
        }
        let q = |v: f32| (v.min(1.0) * 255.0) as u8;
        waveform.extend_from_slice(&[q(pk), q(pl), q(pm * 1.4), q(ph * 2.0)]);
        onset_low.push(el.sqrt());
        onset_high.push(eh.sqrt());
    }

    // Onset strength: positive energy rise, low band weighted (kick drum).
    let mut onset = vec![0f32; bins];
    for i in 1..bins {
        let dl = (onset_low[i] - onset_low[i - 1]).max(0.0);
        let dh = (onset_high[i] - onset_high[i - 1]).max(0.0);
        onset[i] = dl + 0.5 * dh;
    }
    let fps = sample_rate as f64 / BIN as f64;
    let (bpm, first_beat) = detect_tempo(&onset, fps).unwrap_or((0.0, 0.0));
    let key = crate::key::detect_key(samples, sample_rate);
    let gain_db = loudness_gain(samples, sample_rate);
    Analysis { waveform, bpm, first_beat, key, gain_db }
}

/// Target level for auto-gain: loud sections (95th percentile of 50 ms RMS) at about -11 dBFS.
const TARGET_DB: f32 = -11.0;

/// ReplayGain-style loudness: gain in dB that brings the track to [`TARGET_DB`].
fn loudness_gain(samples: &[i16], sample_rate: u32) -> f32 {
    let block = (sample_rate as usize / 20).max(1) * 2;
    let mut rms: Vec<f32> = samples
        .chunks(block)
        .filter(|c| c.len() == block)
        .map(|c| {
            let s: f64 = c.iter().map(|&v| (v as f64 / 32768.0).powi(2)).sum();
            (s / c.len() as f64).sqrt() as f32
        })
        .collect();
    if rms.is_empty() {
        return 0.0;
    }
    rms.sort_by(f32::total_cmp);
    let loud = rms[(rms.len() as f32 * 0.95) as usize].max(1e-5);
    (TARGET_DB - 20.0 * loud.log10()).clamp(-12.0, 12.0)
}

/// Returns (bpm, first beat in seconds).
fn detect_tempo(onset: &[f32], fps: f64) -> Option<(f64, f64)> {
    // Analyse up to 2 minutes from the middle-ish of the track.
    let max_len = (fps * 120.0) as usize;
    let start = if onset.len() > max_len { (onset.len() - max_len) / 3 } else { 0 };
    let seg = &onset[start..onset.len().min(start + max_len)];
    if seg.len() < (fps * 8.0) as usize {
        return None;
    }
    let mean = seg.iter().sum::<f32>() / seg.len() as f32;
    let x: Vec<f32> = seg.iter().map(|v| v - mean).collect();

    let mut cache: Vec<Option<f32>> = vec![None; x.len()];
    let mut acf = |lag: usize| -> f32 {
        if lag >= x.len() {
            return 0.0;
        }
        *cache[lag].get_or_insert_with(|| {
            x[..x.len() - lag].iter().zip(&x[lag..]).map(|(a, b)| a * b).sum::<f32>()
        })
    };

    // Coarse search over 70..180 BPM, rewarding consistency at 2x and 4x the period.
    let lag_of = |bpm: f64| fps * 60.0 / bpm;
    let (lmin, lmax) = (lag_of(180.0).floor() as usize, lag_of(70.0).ceil() as usize);
    let mut best = (0usize, f32::MIN);
    for l in lmin..=lmax {
        let s = acf(l) + 0.5 * acf(2 * l) + 0.25 * acf(4 * l);
        if s > best.1 {
            best = (l, s);
        }
    }
    let mut bpm = fps * 60.0 / best.0 as f64;

    // Fine search using long lags (many beats away) with fractional interpolation.
    let mut acf_frac = |lag: f64| {
        let i = lag.floor() as usize;
        let t = (lag - i as f64) as f32;
        acf(i) * (1.0 - t) + acf(i + 1) * t
    };
    let (mut fine_bpm, mut fine_score) = (bpm, f32::MIN);
    let mut b = bpm - 2.0;
    while b <= bpm + 2.0 {
        let p = lag_of(b);
        let s: f32 = [4.0, 8.0, 12.0, 16.0].iter().map(|k| acf_frac(k * p)).sum();
        if s > fine_score {
            (fine_bpm, fine_score) = (b, s);
        }
        b += 0.01;
    }
    bpm = fine_bpm;

    // Fold into the usual DJ range and snap near-integer tempos.
    while bpm < 85.0 {
        bpm *= 2.0;
    }
    while bpm >= 175.0 {
        bpm /= 2.0;
    }
    if (bpm - bpm.round()).abs() < 0.08 {
        bpm = bpm.round();
    }

    // Beat phase over the whole track.
    let period = lag_of(bpm);
    let sample = |pos: f64| {
        let i = pos as usize;
        if i + 1 >= onset.len() {
            return 0.0;
        }
        let t = (pos - i as f64) as f32;
        onset[i] * (1.0 - t) + onset[i + 1] * t
    };
    let (mut best_phase, mut best_sum) = (0.0, f32::MIN);
    let mut phase = 0.0;
    while phase < period {
        let mut sum = 0.0;
        let mut p = phase;
        while p < onset.len() as f64 {
            sum += sample(p);
            p += period;
        }
        if sum > best_sum {
            (best_phase, best_sum) = (phase, sum);
        }
        phase += 0.25;
    }
    Some((bpm, best_phase / fps))
}

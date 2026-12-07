//! Decoding audio files into memory.
//!
//! Samples are kept as interleaved stereo `i16` to halve memory use compared
//! with `f32` (a 5-minute track is about 26 MB), which matters on 4 GB laptops.

use std::{fs::File, path::Path};

use symphonia::core::{
    audio::SampleBuffer,
    codecs::{CODEC_TYPE_NULL, DecoderOptions},
    errors::Error as SymError,
    formats::FormatOptions,
    io::MediaSourceStream,
    meta::{MetadataOptions, MetadataRevision, StandardTagKey},
    probe::Hint,
};

use crate::analysis::{self, Analysis};

pub struct Track {
    /// Interleaved stereo samples.
    pub samples: Vec<i16>,
    pub sample_rate: u32,
    pub frames: usize,
    pub title: String,
    pub artist: String,
    pub analysis: Analysis,
    /// Vocals / drums / bass, filled in by a background thread when stems are prepared.
    pub stems: std::sync::OnceLock<crate::stems::Stems>,
}

/// Anything that can be read like a track (the track itself, or a stem mix of it).
pub trait Frames {
    fn frame(&self, i: isize) -> (f32, f32);

    /// 4-point Hermite interpolation: smooth at any speed, including scratching.
    #[inline]
    fn frame_at(&self, pos: f64) -> (f32, f32) {
        let i = pos.floor();
        let t = (pos - i) as f32;
        let i = i as isize;
        let (a0, b0) = self.frame(i - 1);
        let (a1, b1) = self.frame(i);
        let (a2, b2) = self.frame(i + 1);
        let (a3, b3) = self.frame(i + 2);
        (hermite(a0, a1, a2, a3, t), hermite(b0, b1, b2, b3, t))
    }
}

impl Frames for Track {
    #[inline]
    fn frame(&self, i: isize) -> (f32, f32) {
        Track::frame(self, i)
    }
}

/// A track played with per-stem gains: melody is whatever the other three stems leave,
/// so with every gain at 1 this is exactly the original track.
pub struct StemMix<'a> {
    pub track: &'a Track,
    pub stems: &'a crate::stems::Stems,
    /// vocals, drums, bass, melody
    pub gains: [f32; 4],
}

impl Frames for StemMix<'_> {
    #[inline]
    fn frame(&self, i: isize) -> (f32, f32) {
        if i < 0 || i as usize >= self.track.frames {
            return (0.0, 0.0);
        }
        let (l, r) = self.track.frame(i);
        let k = i as usize * 2;
        const S: f32 = 1.0 / 32768.0;
        let gm = self.gains[3];
        let (mut ol, mut or) = (l * gm, r * gm);
        for (p, g) in self.stems.parts.iter().zip(&self.gains[..3]) {
            let d = (g - gm) * S;
            if d != 0.0 && k + 1 < p.len() {
                ol += p[k] as f32 * d;
                or += p[k + 1] as f32 * d;
            }
        }
        (ol, or)
    }
}

impl Track {
    pub fn duration(&self) -> f64 {
        self.frames as f64 / self.sample_rate as f64
    }

    /// Stereo sample at an integer frame; silence outside the track.
    #[inline]
    pub fn frame(&self, i: isize) -> (f32, f32) {
        if i < 0 || i as usize >= self.frames {
            return (0.0, 0.0);
        }
        let k = i as usize * 2;
        const S: f32 = 1.0 / 32768.0;
        (self.samples[k] as f32 * S, self.samples[k + 1] as f32 * S)
    }

    /// 4-point Hermite interpolation: smooth at any speed, including scratching.
    #[inline]
    pub fn frame_at(&self, pos: f64) -> (f32, f32) {
        let i = pos.floor();
        let t = (pos - i) as f32;
        let i = i as isize;
        let (a0, b0) = self.frame(i - 1);
        let (a1, b1) = self.frame(i);
        let (a2, b2) = self.frame(i + 1);
        let (a3, b3) = self.frame(i + 2);
        (hermite(a0, a1, a2, a3, t), hermite(b0, b1, b2, b3, t))
    }
}

#[inline]
fn hermite(y0: f32, y1: f32, y2: f32, y3: f32, t: f32) -> f32 {
    let c1 = 0.5 * (y2 - y0);
    let c2 = y0 - 2.5 * y1 + 2.0 * y2 - 0.5 * y3;
    let c3 = 0.5 * (y3 - y0) + 1.5 * (y1 - y2);
    ((c3 * t + c2) * t + c1) * t + y1
}

#[inline]
fn to_i16(x: f32) -> i16 {
    (x.clamp(-1.0, 1.0) * 32767.0) as i16
}

/// Decode a file fully. `analyze` controls BPM/waveform analysis
/// (skipped for short soundboard samples).
pub fn decode_file(path: &Path, analyze: bool) -> Result<Track, String> {
    let file = File::open(path).map_err(|e| format!("Cannot open file: {e}"))?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }
    let mut probed = symphonia::default::get_probe()
        .format(&hint, mss, &FormatOptions::default(), &MetadataOptions::default())
        .map_err(|e| format!("Unsupported file: {e}"))?;

    let mut title = None;
    let mut artist = None;
    let mut read_tags = |rev: &MetadataRevision| {
        for tag in rev.tags() {
            match tag.std_key {
                Some(StandardTagKey::TrackTitle) => title = Some(tag.value.to_string()),
                Some(StandardTagKey::Artist) => artist = Some(tag.value.to_string()),
                _ => {}
            }
        }
    };
    if let Some(md) = probed.metadata.get() {
        if let Some(rev) = md.current() {
            read_tags(rev);
        }
    }
    let mut format = probed.format;
    if let Some(rev) = format.metadata().current() {
        read_tags(rev);
    }

    let track = format
        .tracks()
        .iter()
        .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
        .ok_or("No audio track found")?;
    let track_id = track.id;
    let sample_rate = track.codec_params.sample_rate.ok_or("Unknown sample rate")?;
    let est_frames = track.codec_params.n_frames.unwrap_or(0) as usize;
    let mut decoder = symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
        .map_err(|e| format!("Unsupported codec: {e}"))?;

    let mut samples: Vec<i16> = Vec::with_capacity(est_frames * 2);
    let mut buf: Option<SampleBuffer<f32>> = None;
    let mut buf_frames = 0usize;
    loop {
        let packet = match format.next_packet() {
            Ok(p) => p,
            Err(SymError::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(SymError::ResetRequired) => break,
            Err(e) => return Err(format!("Read error: {e}")),
        };
        if packet.track_id() != track_id {
            continue;
        }
        match decoder.decode(&packet) {
            Ok(decoded) => {
                let spec = *decoded.spec();
                let ch = spec.channels.count().max(1);
                if buf.is_none() || decoded.capacity() > buf_frames {
                    buf_frames = decoded.capacity();
                    buf = Some(SampleBuffer::new(buf_frames as u64, spec));
                }
                let b = buf.as_mut().unwrap();
                b.copy_interleaved_ref(decoded);
                for f in b.samples().chunks_exact(ch) {
                    let l = f[0];
                    let r = if ch > 1 { f[1] } else { l };
                    samples.push(to_i16(l));
                    samples.push(to_i16(r));
                }
            }
            Err(SymError::DecodeError(_)) => continue, // skip corrupt frame
            Err(e) => return Err(format!("Decode error: {e}")),
        }
    }
    if samples.is_empty() {
        return Err("File contains no audio".into());
    }
    samples.shrink_to_fit();
    let frames = samples.len() / 2;

    let fallback_title = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let analysis = if analyze {
        analysis::analyze(&samples, sample_rate)
    } else {
        Analysis::default()
    };
    Ok(Track {
        samples,
        sample_rate,
        frames,
        title: title.filter(|t| !t.trim().is_empty()).unwrap_or(fallback_title),
        artist: artist.unwrap_or_default(),
        analysis, stems: Default::default()
    })
}

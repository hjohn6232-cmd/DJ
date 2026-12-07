//! Soundboard: pads that play the user's own sounds on top of the mix.

use std::sync::Arc;

use serde::Deserialize;

use crate::{dsp::Param, track::Track};

pub const PADS: usize = 16;

#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub enum PadMode {
    /// Plays to the end; pressing again restarts.
    OneShot,
    /// Loops until pressed again.
    Loop,
    /// Plays only while held.
    Gate,
}

pub struct Pad {
    pub sound: Option<Arc<Track>>,
    pub mode: PadMode,
    pub volume: Param,
    pos: f64,
    pub playing: bool,
    /// Short fade-out to stop without a click.
    release: f32,
    /// Frames of silence before a quantized trigger starts (lands it on the beat).
    delay: usize,
}

impl Default for Pad {
    fn default() -> Self {
        Self { sound: None, mode: PadMode::OneShot, volume: Param::new(1.0), pos: 0.0, playing: false, release: 1.0, delay: 0 }
    }
}

impl Pad {
    pub fn trigger(&mut self) {
        self.trigger_after(0);
    }

    /// Trigger, but start `delay` output frames into the next render.
    pub fn trigger_after(&mut self, delay: usize) {
        if self.sound.is_none() {
            return;
        }
        // A running loop stops on the next press; one that is fading out restarts.
        if self.mode == PadMode::Loop && self.playing && self.release >= 1.0 {
            self.stop();
            return;
        }
        self.pos = 0.0;
        self.playing = true;
        self.release = 1.0;
        self.delay = delay;
    }

    pub fn release(&mut self) {
        if self.mode == PadMode::Gate {
            self.stop();
        }
    }

    pub fn stop(&mut self) {
        if self.playing && self.release >= 1.0 {
            self.release = 0.999; // start fade
        }
    }

    /// Mix into `out` (stereo interleaved).
    pub fn render_add(&mut self, out: &mut [f32], out_rate: f64) {
        let Some(s) = self.sound.clone() else { return };
        if !self.playing {
            return;
        }
        let step = s.sample_rate as f64 / out_rate;
        let end = s.frames as f64;
        let skip = std::mem::take(&mut self.delay).min(out.len() / 2);
        for f in out[skip * 2..].chunks_exact_mut(2) {
            if self.pos >= end {
                if self.mode == PadMode::Loop {
                    self.pos -= end;
                } else {
                    self.playing = false;
                    return;
                }
            }
            let mut g = self.volume.next();
            if self.release < 1.0 {
                self.release -= 0.002; // ~10 ms fade
                if self.release <= 0.0 {
                    self.playing = false;
                    self.release = 1.0;
                    return;
                }
                g *= self.release;
            }
            let (l, r) = s.frame_at(self.pos);
            f[0] += l * g;
            f[1] += r * g;
            self.pos += step;
        }
    }
}

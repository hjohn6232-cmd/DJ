//! One deck: transport, cue logic and vinyl-style scratching.

use std::sync::Arc;

use crate::track::Track;

/// Time for the platter to follow the hand while scratching. Small enough to
/// feel immediate, large enough to smooth out jittery input events.
const SCRATCH_TAU: f64 = 0.012;
/// Motor time constant (start/stop/return after scratch).
const MOTOR_TAU: f64 = 0.008;
pub const HOTCUES: usize = 8;

pub struct Deck {
    pub track: Option<Arc<Track>>,
    /// Position in source frames.
    pub pos: f64,
    pub playing: bool,
    /// Pitch fader as a speed multiplier (1.0 = original tempo).
    pub rate: f64,
    pub nudge: f64,
    /// Actual current speed (what you hear). 1.0 = normal.
    pub speed: f64,
    pub touched: bool,
    scratch_target: f64,
    /// Cue point in source frames.
    pub cue: f64,
    cue_preview: bool,
    pub sync: bool,
    /// Hot cues in source frames (NaN = empty).
    pub hotcues: [f64; HOTCUES],
    /// Motor time constants in seconds (vinyl start / brake feel).
    pub start_tau: f64,
    pub stop_tau: f64,
    /// Pressing a hot cue while paused starts playback (Serato-style).
    pub hotcue_plays: bool,
}

impl Default for Deck {
    fn default() -> Self {
        Self {
            track: None,
            pos: 0.0,
            playing: false,
            rate: 1.0,
            nudge: 0.0,
            speed: 0.0,
            touched: false,
            scratch_target: 0.0,
            cue: 0.0,
            cue_preview: false,
            sync: false,
            hotcues: [f64::NAN; HOTCUES],
            start_tau: MOTOR_TAU,
            stop_tau: MOTOR_TAU,
            hotcue_plays: true,
        }
    }
}

impl Deck {
    /// Replace the track, returning the old one (to be freed off the audio thread).
    pub fn load(&mut self, track: Arc<Track>) -> Option<Arc<Track>> {
        let cue = track.analysis.first_beat * track.sample_rate as f64;
        self.pos = cue;
        self.cue = cue;
        self.playing = false;
        self.speed = 0.0;
        self.cue_preview = false;
        self.touched = false;
        self.hotcues = [f64::NAN; HOTCUES];
        self.track.replace(track)
    }

    pub fn src_rate(&self) -> f64 {
        self.track.as_ref().map_or(44100.0, |t| t.sample_rate as f64)
    }

    pub fn bpm(&self) -> f64 {
        self.track.as_ref().map_or(0.0, |t| t.analysis.bpm)
    }

    pub fn toggle_play(&mut self) {
        if self.track.is_none() {
            return;
        }
        if self.cue_preview {
            // Play pressed while holding cue: keep playing after cue is released.
            self.cue_preview = false;
            self.playing = true;
            return;
        }
        self.playing = !self.playing;
    }

    /// CDJ-style cue: while playing, return to cue and stop. While stopped
    /// on the cue point, preview while held. While stopped elsewhere, set the cue here.
    pub fn cue_press(&mut self) {
        if self.track.is_none() {
            return;
        }
        if self.playing {
            self.playing = false;
            self.pos = self.cue;
            self.speed = 0.0;
        } else if (self.pos - self.cue).abs() > 2.0 {
            self.cue = self.pos;
        } else {
            self.pos = self.cue;
            self.playing = true;
            self.cue_preview = true;
        }
    }

    pub fn cue_release(&mut self) {
        if self.cue_preview {
            self.cue_preview = false;
            self.playing = false;
            self.pos = self.cue;
            self.speed = 0.0;
        }
    }

    /// Hot cue pad: set it if empty, otherwise jump to it.
    pub fn hot_cue(&mut self, i: usize) {
        if self.track.is_none() || i >= HOTCUES {
            return;
        }
        if self.hotcues[i].is_nan() {
            self.hotcues[i] = self.pos;
            return;
        }
        self.pos = self.hotcues[i];
        self.scratch_target = self.pos;
        self.cue_preview = false;
        if !self.playing && self.hotcue_plays {
            self.playing = true;
        }
    }

    pub fn hot_cue_clear(&mut self, i: usize) {
        if i < HOTCUES {
            self.hotcues[i] = f64::NAN;
        }
    }

    /// Restore a saved hot cue (seconds; negative = clear).
    pub fn hot_cue_set(&mut self, i: usize, seconds: f64) {
        if i < HOTCUES {
            self.hotcues[i] = if seconds < 0.0 { f64::NAN } else { seconds * self.src_rate() };
        }
    }

    /// Restore a saved main cue point.
    pub fn set_cue(&mut self, seconds: f64) {
        if self.track.is_some() {
            self.cue = seconds.max(0.0) * self.src_rate();
            if !self.playing {
                self.pos = self.cue;
            }
        }
    }

    pub fn seek(&mut self, seconds: f64) {
        if let Some(t) = &self.track {
            self.pos = (seconds * t.sample_rate as f64).clamp(0.0, t.frames as f64);
            self.scratch_target = self.pos;
        }
    }

    pub fn touch(&mut self, on: bool) {
        self.touched = on && self.track.is_some();
        self.scratch_target = self.pos;
    }

    /// Hand movement on the platter, in seconds of audio.
    pub fn scratch_move(&mut self, seconds: f64) {
        if let (true, Some(t)) = (self.touched, &self.track) {
            let max = t.frames as f64;
            self.scratch_target = (self.scratch_target + seconds * t.sample_rate as f64).clamp(0.0, max);
        }
    }

    /// Render `out.len() / 2` stereo frames (pre-mixer).
    pub fn render(&mut self, out: &mut [f32], out_rate: f64) {
        let Some(track) = self.track.clone() else {
            out.fill(0.0);
            self.speed = 0.0;
            return;
        };
        let n = out.len() / 2;
        let src_rate = track.sample_rate as f64;
        let dt = n as f64 / out_rate;

        let start_speed = self.speed;
        let end_speed = if self.touched {
            // Platter follows the hand: velocity proportional to the distance left.
            let err = self.scratch_target - self.pos;
            let v = (err / (src_rate * SCRATCH_TAU)).clamp(-30.0, 30.0);
            start_speed + (v - start_speed) * 0.6
        } else {
            let target = if self.playing { self.rate + self.nudge } else { 0.0 };
            let tau = if target.abs() >= start_speed.abs() { self.start_tau } else { self.stop_tau };
            start_speed + (target - start_speed) * (1.0 - (-dt / tau.max(1e-4)).exp())
        };

        let ratio = src_rate / out_rate;
        let inv_n = 1.0 / n.max(1) as f64;
        for (i, f) in out.chunks_exact_mut(2).enumerate() {
            let s = start_speed + (end_speed - start_speed) * (i as f64 * inv_n);
            let (l, r) = track.frame_at(self.pos);
            f[0] = l;
            f[1] = r;
            self.pos += s * ratio;
        }
        self.speed = if end_speed.abs() < 1e-4 { 0.0 } else { end_speed };

        let end = track.frames as f64;
        if self.pos < 0.0 {
            self.pos = 0.0;
        } else if self.pos >= end {
            self.pos = end;
            if !self.touched {
                self.playing = false;
                self.speed = 0.0;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::Analysis;

    fn test_track(secs: f64) -> Arc<Track> {
        let frames = (secs * 44100.0) as usize;
        Arc::new(Track {
            samples: vec![1000; frames * 2],
            sample_rate: 44100,
            frames,
            title: "t".into(),
            artist: String::new(),
            analysis: Analysis::default(),
        })
    }

    fn run(d: &mut Deck, secs: f64) {
        let mut buf = vec![0.0f32; 512];
        for _ in 0..(secs * 48000.0 / 256.0) as usize {
            d.render(&mut buf, 48000.0);
        }
    }

    #[test]
    fn plays_at_rate_with_sample_rate_conversion() {
        let mut d = Deck::default();
        d.load(test_track(20.0));
        d.toggle_play();
        run(&mut d, 2.0);
        let sec = d.pos / 44100.0;
        assert!((sec - 2.0).abs() < 0.02, "played {sec}s in 2s");
        d.rate = 1.08;
        let before = d.pos;
        run(&mut d, 2.0);
        let played = (d.pos - before) / 44100.0;
        assert!((played - 2.16).abs() < 0.02, "played {played}s at +8%");
    }

    #[test]
    fn scratch_follows_hand_and_releases_to_play() {
        let mut d = Deck::default();
        d.load(test_track(20.0));
        d.seek(5.0);
        d.toggle_play();
        run(&mut d, 0.5);
        d.touch(true);
        let at_touch = d.pos;
        d.scratch_move(-0.5); // pull back half a second
        run(&mut d, 0.3);
        let moved = (d.pos - at_touch) / 44100.0;
        assert!((moved + 0.5).abs() < 0.01, "platter moved {moved}s, wanted -0.5s");
        assert!(d.speed.abs() < 0.05, "platter should be still once hand stops, speed {}", d.speed);
        d.touch(false);
        run(&mut d, 0.2);
        assert!((d.speed - 1.0).abs() < 0.01, "motor should bring speed back to 1.0, got {}", d.speed);
    }

    #[test]
    fn cdj_cue_behaviour() {
        let mut d = Deck::default();
        d.load(test_track(20.0));
        d.seek(3.0);
        d.cue_press(); // stopped away from cue: set cue
        d.cue_release();
        assert!((d.cue / 44100.0 - 3.0).abs() < 1e-6);
        d.cue_press(); // stopped on cue: preview while held
        assert!(d.playing);
        run(&mut d, 0.5);
        d.cue_release();
        assert!(!d.playing && (d.pos / 44100.0 - 3.0).abs() < 1e-6, "returns to cue");
        d.toggle_play();
        run(&mut d, 0.5);
        d.cue_press(); // playing: back to cue and stop
        assert!(!d.playing && (d.pos / 44100.0 - 3.0).abs() < 1e-6);
    }
}

#[cfg(test)]
mod hotcue_tests {
    use super::*;
    use crate::analysis::Analysis;

    #[test]
    fn hot_cues_set_jump_restore_and_reset_on_load() {
        let t = Arc::new(Track {
            samples: vec![0; 44100 * 20 * 2],
            sample_rate: 44100,
            frames: 44100 * 20,
            title: String::new(),
            artist: String::new(),
            analysis: Analysis::default(),
        });
        let mut d = Deck::default();
        d.load(t.clone());
        d.seek(4.0);
        d.hot_cue(0); // empty -> set
        assert!((d.hotcues[0] / 44100.0 - 4.0).abs() < 1e-9);
        assert!(!d.playing);
        d.seek(10.0);
        d.hot_cue(0); // set -> jump (and play, Serato-style default)
        assert!((d.pos / 44100.0 - 4.0).abs() < 1e-9 && d.playing);
        d.hot_cue_set(3, 7.5);
        assert!((d.hotcues[3] / 44100.0 - 7.5).abs() < 1e-9);
        d.hot_cue_set(3, -1.0);
        assert!(d.hotcues[3].is_nan());
        d.load(t);
        assert!(d.hotcues.iter().all(|h| h.is_nan()), "new track starts without hot cues");
    }
}

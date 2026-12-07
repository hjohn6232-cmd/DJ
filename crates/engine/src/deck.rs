//! One deck: transport, cue logic, loops, slip, key lock and vinyl-style scratching.

use std::sync::Arc;

use crate::{stretch::Stretcher, track::{Frames, StemMix, Track}};

/// Time for the platter to follow the hand while scratching. Small enough to
/// feel immediate, large enough to smooth out jittery input events.
const SCRATCH_TAU: f64 = 0.012;
/// Motor time constant (start/stop/return after scratch).
const MOTOR_TAU: f64 = 0.008;
pub const HOTCUES: usize = 8;
/// Shortest loop, in source frames.
const MIN_LOOP: f64 = 64.0;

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
    /// One-off motor time constant for brake / spin back (0 = none).
    tau_override: f64,
    /// Pressing a hot cue while paused starts playback (Serato-style).
    pub hotcue_plays: bool,
    /// Beat grid (editable): tempo and first beat in seconds.
    pub bpm: f64,
    pub first_beat: f64,
    /// Loop points in source frames (NaN = unset).
    pub loop_in: f64,
    pub loop_out: f64,
    pub loop_active: bool,
    pub quantize: bool,
    /// Slip mode: after scratching or a loop, carry on where the track would have been.
    pub slip: bool,
    slip_pos: f64,
    slip_engaged: bool,
    /// Loop roll in progress: (slip setting before the roll).
    roll: Option<bool>,
    pub keylock: bool,
    /// Key shift in semitones (applied through the time-stretcher).
    pub key_shift: f64,
    stretch: Stretcher,
    stretching: bool,
    /// Stem levels asked for (vocals, drums, bass, melody) and the smoothed current ones.
    pub stem_target: [f32; 4],
    stem_gain: [f32; 4],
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
            tau_override: 0.0,
            hotcue_plays: true,
            bpm: 0.0,
            first_beat: 0.0,
            loop_in: f64::NAN,
            loop_out: f64::NAN,
            loop_active: false,
            quantize: false,
            slip: false,
            slip_pos: 0.0,
            slip_engaged: false,
            roll: None,
            keylock: false,
            key_shift: 0.0,
            stretch: Stretcher::default(),
            stretching: false,
            stem_target: [1.0; 4],
            stem_gain: [1.0; 4],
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
        self.bpm = track.analysis.bpm;
        self.first_beat = track.analysis.first_beat;
        self.loop_in = f64::NAN;
        self.loop_out = f64::NAN;
        self.loop_active = false;
        self.slip_engaged = false;
        self.roll = None;
        self.key_shift = 0.0;
        self.stretch.reset();
        self.track.replace(track)
    }

    pub fn src_rate(&self) -> f64 {
        self.track.as_ref().map_or(44100.0, |t| t.sample_rate as f64)
    }

    pub fn bpm(&self) -> f64 {
        self.bpm
    }

    // ---------- beat grid ----------

    /// Beat length in source frames (120 BPM if the tempo is unknown).
    pub fn period(&self) -> f64 {
        let bpm = if self.bpm > 0.0 { self.bpm } else { 120.0 };
        60.0 / bpm * self.src_rate()
    }

    fn grid_origin(&self) -> f64 {
        self.first_beat * self.src_rate()
    }

    /// Fractional beat index at a position.
    fn beat_index(&self, pos: f64) -> f64 {
        (pos - self.grid_origin()) / self.period()
    }

    /// Beat number at the playhead (fractional, 0 = first beat).
    pub fn beat_now(&self) -> f64 {
        self.beat_index(self.pos)
    }

    /// Position within the current beat, 0..1.
    pub fn beat_phase(&self) -> f64 {
        self.beat_index(self.pos).rem_euclid(1.0)
    }

    fn beat_pos(&self, idx: f64) -> f64 {
        self.grid_origin() + idx * self.period()
    }

    /// Snap to the nearest beat when quantize is on and the grid is known.
    fn q(&self, pos: f64) -> f64 {
        if self.quantize && self.bpm > 0.0 { self.beat_pos(self.beat_index(pos).round()) } else { pos }
    }

    /// Move `target` so it lands in the same beat phase as the playhead (quantized jumps).
    fn phase_matched(&self, target: f64) -> f64 {
        if !(self.quantize && self.bpm > 0.0 && self.playing) {
            return target;
        }
        let mut d = self.beat_index(self.pos).rem_euclid(1.0) - self.beat_index(target).rem_euclid(1.0);
        if d > 0.5 {
            d -= 1.0;
        } else if d < -0.5 {
            d += 1.0;
        }
        target + d * self.period()
    }

    pub fn set_grid(&mut self, bpm: f64, first_beat: f64) {
        if bpm > 20.0 && bpm < 400.0 {
            self.bpm = bpm;
        }
        if first_beat.is_finite() {
            self.first_beat = first_beat;
        }
    }

    // ---------- transport ----------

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
        self.tau_override = 0.0;
    }

    /// Vinyl brake: slow down to a stop over about a second.
    pub fn brake(&mut self, secs: f64) {
        if self.playing {
            self.playing = false;
            self.tau_override = secs.max(0.05) / 3.0;
        }
    }

    /// Spin back: throw the record backwards, then let it stop.
    pub fn spinback(&mut self) {
        if self.track.is_some() && self.speed.abs() > 0.1 {
            self.playing = false;
            self.speed = -3.0;
            self.tau_override = 0.35;
        }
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
            self.cue = self.q(self.pos);
            self.pos = self.cue;
        } else {
            self.pos = self.cue;
            self.playing = true;
            self.cue_preview = true;
        }
        self.scratch_target = self.pos;
    }

    /// Move the playhead by `delta` frames (sync phase correction), keeping the scratch
    /// target and the slip timeline in step.
    pub fn shift_pos(&mut self, delta: f64) {
        self.pos += delta;
        self.scratch_target += delta;
        self.slip_pos += delta;
    }

    pub fn cue_release(&mut self) {
        if self.cue_preview {
            self.cue_preview = false;
            self.playing = false;
            self.pos = self.cue;
            self.speed = 0.0;
            self.scratch_target = self.pos;
        }
    }

    /// Hot cue pad: set it if empty, otherwise jump to it.
    pub fn hot_cue(&mut self, i: usize) {
        if self.track.is_none() || i >= HOTCUES {
            return;
        }
        if self.hotcues[i].is_nan() {
            self.hotcues[i] = self.q(self.pos);
            return;
        }
        let target = self.phase_matched(self.hotcues[i]);
        self.jump_to(target);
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
        if self.track.is_some() {
            self.jump_to(seconds * self.src_rate());
        }
    }

    fn jump_to(&mut self, pos: f64) {
        let max = self.track.as_ref().map_or(0.0, |t| t.frames as f64);
        self.pos = pos.clamp(0.0, max);
        self.scratch_target = self.pos;
        // Jumping out of an active loop ends it.
        if self.loop_active && (self.pos < self.loop_in || self.pos > self.loop_out) {
            self.loop_active = false;
        }
        if !self.slip_engaged {
            self.slip_pos = self.pos;
        }
    }

    /// Jump by a number of beats (negative = back). An active loop moves with it.
    pub fn beat_jump(&mut self, beats: f64) {
        if self.track.is_none() {
            return;
        }
        let d = beats * self.period();
        if self.loop_active {
            self.loop_in += d;
            self.loop_out += d;
        }
        let was_active = self.loop_active;
        self.loop_active = false;
        self.jump_to(self.pos + d);
        self.loop_active = was_active;
    }

    // ---------- loops ----------

    fn loop_len(&self) -> f64 {
        self.loop_out - self.loop_in
    }

    fn loop_valid(&self) -> bool {
        self.loop_in.is_finite() && self.loop_out.is_finite() && self.loop_len() >= MIN_LOOP
    }

    /// Auto loop of `beats` from the current beat. Pressing the active size again exits.
    pub fn auto_loop(&mut self, beats: f64) {
        if self.track.is_none() || beats <= 0.0 {
            return;
        }
        let len = beats * self.period();
        if self.loop_active && (self.loop_len() - len).abs() < 1.0 {
            self.loop_exit();
            return;
        }
        if !self.loop_active {
            // Start on the beat we are in (grid known), else right here.
            self.loop_in = if self.bpm > 0.0 {
                let b = self.beat_index(self.pos);
                // Within a few ms after a beat counts as that beat.
                self.beat_pos(if b - b.floor() > 0.98 { b.ceil() } else { b.floor() })
            } else {
                self.pos
            };
            self.loop_in = self.loop_in.max(0.0);
            self.begin_slip();
        }
        self.loop_out = self.loop_in + len.max(MIN_LOOP);
        self.loop_active = true;
        self.wrap_into_loop();
    }

    pub fn loop_in_here(&mut self) {
        if self.track.is_some() {
            self.loop_in = self.q(self.pos);
            if self.loop_out.is_finite() && self.loop_out - self.loop_in < MIN_LOOP {
                self.loop_out = f64::NAN;
                self.loop_active = false;
            }
        }
    }

    pub fn loop_out_here(&mut self) {
        if self.track.is_none() || !self.loop_in.is_finite() {
            return;
        }
        let out = self.q(self.pos);
        if out - self.loop_in >= MIN_LOOP {
            self.loop_out = out;
            if !self.loop_active {
                self.begin_slip();
            }
            self.loop_active = true;
            self.wrap_into_loop();
        }
    }

    /// Exit an active loop, or re-enable the last one (jumping to its start).
    pub fn reloop(&mut self) {
        if self.loop_active {
            self.loop_exit();
        } else if self.loop_valid() {
            self.begin_slip();
            self.loop_active = true;
            if self.pos < self.loop_in || self.pos >= self.loop_out {
                self.pos = self.loop_in;
                self.scratch_target = self.pos;
            }
        }
    }

    pub fn loop_exit(&mut self) {
        if self.loop_active {
            self.loop_active = false;
            self.end_slip();
        }
    }

    /// Halve (0.5) or double (2.0) the loop length, keeping its start.
    pub fn loop_scale(&mut self, factor: f64) {
        if self.loop_valid() {
            let len = (self.loop_len() * factor).max(MIN_LOOP);
            if let Some(t) = &self.track {
                if self.loop_in + len <= t.frames as f64 {
                    self.loop_out = self.loop_in + len;
                }
            }
            self.wrap_into_loop();
        }
    }

    /// Momentary loop with slip: the track carries on underneath and resumes on release.
    pub fn loop_roll(&mut self, beats: f64, on: bool) {
        if on {
            if self.roll.is_none() {
                self.roll = Some(self.slip);
                self.slip = true;
                if self.loop_active {
                    self.loop_active = false; // start the roll fresh from this beat
                }
            }
            self.loop_active = false;
            self.auto_loop(beats);
        } else if let Some(prev) = self.roll.take() {
            // End the slip even if the roll loop was already left (e.g. a hot cue jumped out).
            self.loop_active = false;
            self.end_slip();
            self.slip = prev;
        }
    }

    fn wrap_into_loop(&mut self) {
        if self.loop_active && self.pos >= self.loop_out {
            self.pos = self.loop_in + (self.pos - self.loop_in).rem_euclid(self.loop_len());
            self.scratch_target = self.pos;
        }
    }

    // ---------- slip ----------

    fn begin_slip(&mut self) {
        if self.slip && !self.slip_engaged {
            self.slip_engaged = true;
            self.slip_pos = self.pos;
        }
    }

    fn end_slip(&mut self) {
        if self.slip_engaged && !self.touched && !self.loop_active {
            self.slip_engaged = false;
            if self.slip {
                self.pos = self.slip_pos;
                self.scratch_target = self.pos;
            }
        }
    }

    /// Where the track would be without the scratch / loop (for the UI ghost marker).
    pub fn slip_position(&self) -> Option<f64> {
        self.slip_engaged.then_some(self.slip_pos)
    }

    // ---------- platter ----------

    pub fn touch(&mut self, on: bool) {
        self.touched = on && self.track.is_some();
        self.scratch_target = self.pos;
        if self.touched {
            self.begin_slip();
        } else {
            self.end_slip();
        }
    }

    /// Hand movement on the platter, in seconds of audio.
    pub fn scratch_move(&mut self, seconds: f64) {
        if let (true, Some(t)) = (self.touched, &self.track) {
            let max = t.frames as f64;
            self.scratch_target = (self.scratch_target + seconds * t.sample_rate as f64).clamp(0.0, max);
        }
    }

    // ---------- rendering ----------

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
        let ratio = src_rate / out_rate;

        let start_speed = self.speed;
        let end_speed = if self.touched {
            // Platter follows the hand: velocity proportional to the distance left.
            let err = self.scratch_target - self.pos;
            let v = (err / (src_rate * SCRATCH_TAU)).clamp(-30.0, 30.0);
            start_speed + (v - start_speed) * 0.6
        } else {
            let target = if self.playing { self.rate + self.nudge } else { 0.0 };
            let tau = if self.tau_override > 0.0 {
                self.tau_override
            } else if target.abs() >= start_speed.abs() {
                self.start_tau
            } else {
                self.stop_tau
            };
            start_speed + (target - start_speed) * (1.0 - (-dt / tau.max(1e-4)).exp())
        };

        // Key lock / key shift: time-stretch while playing forward at a sane speed.
        let shift = 2f64.powf(self.key_shift / 12.0);
        let stretch = (self.keylock || self.key_shift != 0.0) && !self.touched && start_speed > 0.2 && start_speed < 3.0;
        if stretch != self.stretching {
            self.stretch.reset();
            self.stretching = stretch;
        }

        // Stems: glide the levels so mutes don't click. Each block moves 30 % of the way,
        // ramped sample by sample inside the block.
        let stems = track.stems.get();
        let g0 = self.stem_gain;
        for (g, t) in self.stem_gain.iter_mut().zip(self.stem_target) {
            *g += (t - *g) * 0.3;
            if (t - *g).abs() < 1e-3 {
                *g = t;
            }
        }
        let g1 = self.stem_gain;
        let ramping = g0 != g1;
        let mut mix = stems
            .filter(|_| g0.iter().chain(&g1).any(|g| *g != 1.0))
            .map(|s| StemMix { track: &track, stems: s, gains: g0 });

        let inv_n = 1.0 / n.max(1) as f64;
        let loop_on = self.loop_active && self.loop_valid();
        for (i, f) in out.chunks_exact_mut(2).enumerate() {
            let s = start_speed + (end_speed - start_speed) * (i as f64 * inv_n);
            if ramping {
                if let Some(m) = &mut mix {
                    let k = ((i + 1) as f64 * inv_n) as f32;
                    for j in 0..4 {
                        m.gains[j] = g0[j] + (g1[j] - g0[j]) * k;
                    }
                }
            }
            let (l, r) = if stretch {
                let pitch = if self.keylock { shift } else { s * shift };
                match &mix {
                    Some(m) => self.stretch.next(m, self.pos, pitch * ratio),
                    None => self.stretch.next(&*track, self.pos, pitch * ratio),
                }
            } else {
                match &mix {
                    Some(m) => m.frame_at(self.pos),
                    None => track.frame_at(self.pos),
                }
            };
            f[0] = l;
            f[1] = r;
            self.pos += s * ratio;
            if loop_on && s > 0.0 && self.pos >= self.loop_out {
                self.pos -= self.loop_len();
                self.scratch_target = self.pos;
            }
        }
        self.speed = if end_speed.abs() < 1e-4 { 0.0 } else { end_speed };
        if self.speed == 0.0 && !self.playing {
            self.tau_override = 0.0;
        }

        // Slip: the shadow playhead moves on at the normal play speed.
        if self.slip_engaged {
            if self.playing {
                self.slip_pos += (self.rate + self.nudge) * ratio * n as f64;
            }
        } else {
            self.slip_pos = self.pos;
        }

        let end = track.frames as f64;
        if self.pos < 0.0 {
            self.pos = 0.0;
            if self.speed < 0.0 && !self.touched {
                self.speed = 0.0;
            }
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
            analysis: Analysis::default(), stems: Default::default()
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
            analysis: Analysis::default(), stems: Default::default()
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

#[cfg(test)]
mod loop_tests {
    use super::*;
    use crate::analysis::Analysis;

    fn track() -> Arc<Track> {
        let mut analysis = Analysis::default();
        analysis.bpm = 120.0; // 0.5 s per beat
        analysis.first_beat = 0.0;
        Arc::new(Track { samples: vec![0; 44100 * 60 * 2], sample_rate: 44100, frames: 44100 * 60, title: String::new(), artist: String::new(), analysis, stems: Default::default() })
    }

    fn run(d: &mut Deck, secs: f64) {
        let mut buf = vec![0.0f32; 512];
        for _ in 0..(secs * 48000.0 / 256.0) as usize {
            d.render(&mut buf, 48000.0);
        }
    }

    fn sec(d: &Deck) -> f64 {
        d.pos / 44100.0
    }

    #[test]
    fn auto_loop_wraps_and_exits() {
        let mut d = Deck::default();
        d.load(track());
        d.seek(10.1);
        d.toggle_play();
        d.auto_loop(4.0); // 2 s loop from 10.0
        assert!((d.loop_in / 44100.0 - 10.0).abs() < 1e-6);
        run(&mut d, 5.0);
        assert!(sec(&d) >= 10.0 && sec(&d) < 12.0, "stays in loop, at {}", sec(&d));
        d.loop_scale(0.5);
        assert!(((d.loop_out - d.loop_in) / 44100.0 - 1.0).abs() < 1e-6);
        d.auto_loop(2.0); // same size (1 s = 2 beats) -> exit
        assert!(!d.loop_active);
    }

    #[test]
    fn beat_jump_and_quantized_hot_cue() {
        let mut d = Deck::default();
        d.load(track());
        d.quantize = true;
        d.seek(4.1);
        d.hot_cue(0); // snaps to 4.0
        assert!((d.hotcues[0] / 44100.0 - 4.0).abs() < 1e-6);
        d.beat_jump(8.0);
        assert!((sec(&d) - 8.1).abs() < 1e-6);
        d.playing = true;
        d.seek(20.3); // phase 0.6 of a beat
        d.hot_cue(0); // jump keeps the beat phase: nearest is 4.0 - 0.2
        assert!((sec(&d) - 3.8).abs() < 1e-6, "got {}", sec(&d));
    }

    #[test]
    fn slip_returns_to_where_the_track_would_be() {
        let mut d = Deck::default();
        d.load(track());
        d.slip = true;
        d.seek(10.0);
        d.toggle_play();
        run(&mut d, 0.2);
        d.loop_roll(1.0, true); // 0.5 s roll
        run(&mut d, 2.0);
        assert!(sec(&d) < 10.7, "rolling, at {}", sec(&d));
        d.loop_roll(1.0, false);
        assert!((sec(&d) - 12.2).abs() < 0.05, "should resume at ~12.2 s, at {}", sec(&d));
        assert!(d.slip, "slip setting restored");
    }

    #[test]
    fn keylock_keeps_playhead_speed() {
        let mut d = Deck::default();
        d.load(track());
        d.keylock = true;
        d.rate = 0.9;
        d.toggle_play();
        run(&mut d, 2.0);
        assert!((sec(&d) - 1.8).abs() < 0.03, "playhead moves at the pitch-fader speed, at {}", sec(&d));
    }
}

//! Engine behaviour tests on synthetic audio (no sound card needed).

use opendeck_engine::analyze_samples;

/// Kick-like clicks at `bpm`, starting at `offset` seconds.
fn click_track(bpm: f64, secs: f64, offset: f64, sr: u32) -> Vec<i16> {
    let frames = (secs * sr as f64) as usize;
    let mut s = vec![0i16; frames * 2];
    let period = 60.0 / bpm * sr as f64;
    let mut t = offset * sr as f64;
    while (t as usize) < frames {
        let start = t as usize;
        for i in 0..(sr as usize / 20).min(frames - start) {
            // 60 Hz decaying sine burst
            let env = (-(i as f64) / (sr as f64 * 0.01)).exp();
            let v = (2.0 * std::f64::consts::PI * 60.0 * i as f64 / sr as f64).sin() * env * 20000.0;
            s[(start + i) * 2] = v as i16;
            s[(start + i) * 2 + 1] = v as i16;
        }
        t += period;
    }
    s
}

#[test]
fn detects_common_tempos() {
    for &bpm in &[90.0, 100.0, 124.0, 128.0, 140.0, 174.0] {
        let a = analyze_samples(&click_track(bpm, 60.0, 0.25, 44100), 44100);
        assert!((a.bpm - bpm).abs() < 0.1, "expected {bpm}, got {}", a.bpm);
        let beat = 60.0 / bpm;
        let phase_err = ((a.first_beat - 0.25) / beat).rem_euclid(1.0);
        let phase_err = phase_err.min(1.0 - phase_err) * beat;
        assert!(phase_err < 0.01, "{bpm} BPM: beat phase off by {phase_err:.4}s");
    }
}

#[test]
fn detects_fractional_tempo() {
    let a = analyze_samples(&click_track(122.5, 90.0, 0.0, 48000), 48000);
    assert!((a.bpm - 122.5).abs() < 0.05, "got {}", a.bpm);
}

/// Needs a real audio output: `cargo test -p opendeck-engine --test engine records -- --ignored`.
#[test]
#[ignore]
fn records_master_output_to_wav() {
    let mut e = opendeck_engine::start(None, false).expect("audio device");
    let path = std::env::temp_dir().join("opendeck-rec-test.wav");
    let _ = std::fs::remove_file(&path);
    e.start_recording(path.clone()).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(1000));
    let snap = e.shared.snapshot();
    assert!(snap.rec.is_some_and(|s| s > 0.5), "recording clock should run: {:?}", snap.rec);
    let out = e.stop_recording().unwrap();
    let r = hound::WavReader::open(&out).unwrap();
    let secs = r.duration() as f64 / r.spec().sample_rate as f64;
    assert_eq!(r.spec().channels, 2);
    assert!((0.8..1.5).contains(&secs), "recorded {secs} s");
    println!("recorded {secs:.2} s at {} Hz", r.spec().sample_rate);
}

/// Needs a real audio output. Exclusive mode, or a clean fall back to shared mode
/// when another app holds the device.
#[test]
#[ignore]
fn exclusive_mode_runs_or_falls_back() {
    let mut e = opendeck_engine::start(None, true).expect("audio device");
    println!("exclusive={} buffer={:.2} ms rate={} note={:?}",
        e.status.exclusive, e.status.buffer_ms, e.status.sample_rate, e.status.note);
    let path = std::env::temp_dir().join("opendeck-excl-test.wav");
    let _ = std::fs::remove_file(&path);
    e.start_recording(path).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(800));
    let snap = e.shared.snapshot();
    assert!(snap.rec.is_some_and(|s| s > 0.4), "audio loop should run: {:?}", snap.rec);
    e.stop_recording().unwrap();
}

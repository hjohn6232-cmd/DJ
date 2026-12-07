//! WASAPI exclusive-mode output: the engine owns the sound card directly,
//! bypassing the Windows mixer for the lowest latency.
//!
//! Runs on the engine's audio thread, event driven. On any setup error the
//! mix is handed back so the caller can fall back to shared mode.

use std::sync::{Arc, atomic::Ordering::Relaxed, mpsc};
use std::time::Instant;

use rtrb::{Consumer, Producer};
use wasapi::{DeviceEnumerator, Direction, SampleType, StreamMode, WaveFormat, initialize_mta};

use super::{AudioStatus, Command, Mix, Shared, new_mix};
use crate::track::Track;

/// Sample layouts to try, best first: (store bits, valid bits, type).
const FORMATS: [(usize, usize, SampleType); 5] = [
    (32, 32, SampleType::Float),
    (32, 32, SampleType::Int),
    (32, 24, SampleType::Int),
    (24, 24, SampleType::Int),
    (16, 16, SampleType::Int),
];

type Fail = (Box<Mix>, String);

pub(crate) fn run(
    name: Option<&str>,
    commands: Consumer<Command>,
    trash: Producer<Arc<Track>>,
    rec: Producer<f32>,
    shared: Arc<Shared>,
    ready: &mpsc::Sender<Result<AudioStatus, String>>,
    stop: &mpsc::Receiver<()>,
) -> Result<(), Fail> {
    let _ = initialize_mta();
    // Device rate decides the mix rate; read it before building the mix.
    let probe = || -> Result<(wasapi::Device, String, usize, usize), String> {
        let en = DeviceEnumerator::new().map_err(|e| e.to_string())?;
        let dev = match name {
            Some(n) => en.get_device_collection(Direction::Render).and_then(|c| c.get_device_with_name(n)),
            None => en.get_default_device(Direction::Render),
        }
        .map_err(|e| e.to_string())?;
        let dname = dev.get_friendlyname().unwrap_or_else(|_| "Unknown".into());
        let mf = dev.get_iaudioclient().and_then(|c| c.get_mixformat()).map_err(|e| e.to_string())?;
        Ok((dev, dname, mf.get_samplespersec() as usize, (mf.get_nchannels() as usize).max(2)))
    };
    let (dev, dname, sr, ch) = match probe() {
        Ok(v) => v,
        // No device info: build a throwaway mix just to hand the rings back.
        Err(e) => return Err((Box::new(new_mix(48_000, 2, commands, trash, rec, shared)), e)),
    };
    let mut mix = new_mix(sr as u32, ch, commands, trash, rec, shared);

    let setup = || -> Result<_, String> {
        let mut last = String::from("no supported format");
        for (store, valid, ty) in FORMATS {
            let want = WaveFormat::new(store, valid, ty, sr, ch, None);
            let mut client = dev.get_iaudioclient().map_err(|e| e.to_string())?;
            let Ok(fmt) = client.is_supported_exclusive_with_quirks(&want) else { continue };
            let (_, min) = client.get_device_period().map_err(|e| e.to_string())?;
            // ~3 ms or the device minimum, aligned for Intel HDA style drivers.
            let want_p = (min).max(30_000);
            let period = client
                .calculate_aligned_period_near(want_p, Some(128), &fmt)
                .unwrap_or(want_p);
            let mode = StreamMode::EventsExclusive { period_hns: period };
            match client.initialize_client(&fmt, Direction::Render, mode, None) {
                Ok(()) => return Ok((client, fmt, store, ty, period)),
                Err(e) => {
                    // Buffer not aligned: retry once with the size the driver reports.
                    let frames = client.get_buffer_size().unwrap_or(0);
                    if frames > 0 {
                        let p = wasapi::calculate_period_100ns(frames as i64, sr as i64);
                        let mut c2 = dev.get_iaudioclient().map_err(|e| e.to_string())?;
                        let m2 = StreamMode::EventsExclusive { period_hns: p };
                        if c2.initialize_client(&fmt, Direction::Render, m2, None).is_ok() {
                            return Ok((c2, fmt, store, ty, p));
                        }
                    }
                    last = e.to_string();
                }
            }
        }
        Err(last)
    };
    let (client, fmt, store, ty, period) = match setup() {
        Ok(v) => v,
        Err(e) => return Err((Box::new(mix), format!("{e} (another app may be using the device, or exclusive mode is disabled in Windows sound settings)"))),
    };
    let start = || -> Result<_, String> {
        let event = client.set_get_eventhandle().map_err(|e| e.to_string())?;
        let render = client.get_audiorenderclient().map_err(|e| e.to_string())?;
        let frames = client.get_buffer_size().map_err(|e| e.to_string())? as usize;
        Ok((event, render, frames))
    };
    let (event, render, max_frames) = match start() {
        Ok(v) => v,
        Err(e) => return Err((Box::new(mix), e)),
    };

    let block = fmt.get_blockalign() as usize;
    let mut f32buf = vec![0f32; max_frames * ch];
    let mut bytes = vec![0u8; max_frames * block];
    let mut fill = |mix: &mut Mix, n: usize| -> Result<(), String> {
        let t0 = Instant::now();
        let out = &mut f32buf[..n * ch];
        mix.process(out, ch);
        encode(out, &mut bytes[..n * block], store, &ty);
        render.write_to_device(&bytes[..n * block], None).map_err(|e| e.to_string())?;
        let avail = n as f64 / mix.rate;
        let s = &mix.shared.dsp_load;
        s.set((t0.elapsed().as_secs_f64() / avail.max(1e-6)).max(s.get() * 0.995));
        Ok(())
    };
    // Prime the buffer so playback starts with real audio.
    let first = client.get_available_space_in_frames().unwrap_or(0) as usize;
    if let Err(e) = fill(&mut mix, first.min(max_frames)) {
        return Err((Box::new(mix), e));
    }
    if let Err(e) = client.start_stream() {
        return Err((Box::new(mix), e.to_string()));
    }

    let _ = ready.send(Ok(AudioStatus {
        device: dname,
        sample_rate: sr as u32,
        channels: ch as u16,
        buffer_ms: period as f32 / 10_000.0,
        exclusive: true,
        note: None,
    }));
    mix.shared.sample_rate.store(sr as u32, Relaxed);
    loop {
        match stop.try_recv() {
            Err(mpsc::TryRecvError::Empty) => {}
            _ => break, // handle dropped
        }
        if event.wait_for_event(500).is_err() {
            eprintln!("exclusive stream stalled (device removed?)");
            // Keep the thread alive until the handle is dropped.
            let _ = stop.recv();
            break;
        }
        let n = client.get_available_space_in_frames().unwrap_or(0) as usize;
        if n > 0 {
            if let Err(e) = fill(&mut mix, n.min(max_frames)) {
                eprintln!("exclusive write failed: {e}");
                let _ = stop.recv();
                break;
            }
        }
    }
    let _ = client.stop_stream();
    Ok(())
}

/// Convert interleaved f32 to the device's little-endian sample layout.
fn encode(src: &[f32], dst: &mut [u8], store: usize, ty: &SampleType) {
    match (store, ty) {
        (32, SampleType::Float) => {
            for (s, d) in src.iter().zip(dst.chunks_exact_mut(4)) {
                d.copy_from_slice(&s.to_le_bytes());
            }
        }
        (32, _) => {
            for (s, d) in src.iter().zip(dst.chunks_exact_mut(4)) {
                let v = (s.clamp(-1.0, 1.0) as f64 * 2_147_483_647.0) as i32;
                d.copy_from_slice(&v.to_le_bytes());
            }
        }
        (24, _) => {
            for (s, d) in src.iter().zip(dst.chunks_exact_mut(3)) {
                let v = (s.clamp(-1.0, 1.0) * 8_388_607.0) as i32;
                d.copy_from_slice(&v.to_le_bytes()[..3]);
            }
        }
        _ => {
            for (s, d) in src.iter().zip(dst.chunks_exact_mut(2)) {
                let v = (s.clamp(-1.0, 1.0) * 32_767.0) as i16;
                d.copy_from_slice(&v.to_le_bytes());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_formats() {
        let src = [1.0f32, -1.0];
        let mut b = [0u8; 4];
        encode(&src, &mut b, 16, &SampleType::Int);
        assert_eq!(i16::from_le_bytes([b[0], b[1]]), 32767);
        assert_eq!(i16::from_le_bytes([b[2], b[3]]), -32767);
        let mut b = [0u8; 6];
        encode(&src, &mut b, 24, &SampleType::Int);
        assert_eq!(&b[..3], &[0xff, 0xff, 0x7f]);
        let mut b = [0u8; 8];
        encode(&src, &mut b, 32, &SampleType::Float);
        assert_eq!(f32::from_le_bytes([b[0], b[1], b[2], b[3]]), 1.0);
    }
}

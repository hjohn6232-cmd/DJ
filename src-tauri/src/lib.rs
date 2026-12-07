//! OpenDeck desktop app: bridges the UI (WebView) to the Rust audio engine.

use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
};

use opendeck_engine::{self as engine, Command, Ctl, EngineHandle, PADS, Track};
use serde::Serialize;
use tauri::{Manager, State, ipc::Response};

#[derive(Default)]
struct AppState {
    engine: Mutex<Option<EngineHandle>>,
    /// Kept so they can be re-sent to a restarted engine and served to the UI.
    decks: Mutex<[Option<Arc<Track>>; 2]>,
    pads: Mutex<Vec<Option<Arc<Track>>>>,
}

impl AppState {
    fn send(&self, cmd: Command) {
        if let Some(e) = self.engine.lock().unwrap().as_mut() {
            e.send(cmd);
        }
    }
}

#[derive(Serialize)]
struct TrackInfo {
    title: String,
    artist: String,
    duration: f64,
    bpm: f64,
    first_beat: f64,
    sample_rate: u32,
    waveform_bin: usize,
}

impl From<&Track> for TrackInfo {
    fn from(t: &Track) -> Self {
        Self {
            title: t.title.clone(),
            artist: t.artist.clone(),
            duration: t.duration(),
            bpm: t.analysis.bpm,
            first_beat: t.analysis.first_beat,
            sample_rate: t.sample_rate,
            waveform_bin: engine::WAVEFORM_BIN,
        }
    }
}

#[tauri::command]
fn list_audio_devices() -> Vec<engine::DeviceInfo> {
    engine::list_devices()
}

/// (Re)start audio on a device. Loaded tracks and pads carry over.
#[tauri::command]
fn start_audio(device: Option<String>, state: State<AppState>) -> Result<engine::AudioStatus, String> {
    let mut slot = state.engine.lock().unwrap();
    *slot = None; // close the old device first
    let mut handle = engine::start(device.as_deref()).or_else(|e| {
        // Configured device unplugged: fall back to the default one.
        if device.is_some() { engine::start(None) } else { Err(e) }
    })?;
    for (d, t) in state.decks.lock().unwrap().iter().enumerate() {
        if let Some(t) = t {
            handle.send(Command::Load(d, t.clone()));
        }
    }
    for (p, t) in state.pads.lock().unwrap().iter().enumerate() {
        if t.is_some() {
            handle.send(Command::PadLoad(p, t.clone()));
        }
    }
    let status = handle.status.clone();
    *slot = Some(handle);
    Ok(status)
}

#[tauri::command]
async fn load_track(deck: usize, path: PathBuf, state: State<'_, AppState>) -> Result<TrackInfo, String> {
    if deck > 1 {
        return Err("Invalid deck".into());
    }
    let track = tauri::async_runtime::spawn_blocking(move || engine::decode_file(&path, true))
        .await
        .map_err(|e| e.to_string())??;
    let track = Arc::new(track);
    let info = TrackInfo::from(&*track);
    state.decks.lock().unwrap()[deck] = Some(track.clone());
    state.send(Command::Load(deck, track));
    Ok(info)
}

/// Waveform bytes for the track on a deck (4 bytes per bin: peak, low, mid, high).
#[tauri::command]
fn track_waveform(deck: usize, state: State<AppState>) -> Response {
    let decks = state.decks.lock().unwrap();
    let bytes = decks.get(deck).and_then(|t| t.as_ref()).map(|t| t.analysis.waveform.clone());
    Response::new(bytes.unwrap_or_default())
}

#[derive(Serialize)]
struct PadInfo {
    name: String,
    duration: f64,
}

#[tauri::command]
async fn pad_load(pad: usize, path: Option<PathBuf>, state: State<'_, AppState>) -> Result<Option<PadInfo>, String> {
    if pad >= PADS {
        return Err("Invalid pad".into());
    }
    let Some(path) = path else {
        state.pads.lock().unwrap()[pad] = None;
        state.send(Command::PadLoad(pad, None));
        return Ok(None);
    };
    let track = tauri::async_runtime::spawn_blocking(move || engine::decode_file(&path, false))
        .await
        .map_err(|e| e.to_string())??;
    let track = Arc::new(track);
    let info = PadInfo { name: track.title.clone(), duration: track.duration() };
    state.pads.lock().unwrap()[pad] = Some(track.clone());
    state.send(Command::PadLoad(pad, Some(track)));
    Ok(Some(info))
}

#[tauri::command]
fn control(msg: Ctl, state: State<AppState>) {
    state.send(Command::Ctl(msg));
}

#[tauri::command]
fn poll(state: State<AppState>) -> Option<engine::Snapshot> {
    let mut e = state.engine.lock().unwrap();
    let e = e.as_mut()?;
    e.collect_garbage();
    Some(e.shared.snapshot())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let state = AppState { pads: Mutex::new(vec![None; PADS]), ..Default::default() };
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(state)
        .setup(|app| {
            // OpenDeck is a maximized-only app: re-maximize if Windows restores it
            // (e.g. Win+Down or Aero Snap). Minimizing is still allowed.
            if let Some(w) = app.get_webview_window("main") {
                let _ = w.maximize();
                let win = w.clone();
                w.on_window_event(move |e| {
                    if let tauri::WindowEvent::Resized(_) = e {
                        let minimized = win.is_minimized().unwrap_or(false);
                        if !minimized && !win.is_maximized().unwrap_or(true) {
                            let _ = win.maximize();
                        }
                    }
                });
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            list_audio_devices,
            start_audio,
            load_track,
            track_waveform,
            pad_load,
            control,
            poll
        ])
        .run(tauri::generate_context!())
        .expect("error while running OpenDeck");
}

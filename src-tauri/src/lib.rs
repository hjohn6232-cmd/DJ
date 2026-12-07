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
            // OpenDeck always fills the screen's work area (screen minus taskbar).
            // The window is frameless with its own title bar, so this is exact,
            // and it snaps back if Windows moves or resizes it.
            if let Some(w) = app.get_webview_window("main") {
                fit_work_area(&w);
                let win = w.clone();
                w.on_window_event(move |e| match e {
                    tauri::WindowEvent::Moved(_)
                    | tauri::WindowEvent::Resized(_)
                    | tauri::WindowEvent::ScaleFactorChanged { .. } => fit_work_area(&win),
                    _ => {}
                });
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            list_audio_devices,
            start_audio,
            load_track,
            analyze_track,
            track_waveform,
            pad_load,
            control,
            poll,
            store_read,
            store_write,
            expand_paths
        ])
        .run(tauri::generate_context!())
        .expect("error while running OpenDeck");
}

fn fit_work_area(w: &tauri::WebviewWindow) {
    if w.is_minimized().unwrap_or(false) {
        return;
    }
    let Ok(Some(m)) = w.current_monitor().or_else(|_| w.primary_monitor()) else { return };
    let wa = *m.work_area();
    // Windows keeps an invisible resize border around the client area, so line up the
    // client (inner) rect with the work area, not the outer frame. set_size sets the inner size.
    let (Ok(op), Ok(ip)) = (w.outer_position(), w.inner_position()) else { return };
    let pos = tauri::PhysicalPosition::new(wa.position.x - (ip.x - op.x), wa.position.y - (ip.y - op.y));
    let size = tauri::PhysicalSize::new(wa.size.width, wa.size.height);
    if ip != tauri::PhysicalPosition::new(wa.position.x, wa.position.y) {
        let _ = w.set_position(pos);
    }
    if w.inner_size().ok() != Some(size) {
        let _ = w.set_size(size);
    }
}

/// Analyse a file for the tracklist (title, artist, BPM, length) without loading it on a deck.
#[tauri::command]
async fn analyze_track(path: PathBuf) -> Result<TrackInfo, String> {
    tauri::async_runtime::spawn_blocking(move || engine::decode_file(&path, true).map(|t| TrackInfo::from(&t)))
        .await
        .map_err(|e| e.to_string())?
}

/// Small JSON stores (library, presets, settings) in the app data folder.
fn store_path(app: &tauri::AppHandle, name: &str) -> Result<PathBuf, String> {
    if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return Err("Invalid store name".into());
    }
    let dir = app.path().app_data_dir().map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    Ok(dir.join(format!("{name}.json")))
}

#[tauri::command]
fn store_read(name: String, app: tauri::AppHandle) -> Result<Option<String>, String> {
    let p = store_path(&app, &name)?;
    match std::fs::read_to_string(&p) {
        Ok(s) => Ok(Some(s)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}

#[tauri::command]
fn store_write(name: String, data: String, app: tauri::AppHandle) -> Result<(), String> {
    let p = store_path(&app, &name)?;
    // Write to a temp file then rename, so a crash never leaves a half-written library.
    let tmp = p.with_extension("json.tmp");
    std::fs::write(&tmp, data).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, &p).map_err(|e| e.to_string())
}

const AUDIO_EXT: [&str; 8] = ["mp3", "wav", "flac", "m4a", "aac", "mp4", "ogg", "oga"];

/// Expand files and folders (recursively) into a sorted list of audio files.
#[tauri::command]
async fn expand_paths(paths: Vec<PathBuf>) -> Vec<String> {
    fn walk(p: &std::path::Path, out: &mut Vec<String>, depth: u32) {
        if p.is_dir() {
            if depth > 8 {
                return;
            }
            let Ok(rd) = std::fs::read_dir(p) else { return };
            let mut entries: Vec<_> = rd.filter_map(|e| e.ok().map(|e| e.path())).collect();
            entries.sort();
            for e in entries {
                walk(&e, out, depth + 1);
            }
        } else if p
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| AUDIO_EXT.contains(&e.to_ascii_lowercase().as_str()))
        {
            out.push(p.to_string_lossy().into_owned());
        }
    }
    tauri::async_runtime::spawn_blocking(move || {
        let mut out = Vec::new();
        for p in &paths {
            walk(p, &mut out, 0);
        }
        out
    })
    .await
    .unwrap_or_default()
}

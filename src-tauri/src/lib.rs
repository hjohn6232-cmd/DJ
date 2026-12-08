//! OpenDeck desktop app: bridges the UI (WebView) to the Rust audio engine.

mod import;
mod neural;

use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
};

use opendeck_engine::{self as engine, Command, Ctl, EngineHandle, PADS, Track};
use serde::Serialize;
use tauri::{Emitter, Manager, State, ipc::Response};

#[derive(Default)]
struct AppState {
    engine: Mutex<Option<EngineHandle>>,
    /// Kept so they can be re-sent to a restarted engine and served to the UI.
    decks: Mutex<[Option<Arc<Track>>; 2]>,
    /// The file each deck's track came from (the neural stem cache is keyed on it).
    deck_paths: Mutex<[Option<PathBuf>; 2]>,
    pads: Mutex<Vec<Option<Arc<Track>>>>,
    /// Open MIDI input ports (dropping a connection closes the port).
    midi: Mutex<Vec<midir::MidiInputConnection<()>>>,
    /// Matching output ports, for controller LEDs.
    midi_out: Mutex<Vec<midir::MidiOutputConnection>>,
    /// A stem separation is running for this deck.
    stems_busy: [std::sync::atomic::AtomicBool; 2],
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
    /// 0..11 major (C..B), 12..23 minor, -1 unknown.
    key: i8,
    /// Suggested trim to reach the target loudness.
    gain_db: f32,
    /// Song sections: (seconds, "Intro" | "Drop" | "Break" | "Outro").
    phrases: Vec<(f64, &'static str)>,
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
            key: t.analysis.key,
            gain_db: t.analysis.gain_db,
            phrases: t.analysis.phrases.clone(),
        }
    }
}

#[tauri::command]
fn list_audio_devices() -> Vec<engine::DeviceInfo> {
    engine::list_devices()
}

/// (Re)start audio on a device. Loaded tracks and pads carry over.
#[tauri::command]
fn start_audio(device: Option<String>, exclusive: Option<bool>, state: State<AppState>) -> Result<engine::AudioStatus, String> {
    let mut slot = state.engine.lock().unwrap();
    *slot = None; // close the old device first
    let exclusive = exclusive.unwrap_or(false);
    let mut handle = engine::start(device.as_deref(), exclusive).or_else(|e| {
        // Configured device unplugged: fall back to the default one.
        if device.is_some() { engine::start(None, exclusive) } else { Err(e) }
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
    let p2 = path.clone();
    let track = tauri::async_runtime::spawn_blocking(move || engine::decode_file(&p2, true))
        .await
        .map_err(|e| e.to_string())??;
    let track = Arc::new(track);
    let info = TrackInfo::from(&*track);
    state.decks.lock().unwrap()[deck] = Some(track.clone());
    state.deck_paths.lock().unwrap()[deck] = Some(path);
    state.send(Command::Load(deck, track));
    Ok(info)
}

/// Split the track on a deck into vocals / drums / bass / melody in the background.
/// `neural`: use HT-Demucs (cached on disk; minutes the first time) instead of the
/// fast lite split. Emits "stems" events with [deck, progress 0..1].
/// Returns false if the deck got another track first.
#[tauri::command]
async fn prepare_stems(deck: usize, neural: Option<bool>, app: tauri::AppHandle, state: State<'_, AppState>) -> Result<bool, String> {
    use std::sync::atomic::Ordering::SeqCst;
    let track = state.decks.lock().unwrap().get(deck).cloned().flatten().ok_or("No track on this deck")?;
    let path = state.deck_paths.lock().unwrap().get(deck).cloned().flatten();
    let neural = neural.unwrap_or(false) && path.is_some() && neural::pack(&app)?.installed();
    if track.stems.get().is_some() {
        return Ok(true);
    }
    if state.stems_busy[deck].swap(true, SeqCst) {
        return Err("Stems are already being prepared on this deck".into());
    }
    let t2 = track.clone();
    let app2 = app.clone();
    let res = tauri::async_runtime::spawn_blocking(move || {
        let mut last = -1.0f32;
        let mut progress = |p: f32| {
            if (p - last).abs() >= 0.02 || p >= 1.0 {
                last = p;
                let _ = app2.emit("stems", (deck, p));
            }
            // Give up if the deck was loaded with something else.
            let st = app2.state::<AppState>();
            let same = st.decks.lock().unwrap()[deck].as_ref().is_some_and(|t| Arc::ptr_eq(t, &t2));
            same
        };
        let stems = match (neural, &path) {
            (true, Some(p)) => neural::stems_for(&app2, &t2, p, true, &mut progress)?,
            _ => engine::separate_stems(&t2, &mut progress),
        };
        Ok::<bool, String>(match stems {
            Some(s) => {
                let _ = t2.stems.set(s);
                true
            }
            None => false,
        })
    })
    .await;
    state.stems_busy[deck].store(false, SeqCst);
    res.map_err(|e| e.to_string())?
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
        .manage(neural::NeuralState::default())
        .setup(|app| {
            install_crash_log(app.handle());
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
            start_recording,
            stop_recording,
            write_text,
            open_folder,
            midi_inputs,
            midi_open,
            midi_send,
            prepare_stems,
            neural::neural_status,
            neural::neural_download,
            neural::neural_cancel_download,
            neural::neural_remove,
            neural::neural_cache_limit,
            neural::neural_queue,
            neural::neural_queue_cancel,
            import_rekordbox,
            import_serato,
            take_crash_log,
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

// ---------- recording ----------

fn recordings_dir(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    let base = app.path().audio_dir().or_else(|_| app.path().document_dir()).map_err(|e| e.to_string())?;
    let dir = base.join("OpenDeck Recordings");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    Ok(dir)
}

/// Start recording the master output to Music/OpenDeck Recordings/<name>.wav.
#[tauri::command]
fn start_recording(name: String, app: tauri::AppHandle, state: State<AppState>) -> Result<String, String> {
    let safe: String = name.chars().map(|c| if c.is_alphanumeric() || " -_".contains(c) { c } else { '_' }).collect();
    let mut path = recordings_dir(&app)?.join(format!("{}.wav", safe.trim()));
    // Never overwrite an earlier take.
    let mut n = 2;
    while path.exists() {
        path = path.with_file_name(format!("{} ({n}).wav", safe.trim()));
        n += 1;
    }
    let mut e = state.engine.lock().unwrap();
    let e = e.as_mut().ok_or("Audio is not running")?;
    e.start_recording(path.clone())?;
    Ok(path.to_string_lossy().into_owned())
}

#[tauri::command]
fn stop_recording(state: State<AppState>) -> Result<String, String> {
    let mut e = state.engine.lock().unwrap();
    let e = e.as_mut().ok_or("Audio is not running")?;
    e.stop_recording().map(|p| p.to_string_lossy().into_owned())
}

/// Save a text file (setlist, CUE sheet) next to a recording. Only .txt / .cue inside the recordings folder.
#[tauri::command]
fn write_text(path: PathBuf, text: String, app: tauri::AppHandle) -> Result<(), String> {
    let dir = recordings_dir(&app)?.canonicalize().map_err(|e| e.to_string())?;
    let parent = path.parent().ok_or("Bad path")?.canonicalize().map_err(|e| e.to_string())?;
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    if parent != dir || !(ext == "txt" || ext == "cue") {
        return Err("Can only write .txt / .cue files to the recordings folder".into());
    }
    std::fs::write(&path, text).map_err(|e| e.to_string())
}

/// Show a file (or folder) in Explorer. With no path, opens the recordings folder.
#[tauri::command]
fn open_folder(path: Option<PathBuf>, app: tauri::AppHandle) -> Result<(), String> {
    let mut cmd = std::process::Command::new("explorer");
    match path {
        Some(p) if p.is_file() => cmd.arg(format!("/select,{}", p.display())),
        Some(p) if p.is_dir() => cmd.arg(p),
        _ => cmd.arg(recordings_dir(&app)?),
    };
    cmd.spawn().map(|_| ()).map_err(|e| e.to_string())
}

// ---------- MIDI controllers ----------

#[tauri::command]
fn midi_inputs() -> Result<Vec<String>, String> {
    let m = midir::MidiInput::new("OpenDeck").map_err(|e| e.to_string())?;
    Ok(m.ports().iter().filter_map(|p| m.port_name(p).ok()).collect())
}

/// Open the named MIDI inputs (closing any others). Messages arrive as "midi" events: [status, data1, data2].
#[tauri::command]
fn midi_open(names: Vec<String>, app: tauri::AppHandle, state: State<AppState>) -> Result<Vec<String>, String> {
    let mut conns = state.midi.lock().unwrap();
    conns.clear();
    let mut opened = Vec::new();
    let mut errors = Vec::new();
    for name in names {
        // One busy or broken port must not stop the others from opening.
        let mut input = match midir::MidiInput::new("OpenDeck") {
            Ok(i) => i,
            Err(e) => {
                errors.push(e.to_string());
                continue;
            }
        };
        input.ignore(midir::Ignore::All);
        let Some(port) = input.ports().into_iter().find(|p| input.port_name(p).ok().as_deref() == Some(name.as_str())) else {
            continue;
        };
        let app2 = app.clone();
        let conn = match input.connect(
                &port,
                "opendeck-in",
                move |_t, msg, _| {
                    if msg.len() >= 2 {
                        let _ = app2.emit("midi", [msg[0], msg[1], msg.get(2).copied().unwrap_or(0)]);
                    }
                },
                (),
            ) {
            Ok(c) => c,
            Err(e) => {
                errors.push(format!("{name}: {e}"));
                continue;
            }
        };
        conns.push(conn);
        opened.push(name);
    }
    open_outputs(&opened, &state);
    if opened.is_empty() && !errors.is_empty() {
        return Err(errors.join("; "));
    }
    Ok(opened)
}

/// Open the output port that belongs to each opened input (same name, or one name contains the other).
fn open_outputs(inputs: &[String], state: &AppState) {
    let mut outs = state.midi_out.lock().unwrap();
    outs.clear();
    let norm = |s: &str| s.to_lowercase().trim_start_matches(|c: char| c.is_ascii_digit() || c == '-' || c == ' ').to_string();
    for name in inputs {
        let Ok(out) = midir::MidiOutput::new("OpenDeck") else { return };
        let want = norm(name);
        let port = out.ports().into_iter().find(|p| {
            let n = norm(&out.port_name(p).unwrap_or_default());
            !n.is_empty() && (n == want || n.contains(&want) || want.contains(&n))
        });
        if let Some(port) = port {
            if let Ok(c) = out.connect(&port, "opendeck-out") {
                outs.push(c);
            }
        }
    }
}

/// Send short MIDI messages to every open controller output (LED feedback).
#[tauri::command]
fn midi_send(msgs: Vec<[u8; 3]>, state: State<AppState>) {
    let mut outs = state.midi_out.lock().unwrap();
    for c in outs.iter_mut() {
        for m in &msgs {
            let _ = c.send(m);
        }
    }
}

// ---------- import from other DJ apps ----------

#[tauri::command]
async fn import_rekordbox(path: PathBuf) -> Result<import::Import, String> {
    let xml = std::fs::read_to_string(&path).map_err(|e| format!("Cannot read {}: {e}", path.display()))?;
    import::rekordbox(&xml)
}

/// Serato library folder: the given one, or Music\_Serato_.
#[tauri::command]
async fn import_serato(dir: Option<PathBuf>, app: tauri::AppHandle) -> Result<import::Import, String> {
    let dir = match dir {
        Some(d) => d,
        None => app.path().audio_dir().map_err(|e| e.to_string())?.join("_Serato_"),
    };
    import::serato(&dir)
}

// ---------- crash log ----------

fn install_crash_log(app: &tauri::AppHandle) {
    let Ok(dir) = app.path().app_data_dir() else { return };
    let _ = std::fs::create_dir_all(&dir);
    let file = dir.join("crash.log");
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let when = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let thread = std::thread::current().name().unwrap_or("unnamed").to_owned();
        let bt = std::backtrace::Backtrace::force_capture();
        let text = format!("OpenDeck {} crashed (unix time {when}) in thread '{thread}':\n{info}\n\n{bt}\n", env!("CARGO_PKG_VERSION"));
        let _ = std::fs::write(&file, text);
        default(info);
    }));
}

/// The last crash report, if OpenDeck crashed last time (kept as crash.log.old once read).
#[tauri::command]
fn take_crash_log(app: tauri::AppHandle) -> Option<String> {
    let p = app.path().app_data_dir().ok()?.join("crash.log");
    let s = std::fs::read_to_string(&p).ok()?;
    let _ = std::fs::rename(&p, p.with_extension("log.old"));
    Some(s)
}

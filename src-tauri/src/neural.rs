//! Neural stems in the app: the optional download, the on-disk stem cache, and a
//! background queue that prepares whole playlists ahead of a set.
//!
//! Neural separation takes minutes per track and about 1.1 GB of RAM, so only one
//! runs at a time and every result is cached on disk: the second time a track is
//! loaded its stems are ready in a moment.

use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering::SeqCst},
    },
    time::SystemTime,
};

use opendeck_engine::{Stems, Track};
use opendeck_neural::{DOWNLOAD_BYTES, Pack, Separator};
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State};

#[derive(Default)]
pub struct NeuralState {
    /// Held while a separation runs: one at a time (memory).
    pub running: Mutex<()>,
    downloading: AtomicBool,
    cancel_download: AtomicBool,
    /// Playlist queue: paths still to do, and a flag to stop it.
    queue: Mutex<Vec<PathBuf>>,
    queue_busy: AtomicBool,
    cancel_queue: AtomicBool,
    queue_total: AtomicU64,
    /// Cache size limit in bytes (from the settings).
    pub cache_limit: AtomicU64,
    /// Decks waiting for the model: the playlist queue steps aside for them.
    decks_waiting: AtomicU64,
}

fn app_dir(app: &AppHandle) -> Result<PathBuf, String> {
    app.path().app_data_dir().map_err(|e| e.to_string())
}
pub fn pack(app: &AppHandle) -> Result<Pack, String> {
    Ok(Pack::new(app_dir(app)?.join("neural")))
}
fn cache_dir(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(app_dir(app)?.join("stem-cache"))
}

// ---------- download ----------

#[derive(Serialize)]
pub struct NeuralStatus {
    installed: bool,
    downloading: bool,
    download_bytes: u64,
    cache_bytes: u64,
    cache_tracks: usize,
    queue_left: usize,
    folder: String,
}

#[tauri::command]
pub fn neural_status(app: AppHandle, state: State<NeuralState>) -> Result<NeuralStatus, String> {
    let p = pack(&app)?;
    let (cache_bytes, cache_tracks) = cache_files(&app).iter().fold((0, 0), |(b, n), f| (b + f.1, n + 1));
    Ok(NeuralStatus {
        installed: p.installed(),
        downloading: state.downloading.load(SeqCst),
        download_bytes: DOWNLOAD_BYTES,
        cache_bytes,
        cache_tracks,
        queue_left: state.queue.lock().unwrap().len(),
        folder: p.dir.display().to_string(),
    })
}

/// Download the model and ONNX Runtime. Emits "neural-download" with [bytes done, total].
#[tauri::command]
pub async fn neural_download(app: AppHandle, state: State<'_, NeuralState>) -> Result<(), String> {
    if state.downloading.swap(true, SeqCst) {
        return Err("Already downloading".into());
    }
    state.cancel_download.store(false, SeqCst);
    let app2 = app.clone();
    let res = tauri::async_runtime::spawn_blocking(move || {
        let st = app2.state::<NeuralState>();
        pack(&app2)?.download(&st.cancel_download, |b| {
            let _ = app2.emit("neural-download", (b, DOWNLOAD_BYTES));
        })
    })
    .await
    .map_err(|e| e.to_string())
    .and_then(|r| r);
    state.downloading.store(false, SeqCst);
    res
}

#[tauri::command]
pub fn neural_cancel_download(state: State<NeuralState>) {
    state.cancel_download.store(true, SeqCst);
}

/// Delete the download (and optionally the cached stems).
#[tauri::command]
pub fn neural_remove(app: AppHandle, cache_too: bool, state: State<NeuralState>) -> Result<(), String> {
    if state.downloading.load(SeqCst) || state.running.try_lock().is_err() {
        return Err("Neural stems are busy; try again when they finish".into());
    }
    pack(&app)?.remove()?;
    if cache_too {
        let d = cache_dir(&app)?;
        if d.exists() {
            fs::remove_dir_all(d).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

#[tauri::command]
pub fn neural_cache_limit(gb: f64, state: State<NeuralState>) {
    state.cache_limit.store((gb.max(0.5) * 1e9) as u64, SeqCst);
}

// ---------- separation (one track) ----------

/// Neural stems for a track: from the cache when possible, otherwise separated now
/// (minutes) and cached. `progress` gets 0..1; return false to give up.
/// Ok(None) means cancelled.
pub fn stems_for(app: &AppHandle, track: &Track, path: &Path, deck: bool, mut progress: impl FnMut(f32) -> bool) -> Result<Option<Stems>, String> {
    let file = cache_file(app, path)?;
    if let Some(s) = read_cache(&file, track) {
        progress(1.0);
        return Ok(Some(s));
    }
    let st = app.state::<NeuralState>();
    // Wait our turn; keep reporting so a cancel (deck reloaded) is noticed while waiting.
    // A deck goes ahead of the playlist queue (the queue's current track is interrupted).
    if deck {
        st.decks_waiting.fetch_add(1, SeqCst);
    }
    let turn = loop {
        let free = deck || st.decks_waiting.load(SeqCst) == 0;
        if let Some(g) = free.then(|| st.running.try_lock().ok()).flatten() {
            break Ok(g);
        }
        if !progress(0.0) {
            break Err(());
        }
        std::thread::sleep(std::time::Duration::from_millis(300));
    };
    if deck {
        st.decks_waiting.fetch_sub(1, SeqCst);
    }
    let Ok(_turn) = turn else { return Ok(None) };
    // Someone may have finished it while we waited (the queue, or the other deck).
    if let Some(s) = read_cache(&file, track) {
        progress(1.0);
        return Ok(Some(s));
    }
    let mut sep = Separator::load(&pack(app)?)?;
    let Some(stems) = sep.separate(track, progress)? else { return Ok(None) };
    drop(sep); // free the model's memory before writing
    if let Err(e) = write_cache(&file, track, &stems) {
        eprintln!("stem cache: {e}");
    } else {
        prune_cache(app, st.cache_limit.load(SeqCst), &file);
    }
    Ok(Some(stems))
}

// ---------- playlist queue ----------

/// Prepare neural stems for many files in the background (e.g. a playlist before a set).
/// Emits "neural-queue" with [done, total, current title or ""].
#[tauri::command]
pub fn neural_queue(paths: Vec<PathBuf>, app: AppHandle, state: State<NeuralState>) -> Result<usize, String> {
    if !pack(&app)?.installed() {
        return Err("Download neural stems first (Settings → Smart).".into());
    }
    let (added, start) = {
        let mut q = state.queue.lock().unwrap();
        let mut n = 0;
        for p in paths {
            let cached = cache_file(&app, &p).map(|f| f.exists()).unwrap_or(false);
            if !cached && !q.contains(&p) {
                q.push(p);
                n += 1;
            }
        }
        state.queue_total.fetch_add(n as u64, SeqCst);
        // Busy is only changed with the queue locked, so the worker can never quit
        // between us adding tracks and checking whether it runs.
        state.cancel_queue.store(false, SeqCst);
        (n, n > 0 && !state.queue_busy.swap(true, SeqCst))
    };
    if start {
        let app = app.clone();
        std::thread::Builder::new()
            .name("neural-queue".into())
            .spawn(move || run_queue(app))
            .map_err(|e| e.to_string())?;
    }
    Ok(added)
}

#[tauri::command]
pub fn neural_queue_cancel(state: State<NeuralState>) {
    state.cancel_queue.store(true, SeqCst);
    state.queue.lock().unwrap().clear();
}

fn run_queue(app: AppHandle) {
    let st = app.state::<NeuralState>();
    let mut done = 0u64;
    let mut ended_total = 0;
    loop {
        let next = {
            let mut q = st.queue.lock().unwrap();
            if q.is_empty() || st.cancel_queue.load(SeqCst) {
                q.clear();
                ended_total = st.queue_total.swap(0, SeqCst);
                st.queue_busy.store(false, SeqCst);
                None
            } else {
                Some(q.remove(0))
            }
        };
        let Some(path) = next else { break };
        let total = st.queue_total.load(SeqCst);
        let name = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let _ = app.emit("neural-queue", (done, total, &name, 0.0f32));
        // Decode without analysis: only the audio is needed.
        if let Ok(track) = opendeck_engine::decode_file(&path, false) {
            let mut bumped = false;
            let r = stems_for(&app, &track, &path, false, |p| {
                let _ = app.emit("neural-queue", (done, total, &name, p));
                // A deck needs the model now: stop, and do this track again afterwards.
                bumped = st.decks_waiting.load(SeqCst) > 0;
                !st.cancel_queue.load(SeqCst) && !bumped
            });
            if bumped && !st.cancel_queue.load(SeqCst) {
                st.queue.lock().unwrap().insert(0, path);
                std::thread::sleep(std::time::Duration::from_millis(500));
                continue;
            }
            if let Err(e) = r {
                let _ = app.emit("neural-error", format!("{name}: {e}"));
                if e.contains("Redistributable") || e.contains("not installed") {
                    st.queue.lock().unwrap().clear();
                }
            }
        }
        done += 1;
    }
    let cancelled = st.cancel_queue.load(SeqCst) || ended_total == 0;
    // Total 0 after a stop: the UI closes the strip without a "ready" message.
    let _ = app.emit("neural-queue", (done, if cancelled { 0 } else { done }, "", 1.0f32));
}

// ---------- cache ----------
//
// One file per track: "ODSTEMS1", sample rate (u32), frames (u64), then vocals,
// drums and bass as interleaved stereo i16 (little-endian). The name is a hash of
// the path, size and modification time, so an edited file gets new stems.

const MAGIC: &[u8; 8] = b"ODSTEMS1";

fn cache_file(app: &AppHandle, path: &Path) -> Result<PathBuf, String> {
    let meta = fs::metadata(path).map_err(|e| e.to_string())?;
    let mtime = meta.modified().ok().and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
    let mut h: u64 = 0xcbf2_9ce4_8422_2325; // FNV-1a
    for b in path.to_string_lossy().to_lowercase().bytes().chain(meta.len().to_le_bytes()).chain(mtime.to_le_bytes()) {
        h = (h ^ b as u64).wrapping_mul(0x0100_0000_01b3);
    }
    Ok(cache_dir(app)?.join(format!("{h:016x}.stems")))
}

fn read_cache(file: &Path, track: &Track) -> Option<Stems> {
    let mut f = fs::File::open(file).ok()?;
    let mut head = [0u8; 20];
    f.read_exact(&mut head).ok()?;
    let sr = u32::from_le_bytes(head[8..12].try_into().ok()?);
    let frames = u64::from_le_bytes(head[12..20].try_into().ok()?) as usize;
    if &head[..8] != MAGIC || sr != track.sample_rate || frames != track.frames {
        return None;
    }
    let mut bytes = vec![0u8; frames * 4];
    let mut parts: [Vec<i16>; 3] = Default::default();
    for p in parts.iter_mut() {
        f.read_exact(&mut bytes).ok()?;
        *p = bytes.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect();
    }
    // Mark as recently used, so pruning keeps it.
    let _ = fs::File::options().write(true).open(file).and_then(|f| f.set_modified(SystemTime::now()));
    Some(Stems { parts })
}

fn write_cache(file: &Path, track: &Track, stems: &Stems) -> Result<(), String> {
    fs::create_dir_all(file.parent().unwrap()).map_err(|e| e.to_string())?;
    let tmp = file.with_extension("part");
    let mut w = std::io::BufWriter::new(fs::File::create(&tmp).map_err(|e| e.to_string())?);
    let res = (|| -> std::io::Result<()> {
        w.write_all(MAGIC)?;
        w.write_all(&track.sample_rate.to_le_bytes())?;
        w.write_all(&(track.frames as u64).to_le_bytes())?;
        for p in &stems.parts {
            for x in p {
                w.write_all(&x.to_le_bytes())?;
            }
        }
        w.flush()
    })();
    drop(w);
    if let Err(e) = res {
        let _ = fs::remove_file(&tmp); // e.g. disk full: don't leave half a file
        return Err(e.to_string());
    }
    fs::rename(&tmp, file).map_err(|e| e.to_string())
}

/// Cached stem files with size and last use.
fn cache_files(app: &AppHandle) -> Vec<(PathBuf, u64, SystemTime)> {
    let Ok(dir) = cache_dir(app) else { return vec![] };
    let Ok(rd) = fs::read_dir(dir) else { return vec![] };
    rd.flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "stems"))
        .filter_map(|e| {
            let m = e.metadata().ok()?;
            Some((e.path(), m.len(), m.modified().unwrap_or(SystemTime::UNIX_EPOCH)))
        })
        .collect()
}

/// Delete the least recently used stems until the cache fits the limit (never `keep`).
fn prune_cache(app: &AppHandle, limit: u64, keep: &Path) {
    let limit = if limit == 0 { 5_000_000_000 } else { limit };
    let mut files = cache_files(app);
    let mut total: u64 = files.iter().map(|f| f.1).sum();
    files.sort_by_key(|f| f.2);
    for (p, len, _) in files {
        if total <= limit {
            break;
        }
        if p != keep && fs::remove_file(&p).is_ok() {
            total -= len;
        }
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_round_trip_and_rejects_another_track() {
        let frames = 1000;
        let track = Track {
            samples: vec![0; frames * 2], sample_rate: 48_000, frames, title: String::new(), artist: String::new(),
            analysis: Default::default(), stems: Default::default(),
        };
        let stems = Stems { parts: std::array::from_fn(|k| (0..frames * 2).map(|i| (i as i16).wrapping_mul(k as i16 + 3)).collect()) };
        let file = std::env::temp_dir().join(format!("opendeck-test-{}.stems", std::process::id()));
        write_cache(&file, &track, &stems).unwrap();
        let back = read_cache(&file, &track).unwrap();
        assert_eq!(back.parts, stems.parts);
        // Same file, different track length or rate: not used.
        let other = Track { frames: frames - 1, ..track };
        assert!(read_cache(&file, &other).is_none());
        let _ = fs::remove_file(&file);
    }
}

//! Import from other DJ apps: rekordbox collection XML and Serato crates.
//! Only paths that exist on this PC are returned; the rest are counted.

use std::{collections::HashMap, path::{Path, PathBuf}};

use quick_xml::{Reader, events::{BytesStart, Event}};
use serde::Serialize;

#[derive(Serialize, Default, Debug)]
pub struct ImpTrack {
    pub path: String,
    pub title: String,
    pub artist: String,
    pub bpm: f64,
    /// As written by the other app, e.g. "Am", "F#", "8A".
    pub tonality: String,
    pub first_beat: Option<f64>,
    pub cue: Option<f64>,
    /// (slot 0..7, seconds)
    pub hotcues: Vec<(u8, f64)>,
}

#[derive(Serialize, Debug)]
pub struct ImpList {
    pub name: String,
    pub paths: Vec<String>,
}

#[derive(Serialize, Default, Debug)]
pub struct Import {
    pub tracks: Vec<ImpTrack>,
    pub playlists: Vec<ImpList>,
    pub missing: usize,
}

fn attrs(e: &BytesStart) -> HashMap<String, String> {
    e.attributes()
        .flatten()
        .map(|a| {
            let k = a.key.as_ref().to_string();
            let v = a.normalized_value(quick_xml::XmlVersion::Implicit1_0).map(|v| v.into_owned()).unwrap_or_default();
            (k, v)
        })
        .collect()
}

/// "file://localhost/C:/Music/A%20B.mp3" -> "C:\Music\A B.mp3"
fn location_to_path(loc: &str) -> String {
    let s = loc.strip_prefix("file://localhost/").or_else(|| loc.strip_prefix("file:///")).unwrap_or(loc);
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            // Work on bytes: a stray '%' before a multi-byte character must not split it.
            let hex = std::str::from_utf8(&b[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok());
            if let Some(v) = hex {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).replace('/', "\\")
}

pub fn rekordbox(xml: &str) -> Result<Import, String> {
    let mut r = Reader::from_str(xml);
    r.config_mut().trim_text(true);
    let mut out = Import::default();
    let mut by_id: HashMap<String, String> = HashMap::new();
    let mut section = "";
    let mut cur: Option<ImpTrack> = None;
    // Folder names above the current playlist, and the open playlist (name, key type, paths).
    let mut folders: Vec<String> = Vec::new();
    let mut list: Option<(String, String, Vec<String>)> = None;
    let mut missing = std::collections::HashSet::new();

    loop {
        let ev = r.read_event().map_err(|e| format!("Not a valid rekordbox XML: {e}"))?;
        let (e, empty) = match &ev {
            Event::Start(e) => (e, false),
            Event::Empty(e) => (e, true),
            Event::End(e) => {
                match e.name().as_ref() {
                    "COLLECTION" | "PLAYLISTS" => section = "",
                    "TRACK" if section == "c" => finish(&mut cur, &mut out, &mut missing),
                    "NODE" if section == "p" => {
                        if let Some((name, _, paths)) = list.take() {
                            out.playlists.push(ImpList { name, paths });
                        } else {
                            folders.pop();
                        }
                    }
                    _ => {}
                }
                continue;
            }
            Event::Eof => break,
            _ => continue,
        };
        match e.name().as_ref() {
            "COLLECTION" => section = "c",
            "PLAYLISTS" => section = "p",
            "TRACK" if section == "c" => {
                let a = attrs(e);
                let path = location_to_path(a.get("Location").map(String::as_str).unwrap_or(""));
                let t = ImpTrack {
                    title: a.get("Name").cloned().unwrap_or_default(),
                    artist: a.get("Artist").cloned().unwrap_or_default(),
                    bpm: a.get("AverageBpm").and_then(|v| v.parse().ok()).unwrap_or(0.0),
                    tonality: a.get("Tonality").cloned().unwrap_or_default(),
                    path,
                    ..Default::default()
                };
                by_id.insert(a.get("TrackID").cloned().unwrap_or_default(), t.path.clone());
                cur = Some(t);
                if empty {
                    finish(&mut cur, &mut out, &mut missing);
                }
            }
            "TEMPO" => {
                if let Some(t) = cur.as_mut() {
                    if t.first_beat.is_none() {
                        t.first_beat = attrs(e).get("Inizio").and_then(|v| v.parse().ok());
                    }
                }
            }
            "POSITION_MARK" => {
                if let Some(t) = cur.as_mut() {
                    let a = attrs(e);
                    let start: Option<f64> = a.get("Start").and_then(|v| v.parse().ok());
                    let num: i32 = a.get("Num").and_then(|v| v.parse().ok()).unwrap_or(-1);
                    if let Some(s) = start {
                        if (0..8).contains(&num) {
                            t.hotcues.push((num as u8, s));
                        } else if t.cue.is_none() {
                            t.cue = Some(s); // first memory cue becomes the main cue
                        }
                    }
                }
            }
            "NODE" if section == "p" => {
                let a = attrs(e);
                let name = a.get("Name").cloned().unwrap_or_default();
                if a.get("Type").map(String::as_str) == Some("1") {
                    let full = folders.iter().filter(|f| *f != "ROOT").chain([&name]).cloned().collect::<Vec<_>>().join(" / ");
                    if empty {
                        out.playlists.push(ImpList { name: full, paths: vec![] });
                    } else {
                        list = Some((full, a.get("KeyType").cloned().unwrap_or_default(), vec![]));
                    }
                } else if !empty {
                    folders.push(name);
                }
            }
            "TRACK" if section == "p" => {
                if let Some((_, key_type, paths)) = list.as_mut() {
                    let key = attrs(e).get("Key").cloned().unwrap_or_default();
                    let p = if key_type == "1" { Some(location_to_path(&key)) } else { by_id.get(&key).cloned() };
                    if let Some(p) = p.filter(|p| !missing.contains(p)) {
                        paths.push(p);
                    }
                }
            }
            _ => {}
        }
    }
    out.missing = missing.len();
    Ok(out)
}

fn finish(cur: &mut Option<ImpTrack>, out: &mut Import, missing: &mut std::collections::HashSet<String>) {
    let Some(t) = cur.take() else { return };
    if t.path.is_empty() {
        return;
    }
    if Path::new(&t.path).is_file() {
        out.tracks.push(t);
    } else {
        missing.insert(t.path);
    }
}

/// Parse one Serato `.crate` file: returns the track paths it lists (relative to the drive root).
pub fn serato_crate(bytes: &[u8]) -> Vec<String> {
    fn chunks(mut b: &[u8]) -> Vec<(&[u8], &[u8])> {
        let mut v = vec![];
        while b.len() >= 8 {
            let tag = &b[..4];
            let len = u32::from_be_bytes([b[4], b[5], b[6], b[7]]) as usize;
            let end = (8 + len).min(b.len());
            v.push((tag, &b[8..end]));
            b = &b[end..];
        }
        v
    }
    let utf16 = |d: &[u8]| String::from_utf16_lossy(&d.chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect::<Vec<_>>());
    chunks(bytes)
        .into_iter()
        .filter(|(t, _)| *t == b"otrk")
        .flat_map(|(_, d)| chunks(d).into_iter().filter(|(t, _)| *t == b"ptrk").map(|(_, p)| utf16(p)).collect::<Vec<_>>())
        .collect()
}

/// Read every crate in `<serato>\Subcrates`. Paths in crates have no drive letter;
/// the drive the `_Serato_` folder sits on is used.
pub fn serato(dir: &Path) -> Result<Import, String> {
    let sub = dir.join("Subcrates");
    let entries = std::fs::read_dir(&sub).map_err(|_| format!("No Serato crates found in {}", sub.display()))?;
    let drive: PathBuf = dir.components().next().map(|c| PathBuf::from(c.as_os_str())).unwrap_or_default();
    let mut out = Import::default();
    let mut seen = std::collections::HashSet::new();
    let mut missing = std::collections::HashSet::new();
    let mut files: Vec<_> = entries.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "crate")).collect();
    files.sort();
    for f in files {
        let Ok(bytes) = std::fs::read(&f) else { continue };
        let name = f.file_stem().map(|s| s.to_string_lossy().replace("%%", " / ")).unwrap_or_default();
        let mut paths = vec![];
        for rel in serato_crate(&bytes) {
            let p = if rel.len() > 1 && rel.as_bytes()[1] == b':' { PathBuf::from(&rel) } else { drive.join("\\").join(rel.replace('/', "\\")) };
            let p = p.to_string_lossy().into_owned();
            if !Path::new(&p).is_file() {
                missing.insert(p);
                continue;
            }
            if seen.insert(p.clone()) {
                out.tracks.push(ImpTrack { title: String::new(), path: p.clone(), ..Default::default() });
            }
            paths.push(p);
        }
        out.playlists.push(ImpList { name, paths });
    }
    out.missing = missing.len();
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stray_percent_before_non_ascii_does_not_panic() {
        assert_eq!(location_to_path("file://localhost/C:/M/100%ü.mp3"), r"C:\M\100%ü.mp3");
        assert_eq!(location_to_path("file://localhost/C:/M/a%20b%"), r"C:\M\a b%");
    }

    #[test]
    fn decodes_locations() {
        assert_eq!(location_to_path("file://localhost/C:/My%20Music/A%26B.mp3"), "C:\\My Music\\A&B.mp3");
    }

    #[test]
    fn parses_rekordbox_xml() {
        // Use a file that exists so the track is kept.
        let exe = std::env::current_exe().unwrap();
        let loc = format!("file://localhost/{}", exe.to_string_lossy().replace('\\', "/").replace(' ', "%20"));
        let xml = format!(r#"<?xml version="1.0" encoding="UTF-8"?>
<DJ_PLAYLISTS Version="1.0.0"><COLLECTION Entries="2">
<TRACK TrackID="7" Name="Song" Artist="Band" AverageBpm="124.00" Tonality="Am" Location="{loc}">
  <TEMPO Inizio="0.120" Bpm="124.00" Metro="4/4" Battito="1"/>
  <POSITION_MARK Name="" Type="0" Start="1.5" Num="-1"/>
  <POSITION_MARK Name="Drop" Type="0" Start="32.25" Num="2"/>
</TRACK>
<TRACK TrackID="8" Name="Gone" Location="file://localhost/Z:/nope.mp3"/>
</COLLECTION><PLAYLISTS><NODE Type="0" Name="ROOT" Count="1">
<NODE Type="0" Name="Gigs" Count="1"><NODE Name="Friday" Type="1" KeyType="0" Entries="2"><TRACK Key="7"/><TRACK Key="8"/></NODE></NODE>
</NODE></PLAYLISTS></DJ_PLAYLISTS>"#);
        let im = rekordbox(&xml).unwrap();
        assert_eq!(im.tracks.len(), 1);
        assert_eq!(im.missing, 1);
        let t = &im.tracks[0];
        assert_eq!((t.title.as_str(), t.bpm, t.tonality.as_str()), ("Song", 124.0, "Am"));
        assert_eq!(t.first_beat, Some(0.12));
        assert_eq!(t.cue, Some(1.5));
        assert_eq!(t.hotcues, vec![(2, 32.25)]);
        assert_eq!(im.playlists.len(), 1);
        assert_eq!(im.playlists[0].name, "Gigs / Friday");
        assert_eq!(im.playlists[0].paths.len(), 1);
    }

    #[test]
    fn parses_serato_crate() {
        let path: Vec<u8> = "Music/a b.mp3".encode_utf16().flat_map(|u| u.to_be_bytes()).collect();
        let mut ptrk = b"ptrk".to_vec();
        ptrk.extend((path.len() as u32).to_be_bytes());
        ptrk.extend(&path);
        let mut crate_ = b"vrsn".to_vec();
        crate_.extend(4u32.to_be_bytes());
        crate_.extend([0, b'1', 0, b'.']);
        crate_.extend(b"otrk");
        crate_.extend((ptrk.len() as u32).to_be_bytes());
        crate_.extend(ptrk);
        assert_eq!(serato_crate(&crate_), vec!["Music/a b.mp3".to_string()]);
    }
}

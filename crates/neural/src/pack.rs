//! The optional "neural stems" download: the HT-Demucs model and ONNX Runtime.
//!
//! Nothing here is linked into the app: ONNX Runtime is a DLL loaded the first
//! time neural stems run, so the app starts (and lite stems work) without it.
//! Downloads use Windows' own `curl.exe` and `tar.exe` (Windows 10 1803 and
//! later) and every file is checked against a pinned SHA-256.

use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

use sha2::{Digest, Sha256};

struct Item {
    url: &'static str,
    /// Name of the downloaded file in the pack folder.
    file: &'static str,
    size: u64,
    sha256: &'static str,
}

const MODEL: Item = Item {
    url: crate::MODEL_URL,
    file: crate::MODEL_FILE,
    size: crate::MODEL_SIZE,
    sha256: crate::MODEL_SHA256,
};
/// Microsoft's official CPU build. Only `onnxruntime.dll` and the licence are kept.
const RUNTIME_ZIP: Item = Item {
    url: "https://github.com/microsoft/onnxruntime/releases/download/v1.23.2/onnxruntime-win-x64-1.23.2.zip",
    file: "onnxruntime-win-x64-1.23.2.zip",
    size: 78_127_794,
    sha256: "0b38df9af21834e41e73d602d90db5cb06dbd1ca618948b8f1d66d607ac9f3cd",
};
const RUNTIME_DIR: &str = "onnxruntime-win-x64-1.23.2";
pub const RUNTIME_DLL: &str = "onnxruntime.dll";
const RUNTIME_DLL_SHA256: &str = "dec964ab1ee36cc9b0ae247d13b376627992fc57dec0454354017ab8fd84f1ea";

/// Total bytes downloaded, for progress bars.
pub const DOWNLOAD_BYTES: u64 = MODEL.size + RUNTIME_ZIP.size;

pub struct Pack {
    pub dir: PathBuf,
}

impl Pack {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }
    pub fn model(&self) -> PathBuf {
        self.dir.join(MODEL.file)
    }
    pub fn runtime(&self) -> PathBuf {
        self.dir.join(RUNTIME_DLL)
    }

    /// Both files are present with the right size (hashes were checked when they arrived).
    pub fn installed(&self) -> bool {
        let size = |p: PathBuf| fs::metadata(p).map(|m| m.len()).unwrap_or(0);
        size(self.model()) == MODEL.size && size(self.runtime()) > 1_000_000
    }

    pub fn remove(&self) -> Result<(), String> {
        if self.dir.exists() {
            fs::remove_dir_all(&self.dir).map_err(|e| format!("Could not delete {}: {e}", self.dir.display()))?;
        }
        Ok(())
    }

    /// Download and install. `progress(bytes_done)` is called a few times a second;
    /// `cancel` stops it. Files already downloaded are kept, so a retry resumes.
    pub fn download(&self, cancel: &AtomicBool, mut progress: impl FnMut(u64)) -> Result<(), String> {
        fs::create_dir_all(&self.dir).map_err(|e| e.to_string())?;
        if !(self.runtime().exists() && sha256(&self.runtime())? == RUNTIME_DLL_SHA256) {
            fetch(&self.dir, &RUNTIME_ZIP, cancel, &mut progress)?;
            let zip = self.dir.join(RUNTIME_ZIP.file);
            for inner in ["lib/onnxruntime.dll", "LICENSE", "ThirdPartyNotices.txt"] {
                let status = Command::new(system32("tar.exe"))
                    .arg("-xf").arg(&zip).arg("-C").arg(&self.dir).arg(format!("{RUNTIME_DIR}/{inner}"))
                    .stdout(Stdio::null()).stderr(Stdio::null())
                    .status()
                    .map_err(|e| format!("Could not unpack ONNX Runtime (tar.exe): {e}"))?;
                if !status.success() {
                    return Err(format!("Could not unpack {inner} from the ONNX Runtime download"));
                }
            }
            let x = self.dir.join(RUNTIME_DIR);
            fs::rename(x.join("lib").join(RUNTIME_DLL), self.runtime()).map_err(|e| e.to_string())?;
            let _ = fs::rename(x.join("LICENSE"), self.dir.join("onnxruntime-LICENSE.txt"));
            let _ = fs::rename(x.join("ThirdPartyNotices.txt"), self.dir.join("onnxruntime-ThirdPartyNotices.txt"));
            let _ = fs::remove_dir_all(x);
            let _ = fs::remove_file(zip);
            if sha256(&self.runtime())? != RUNTIME_DLL_SHA256 {
                let _ = fs::remove_file(self.runtime());
                return Err("The unpacked ONNX Runtime did not match its checksum".into());
            }
        }
        let base = RUNTIME_ZIP.size;
        if !(self.model().exists() && fs::metadata(self.model()).map(|m| m.len()).unwrap_or(0) == MODEL.size) {
            fetch(&self.dir, &MODEL, cancel, |b| progress(base + b))?;
        }
        progress(DOWNLOAD_BYTES);
        Ok(())
    }
}

/// Download one file to `<file>.part` (resuming), check it, then rename it into place.
fn fetch(dir: &Path, item: &Item, cancel: &AtomicBool, mut progress: impl FnMut(u64)) -> Result<(), String> {
    let part = dir.join(format!("{}.part", item.file));
    let mut child = Command::new(system32("curl.exe"))
        .args(["--location", "--fail", "--silent", "--show-error", "--retry", "3", "--continue-at", "-", "--output"])
        .arg(&part)
        .arg(item.url)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Could not start the download (curl.exe): {e}"))?;
    let status = loop {
        if cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            return Err("Download cancelled".into());
        }
        progress(fs::metadata(&part).map(|m| m.len()).unwrap_or(0));
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) => std::thread::sleep(Duration::from_millis(250)),
            Err(e) => return Err(e.to_string()),
        }
    };
    if !status.success() {
        let mut msg = String::new();
        if let Some(mut e) = child.stderr.take() {
            let _ = e.read_to_string(&mut msg);
        }
        // A finished file makes curl's resume fail with 416: that's fine, it gets checked below.
        let len = fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
        if len != item.size {
            return Err(format!("Download failed: {}", msg.trim()));
        }
    }
    if sha256(&part)? != item.sha256 {
        let _ = fs::remove_file(&part);
        return Err(format!("{} did not match its checksum; it was deleted, please try again", item.file));
    }
    let dest = dir.join(item.file);
    fs::rename(&part, &dest).map_err(|e| e.to_string())
}

fn sha256(path: &Path) -> Result<String, String> {
    let mut f = fs::File::open(path).map_err(|e| e.to_string())?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// Full path to a Windows tool, so a same-named program elsewhere on PATH is never run.
fn system32(exe: &str) -> PathBuf {
    let root = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
    Path::new(&root).join("System32").join(exe)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Real download: `OPENDECK_PACK=path\to\empty\folder cargo test -p opendeck-neural --release download -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn download_installs_the_pack() {
        let Ok(dir) = std::env::var("OPENDECK_PACK") else { return };
        let pack = Pack::new(dir);
        let mut last = 0;
        pack.download(&AtomicBool::new(false), |b| {
            if b >= last + 20_000_000 || b == DOWNLOAD_BYTES {
                last = b;
                println!("  {:.0} MB of {:.0} MB", b as f64 / 1e6, DOWNLOAD_BYTES as f64 / 1e6);
            }
        })
        .unwrap();
        assert!(pack.installed());
    }
}

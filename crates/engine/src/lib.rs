//! OpenDeck audio engine.
//! Licensed under GPL-3.0-or-later.

mod analysis;
mod fx;
mod key;
mod stretch;
mod deck;
mod dsp;
mod engine;
mod mixer;
mod soundboard;
mod stems;
mod track;

pub use analysis::{Analysis, BIN as WAVEFORM_BIN};
pub use engine::{AudioStatus, Command, CueRouting, Ctl, DeviceInfo, EngineHandle, Snapshot, list_devices, start};
pub use fx::FxKind;
pub use mixer::XfCurve;
pub use soundboard::{PADS, PadMode};
pub use stems::{STEM_NAMES, Stems, separate as separate_stems};
pub use track::{Track, decode_file};

/// Analyse raw interleaved stereo samples (exposed for tests and tools).
pub fn analyze_samples(samples: &[i16], sample_rate: u32) -> analysis::Analysis {
    analysis::analyze(samples, sample_rate)
}

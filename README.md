# OpenDeck

Free, open-source DJ software for Windows. Lightweight enough for 4 GB / Core i3 laptops, built for scratching and mixing, with a soundboard for your own sounds.

> Status: Phases 1–3 feature-complete; controller mapping waiting on real DDJ-FLX2 testing. See [PLAN.md](PLAN.md) for the roadmap.

## Features
- 2 decks with spinning platters: drag to scratch, vinyl-style; brake, spin-back, slip mode
- Scrolling 3-band waveforms with an editable beat grid, overview with click-to-seek
- BPM, beat and key detection (Camelot), sync, key lock, key shift, match key
- Performance pads: 8 hot cues, auto loops, loop rolls, beat jump; quantize
- Mixer: trim with auto-gain, 3-band EQ with kill, filter, faders, crossfader curves, headphone cue
- FX per deck: echo, reverb, filter, flanger, bitcrush (beat-synced)
- Soundboard: 16 pads for your own sounds, presets
- Tracklists with saved cues; import from rekordbox (XML) and Serato (crates)
- Record your mix to WAV
- Controllers: MIDI learn, LED feedback, DDJ layout (FLX2 untested yet)
- WASAPI exclusive mode for about 3 ms latency
- Crash recovery: restores your decks after a crash
- Plays MP3, FLAC, WAV, AAC/M4A, OGG from local files

## Smart features
- **Stems**: mute or solo vocals / drums / bass / melody per deck (VOC DRUM BASS MEL under each deck). Two qualities (Settings → Smart → Stem quality):
  - **Lite** (default): built-in signal processing, nothing to download, a track splits in seconds
  - **AI**: the HT-Demucs neural model, much cleaner. An optional one-time 244 MB download (model + Microsoft ONNX Runtime, checksum-verified). A track takes minutes the first time (about real time on a fast laptop, slower on an i3) and is then saved to disk, so prepare a tracklist before your set: right-click it → *Prepare AI stems*. Needs the Microsoft Visual C++ Redistributable (x64)
- **Suggested next**: tracks that mix well with the one on air (Camelot key + tempo), with an energy choice: calm down, keep, lift
- **Smart search**: `128 8A`, `Am~` (every key that mixes with Am), `120-126 house`
- **Auto hot cues**: Intro, Drop, Break and Outro found on the phrase grid, labelled on the pads
- **Auto-mix** (AUTO ⇄ or <kbd>T</kbd>): beat-matched blend with a bass swap. Phrase-aware: it waits for the playing track's outro (or next 8-bar phrase), starts the new track on its own phrase line, and sizes the blend so the new track's drop lands as the blend ends. The button counts down while it waits; press it again to mix on the next bar
- **Beat-synced soundboard**: pads can wait for the next beat or bar
- **Set history**: every track you play; copy the setlist or save it as a tracklist; recordings get a .cue sheet and a .txt setlist
- **Master limiter**: stops clipping on the master and in recordings (LIM lights up when it works)

## Build from source
Requirements: Windows 10/11, [Node.js](https://nodejs.org) 20+, [Rust](https://rustup.rs) (stable, MSVC) and Visual Studio Build Tools with the C++ workload.

```sh
npm install
npm run tauri dev      # run in development
npm run tauri build    # build the installer (MSI + setup.exe in target/release/bundle)
cargo test -p opendeck-engine   # engine tests
cargo test -p opendeck-engine -- --ignored   # tests that need a sound card + the perf test
npm test                        # auto-mix planner checks
# AI stems against the real model (folder with the downloaded model + onnxruntime.dll):
# OPENDECK_PACK=<folder> cargo test -p opendeck-neural --release -- --ignored --nocapture
```

## Project layout
| Path | What |
|---|---|
| `crates/engine` | Real-time audio engine (Rust): decoding, analysis, decks, mixer, soundboard |
| `crates/neural` | AI stems: HT-Demucs through ONNX Runtime (loaded at run time, not linked) and the optional download |
| `src-tauri` | Desktop app shell (Tauri), bridges the UI to the engine |
| `src` | UI (TypeScript + Canvas, no framework) |

## Licence
GPL-3.0-or-later. See [LICENSE](LICENSE).

The optional AI stems download is not part of OpenDeck: the HT-Demucs weights are by Meta (MIT, via the [StemSplitio ONNX export](https://huggingface.co/StemSplitio/htdemucs-onnx)) and ONNX Runtime is by Microsoft (MIT); its licence files are saved next to it.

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
- **Stems**: mute or solo vocals / drums / bass / melody per deck (VOC DRUM BASS MEL under each deck). Uses built-in signal processing, not an AI model, so there is nothing to download and a track splits in seconds
- **Suggested next**: tracks that mix well with the one on air (Camelot key + tempo), with an energy choice: calm down, keep, lift
- **Smart search**: `128 8A`, `Am~` (every key that mixes with Am), `120-126 house`
- **Auto hot cues**: Intro, Drop, Break and Outro found on the phrase grid, labelled on the pads
- **Auto-mix** (AUTO ⇄ or <kbd>T</kbd>): beat-matched blend over 8/16/32 bars with a bass swap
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
```

## Project layout
| Path | What |
|---|---|
| `crates/engine` | Real-time audio engine (Rust): decoding, analysis, decks, mixer, soundboard |
| `src-tauri` | Desktop app shell (Tauri), bridges the UI to the engine |
| `src` | UI (TypeScript + Canvas, no framework) |

## Licence
GPL-3.0-or-later. See [LICENSE](LICENSE).

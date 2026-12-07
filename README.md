# OpenDeck

Free, open-source DJ software for Windows. Lightweight enough for 4 GB / Core i3 laptops, built for scratching and mixing, with a soundboard for your own sounds.

> Status: early development (Phase 1 of 3). See [PLAN.md](PLAN.md) for the roadmap.

## Features (so far)
- 2 decks with spinning platters: drag to scratch, vinyl-style
- Scrolling 3-band waveforms with beat grid, track overview with click-to-seek
- Automatic BPM and beat detection, sync (tempo + phase)
- Pitch fader ±8 / 16 / 50 %, nudge, CDJ-style cue
- Mixer: trim, 3-band EQ with kill, filter, channel faders, crossfader with smooth / dipless / scratch curves and reverse
- Headphone cue on outputs 3/4 (DJ controllers) or split mode
- Soundboard: 16 pads for your own sounds (one-shot / loop / gate), saved between sessions
- Plays MP3, FLAC, WAV, AAC/M4A, OGG from local files

Planned: AlphaTheta DDJ-FLX2 support, library, hot cues, loops, key-lock, FX, recording. See the [plan](PLAN.md).

## Build from source
Requirements: Windows 10/11, [Node.js](https://nodejs.org) 20+, [Rust](https://rustup.rs) (stable, MSVC) and Visual Studio Build Tools with the C++ workload.

```sh
npm install
npm run tauri dev      # run in development
npm run tauri build    # build the installer
cargo test -p opendeck-engine   # engine tests
```

## Project layout
| Path | What |
|---|---|
| `crates/engine` | Real-time audio engine (Rust): decoding, analysis, decks, mixer, soundboard |
| `src-tauri` | Desktop app shell (Tauri), bridges the UI to the engine |
| `src` | UI (TypeScript + Canvas, no framework) |

## Licence
GPL-3.0-or-later. See [LICENSE](LICENSE).

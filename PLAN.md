# OpenDeck — Plan (v3, Windows only)

Free, open-source (GPL-3.0-or-later) DJ software for Windows laptops.
Team: you + Claude.

## 1. Decisions
| Topic | Decision |
|---|---|
| Platform | **Windows desktop app only.** Web version dropped for now. |
| Licence | Open source, GPL-3.0+ (lets us reuse Mixxx mappings and GPL audio libraries) |
| Look | Our own design that feels familiar: 2 decks with waveforms on top, mixer in the middle, library below |
| Minimum PC | 4 GB RAM, Intel Core i3 or better, integrated graphics |
| First controller | **AlphaTheta DDJ-FLX2**: class-compliant USB-C, bus powered, built-in sound card (master + headphones) |
| Priorities | Scratching, mixing, vinyl feel, soundboard |
| Turntables | Vinyl feel: on-screen spinning platter, and the jog wheels behave like a record. **No DVS.** |
| Soundboard | **User's own sounds only**, triggered from the keyboard and the FLX2 sampler pads |
| Music source | Local files only |

## 2. Tech stack
- **Tauri 2**: Rust app with a lightweight web-view UI (uses the Edge WebView2 already on Windows). Installer is about 10 MB.
- **Audio engine in Rust**, separate crate `opendeck-engine`:
  - `cpal` with **WASAPI** (exclusive mode when available) for about 5–10 ms latency through the FLX2's own sound card. No driver needed.
  - `symphonia` for decoding MP3 / FLAC / WAV / AAC / OGG
  - lock-free queue (`rtrb`) between the UI/MIDI threads and the audio thread, with no allocation in the audio callback
- **MIDI in Rust** (`midir`): controller input goes **straight to the engine**, not through the UI, so jog/scratch latency stays minimal.
- **UI**: plain TypeScript + Canvas 2D (no React or other heavy framework), targeting low RAM. Waveforms are pre-rendered once per track.
- Controller mappings: JSON plus small scripts, in a format close to Mixxx so FLX4/other mappings can be ported.

```
 FLX2 (USB MIDI) ──► midir thread ──┐
                                    ├─► command queue ─► AUDIO THREAD (cpal/WASAPI) ─► FLX2 sound card
 UI (TS, WebView2) ─► Tauri cmds ───┘                    decks · scratch · mixer · EQ · cue · soundboard
        ▲                                                        │
        └──────────── state @ 60 fps (position, levels, BPM) ◄───┘
 Library/analysis: background threads (decode, waveform, BPM, key) + SQLite
```

## 3. Phases & ETA (you + Claude, about 20–25 h/week)

### Phase 1 — Engine + playable app (≈ 4 weeks)
- Project setup, Rust engine, WASAPI output, device and channel selection (master vs headphones)
- 2 decks: load, play/pause, cue, pitch ±8/16/50%, high-quality variable-speed playback (needed for scratching)
- Mixer: gain, 3-band EQ, filter, channel faders, crossfader with curve options, headphone cue/mix, VU meters
- UI: spinning platter, scrolling and overview waveforms, BPM detection, sync
- Mouse/keyboard scratching (drag the platter)
- **Soundboard v1:** 16 pads, load your own sounds, keyboard triggers, per-pad volume, one-shot/loop/gate modes
- **Done when:** you can beatmatch, mix, scratch with the mouse and fire soundboard pads

### Phase 2 — DDJ-FLX2 + library (≈ 5 weeks)
- FLX2 MIDI capture tool, then a full mapping: jogs (touch = scratch, edge = nudge), transport, mixer, pads (hot cue / beat loop / **sampler → soundboard**), FX buttons, LEDs
- Scratch tuning: jog sensitivity, spin-back, brake, slip mode
- Library: folders, playlists/crates, search, BPM/key columns, key detection, analysis cache (SQLite)
- Hot cues (8), loops, beat jump, key-lock
- MIDI-learn for other controllers
- **Done when:** a full set on the FLX2 works without touching the laptop

### Phase 3 — FX, polish, release (≈ 4 weeks)
- FX (echo, reverb, filter, flanger, bitcrush), soundboard banks
- Mix recording (WAV/MP3)
- rekordbox XML / Serato crate import (read-only)
- Performance pass on a 4 GB / i3 machine, crash recovery, .msi installer, docs, v1.0

**Total: about 13 weeks to v1.0.** First playable build after about 4 weeks; FLX2 working after about 9.

## 4. Risks
1. **FLX2 MIDI details** (jog resolution, Smart Fader/Smart CFX) must be captured from your real controller in Phase 2.
2. **WASAPI exclusive mode** locks the sound card for other apps while OpenDeck runs. Shared mode is available as a fallback (higher latency).
3. **WebView2 memory** is about 100–150 MB. That's acceptable on 4 GB but has to be watched.

## 5. Dev setup
- Node.js v24 ✅ · Git ✅ · Rust 1.100 (MSVC) ✅
- Visual Studio 2022 Build Tools (C++) ✅

## 6. Progress log
### 2026-12-07: Phase 1, first playable build
Done:
- Rust engine (`crates/engine`): decode (MP3/FLAC/WAV/AAC/OGG) to memory as 16-bit, 3-band waveform, BPM + beat-phase detection, 2 decks with Hermite interpolation, vinyl-style scratch (platter follows the hand), CDJ-style cue, sync (tempo + phase, half/double aware), nudge
- Mixer: trim, 3-band isolator EQ (kill to +6 dB), bipolar LP/HP filter, faders, crossfader (smooth / dipless / scratch curves + reverse), headphone cue with cue/mix blend, routed to outputs 3/4 or split mode, master soft-clip, meters
- Soundboard: 16 pads, your own sounds, one-shot/loop/gate, per-pad volume, saved between sessions
- UI: two scrolling 3-band waveforms with beat grid, overviews (click to seek), spinning platters (drag to scratch), pitch ±8/16/50 %, keyboard shortcuts, drag-and-drop loading, audio settings
- Tests: BPM detection (90–174 BPM, fractional), playback rate, scratching, cue logic

Known limits / next up:
- Audio currently uses WASAPI **shared** mode through cpal (≈10 ms buffer plus Windows mixer latency). An exclusive-mode backend for lower latency is planned for Phase 2, alongside the FLX2.
- No library browser yet (load via LOAD button / drag-and-drop) → Phase 2
- Hot cues, loops, key-lock → Phase 2

### 2026-12-07: Phase 1, second round (tracklists, hot cues, presets, settings)
Done:
- Window: frameless and sized to the monitor's work area (taskbar stays visible), custom minimize / close (asks first if a deck is playing)
- Tracklists: "All tracks" plus your own lists (create, rename, duplicate, delete), add files or whole folders, drag-and-drop from Explorer, search, sort, drag to reorder or onto a deck / another list, A/B load buttons per row, double-click loads to a free deck, background BPM analysis
- Hot cues: 8 per deck (click to set/jump, right-click to clear, F1–F8), shown on waveform and overview; the cue point and hot cues are **saved per track** and restored on load
- Soundboard presets: select / new / save as / rename / delete; pad edits save into the current preset
- Settings dialog (Audio, Decks, Mixer, Display): output device, headphone routing, default pitch range, nudge amount, hot cue auto-play, load protection, time display, scratch sensitivity, vinyl start / brake time, crossfader curve, EQ kill, UI size, tabs vs side-by-side bottom panel, panel and waveform height, waveform zoom, beat grid, key hints, deck colours
- Data lives in `%APPDATA%\com.opendeck.app\` as JSON (settings, library, soundboard)

### 2026-12-07: Phases 1–3 feature-complete (pending hardware tests)
Done:
- **Performance:** pad modes (hot cues / auto loop / loop roll / beat jump), loop in/out/reloop/½/×2, quantize, slip mode with ghost playhead, brake and spin-back, tap tempo
- **Key:** key detection (shown as name + Camelot), key lock (WSOLA time-stretch), key shift ±semitones, "match key" to the other deck, Camelot-sorted Key column
- **Beat grid editing:** set beat 1, shift ±10 ms / ½ beat, ×2 / ÷2, type a BPM, reset; edited grids are saved per track
- **FX:** echo, reverb, filter, flanger, bitcrush per deck, beat-synced time, amount, on/off
- **Auto-gain:** loudness analysis sets TRIM on load
- **Recording:** master to 16-bit WAV in `Music\OpenDeck Recordings`, never overwrites, survives disk-full errors
- **Low latency:** WASAPI **exclusive mode** (Settings → Audio). Measured about 3 ms buffer at 48 kHz on the dev laptop (shared mode is about 10 ms). Falls back to shared mode automatically if the device is busy.
- **Controllers:** MIDI input, MIDI learn for every deck/mixer/soundboard action, a DDJ starting layout, jog touch = scratch / edge = nudge, 14-bit faders, **LED feedback** (play, cue, sync, pads, loop, FX, PFL, modes) sent to the matching MIDI output
- **Import:** rekordbox collection XML (tracks, BPM grid, key, memory cue, 8 hot cues, playlists with folders) and Serato crates (tracks + crates; cues stay in Serato's file tags and are not read yet)
- **Robustness:** crash log + "restore decks" after a crash, session autosave every 5 s
- **Perf test:** worst case (2 decks key-locked at +6 %, echo + reverb, loop, soundboard, recording) uses about 1.3 % of the audio time budget on the dev laptop (`cargo test -p opendeck-engine --release perf -- --ignored`)
- **Installer:** MSI + NSIS setup via `npm run tauri build`

Not done / honest gaps:
- **FLX2 mapping is untested**: no hardware yet. The DDJ layout follows the DDJ-400/FLX4 numbering; expect to fix it with MIDI learn on day one with the controller.
- Recording is WAV only (no MP3 encoder bundled, to keep the app small and GPL-clean).
- The library is stored as JSON, not SQLite. That's fine up to about 20k tracks; switch if it gets slow.
- Serato hot cues (stored inside the audio file tags) are not imported.

### 2026-12-07: Smart features
Done:
- **Stems:** per-deck vocals / drums / bass / melody mute and solo (click / right-click), MIDI-learnable with LEDs. Separation is DSP, not a neural net: harmonic/percussive split (median filtering on a 2048-point STFT), a bass band, and a centre-channel voice band. It runs in the background the first time you press a stem button, or on load if that setting is on. About 10 s for a 5-minute track on the dev laptop; expect 15–25 s on an i3. Stems stay in RAM while the track is loaded (about 3× the track's memory). Gains glide so mutes don't click. With all stems on, the output is exactly the original.
- **Phrases + auto hot cues:** 8-bar blocks from the 3-band waveform give Intro, Drop, Break and Outro. Cues are placed once, only on tracks without hot cues, and labelled on the pads. Ticks show on the overview.
- **Suggested next / smart search:** Camelot + tempo (half/double) scoring, with energy keep / up / down. Tracks already played sink. Search understands a BPM, BPM ranges, keys and "compatible keys" (`8A~`).
- **Auto-mix:** syncs the incoming deck, starts it on the next bar and crossfades with a smoothstep. It swaps the bass halfway, then pauses the old deck. Touching the crossfader cancels it.
- **Beat-synced soundboard:** quantized in the engine (Instant / beat / bar of the playing deck). Gate pads and stopping a loop stay instant.
- **History:** a track counts after 20 s on air (fader + crossfader). The last 60 sets are kept and can be copied as text. A .cue and a .txt are written next to each recording.
- **Master limiter:** 64-sample look-ahead peak limiter at −1 dBFS before the soft clipper; on by default.

Honest limits:
- Stem quality is "lite": centred synths and pads can leak into vocals, and reverb tails split oddly. A neural model (Demucs-class) would be cleaner, but it needs a large download and takes minutes per track on an i3.
- Phrase detection is energy-based. Tracks without clear drops get fewer cues.
- Auto-mix and the stems UI are tested by type-check and engine tests only. Try them by hand.

### 2026-12-08: Phase 4: AI stems + phrase-aware auto-mix
Done:
- **AI stems** (Settings → Smart → Stem quality: Lite / AI). HT-Demucs (Meta, MIT) as the StemSplitio ONNX export with fp16 weights, run by Microsoft ONNX Runtime 1.23.2 on the CPU.
  - **Optional download**, 244 MB once, from Settings: the model (166 MB, Hugging Face) and the official ONNX Runtime zip (78 MB, GitHub). Only `onnxruntime.dll` and its licence are kept. Every file is checked against a pinned SHA-256, and a stopped download resumes. Uses Windows' own `curl.exe` / `tar.exe`, so no new libraries.
  - **Not linked into the app**: ONNX Runtime is loaded the first time AI stems run. The app starts and Lite stems work on any PC; the release exe has no ONNX, DirectML or C++ runtime imports. If the Visual C++ Redistributable is missing, AI stems say so, with Microsoft's link.
  - **Speed**: 0.9× real time on the dev laptop (6 of 12 threads; half the cores, so audio stays smooth), so about 4½ min for a 5-minute track. Expect 2–4× slower on an i3. Model load takes about 10 s, and about 1.1 GB of RAM while it runs. It runs one track at a time.
  - **Saved to disk** (`%APPDATA%com.opendeck.appstem-cache`, about 150 MB per 5-minute track, limit 2–50 GB, least recently used deleted first). The second load of a track is instant. Right-click a tracklist or track → *Prepare AI stems* to do a whole set in the background (strip bottom-right, with Stop). A deck that needs stems now goes ahead of that queue.
  - Melody is still "original − the other three", so with every stem up the track is bit-exact.
- **Phrase-aware auto-mix** (Settings → Smart → Auto-mix starts: outro / next phrase / next bar). The blend starts on the outgoing track's Outro if one is ahead, otherwise on its next 8-bar line. The incoming track starts from one of its own phrase lines, usually the intro, and is re-synced the moment it starts, so the phrase lines meet exactly. If the incoming intro is 8–32 bars long, the blend lasts exactly that long, so its drop lands as the old track leaves. The blend always ends before the old track does. AUTO counts down while waiting; press it again to mix on the next bar. Checks: `npm test`.

Honest limits:
- AI stems were tested against the real model in Rust tests (a synthetic mix with bass and kick, and the download, unpack and checksum path), not yet on real songs inside the app. Listen to a few tracks.
- Changing the stem quality mid-track takes effect on the next load (a deck's stems are fixed once prepared).
- The playlist queue decodes each file again (a few seconds each), and an interrupted track starts over.
- Auto-mix is checked by the planner tests and the type-check only. Try it by hand, especially on tracks with long or unclear outros.

## 7. Ideas queued (not scheduled)
- GPU (DirectML) for AI stems: much faster on laptops with a decent iGPU, but DirectML.dll's licence needs checking for a GPL app.
- Auto-DJ: chain phrase-aware auto-mixes through a tracklist automatically.

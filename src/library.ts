// Tracklists (playlists) and the track collection, with saved cue points and hot cues.
import { invoke } from "@tauri-apps/api/core";
import { ctl, DeckSnap, keyName, toast, TrackInfo } from "./api";
import { prepareNeural } from "./neural";
import { settings } from "./settings";
import { Energy, History, matches, parseKey, parseQuery, suggest } from "./smart";
import { readStore, writeStore } from "./store";
import { confirmBox, el, fmtTime, promptText, showMenu } from "./widgets";

export const HOTCUES = 8;

export interface TrackMeta {
  path: string;
  title: string;
  artist: string;
  bpm: number;
  duration: number;
  analyzed: boolean;
  /** Main cue point (seconds). */
  cue: number | null;
  /** Hot cues (seconds, null = empty). */
  hotcues: (number | null)[];
  added: number;
  /** Detected first beat (seconds). */
  firstBeat?: number;
  /** Detected key: 0..11 major, 12..23 minor, -1 unknown (undefined = analysed by an older version). */
  key?: number;
  /** Suggested trim (dB) to reach the target loudness. */
  gainDb?: number;
  /** User-corrected beat grid, if it differs from the detected one. */
  grid?: { bpm: number; firstBeat: number } | null;
  /** "import" keeps a key that came from rekordbox instead of our detection. */
  keySource?: "import";
  /** Hot cues were placed automatically once (don't do it again after the user clears them). */
  autoCues?: boolean;
}
interface Playlist {
  id: string;
  name: string;
  paths: string[];
}
interface LibData {
  tracks: Record<string, TrackMeta>;
  playlists: Playlist[];
  current: string;
}

const COLLECTION = "all";
/** Virtual views in the sidebar. */
const SUGGEST = "suggest";
const HISTORY = "history";
const VIRTUAL = [COLLECTION, SUGGEST, HISTORY];
type SortKey = "title" | "artist" | "bpm" | "key" | "duration";
/** Sort keys along the Camelot wheel (1A, 1B, 2A, …) so compatible keys sit together. */
const camelotOrder = (k: number | undefined) => {
  const c = keyName(k ?? -1);
  return c ? parseInt(c.camelot) * 2 + (c.camelot.endsWith("B") ? 1 : 0) : 99;
};
const shownBpm = (t: TrackMeta) => t.grid?.bpm ?? t.bpm;

const fileName = (p: string) => p.split(/[\\/]/).pop()?.replace(/\.[^.]+$/, "") ?? p;
interface ImportResult {
  tracks: { path: string; title: string; artist: string; bpm: number; tonality: string; first_beat: number | null; cue: number | null; hotcues: [number, number][] }[];
  playlists: { name: string; paths: string[] }[];
  missing: number;
}


const newId = () => Math.random().toString(36).slice(2, 10);

export class Library {
  private data: LibData = { tracks: {}, playlists: [], current: COLLECTION };
  private selected: string | null = null;
  private search = "";
  private sort: { key: SortKey; dir: 1 | -1 } | null = null;
  private queue: string[] = [];
  private analyzing = false;
  private lastCueKey: (string | null)[] = [null, null];
  private loadedAt = [0, 0];
  private loadedPath: (string | null)[] = [null, null];
  private energy: Energy = "keep";
  private why = new Map<string, string>();
  private histIdx = 0;
  private viewBar = el("div", "lib-viewbar");
  /** Set by main: the deck on air (its path and the tempo it plays at). */
  nowPlaying: () => { path: string; bpm: number } | null = () => null;

  /** Set by main: load a path on a deck (null = pick a free deck). */
  onLoad: (deck: number | null, path: string) => void = () => {};

  private side = el("div", "lib-side");
  private titleEl = el("div", "lib-title");
  private countEl = el("span", "lib-count");
  private searchEl = el("input", "lib-search");
  private table = el("table", "lib-table");
  private tbody = el("tbody");
  private scroller = el("div", "lib-scroll");

  constructor(private root: HTMLElement, private history: History) {
    this.build();
  }

  async init() {
    this.data = await readStore<LibData>("library", { tracks: {}, playlists: [], current: COLLECTION });
    if (this.data.playlists.length === 0) {
      this.data.playlists.push({ id: newId(), name: "My first tracklist", paths: [] });
      this.data.current = this.data.playlists[0].id;
    }
    this.render();
    for (const t of Object.values(this.data.tracks)) {
      // Tracks analysed before key detection existed get a background re-analysis.
      if (t.analyzed && t.key === undefined) t.analyzed = false;
      if (!t.analyzed) this.enqueue(t.path);
    }
  }

  private save() {
    writeStore("library", this.data);
  }

  // ---------- building ----------

  private build() {
    const sideHead = el("div", "lib-side-head");
    sideHead.append(el("span", "", "Tracklists"));
    const add = el("button", "small ghost", "+ New");
    add.title = "Create a tracklist";
    add.addEventListener("click", () => this.createPlaylist());
    sideHead.append(add);
    const sideWrap = el("div", "lib-sidebar");
    sideWrap.append(sideHead, this.side);

    const main = el("div", "lib-main");
    const bar = el("div", "lib-bar");
    this.searchEl.type = "search";
    this.searchEl.placeholder = "Search… e.g. 128 8A, Am~, 120-126";
    this.searchEl.title = "Words match title and artist. A number finds that BPM (±3 %, half/double too), 120-126 a range, 8A or Am a key, 8A~ every key that mixes with 8A.";
    this.searchEl.addEventListener("input", () => {
      this.search = this.searchEl.value.toLowerCase();
      this.renderTable();
    });
    this.searchEl.addEventListener("keydown", (e) => {
      if (e.key === "Escape") this.searchEl.blur();
      e.stopPropagation(); // typing must not trigger deck shortcuts
    });
    const addFiles = el("button", "small", "+ Add files");
    addFiles.addEventListener("click", () => this.pickFiles(false));
    const addFolder = el("button", "small ghost", "+ Add folder");
    addFolder.addEventListener("click", () => this.pickFiles(true));
    const imp = el("button", "small ghost", "Import ▾");
    imp.title = "Bring in tracks, playlists, BPM grids and hot cues from other DJ apps";
    imp.addEventListener("click", (e) => {
      const r = imp.getBoundingClientRect();
      showMenu(r.left, r.bottom + 2, [
        { label: "rekordbox collection (XML)…", action: () => this.importFrom("rekordbox") },
        { label: "Serato crates (Music\\_Serato_)", action: () => this.importFrom("serato") },
        { label: "Serato crates from another drive…", action: () => this.importFrom("serato-pick") },
      ]);
      e.stopPropagation();
    });
    bar.append(this.titleEl, this.countEl, this.searchEl, addFiles, addFolder, imp);

    const thead = el("thead");
    const hr = el("tr");
    const cols: [string, SortKey | null, string][] = [
      ["#", null, "c-num"], ["Title", "title", "c-title"], ["Artist", "artist", "c-artist"],
      ["BPM", "bpm", "c-bpm"], ["Key", "key", "c-key"], ["Time", "duration", "c-time"], ["Cues", null, "c-cues"], ["Load", null, "c-load"],
    ];
    for (const [label, key, cls] of cols) {
      const th = el("th", cls, label);
      if (key) {
        th.classList.add("sortable");
        th.addEventListener("click", () => {
          this.sort = this.sort?.key === key ? (this.sort.dir === 1 ? { key, dir: -1 } : null) : { key, dir: 1 };
          this.renderTable();
        });
      } else if (label === "#") {
        th.title = "Playlist order";
        th.addEventListener("click", () => {
          this.sort = null;
          this.renderTable();
        });
      }
      hr.append(th);
    }
    thead.append(hr);
    this.table.append(thead, this.tbody);
    this.scroller.append(this.table);
    main.append(bar, this.viewBar, this.scroller);
    this.root.append(sideWrap, main);
  }

  // ---------- rendering ----------

  private playlist(): Playlist | null {
    return this.data.playlists.find((p) => p.id === this.data.current) ?? null;
  }

  private listPaths(): string[] {
    if (this.data.current === SUGGEST) return this.suggested();
    if (this.data.current === HISTORY) {
      const s = this.history.sessions[this.histIdx];
      return s ? s.plays.map((p) => p.path).filter((p) => this.data.tracks[p]) : [];
    }
    const pl = this.playlist();
    if (pl) return pl.paths.filter((p) => this.data.tracks[p]);
    return Object.values(this.data.tracks).sort((a, b) => a.added - b.added).map((t) => t.path);
  }

  private visible(): string[] {
    let paths = this.listPaths();
    if (this.search) {
      const q = parseQuery(this.search);
      paths = paths.filter((p) => matches(this.data.tracks[p], q));
    }
    if (this.sort) {
      const { key, dir } = this.sort;
      paths = [...paths].sort((a, b) => {
        const val = (p: string) => {
          const t = this.data.tracks[p];
          return key === "key" ? camelotOrder(t.key) : key === "bpm" ? shownBpm(t) : t[key];
        };
        const x = val(a);
        const y = val(b);
        return (typeof x === "number" ? x - (y as number) : String(x).localeCompare(String(y))) * dir;
      });
    }
    return paths;
  }

  render() {
    this.renderSide();
    this.renderTable();
  }

  private renderSide() {
    const items: HTMLElement[] = [];
    const mk = (id: string, name: string, count: number, pl: Playlist | null) => {
      const it = el("div", "lib-item" + (this.data.current === id ? " on" : ""));
      it.dataset.list = id;
      it.append(el("span", "nm", name), el("span", "ct", String(count)));
      it.addEventListener("click", () => {
        this.data.current = id;
        this.sort = null;
        this.save();
        this.render();
      });
      if (pl) {
        it.addEventListener("dblclick", () => this.renamePlaylist(pl));
        it.addEventListener("contextmenu", (e) => {
          e.preventDefault();
          showMenu(e.clientX, e.clientY, [
            { label: "Rename…", action: () => this.renamePlaylist(pl) },
            { label: "Duplicate", action: () => this.duplicatePlaylist(pl) },
            ...(settings.stemEngine === "neural" ? [{ label: "Prepare AI stems", action: () => prepareNeural(pl.paths) }] : []),
            "-",
            { label: "Delete tracklist", danger: true, action: () => this.deletePlaylist(pl) },
          ]);
        });
      }
      items.push(it);
    };
    mk(COLLECTION, "All tracks", Object.keys(this.data.tracks).length, null);
    mk(SUGGEST, "★ Suggested next", this.nowPlaying() ? this.suggested().length : 0, null);
    mk(HISTORY, "History", this.history.current.plays.length, null);
    for (const p of this.data.playlists) mk(p.id, p.name, p.paths.length, p);
    this.side.replaceChildren(...items);
  }

  private renderTable() {
    const pl = this.playlist();
    const cur = this.data.current;
    this.titleEl.textContent = pl ? pl.name : cur === SUGGEST ? "Suggested next" : cur === HISTORY ? "History" : "All tracks";
    this.renderViewBar();
    const paths = this.visible();
    this.countEl.textContent = `${paths.length} track${paths.length === 1 ? "" : "s"}`;
    const rows = paths.map((p, i) => this.row(p, i));
    if (rows.length === 0) {
      const tr = el("tr", "empty");
      const empty =
        this.search ? "No matches."
        : cur === SUGGEST ? (this.nowPlaying() ? "Nothing in your library mixes well with this track. Add more tracks or let the analysis finish." : "Play a track and its best next tracks show up here: matching key (Camelot) and tempo.")
        : cur === HISTORY ? "Tracks you play for 20 seconds or more are listed here."
        : "Empty. Use “+ Add files”, “+ Add folder”, or drop files and folders here.";
      const td = el("td", "", empty);
      td.colSpan = 8;
      tr.append(td);
      rows.push(tr);
    }
    this.tbody.replaceChildren(...rows);
  }

  private row(path: string, i: number): HTMLTableRowElement {
    const t = this.data.tracks[path];
    const tr = el("tr");
    tr.dataset.path = path;
    if (path === this.selected) tr.classList.add("sel");
    if (this.loadedPath[0] === path) tr.classList.add("on-a");
    if (this.loadedPath[1] === path) tr.classList.add("on-b");

    const num = el("td", "c-num handle", String(i + 1));
    num.title = "Drag to reorder, or drop onto a deck";
    const title = el("td", "c-title", t.title);
    title.title = path;
    const why = this.data.current === SUGGEST ? this.why.get(path) : undefined;
    if (why) title.append(el("span", "why", why));
    const artist = el("td", "c-artist", t.artist);
    const b = shownBpm(t);
    const bpm = el("td", "c-bpm", t.analyzed ? (b > 0 ? b.toFixed(1) : "—") : "…");
    if (t.grid) bpm.title = "Beat grid corrected by you";
    const k = keyName(t.key ?? -1);
    const keyTd = el("td", "c-key", k ? k.camelot : t.analyzed && t.key !== undefined ? "—" : "…");
    if (k) keyTd.title = k.name;
    const time = el("td", "c-time", t.duration ? fmtTime(t.duration).replace(/\.\d$/, "") : "");
    const cues = el("td", "c-cues");
    const n = t.hotcues.filter((h) => h !== null).length;
    cues.textContent = n ? "●".repeat(n) : "";
    cues.title = n ? `${n} hot cue${n === 1 ? "" : "s"} saved` : "";
    const load = el("td", "c-load");
    for (const d of [0, 1]) {
      const b = el("button", `small deck-btn d${d}`, d === 0 ? "A" : "B");
      b.title = `Load to deck ${d === 0 ? "A" : "B"}`;
      b.addEventListener("click", (e) => {
        e.stopPropagation();
        this.onLoad(d, path);
      });
      load.append(b);
    }
    tr.append(num, title, artist, bpm, keyTd, time, cues, load);

    tr.addEventListener("click", () => this.select(path));
    tr.addEventListener("dblclick", () => this.onLoad(null, path));
    tr.addEventListener("contextmenu", (e) => {
      e.preventDefault();
      this.select(path);
      const others = this.data.playlists.filter((p) => p.id !== this.data.current);
      showMenu(e.clientX, e.clientY, [
        { label: "Load to deck A", action: () => this.onLoad(0, path) },
        { label: "Load to deck B", action: () => this.onLoad(1, path) },
        "-",
        ...others.map((p) => ({ label: `Add to “${p.name}”`, action: () => this.addToPlaylist(p, [path]) })),
        ...(others.length ? ["-" as const] : []),
        { label: "Clear saved cues", action: () => this.clearCues(path) },
        { label: "Re-analyse BPM", action: () => this.reanalyse(path) },
        ...(settings.stemEngine === "neural" ? [{ label: "Prepare AI stems", action: () => prepareNeural([path]) }] : []),
        "-",
        this.playlist()
          ? { label: "Remove from this tracklist", danger: true, action: () => this.removeFromPlaylist(path) }
          : { label: "Remove from library", danger: true, action: () => this.removeFromLibrary(path) },
      ]);
    });
    num.addEventListener("pointerdown", (e) => this.startDrag(e, path, tr));
    return tr;
  }

  // ---------- selection & keyboard ----------

  select(path: string | null) {
    this.selected = path;
    this.tbody.querySelectorAll("tr.sel").forEach((r) => r.classList.remove("sel"));
    if (!path) return;
    const tr = this.tbody.querySelector<HTMLElement>(`tr[data-path="${CSS.escape(path)}"]`);
    tr?.classList.add("sel");
    tr?.scrollIntoView({ block: "nearest" });
  }

  moveSelection(delta: number) {
    const paths = this.visible();
    if (!paths.length) return;
    const i = this.selected ? paths.indexOf(this.selected) : -1;
    this.select(paths[Math.max(0, Math.min(paths.length - 1, i < 0 ? 0 : i + delta))]);
  }

  loadSelected(deck: number) {
    if (this.selected) this.onLoad(deck, this.selected);
  }

  // ---------- drag rows ----------

  private startDrag(e: PointerEvent, path: string, tr: HTMLElement) {
    e.preventDefault();
    const ghost = el("div", "drag-ghost", this.data.tracks[path].title);
    let moved = false;
    const move = (ev: PointerEvent) => {
      if (!moved && Math.hypot(ev.clientX - e.clientX, ev.clientY - e.clientY) < 4) return;
      if (!moved) {
        moved = true;
        document.body.append(ghost);
        tr.classList.add("dragging");
      }
      ghost.style.left = `${ev.clientX + 12}px`;
      ghost.style.top = `${ev.clientY + 8}px`;
      document.querySelectorAll(".drop").forEach((x) => x.classList.remove("drop"));
      this.dropTarget(ev)?.el.classList.add("drop");
    };
    const up = (ev: PointerEvent) => {
      removeEventListener("pointermove", move);
      removeEventListener("pointerup", up);
      ghost.remove();
      tr.classList.remove("dragging");
      document.querySelectorAll(".drop").forEach((x) => x.classList.remove("drop"));
      if (!moved) return;
      const t = this.dropTarget(ev);
      if (!t) return;
      if (t.kind === "deck") this.onLoad(t.deck, path);
      else if (t.kind === "list") {
        const pl = this.data.playlists.find((p) => p.id === t.id);
        if (pl) this.addToPlaylist(pl, [path]);
      } else if (t.kind === "row") this.reorder(path, t.path);
    };
    addEventListener("pointermove", move);
    addEventListener("pointerup", up);
  }

  private dropTarget(ev: PointerEvent):
    | { kind: "deck"; deck: number; el: HTMLElement }
    | { kind: "list"; id: string; el: HTMLElement }
    | { kind: "row"; path: string; el: HTMLElement }
    | null {
    const at = document.elementFromPoint(ev.clientX, ev.clientY);
    const deck = at?.closest<HTMLElement>(".deck");
    if (deck) return { kind: "deck", deck: Number(deck.dataset.deck), el: deck };
    const wave = at?.closest<HTMLElement>("canvas.wave");
    if (wave) {
      const d = wave.id === "wave-0" ? 0 : 1;
      return { kind: "deck", deck: d, el: document.getElementById(`deck-${d}`)! };
    }
    const item = at?.closest<HTMLElement>(".lib-item");
    if (item && !VIRTUAL.includes(item.dataset.list!) && item.dataset.list !== this.data.current) {
      return { kind: "list", id: item.dataset.list!, el: item };
    }
    const row = at?.closest<HTMLElement>("tr[data-path]");
    if (row && this.playlist() && !this.sort && !this.search) return { kind: "row", path: row.dataset.path!, el: row };
    return null;
  }

  private reorder(path: string, before: string) {
    const pl = this.playlist();
    if (!pl || path === before) return;
    const from = pl.paths.indexOf(path);
    pl.paths.splice(from, 1);
    let to = pl.paths.indexOf(before);
    if (to >= from) to += 1; // dropping lower in the list puts it after the target
    pl.paths.splice(to, 0, path);
    this.save();
    this.renderTable();
  }

  // ---------- adding tracks ----------

  async pickFiles(folder: boolean) {
    const { open } = await import("@tauri-apps/plugin-dialog");
    const res = await open(
      folder
        ? { directory: true, multiple: true }
        : { multiple: true, filters: [{ name: "Audio", extensions: ["mp3", "wav", "flac", "m4a", "aac", "mp4", "ogg"] }] },
    );
    if (!res) return;
    await this.addPaths(Array.isArray(res) ? res : [res]);
  }

  /** Add files/folders to the current tracklist (or just the library when "All tracks" is open). */
  async addPaths(paths: string[]) {
    const files = await invoke<string[]>("expand_paths", { paths });
    if (!files.length) {
      toast("No supported audio files found");
      return;
    }
    for (const p of files) this.ensureTrack(p);
    const pl = this.playlist();
    if (pl) this.addToPlaylist(pl, files, false);
    this.save();
    this.render();
    toast(`Added ${files.length} track${files.length === 1 ? "" : "s"}`);
  }

  private ensureTrack(path: string): TrackMeta {
    let t = this.data.tracks[path];
    if (!t) {
      t = {
        path, title: fileName(path), artist: "", bpm: 0, duration: 0, analyzed: false,
        cue: null, hotcues: Array(HOTCUES).fill(null), added: Date.now(),
      };
      this.data.tracks[path] = t;
      this.enqueue(path);
    }
    return t;
  }

  private addToPlaylist(pl: Playlist, paths: string[], announce = true) {
    let n = 0;
    for (const p of paths) {
      this.ensureTrack(p);
      if (!pl.paths.includes(p)) {
        pl.paths.push(p);
        n++;
      }
    }
    this.save();
    this.render();
    if (announce) toast(n ? `Added to “${pl.name}”` : `Already in “${pl.name}”`);
  }

  // ---------- import from rekordbox / Serato ----------

  async importFrom(kind: "rekordbox" | "serato" | "serato-pick") {
    const { open } = await import("@tauri-apps/plugin-dialog");
    let res: ImportResult;
    try {
      if (kind === "rekordbox") {
        toast("In rekordbox: File → Export Collection in xml format, then pick that file.", 5000);
        const f = await open({ filters: [{ name: "rekordbox XML", extensions: ["xml"] }] });
        if (!f || Array.isArray(f)) return;
        res = await invoke<ImportResult>("import_rekordbox", { path: f });
      } else {
        let dir: string | null = null;
        if (kind === "serato-pick") {
          const f = await open({ directory: true, title: "Pick the _Serato_ folder" });
          if (!f || Array.isArray(f)) return;
          dir = f;
        }
        res = await invoke<ImportResult>("import_serato", { dir });
      }
    } catch (e) {
      toast(`Import failed: ${e}`, 6000);
      return;
    }
    const src = kind === "rekordbox" ? "rekordbox" : "Serato";
    let cues = 0;
    for (const it of res.tracks) {
      const t = this.ensureTrack(it.path);
      if (it.title && !t.analyzed) t.title = it.title;
      if (it.artist && !t.artist) t.artist = it.artist;
      if (it.bpm > 0 && it.first_beat != null && !t.grid) t.grid = { bpm: it.bpm, firstBeat: it.first_beat };
      const k = parseKey(it.tonality);
      if (k >= 0) {
        t.key = k;
        t.keySource = "import";
      }
      if (it.cue != null && t.cue == null) t.cue = it.cue;
      for (const [slot, sec] of it.hotcues) {
        if (slot < HOTCUES && t.hotcues[slot] == null) {
          t.hotcues[slot] = sec;
          cues++;
        }
      }
    }
    for (const l of res.playlists) {
      if (!l.paths.length) continue;
      let pl = this.data.playlists.find((p) => p.name === l.name);
      if (!pl) {
        pl = { id: newId(), name: l.name, paths: [] };
        this.data.playlists.push(pl);
      }
      for (const p of l.paths) if (!pl.paths.includes(p)) pl.paths.push(p);
    }
    this.save();
    this.render();
    const lists = res.playlists.filter((l) => l.paths.length).length;
    let msg = `${src}: ${res.tracks.length} tracks, ${lists} tracklists` + (cues ? `, ${cues} hot cues` : "");
    if (res.missing) msg += `. ${res.missing} files not found on this PC were skipped.`;
    toast(msg, 7000);
  }

  // ---------- smart views ----------

  private suggested(): string[] {
    const now = this.nowPlaying();
    const cur = now && this.data.tracks[now.path];
    this.why.clear();
    if (!cur) return [];
    const all = Object.values(this.data.tracks).filter((t) => t.analyzed);
    const avoid = new Set([...this.history.playedPaths(), ...this.loadedPath.filter((p): p is string => !!p)]);
    return suggest(all, cur, now.bpm, this.energy, avoid).map((s) => {
      this.why.set(s.t.path, s.why);
      return s.t.path;
    });
  }

  /** Call when the track on air changes, so the suggestions follow it. */
  refreshSuggestions() {
    this.renderSide();
    if (this.data.current === SUGGEST || this.data.current === HISTORY) this.renderTable();
  }

  private renderViewBar() {
    const cur = this.data.current;
    this.viewBar.replaceChildren();
    this.viewBar.hidden = cur !== SUGGEST && cur !== HISTORY;
    if (cur === SUGGEST) {
      this.viewBar.append(el("span", "hint", "Energy:"));
      for (const [v, l, tip] of [["down", "↓ Calm down", "Slower, softer, counter-clockwise on the wheel"], ["keep", "= Keep", "Same feel"], ["up", "↑ Lift", "Faster, louder, +1/+2 on the wheel"]] as const) {
        const b = el("button", "small" + (this.energy === v ? " on" : ""), l);
        b.title = tip;
        b.addEventListener("click", () => {
          this.energy = v;
          this.renderTable();
        });
        this.viewBar.append(b);
      }
    } else if (cur === HISTORY) {
      const sel = el("select");
      this.history.sessions.forEach((s, i) => {
        if (i === 0 || s.plays.length) sel.add(new Option(`${i === 0 ? "This set" : new Date(s.start).toLocaleString()} (${s.plays.length})`, String(i)));
      });
      sel.value = String(this.histIdx);
      sel.addEventListener("change", () => {
        this.histIdx = Number(sel.value);
        this.renderTable();
      });
      const copy = el("button", "small", "Copy setlist");
      copy.title = "Copy the track list with times, ready to paste into a post or description";
      copy.addEventListener("click", async () => {
        const s = this.history.sessions[this.histIdx];
        if (!s?.plays.length) return toast("Nothing played yet.");
        await navigator.clipboard.writeText(History.text(s));
        toast("Setlist copied.");
      });
      const toList = el("button", "small ghost", "Save as tracklist");
      toList.addEventListener("click", () => {
        const s = this.history.sessions[this.histIdx];
        if (!s?.plays.length) return toast("Nothing played yet.");
        const pl = { id: newId(), name: `Set ${new Date(s.start).toLocaleDateString()}`, paths: [...new Set(s.plays.map((p) => p.path))] };
        this.data.playlists.push(pl);
        this.save();
        this.renderSide();
        toast(`Saved as “${pl.name}”.`);
      });
      this.viewBar.append(sel, copy, toList);
    }
  }

  // ---------- background analysis ----------

  private enqueue(path: string) {
    if (!this.queue.includes(path)) this.queue.push(path);
    if (!this.analyzing) this.analyzeNext();
  }

  private async analyzeNext() {
    const path = this.queue.shift();
    if (!path) {
      this.analyzing = false;
      return;
    }
    this.analyzing = true;
    const t = this.data.tracks[path];
    if (t && !t.analyzed) {
      try {
        this.applyInfo(t, await invoke<TrackInfo>("analyze_track", { path }));
      } catch {
        t.analyzed = true;
        t.title = t.title.endsWith(" (unreadable)") ? t.title : `${t.title} (unreadable)`;
      }
      this.save();
      this.renderTable();
    }
    // Small pause between files keeps the UI and audio smooth on low-end laptops.
    setTimeout(() => this.analyzeNext(), 50);
  }

  private applyInfo(t: TrackMeta, info: TrackInfo) {
    t.title = info.title || t.title;
    t.artist = info.artist;
    t.bpm = info.bpm;
    t.firstBeat = info.first_beat;
    if (t.keySource !== "import" || t.key == null || t.key < 0) t.key = info.key;
    t.gainDb = info.gain_db;
    t.duration = info.duration;
    t.analyzed = true;
  }

  private reanalyse(path: string) {
    const t = this.data.tracks[path];
    if (!t) return;
    t.analyzed = false;
    this.renderTable();
    this.enqueue(path);
  }

  // ---------- decks <-> saved cues ----------

  /** Call after a track is loaded on a deck: records it and restores saved cues. */
  trackLoaded(deck: number, path: string, info: TrackInfo) {
    const t = this.ensureTrack(path);
    this.applyInfo(t, info);
    if (t.cue !== null) ctl({ t: "cueSet", deck, sec: t.cue });
    t.hotcues.forEach((h, idx) => h !== null && ctl({ t: "hotCueSet", deck, idx, sec: h }));
    if (t.grid) ctl({ t: "grid", deck, bpm: t.grid.bpm, beat: t.grid.firstBeat });
    // Automatic hot cues on the song sections, once per track and only if it has none.
    if (settings.autoCues && !t.autoCues && t.hotcues.every((h) => h === null) && info.phrases?.length > 1) {
      t.autoCues = true;
      info.phrases.slice(0, HOTCUES).forEach(([sec], idx) => {
        t.hotcues[idx] = Math.round(sec * 1000) / 1000;
        ctl({ t: "hotCueSet", deck, idx, sec });
      });
    }
    this.loadedAt[deck] = performance.now();
    this.lastCueKey[deck] = null;
    this.loadedPath[deck] = path;
    this.save();
    this.render();
  }

  /** Watch a deck's cues and save changes to the track. */
  observe(deck: number, s: DeckSnap) {
    const path = this.loadedPath[deck];
    if (!path || performance.now() - this.loadedAt[deck] < 600) return; // let restore finish first
    const t = this.data.tracks[path];
    if (!t) return;
    const r = (v: number | null) => (v === null ? null : Math.round(v * 1000) / 1000);
    // Grid corrections: remember them only when they differ from what was detected.
    if (s.bpm > 0) {
      const changed = Math.abs(s.bpm - t.bpm) > 1e-4 || Math.abs(s.firstBeat - (t.firstBeat ?? s.firstBeat)) > 1e-4;
      const grid = changed ? { bpm: Math.round(s.bpm * 1e4) / 1e4, firstBeat: Math.round(s.firstBeat * 1e4) / 1e4 } : null;
      if (JSON.stringify(grid) !== JSON.stringify(t.grid ?? null)) {
        t.grid = grid;
        this.save();
        this.renderTable();
      }
    }
    const hot = s.hotcues.map(r);
    const key = JSON.stringify([r(s.cue), hot]);
    if (key === this.lastCueKey[deck]) return;
    const first = this.lastCueKey[deck] === null;
    this.lastCueKey[deck] = key;
    if (first && t.cue === r(s.cue) && JSON.stringify(t.hotcues) === JSON.stringify(hot)) return;
    t.cue = r(s.cue);
    const hadCount = t.hotcues.filter((h) => h !== null).length;
    t.hotcues = hot;
    this.save();
    if (hadCount !== hot.filter((h) => h !== null).length) this.renderTable();
  }

  meta(path: string): TrackMeta | undefined {
    return this.data.tracks[path];
  }

  private clearCues(path: string) {
    const t = this.data.tracks[path];
    if (!t) return;
    t.cue = null;
    t.hotcues = Array(HOTCUES).fill(null);
    for (const d of [0, 1]) {
      if (this.loadedPath[d] === path) {
        for (let i = 0; i < HOTCUES; i++) ctl({ t: "hotCueClear", deck: d, idx: i });
      }
    }
    this.save();
    this.renderTable();
  }

  // ---------- playlist management ----------

  private async createPlaylist() {
    const name = await promptText("New tracklist", `Tracklist ${this.data.playlists.length + 1}`, "Create");
    if (!name) return;
    const pl = { id: newId(), name, paths: [] };
    this.data.playlists.push(pl);
    this.data.current = pl.id;
    this.save();
    this.render();
  }

  private async renamePlaylist(pl: Playlist) {
    const name = await promptText("Rename tracklist", pl.name, "Rename");
    if (!name) return;
    pl.name = name;
    this.save();
    this.render();
  }

  private duplicatePlaylist(pl: Playlist) {
    const copy = { id: newId(), name: `${pl.name} (copy)`, paths: [...pl.paths] };
    this.data.playlists.splice(this.data.playlists.indexOf(pl) + 1, 0, copy);
    this.save();
    this.render();
  }

  private async deletePlaylist(pl: Playlist) {
    if (!(await confirmBox(`Delete the tracklist “${pl.name}”? The music files are not touched.`, "Delete"))) return;
    this.data.playlists = this.data.playlists.filter((p) => p !== pl);
    if (this.data.current === pl.id) this.data.current = this.data.playlists[0]?.id ?? COLLECTION;
    this.save();
    this.render();
  }

  private removeFromPlaylist(path: string) {
    const pl = this.playlist();
    if (!pl) return;
    pl.paths = pl.paths.filter((p) => p !== path);
    this.save();
    this.render();
  }

  private async removeFromLibrary(path: string) {
    if (!(await confirmBox("Remove this track from the library and all tracklists? Its saved cues are deleted. The file itself is not touched.", "Remove"))) return;
    delete this.data.tracks[path];
    for (const p of this.data.playlists) p.paths = p.paths.filter((x) => x !== path);
    this.save();
    this.render();
  }

  /** Is (x, y) over the tracklist panel? Used for external file drops. */
  contains(target: Element | null) {
    return !!target && this.root.contains(target);
  }
}

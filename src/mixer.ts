// 2-channel mixer: trim, 3-band EQ, filter, headphone cue, faders, crossfader.
import { ctl } from "./api";
import { onSettingChange, setSetting, settings } from "./settings";
import { eqGain, el, Knob, knob, trimGain, vslider } from "./widgets";

const DECK_COLORS = ["var(--a)", "var(--b)"];
/** EQ knob → gain, honouring the "kill at minimum" setting (otherwise the floor is −26 dB). */
const eq = (v: number) => (settings.eqKill ? eqGain(v) : Math.max(0.05, eqGain(v)));

export class Mixer {
  private vu: HTMLElement[] = [];
  private cueBtns: HTMLButtonElement[] = [];
  private eqKnobs: Knob[][] = [[], []];
  private trims: Knob[] = [];
  private fxOn: HTMLButtonElement[] = [];
  private fxState = [false, false];
  /** Controller targets: name -> set from a 0..1 value. */
  private ctrls = new Map<string, (v: number) => void>();
  private pfl = [false, false];
  private curve = el("select");
  private faderVal = [1, 1];
  private reversed = false;
  xfader!: HTMLInputElement;
  /** Auto-mix button (main wires it up) and the master limiter light. */
  autoBtn = el("button", "small auto-btn", "AUTO ⇄");
  limLed = el("span", "lim-led", "LIM");
  /** Called when someone moves the crossfader by hand (cancels auto-mix). */
  onManualXfader: () => void = () => {};

  constructor(root: HTMLElement) {
    const strips = el("div", "strips");
    strips.append(this.strip(0), this.masterCol(), this.strip(1));
    const fx = el("div", "fx-row");
    fx.append(this.fxUnit(0), this.fxUnit(1));
    root.append(strips, fx, this.crossfader());
    onSettingChange((k) => {
      if (k === "eqKill") this.eqKnobs.forEach((ks, d) => ks.forEach((kn, band) => ctl({ t: "eq", deck: d, band, v: eq(kn.get()) })));
      if (k === "xfCurve") this.applyCurve();
    });
    this.applyCurve();
  }

  private strip(d: number) {
    const s = el("div", "strip");
    const c = DECK_COLORS[d];
    const band = (label: string, b: number) => {
      const k = knob({ label, value: 0.5, color: c, onChange: (v) => ctl({ t: "eq", deck: d, band: b, v: eq(v) }) });
      this.eqKnobs[d][b] = k;
      this.ctrls.set(`eq${b}:${d}`, (v) => k.set(v));
      return k.el;
    };
    const trim = knob({ label: "TRIM", value: 0.5, color: c, small: true, onChange: (v) => ctl({ t: "gain", deck: d, v: trimGain(v) }) });
    this.trims[d] = trim;
    this.ctrls.set(`trim:${d}`, (v) => trim.set(v));
    const filter = knob({ label: "FILTER", min: -1, max: 1, value: 0, color: "#ffd23f", onChange: (v) => ctl({ t: "filter", deck: d, v }) });
    this.ctrls.set(`filter:${d}`, (v) => filter.set(v * 2 - 1));
    s.append(
      trim.el,
      band("HI", 2),
      band("MID", 1),
      band("LOW", 0),
      filter.el,
    );
    const cue = el("button", "cue-btn", "CUE");
    cue.title = "Headphone cue";
    cue.addEventListener("click", () => this.togglePfl(d));
    this.cueBtns[d] = cue;

    const row = el("div", "fader-row");
    const fader = vslider(0, 1, 0.001, 1, true);
    fader.style.accentColor = c;
    fader.addEventListener("input", () => {
      this.faderVal[d] = Number(fader.value);
      ctl({ t: "fader", deck: d, v: Math.pow(Number(fader.value), 1.5) });
    });
    fader.addEventListener("dblclick", () => {
      fader.value = "1";
      this.faderVal[d] = 1;
      ctl({ t: "fader", deck: d, v: 1 });
    });
    this.ctrls.set(`fader:${d}`, (v) => {
      fader.value = String(v);
      this.faderVal[d] = v;
      ctl({ t: "fader", deck: d, v: Math.pow(v, 1.5) });
    });
    const vu = el("div", "meter v");
    this.vu[d] = vu;
    row.append(fader, vu);
    s.append(cue, row);
    return s;
  }

  /** Roughly how loud deck d is on the master, 0..1 (fader × crossfader side). */
  onAir(d: number) {
    let x = Number(this.xfader.value);
    if (this.reversed) x = 1 - x;
    const side = d === 0 ? 1 - x : x;
    return this.faderVal[d] * Math.min(1, side * 2);
  }

  /** Crossfader value that gives deck d alone. */
  xfaderFull(d: number) {
    return (d === 1) !== this.reversed ? 1 : 0;
  }

  getEq(d: number, band: number) {
    return this.eqKnobs[d][band].get();
  }

  setFaderIfDown(d: number) {
    if (this.faderVal[d] < 0.9) this.ctrls.get(`fader:${d}`)?.(1);
  }

  /** Set a channel trim in dB (auto-gain on load). */
  setTrimDb(d: number, db: number) {
    this.trims[d].set(0.5 + Math.max(-12, Math.min(12, db)) / 24);
  }

  /** Beat-synced effect for one channel: type, length in beats, amount, on/off. */
  private fxUnit(d: number) {
    const box = el("div", "fx");
    box.style.setProperty("--c", DECK_COLORS[d]);
    const kind = el("select");
    kind.title = "Effect";
    for (const [v, l] of [["echo", "Echo"], ["reverb", "Reverb"], ["flanger", "Flanger"], ["crush", "Crush"]]) kind.add(new Option(l, v));
    kind.addEventListener("change", () => {
      ctl({ t: "fxKind", deck: d, kind: kind.value });
      kind.blur();
    });
    const beats = el("select");
    beats.title = "Echo time / flanger sweep, in beats";
    for (const b of ["0.25", "0.5", "0.75", "1", "2", "4"]) beats.add(new Option(b === "0.25" ? "1/4" : b === "0.5" ? "1/2" : b === "0.75" ? "3/4" : b, b));
    beats.value = "0.5";
    beats.addEventListener("change", () => {
      ctl({ t: "fxBeats", deck: d, v: Number(beats.value) });
      beats.blur();
    });
    const amt = knob({ label: "FX", value: 0.5, max: 1, reset: 0.5, small: true, color: DECK_COLORS[d], onChange: (v) => ctl({ t: "fxAmount", deck: d, v }) });
    const on = el("button", "small fx-on", "ON");
    on.title = `Effect on/off for deck ${d === 0 ? "A" : "B"}`;
    on.addEventListener("click", () => this.toggleFx(d));
    this.fxOn[d] = on;
    // Defaults go to the engine (and the sticky list for audio restarts).
    ctl({ t: "fxKind", deck: d, kind: "echo" });
    ctl({ t: "fxBeats", deck: d, v: 0.5 });
    ctl({ t: "fxAmount", deck: d, v: 0.5 });
    this.ctrls.set(`fxAmount:${d}`, (v) => amt.set(v));
    box.append(kind, beats, amt.el, on);
    return box;
  }

  toggleFx(d: number, on = !this.fxState[d]) {
    this.fxState[d] = on;
    this.fxOn[d].classList.toggle("on", on);
    ctl({ t: "fxOn", deck: d, on });
  }

  isFx(d: number) {
    return this.fxState[d];
  }
  isPfl(d: number) {
    return this.pfl[d];
  }

  togglePfl(d: number) {
    this.pfl[d] = !this.pfl[d];
    this.cueBtns[d].classList.toggle("on", this.pfl[d]);
    ctl({ t: "pfl", deck: d, on: this.pfl[d] });
  }

  private masterCol() {
    const m = el("div", "master-col");
    m.append(
      knob({ label: "MASTER", value: 0.8, max: 1, reset: 0.8, onChange: (v) => ctl({ t: "master", v: v * 1.25 }) }).el,
      knob({ label: "PHONES", value: 0.8, max: 1, reset: 0.8, onChange: (v) => ctl({ t: "phones", v: v * 1.25 }) }).el,
      knob({ label: "CUE/MIX", value: 0, reset: 0, small: true, onChange: (v) => ctl({ t: "cueMix", v }) }).el,
      this.limLed,
    );
    this.limLed.title = "Master limiter is catching peaks (Settings → Mixer)";
    return m;
  }

  private crossfader() {
    const row = el("div", "xf");
    this.curve.title = "Crossfader curve";
    for (const [v, l] of [["smooth", "Smooth"], ["dipless", "Dipless"], ["scratch", "Scratch"]]) this.curve.add(new Option(l, v));
    this.curve.addEventListener("change", () => {
      setSetting("xfCurve", this.curve.value as typeof settings.xfCurve);
      this.curve.blur();
    });
    this.xfader = el("input");
    this.xfader.type = "range";
    this.xfader.min = "0";
    this.xfader.max = "1";
    this.xfader.step = "0.001";
    this.xfader.value = "0.5";
    this.xfader.addEventListener("input", () => {
      this.onManualXfader();
      ctl({ t: "xfader", v: Number(this.xfader.value) });
    });
    this.xfader.addEventListener("dblclick", () => this.setXfader(0.5));
    this.xfader.addEventListener("pointerup", () => this.xfader.blur());
    const rev = el("button", "small rev", "REV");
    rev.title = "Reverse crossfader (hamster)";
    rev.addEventListener("click", () => {
      this.reversed = !this.reversed;
      rev.classList.toggle("on", this.reversed);
      ctl({ t: "xfReverse", on: this.reversed });
    });
    this.autoBtn.title = "Auto-mix: beat-matched blend into the other deck, with a bass swap (length in Settings → Smart). Moving the crossfader cancels it.";
    row.append(this.curve, this.xfader, rev, this.autoBtn);
    return row;
  }

  private applyCurve() {
    this.curve.value = settings.xfCurve;
    ctl({ t: "xfCurve", curve: settings.xfCurve });
  }

  /** Set a control from a controller (v = 0..1). Names: eq0..2, trim, filter, fader, fxAmount; xfader. */
  midiSet(name: string, deck: number, v: number) {
    if (name === "xfader") this.setXfader(v);
    else this.ctrls.get(`${name}:${deck}`)?.(v);
  }

  setXfader(v: number, auto = false) {
    if (!auto) this.onManualXfader();
    this.xfader.value = String(v);
    ctl({ t: "xfader", v });
  }

  limiting(db: number) {
    this.limLed.classList.toggle("on", db < -0.5);
  }

  meters(levels: [number, number]) {
    levels.forEach((l, d) => this.vu[d].style.setProperty("--v", `${Math.min(100, l * 100)}%`));
  }
}

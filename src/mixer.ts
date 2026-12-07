// 2-channel mixer: trim, 3-band EQ, filter, headphone cue, faders, crossfader.
import { ctl } from "./api";
import { eqGain, el, knob, trimGain, vslider } from "./widgets";

const DECK_COLORS = ["#2fd6c3", "#ff9f2e"];

export class Mixer {
  private vu: HTMLElement[] = [];
  private cueBtns: HTMLButtonElement[] = [];
  private pfl = [false, false];
  xfader!: HTMLInputElement;

  constructor(root: HTMLElement) {
    const strips = el("div", "strips");
    strips.append(this.strip(0), this.masterCol(), this.strip(1));
    root.append(strips, this.crossfader());
  }

  private strip(d: number) {
    const s = el("div", "strip");
    const c = DECK_COLORS[d];
    s.append(
      knob({ label: "TRIM", value: 0.5, color: c, small: true, onChange: (v) => ctl({ t: "gain", deck: d, v: trimGain(v) }) }).el,
      knob({ label: "HI", value: 0.5, color: c, onChange: (v) => ctl({ t: "eq", deck: d, band: 2, v: eqGain(v) }) }).el,
      knob({ label: "MID", value: 0.5, color: c, onChange: (v) => ctl({ t: "eq", deck: d, band: 1, v: eqGain(v) }) }).el,
      knob({ label: "LOW", value: 0.5, color: c, onChange: (v) => ctl({ t: "eq", deck: d, band: 0, v: eqGain(v) }) }).el,
      knob({ label: "FILTER", min: -1, max: 1, value: 0, color: "#ffd23f", onChange: (v) => ctl({ t: "filter", deck: d, v }) }).el,
    );
    const cue = el("button", "cue-btn", "CUE");
    cue.title = "Headphone cue";
    cue.addEventListener("click", () => this.togglePfl(d));
    this.cueBtns[d] = cue;

    const row = el("div", "fader-row");
    const fader = vslider(0, 1, 0.001, 1, true);
    fader.style.accentColor = c;
    fader.addEventListener("input", () => ctl({ t: "fader", deck: d, v: Math.pow(Number(fader.value), 1.5) }));
    const vu = el("div", "meter v");
    this.vu[d] = vu;
    row.append(fader, vu);
    s.append(cue, row);
    return s;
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
    );
    return m;
  }

  private crossfader() {
    const row = el("div", "xf");
    const curve = el("select");
    curve.title = "Crossfader curve";
    for (const [v, l] of [["smooth", "Smooth"], ["dipless", "Dipless"], ["scratch", "Scratch"]]) curve.add(new Option(l, v));
    curve.addEventListener("change", () => {
      ctl({ t: "xfCurve", curve: curve.value });
      curve.blur();
    });
    this.xfader = el("input");
    this.xfader.type = "range";
    this.xfader.min = "0";
    this.xfader.max = "1";
    this.xfader.step = "0.001";
    this.xfader.value = "0.5";
    this.xfader.addEventListener("input", () => ctl({ t: "xfader", v: Number(this.xfader.value) }));
    this.xfader.addEventListener("dblclick", () => this.setXfader(0.5));
    this.xfader.addEventListener("pointerup", () => this.xfader.blur());
    const rev = el("button", "small rev", "REV");
    rev.title = "Reverse crossfader (hamster)";
    let reversed = false;
    rev.addEventListener("click", () => {
      reversed = !reversed;
      rev.classList.toggle("on", reversed);
      ctl({ t: "xfReverse", on: reversed });
    });
    row.append(curve, this.xfader, rev);
    return row;
  }

  setXfader(v: number) {
    this.xfader.value = String(v);
    ctl({ t: "xfader", v });
  }

  meters(levels: [number, number]) {
    levels.forEach((l, d) => this.vu[d].style.setProperty("--v", `${Math.min(100, l * 100)}%`));
  }
}

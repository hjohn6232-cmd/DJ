// Reusable controls: rotary knob and helpers.

export interface KnobOpts {
  label: string;
  min?: number;
  max?: number;
  value?: number;
  /** Value restored on double-click. */
  reset?: number;
  color?: string;
  small?: boolean;
  onChange: (v: number) => void;
}

export interface Knob {
  el: HTMLElement;
  set(v: number, emit?: boolean): void;
  get(): number;
}

export function knob(o: KnobOpts): Knob {
  const min = o.min ?? 0;
  const max = o.max ?? 1;
  const reset = o.reset ?? o.value ?? (min + max) / 2;
  let value = o.value ?? reset;

  const wrap = el("div", "knob-wrap");
  const k = el("div", "knob" + (o.small ? " small" : ""));
  if (o.color) k.style.setProperty("--kc", o.color);
  const lbl = el("span");
  lbl.textContent = o.label;
  wrap.append(k, lbl);

  const render = () => {
    const f = (value - min) / (max - min);
    k.style.setProperty("--r", `${-135 + f * 270}deg`);
  };
  const set = (v: number, emit = true) => {
    v = Math.min(max, Math.max(min, v));
    // Snap to the reset value (centre detent) when close.
    if (Math.abs(v - reset) < (max - min) * 0.015) v = reset;
    if (v === value) return;
    value = v;
    render();
    if (emit) o.onChange(v);
  };

  let lastY = 0;
  k.addEventListener("pointerdown", (e) => {
    k.setPointerCapture(e.pointerId);
    lastY = e.clientY;
  });
  k.addEventListener("pointermove", (e) => {
    if (!k.hasPointerCapture(e.pointerId)) return;
    const dy = lastY - e.clientY;
    lastY = e.clientY;
    set(value + ((max - min) * dy) / (e.shiftKey ? 600 : 160));
  });
  k.addEventListener("dblclick", () => set(reset));
  k.addEventListener("wheel", (e) => {
    e.preventDefault();
    set(value - (Math.sign(e.deltaY) * (max - min)) / 40);
  });

  render();
  return { el: wrap, set, get: () => value };
}

export function el<K extends keyof HTMLElementTagNameMap>(tag: K, cls = "", text = ""): HTMLElementTagNameMap[K] {
  const e = document.createElement(tag);
  if (cls) e.className = cls;
  if (text) e.textContent = text;
  return e;
}

/** Vertical range slider. `up` = minimum at the bottom (channel faders). */
export function vslider(min: number, max: number, step: number, value: number, up: boolean): HTMLInputElement {
  const s = el("input", "vert" + (up ? " up" : ""));
  s.type = "range";
  s.min = String(min);
  s.max = String(max);
  s.step = String(step);
  s.value = String(value);
  // Keep keyboard shortcuts working after the slider is clicked.
  s.addEventListener("pointerup", () => s.blur());
  return s;
}

/** Map a 0..1 EQ knob (0.5 = unity) to linear gain: 0 = kill, 1 = +6 dB. */
export const eqGain = (v: number) => (v < 0.5 ? Math.pow(v / 0.5, 2) : 1 + (v - 0.5) * 2);
/** Map a 0..1 trim knob (0.5 = unity) to ±12 dB. */
export const trimGain = (v: number) => Math.pow(10, ((v - 0.5) * 24) / 20);

/** Size a canvas to its CSS box at device resolution. Returns true if resized. */
export function fitCanvas(c: HTMLCanvasElement): boolean {
  const dpr = window.devicePixelRatio || 1;
  const w = Math.max(1, Math.round(c.clientWidth * dpr));
  const h = Math.max(1, Math.round(c.clientHeight * dpr));
  if (c.width !== w || c.height !== h) {
    c.width = w;
    c.height = h;
    return true;
  }
  return false;
}

export const fmtTime = (s: number) => {
  s = Math.max(0, s);
  const m = Math.floor(s / 60);
  const sec = Math.floor(s % 60);
  const t = Math.floor((s % 1) * 10);
  return `${m}:${String(sec).padStart(2, "0")}.${t}`;
};

// ---------- menus & prompts ----------

export type MenuItem = { label: string; action: () => void; selected?: boolean; danger?: boolean } | "-";

/** Small context menu at the pointer. Closes on any outside click or Escape. */
export function showMenu(x: number, y: number, items: MenuItem[]) {
  document.querySelector(".menu")?.remove();
  const m = el("div", "menu");
  for (const it of items) {
    if (it === "-") {
      m.append(el("hr"));
      continue;
    }
    const d = el("div", (it.selected ? "sel " : "") + (it.danger ? "danger" : ""), it.label);
    d.addEventListener("click", () => {
      m.remove();
      it.action();
    });
    m.append(d);
  }
  document.body.append(m);
  const r = m.getBoundingClientRect();
  m.style.left = `${Math.max(4, Math.min(x, innerWidth - r.width - 4))}px`;
  m.style.top = `${Math.max(4, Math.min(y, innerHeight - r.height - 4))}px`;
  const close = (e: Event) => {
    if (e instanceof KeyboardEvent && e.key !== "Escape") return;
    if (e instanceof PointerEvent && m.contains(e.target as Node)) return;
    m.remove();
    removeEventListener("pointerdown", close, true);
    removeEventListener("keydown", close, true);
  };
  setTimeout(() => {
    addEventListener("pointerdown", close, true);
    addEventListener("keydown", close, true);
  });
}

/** Ask for a line of text in a small modal. Resolves null if cancelled. */
export function promptText(title: string, value = "", okLabel = "OK"): Promise<string | null> {
  return new Promise((resolve) => {
    const d = el("dialog", "prompt");
    const f = el("form");
    f.method = "dialog";
    const h = el("h2", "", title);
    const input = el("input", "text");
    input.value = value;
    input.maxLength = 80;
    const menu = el("menu");
    const cancel = el("button", "ghost", "Cancel");
    cancel.value = "cancel";
    cancel.type = "button";
    cancel.addEventListener("click", () => d.close("cancel"));
    const ok = el("button", "", okLabel);
    ok.value = "ok";
    menu.append(cancel, ok);
    f.append(h, input, menu);
    d.append(f);
    document.body.append(d);
    d.addEventListener("close", () => {
      const v = input.value.trim();
      d.remove();
      resolve(d.returnValue === "ok" && v ? v : null);
    });
    d.showModal();
    input.select();
  });
}

/** Yes/no confirmation using the native dialog. */
export async function confirmBox(message: string, okLabel = "OK"): Promise<boolean> {
  const { ask } = await import("@tauri-apps/plugin-dialog");
  return ask(message, { title: "OpenDeck", kind: "warning", okLabel, cancelLabel: "Cancel" });
}

// Phrase-aware auto-mix timing: pure, no app imports, so it can be tested on its own.

/** What the planner needs to know about one deck (times in track seconds). */
export interface PlanDeck {
  pos: number;
  /** Beat grid: track BPM (before the pitch fader) and the first beat. */
  bpm: number;
  firstBeat: number;
  duration: number;
  phrases: [number, string][];
}
export interface TransitionPlan {
  /** Outgoing track time at which the incoming track starts and the blend begins. */
  startA: number;
  /** Incoming track time to start from (a phrase line), or null to leave it where it is. */
  seekB: number | null;
  /** Blend length in bars. */
  bars: number;
  /** Why the start was chosen, for the toast. */
  reason: "outro" | "phrase" | "bar";
}

const PHRASE = 32; // beats in an 8-bar phrase

/**
 * Plan a phrase-aware transition: the incoming track starts on one of its own
 * phrase lines exactly when the outgoing one reaches a phrase line (its Outro if
 * one is ahead), and the blend is sized so the incoming drop lands as it ends.
 */
export function planTransition(a: PlanDeck, b: PlanDeck, mode: "outro" | "phrase" | "bar", bars: number, bPlaying = false): TransitionPlan {
  const beatA = 60 / a.bpm;
  const beatsNow = (a.pos - a.firstBeat) / beatA;
  // Leave at least 2 beats to get ready; never start on a line that has already gone by.
  const nextLine = (every: number) => {
    let k = Math.ceil((beatsNow + 2) / every);
    if (k * every < 0) k = 0;
    return a.firstBeat + k * every * beatA;
  };
  let reason: TransitionPlan["reason"] = mode;
  let startA: number;
  if (mode === "bar") {
    startA = nextLine(4);
  } else {
    startA = nextLine(PHRASE);
    if (mode === "outro") {
      const outro = a.phrases.find(([t, l]) => l === "Outro" && t >= startA - 1e-6);
      if (outro) startA = outro[0];
      else reason = "phrase";
    }
  }

  // Incoming: back to the nearest phrase line of its own grid (usually the intro).
  let seekB: number | null = null;
  let blend = bars;
  if (!bPlaying && b.bpm > 0 && mode !== "bar") {
    const beatB = 60 / b.bpm;
    const k = Math.max(0, Math.round((b.pos - b.firstBeat) / beatB / PHRASE));
    seekB = b.firstBeat + k * PHRASE * beatB;
    // Land the incoming drop on the end of the blend when the intro is a usable length.
    const drop = b.phrases.find(([t, l]) => l === "Drop" && t > seekB! + 1e-6);
    if (drop) {
      const introBars = Math.round((drop[0] - seekB) / beatB / 4);
      if (introBars >= 8 && introBars <= 32) blend = introBars;
    }
  }
  // The blend must finish before the outgoing track runs out (4-bar steps, at least 4).
  const barsLeft = Math.floor((a.duration - startA) / (4 * beatA) / 4) * 4;
  blend = Math.max(4, Math.min(blend, barsLeft));
  return { startA, seekB, bars: blend, reason };
}

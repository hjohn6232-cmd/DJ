// Auto-mix planner checks: `npm test` (plain Node, no test framework).
import { planTransition } from "../src/transition.ts";
import assert from "node:assert/strict";
// 120 BPM: beat 0.5 s, bar 2 s, phrase 16 s. Track A: 5 min, outro at 256 s.
const A = { pos: 100, bpm: 120, firstBeat: 0, duration: 300, phrases: [[0, "Intro"], [32, "Drop"], [256, "Outro"]] as [number, string][] };
// Track B: first beat at 0.4 s, drop 16 bars (32 s) after the intro, cued at 0.
const B = { pos: 0, bpm: 125, firstBeat: 0.4, duration: 300, phrases: [[0.4, "Intro"], [0.4 + 64 * 0.48, "Drop"]] as [number, string][] };

let p = planTransition(A, B, "outro", 16);
assert.equal(p.startA, 256); assert.equal(p.reason, "outro");
assert.equal(p.seekB, 0.4); assert.equal(p.bars, 16);           // drop 64 beats in = 16 bars
console.log("outro", p);

p = planTransition(A, B, "phrase", 16);
assert.equal(p.startA, 112);                                      // next 16 s line after 100+1 s lead
console.log("phrase", p);

p = planTransition({ ...A, pos: 111.5 }, B, "phrase", 16);
assert.equal(p.startA, 128, "too close to 112 (<2 beats) -> next line");

p = planTransition(A, B, "bar", 16);
assert.equal(p.startA, 102); assert.equal(p.seekB, null); assert.equal(p.bars, 16);

// Past the outro: falls back to next phrase; blend capped by the track end (300-272=28 s = 14 bars -> 12).
p = planTransition({ ...A, pos: 260 }, B, "outro", 16);
assert.equal(p.reason, "phrase"); assert.equal(p.startA, 272); assert.equal(p.bars, 12);

// B mid-track at 50 s snaps to its nearest phrase line (phrase = 15.36 s): k=round(49.6/15.36)=3.
p = planTransition(A, { ...B, pos: 50 }, "outro", 16);
assert.ok(Math.abs(p.seekB! - (0.4 + 3 * 15.36)) < 1e-9); assert.equal(p.bars, 16, "no drop ahead -> setting length");

// Drop 40 bars after the intro: too long, use the setting length.
p = planTransition(A, { ...B, phrases: [[0.4, "Intro"], [0.4 + 160 * 0.48, "Drop"]] }, "outro", 8);
assert.equal(p.bars, 8);
// B already playing: no seek.
assert.equal(planTransition(A, B, "outro", 16, true).seekB, null);
console.log("all planner checks pass");

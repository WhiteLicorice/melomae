import assert from "node:assert/strict";
import { test } from "node:test";
import {
  GOLDEN_LIMITS,
  comparePcm,
  goldenComparePasses,
} from "./linux-packages.mjs";

function pattern(frames, kind) {
  const samples = new Int16Array(frames * 2);
  for (let i = 0; i < frames; i++) {
    const t = i / 44100;
    for (let channel = 0; channel < 2; channel++) {
      let value;
      if (kind === "music") {
        value = Math.round(
          9000 * Math.sin(2 * Math.PI * 440 * t) +
            5000 * Math.sin(2 * Math.PI * 3300 * t + channel) +
            2500 * Math.sin(2 * Math.PI * 9000 * t),
        );
      } else if (kind === "input") {
        value = Math.round(8000 * Math.sin(2 * Math.PI * 220 * t));
      } else if (kind === "tone") {
        value = Math.round(6000 * Math.sin(2 * Math.PI * 8000 * t));
      } else {
        value = 0;
      }
      samples[i * 2 + channel] = value;
    }
  }
  return samples;
}

const FRAMES = 44100 * 5;
const golden = pattern(FRAMES, "music");

test("the correct restore passes the golden compare", () => {
  const restored = pattern(FRAMES, "music");
  for (let i = 0; i < restored.length; i += 97) restored[i] += 2;
  const result = comparePcm(restored, golden, FRAMES);
  assert.equal(goldenComparePasses(result), true, JSON.stringify(result));
});

test("white noise misses the golden compare by a wide margin", () => {
  let seed = 42;
  const noise = new Int16Array(FRAMES * 2);
  for (let i = 0; i < noise.length; i++) {
    seed = (seed * 1103515245 + 12345) % 2147483648;
    noise[i] = (seed % 14219) - 7109;
  }
  const result = comparePcm(noise, golden, FRAMES);
  assert.equal(goldenComparePasses(result), false, JSON.stringify(result));
  assert.ok(result.rmse > 10 * GOLDEN_LIMITS.rmse, JSON.stringify(result));
});

test("a pure high tone misses the golden compare by a wide margin", () => {
  const result = comparePcm(pattern(FRAMES, "tone"), golden, FRAMES);
  assert.equal(goldenComparePasses(result), false, JSON.stringify(result));
  assert.ok(result.rmse > 10 * GOLDEN_LIMITS.rmse, JSON.stringify(result));
});

test("a copy of the input misses the golden compare by a wide margin", () => {
  const result = comparePcm(pattern(FRAMES, "input"), golden, FRAMES);
  assert.equal(goldenComparePasses(result), false, JSON.stringify(result));
  assert.ok(result.rmse > 10 * GOLDEN_LIMITS.rmse, JSON.stringify(result));
});

test("an output shifted by one frame misses the golden compare", () => {
  const restored = pattern(FRAMES + 1, "music");
  const shifted = restored.slice(2);
  const result = comparePcm(shifted, golden, FRAMES);
  assert.equal(goldenComparePasses(result), false, JSON.stringify(result));
  assert.ok(result.maxAbs > 10 * GOLDEN_LIMITS.maxAbs, JSON.stringify(result));
});

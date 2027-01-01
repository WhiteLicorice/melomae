// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
import { beforeEach, describe, expect, it, vi } from "vitest";

import type { JobView } from "../../bindings";

const normalizeSpy = vi.hoisted(() => vi.fn());

vi.mock("../restore/triageModel", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../restore/triageModel")>();
  return {
    ...actual,
    normalizePathKey: (path: string) => {
      normalizeSpy(path);
      return actual.normalizePathKey(path);
    },
  };
});

import { deriveQueueItems } from "./queueModel";

function makeJob(id: number): JobView {
  return {
    id,
    inputPath: `D:\\Music\\song-${id}.mp3`,
    outputPath: `D:\\Out\\song-${id}.flac`,
    outputFormat: "flac",
    restoreEnabled: true,
    state: "done",
    error: null,
    createdAt: id,
    verdict: "restore",
    settings: null,
    provenance: null,
    skipReason: null,
    unsupportedFields: [],
    clamped: 0,
  } as JobView;
}

describe("queueModel path key cost", () => {
  beforeEach(() => {
    normalizeSpy.mockClear();
  });

  it("computes each row path key once for a set of rows and not at each progress event", () => {
    const jobs = Array.from({ length: 100 }, (_, index) => makeJob(index + 1));
    const base = {
      jobs,
      triageByPath: new Map(),
      etaByJob: new Map(),
      outcomesByJob: new Map(),
      appDevice: null,
      stalledJobIds: new Set<number>(),
    };
    expect(deriveQueueItems({ ...base, streams: {}, nowMs: 1000 }).items).toHaveLength(100);
    const afterFirst = normalizeSpy.mock.calls.length;
    expect(afterFirst).toBeGreaterThan(0);

    // Progress events change streams and the display clock, not the rows.
    deriveQueueItems({ ...base, streams: {}, nowMs: 2000 });
    deriveQueueItems({ ...base, streams: {}, nowMs: 3000 });
    expect(normalizeSpy).toHaveBeenCalledTimes(afterFirst);

    // A new set of row objects computes their path keys once more.
    const newJobs = jobs.map((job) => ({ ...job }));
    deriveQueueItems({ ...base, jobs: newJobs, streams: {}, nowMs: 4000 });
    expect(normalizeSpy.mock.calls.length).toBeGreaterThan(afterFirst);
  });
});

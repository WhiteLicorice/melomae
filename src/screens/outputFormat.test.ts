// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
import { describe, expect, it } from "vitest";

import {
  bitrateChoiceAriaLabel,
  bitrateChoiceLabel,
  formatWithBitrate,
} from "./outputFormat";

describe("outputFormat labels", () => {
  it("marks Ogg Vorbis bitrates as approximate and keeps MP3 and Opus exact", () => {
    expect(bitrateChoiceLabel("ogg", 128)).toBe("~128");
    expect(bitrateChoiceLabel("ogg", 500)).toBe("~500");
    expect(bitrateChoiceAriaLabel("ogg", 500)).toBe("about 500 kb/s");
    expect(bitrateChoiceLabel("mp3", 320)).toBe("320");
    expect(bitrateChoiceLabel("opus", 256)).toBe("256");
    expect(bitrateChoiceAriaLabel("mp3", 320)).toBeUndefined();
    expect(bitrateChoiceAriaLabel("opus", 256)).toBeUndefined();
    expect(formatWithBitrate("ogg", 500)).toBe("Ogg ~500");
    expect(formatWithBitrate("mp3", 320)).toBe("MP3 320");
    expect(formatWithBitrate("opus", 256)).toBe("Opus 256");
  });
});

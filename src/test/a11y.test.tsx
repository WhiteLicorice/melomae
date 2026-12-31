// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
import { cleanup, render } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";

import { JSDOM_UNCHECKED_RULES, scanScreen } from "./a11y";

describe("scanScreen component accessibility gate", () => {
  afterEach(() => {
    cleanup();
  });

  it("passes clean markup inside a landmark", async () => {
    render(
      <main>
        <h1>Clean screen</h1>
        <button type="button">Save</button>
        <img src="cover.png" alt="Album cover" />
      </main>,
    );

    await expect(scanScreen(document.body)).resolves.toBeUndefined();
  });

  it("fails a button with no accessible name and prints the rule, element, and reason", async () => {
    render(
      <main>
        <button type="button" />
      </main>,
    );

    const error = await scanScreen(document.body).catch((caught: unknown) => caught);
    expect(error).toBeInstanceOf(Error);
    const message = (error as Error).message;
    expect(message).toMatch(/button-name/);
    expect(message).toMatch(/<button/);
    expect(message).toMatch(/Fix any of the following/);
  });

  it("fails an image with no text alternative for its own reason", async () => {
    render(
      <main>
        <img src="cover.png" />
      </main>,
    );

    await expect(scanScreen(document.body)).rejects.toThrow(/image-alt/);
  });

  it("fails two main landmarks for its own reason", async () => {
    render(
      <>
        <main>First</main>
        <main>Second</main>
      </>,
    );

    await expect(scanScreen(document.body)).rejects.toThrow(/landmark-no-duplicate-main/);
  });

  it("fails an invalid role for its own reason", async () => {
    render(
      <main>
        <div role="bogus-role">Click</div>
      </main>,
    );

    await expect(scanScreen(document.body)).rejects.toThrow(/aria-roles/);
  });

  it("fails an empty page", async () => {
    await expect(scanScreen(document.body)).rejects.toThrow(/empty/i);
  });

  it("fails a full-page scan when no main landmark is present", async () => {
    render(
      <div>
        <h1>No main landmark</h1>
        <button type="button">Save</button>
      </div>,
    );

    await expect(scanScreen(document.body)).rejects.toThrow(/landmark-one-main/);
  });

  it("allows a fragment scan without a main landmark when requested explicitly", async () => {
    render(
      <div>
        <h1>Fragment</h1>
        <button type="button">Save</button>
      </div>,
    );

    await expect(
      scanScreen(document.body, { requireMainLandmark: false }),
    ).resolves.toBeUndefined();
  });

  it("declares the layout rules that jsdom cannot check and leaves them to the E2E scan", () => {
    expect(JSDOM_UNCHECKED_RULES).toEqual(["color-contrast", "target-size"]);
  });

  it("does not check contrast in jsdom because layout is unavailable", async () => {
    render(
      <main>
        <p style={{ color: "#000000", backgroundColor: "#000000" }}>Low contrast</p>
      </main>,
    );

    await expect(scanScreen(document.body)).resolves.toBeUndefined();
  });
});

import { describe, expect, it } from "vitest";

import {
  assertAxeGate,
  assertNonEmptyPage,
  formatAxeViolations,
  isAxeGateViolation,
// @ts-expect-error plain ESM helper module with no .d.ts file
} from "./e2e/axe-scan.mjs";

describe("E2E axe gate", () => {
  it("fails serious and critical findings with rule, element, and reason", () => {
    const results = {
      violations: [
        {
          id: "button-name",
          impact: "critical",
          help: "Buttons must have discernible text",
          description: "Ensure buttons have discernible text",
          nodes: [
            {
              target: ["#save"],
              html: "<button id=\"save\"></button>",
              failureSummary: "Fix any of the following:\n  Element has no inner text",
            },
          ],
        },
      ],
    };

    expect(() => assertAxeGate("probe", results)).toThrow(/button-name/);
    expect(() => assertAxeGate("probe", results)).toThrow(/<button id="save">/);
    expect(() => assertAxeGate("probe", results)).toThrow(/Fix any of the following/);
  });

  it("fails duplicate main landmarks and ignores unrelated moderate findings", () => {
    expect(
      isAxeGateViolation({ id: "landmark-no-duplicate-main", impact: "moderate" }),
    ).toBe(true);
    expect(isAxeGateViolation({ id: "landmark-one-main", impact: "moderate" })).toBe(true);
    expect(isAxeGateViolation({ id: "region", impact: "moderate" })).toBe(false);
    expect(isAxeGateViolation({ id: "color-contrast", impact: "serious" })).toBe(true);

    expect(() =>
      assertAxeGate("two mains", {
        violations: [{ id: "landmark-no-duplicate-main", impact: "moderate", nodes: [] }],
      }),
    ).toThrow(/landmark-no-duplicate-main/);
    expect(() =>
      assertAxeGate("clean", {
        violations: [{ id: "region", impact: "moderate", nodes: [] }],
      }),
    ).not.toThrow();
  });

  it("formats a contrast violation with its own rule", () => {
    const text = formatAxeViolations([
      {
        id: "color-contrast",
        impact: "serious",
        help: "Elements must meet minimum color contrast ratio thresholds",
        nodes: [
          {
            target: [".probe"],
            html: "<p class=\"probe\">Contrast probe</p>",
            failureSummary: "Fix any of the following: Element has insufficient color contrast",
          },
        ],
      },
    ]);
    expect(text).toMatch(/color-contrast/);
    expect(text).toMatch(/Contrast probe/);
    expect(text).toMatch(/insufficient color contrast/);
  });

  it("fails an invalid role violation with its own rule", () => {
    expect(() =>
      assertAxeGate("role probe", {
        violations: [
          {
            id: "aria-roles",
            impact: "critical",
            help: "ARIA roles used must conform to valid values",
            nodes: [
              {
                target: ["#role-probe"],
                html: "<div id=\"role-probe\" role=\"bogus-role\">Role</div>",
                failureSummary: "Fix all of the following: Role must be one of the valid ARIA roles",
              },
            ],
          },
        ],
      }),
    ).toThrow(/aria-roles/);
  });

  it("fails an empty page", () => {
    expect(() => assertNonEmptyPage("empty", { textLength: 0, elementCount: 0 })).toThrow(/empty/i);
    expect(() => assertNonEmptyPage("blank whitespace", { textLength: 0, elementCount: 0 })).toThrow(
      /empty/i,
    );
    expect(() => assertNonEmptyPage("has content", { textLength: 5, elementCount: 1 })).not.toThrow();
  });
});

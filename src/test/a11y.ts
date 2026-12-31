// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
import axe from "axe-core";

/**
 * Rules that need real layout and rendered pixels. jsdom has neither, so the
 * component scan disables them and the E2E scan checks them in the built app.
 */
export const JSDOM_UNCHECKED_RULES = ["color-contrast", "target-size"] as const;

const GATE_IMPACTS = new Set(["serious", "critical"]);

export function isGateViolation(result: axe.Result): boolean {
  if (typeof result.impact === "string" && GATE_IMPACTS.has(result.impact)) {
    return true;
  }
  return result.id.startsWith("landmark-");
}

export function formatViolations(violations: axe.Result[]): string {
  return violations
    .map((violation) => {
      const lines = [
        `Rule: ${violation.id} (${violation.impact ?? "unknown"}) - ${violation.help}`,
      ];
      for (const node of violation.nodes) {
        const target = node.target
          .map((part) => (Array.isArray(part) ? part.join(" ") : String(part)))
          .join(" ");
        const reason = (node.failureSummary ?? violation.description)
          .replace(/\s+/g, " ")
          .trim();
        lines.push(`  Element: ${target} | ${node.html}`);
        lines.push(`  Reason: ${reason}`);
      }
      return lines.join("\n");
    })
    .join("\n");
}

const INTERACTIVE_OR_CONTENT_SELECTOR =
  "button, a, input, select, textarea, img, svg, h1, h2, h3, [role]";

export interface ScanScreenOptions {
  /**
   * Fail when the scanned container does not hold at least one main landmark.
   * Keep true for full-page scans; pass false only for isolated fragments.
   */
  requireMainLandmark?: boolean;
}

/**
 * One-line accessibility scan for a screen test. Fails on an empty page, on a
 * missing main landmark for full-page scans, on serious and critical findings,
 * and on landmark structure findings. Prints the rule, element, and reason for
 * each failure.
 */
export async function scanScreen(
  container: Element = document.body,
  options: ScanScreenOptions = {},
): Promise<void> {
  const { requireMainLandmark = true } = options;
  const textLength = (container.textContent ?? "").trim().length;
  const elementCount = container.querySelectorAll(
    INTERACTIVE_OR_CONTENT_SELECTOR,
  ).length;
  if (textLength === 0 && elementCount === 0) {
    throw new Error(
      "Accessibility scan failed: page is empty (no visible text or semantic elements).",
    );
  }
  if (requireMainLandmark) {
    const mainCount = container.querySelectorAll('main, [role="main"]').length;
    if (mainCount === 0) {
      throw new Error(
        "Accessibility scan failed:\nRule: landmark-one-main (moderate) - Document should have one main landmark\n  Element: document.body\n  Reason: Found 0 main landmarks in a full-page scan.",
      );
    }
  }
  const results = await axe.run(container, {
    rules: {
      "color-contrast": { enabled: false },
      "target-size": { enabled: false },
    },
  });
  const violations = results.violations.filter(isGateViolation);
  if (violations.length > 0) {
    throw new Error(
      `Accessibility scan failed with ${violations.length} violation(s):\n${formatViolations(violations)}`,
    );
  }
}

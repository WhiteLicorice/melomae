import { readFileSync } from "node:fs";
import { createRequire } from "node:module";

const require = createRequire(import.meta.url);
const AXE_SOURCE = readFileSync(require.resolve("axe-core/axe.min.js"), "utf8");

const GATE_IMPACTS = new Set(["serious", "critical"]);

export function isAxeGateViolation(violation) {
  if (typeof violation?.impact === "string" && GATE_IMPACTS.has(violation.impact)) {
    return true;
  }
  return String(violation?.id ?? "").startsWith("landmark-");
}

export function formatAxeViolations(violations) {
  return violations
    .map((violation) => {
      const lines = [
        `Rule: ${violation.id} (${violation.impact ?? "unknown"}) - ${violation.help ?? ""}`,
      ];
      for (const node of violation.nodes ?? []) {
        const target = (node.target ?? [])
          .map((part) => (Array.isArray(part) ? part.join(" ") : String(part)))
          .join(" ");
        const reason = String(node.failureSummary ?? violation.description ?? "")
          .replace(/\s+/g, " ")
          .trim();
        lines.push(`  Element: ${target} | ${node.html ?? ""}`);
        lines.push(`  Reason: ${reason}`);
      }
      return lines.join("\n");
    })
    .join("\n");
}

export function assertNonEmptyPage(label, snapshot) {
  const textLength = Number(snapshot?.textLength ?? 0);
  const elementCount = Number(snapshot?.elementCount ?? 0);
  if (textLength === 0 && elementCount === 0) {
    throw new Error(
      `Accessibility scan failed for ${label}: page is empty (no visible text or semantic elements).`,
    );
  }
}

export function assertAxeGate(label, results) {
  const violations = (results?.violations ?? []).filter(isAxeGateViolation);
  if (violations.length > 0) {
    throw new Error(
      `Accessibility scan failed for ${label} with ${violations.length} violation(s):\n${formatAxeViolations(violations)}`,
    );
  }
}

export async function injectAxe(browser) {
  const present = await browser.execute(() => typeof window.axe !== "undefined");
  if (!present) {
    await browser.execute(AXE_SOURCE);
  }
}

export async function scanPageAxe(browser, label) {
  const snapshot = await browser.execute(() => {
    const body = document.body;
    if (!body) {
      return { textLength: 0, elementCount: 0 };
    }
    return {
      textLength: (body.innerText ?? body.textContent ?? "").trim().length,
      elementCount: body.querySelectorAll(
        "button, a, input, select, textarea, img, svg, h1, h2, h3, [role]",
      ).length,
    };
  });
  assertNonEmptyPage(label, snapshot);
  await injectAxe(browser);
  await browser.execute(() => {
    window.__melomaeAxeResults = null;
    window.__melomaeAxeError = null;
    window.axe.run(
      document,
      { rules: { "target-size": { enabled: true } } },
      (error, results) => {
        if (error) {
          window.__melomaeAxeError = String(error);
        } else {
          window.__melomaeAxeResults = results;
        }
      },
    );
  });
  await browser.waitUntil(
    async () =>
      await browser.execute(
        () =>
          window.__melomaeAxeResults !== null ||
          window.__melomaeAxeError !== null,
      ),
    { timeout: 30000, timeoutMsg: `axe did not finish for ${label}` },
  );
  const payload = await browser.execute(() => ({
    results: window.__melomaeAxeResults,
    error: window.__melomaeAxeError,
  }));
  if (payload.error) {
    throw new Error(`axe failed for ${label}: ${payload.error}`);
  }
  const results = payload.results;
  assertAxeGate(label, results);
  const violations = results?.violations ?? [];
  const incompleteContrast = (results?.incomplete ?? [])
    .filter((item) => item.id === "color-contrast")
    .flatMap((item) =>
      (item.nodes ?? []).map((node) => {
        const anyData = node.any?.[0]?.data ?? null;
        return {
          target: (node.target ?? [])
            .map((part) => (Array.isArray(part) ? part.join(" ") : String(part)))
            .join(" "),
          html: node.html ?? "",
          failureSummary: String(node.failureSummary ?? "").replace(/\s+/g, " ").trim(),
          data: anyData,
        };
      }),
    );
  return {
    label,
    violations: violations.filter(isAxeGateViolation).length,
    passes: results?.passes?.length ?? 0,
    incomplete: results?.incomplete?.length ?? 0,
    incompleteContrast,
    checkedRules: [...(results?.passes ?? []), ...violations, ...(results?.incomplete ?? [])]
      .map((item) => item.id)
      .filter((id) => id === "color-contrast" || id === "target-size"),
  };
}

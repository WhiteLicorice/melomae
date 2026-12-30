import { existsSync, readFileSync } from "node:fs";

export const E2E_DATA_MARKER = "e2e-data";

/**
 * Confirm that the target executable contains the embedded E2E data directory
 * override (`e2e-data`) before launching it, so a normal build can never open
 * the user's real database or settings.
 */
export function assertE2eBinary(binaryPath) {
  if (!existsSync(binaryPath)) {
    throw new Error(`Built E2E binary not found: ${binaryPath}`);
  }
  const contents = readFileSync(binaryPath);
  if (!contents.includes(Buffer.from(E2E_DATA_MARKER, "utf8"))) {
    throw new Error(
      `Refusing to start ${binaryPath}: it does not contain the embedded '${E2E_DATA_MARKER}' override. Build it with src-tauri/tauri.e2e.conf.json.`,
    );
  }
}

/**
 * Compare the installed WebView2 major version with the pinned msedgedriver
 * version string and throw one plain message pointing at tools/fetch_e2e_drivers.py
 * when they differ.
 */
export function assertWebView2MatchesDriver(webview2Version, driverVersion) {
  const webMajor = String(webview2Version ?? "").split(".")[0];
  const driverMajor = String(driverVersion ?? "").split(".")[0];
  if (!webMajor || !driverMajor) {
    throw new Error(
      `Could not compare WebView2 (${webview2Version}) with msedgedriver (${driverVersion}). Check tools/fetch_e2e_drivers.py.`,
    );
  }
  if (webMajor !== driverMajor) {
    throw new Error(
      `WebView2 major version ${webMajor} (${webview2Version}) does not match pinned msedgedriver ${driverMajor} (${driverVersion}). Update VERSION and EXPECTED_SHA256 in tools/fetch_e2e_drivers.py and run python tools/fetch_e2e_drivers.py.`,
    );
  }
}

/** Verify the keyboard Tab focus order starts with Skip to content then the four nav items. */
export function assertFocusOrder(order) {
  const expected = ["Skip to content", "Restore", "Queue", "History", "Settings"];
  const actual = order.slice(0, expected.length).map((item) => item?.text ?? "");
  for (let i = 0; i < expected.length; i++) {
    if (actual[i] !== expected[i]) {
      throw new Error(
        `Focus order mismatch at index ${i}: expected '${expected[i]}', got '${actual[i]}' (full: ${JSON.stringify(actual)})`,
      );
    }
  }
}

/** Verify rendered contrast ratios meet WCAG AA (4.5:1 for text). */
export function assertContrastSample(label, sample) {
  if (!sample) {
    throw new Error(`Missing contrast sample for ${label}`);
  }
  for (const [key, ratio] of [
    ["bodyRatio", sample.bodyRatio],
    ["activeRatio", sample.activeRatio],
    ["railBodyRatio", sample.railBodyRatio],
  ]) {
    if (typeof ratio !== "number" || ratio < 4.5) {
      throw new Error(`Contrast failure in ${label}: ${key}=${ratio} (minimum 4.5)`);
    }
  }
}

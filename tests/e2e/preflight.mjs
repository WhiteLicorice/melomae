import { existsSync, readFileSync } from "node:fs";
import { inflateSync } from "node:zlib";

export const E2E_DATA_MARKER = "e2e-data";

function paeth(a, b, c) {
  const p = a + b - c;
  const pa = Math.abs(p - a);
  const pb = Math.abs(p - b);
  const pc = Math.abs(p - c);
  if (pa <= pb && pa <= pc) return a;
  if (pb <= pc) return b;
  return c;
}

/** Decode an 8-bit RGB or RGBA PNG screenshot. */
export function decodePng(buffer) {
  if (buffer.length < 8 || buffer.readUInt32BE(0) !== 0x89504e47) {
    throw new Error("Not a PNG screenshot");
  }
  let offset = 8;
  let width = 0;
  let height = 0;
  let bitDepth = 0;
  let colorType = 0;
  let interlace = 0;
  const idat = [];
  while (offset + 8 <= buffer.length) {
    const length = buffer.readUInt32BE(offset);
    const type = buffer.toString("ascii", offset + 4, offset + 8);
    const data = buffer.subarray(offset + 8, offset + 8 + length);
    offset += 12 + length;
    if (type === "IHDR") {
      width = data.readUInt32BE(0);
      height = data.readUInt32BE(4);
      bitDepth = data[8];
      colorType = data[9];
      interlace = data[12];
    } else if (type === "IDAT") {
      idat.push(data);
    } else if (type === "IEND") {
      break;
    }
  }
  if (bitDepth !== 8 || (colorType !== 2 && colorType !== 6) || interlace !== 0) {
    throw new Error(
      `Unsupported PNG screenshot format: bitDepth=${bitDepth} colorType=${colorType} interlace=${interlace}`,
    );
  }
  const bpp = colorType === 6 ? 4 : 3;
  const stride = width * bpp;
  const raw = inflateSync(Buffer.concat(idat));
  const out = Buffer.alloc(height * stride);
  let pos = 0;
  for (let y = 0; y < height; y++) {
    const filter = raw[pos++];
    const rowStart = y * stride;
    const prevStart = (y - 1) * stride;
    for (let x = 0; x < stride; x++) {
      const rawValue = raw[pos++];
      const a = x >= bpp ? out[rowStart + x - bpp] : 0;
      const b = y > 0 ? out[prevStart + x] : 0;
      const c = x >= bpp && y > 0 ? out[prevStart + x - bpp] : 0;
      let value;
      if (filter === 0) value = rawValue;
      else if (filter === 1) value = rawValue + a;
      else if (filter === 2) value = rawValue + b;
      else if (filter === 3) value = rawValue + Math.floor((a + b) / 2);
      else if (filter === 4) value = rawValue + paeth(a, b, c);
      else throw new Error(`Unsupported PNG filter: ${filter}`);
      out[rowStart + x] = value & 0xff;
    }
  }
  return { width, height, bpp, data: out };
}

/** Read the RGBA bytes of one screenshot pixel. */
export function pngPixel(png, x, y) {
  const px = Math.max(0, Math.min(png.width - 1, Math.round(x)));
  const py = Math.max(0, Math.min(png.height - 1, Math.round(y)));
  const index = (py * png.width + px) * png.bpp;
  return [
    png.data[index],
    png.data[index + 1],
    png.data[index + 2],
    png.bpp === 4 ? png.data[index + 3] : 255,
  ];
}

export function samePaintedColor(first, second) {
  return (
    Math.abs(first[0] - second[0]) <= 2 &&
    Math.abs(first[1] - second[1]) <= 2 &&
    Math.abs(first[2] - second[2]) <= 2
  );
}

export function formatPaintedColor(pixel) {
  return `rgb(${pixel[0]}, ${pixel[1]}, ${pixel[2]})`;
}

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

/** Verify the keyboard Tab focus order starts with Skip to content, the lute link, then the four nav items. */
export function assertFocusOrder(order) {
  const expected = ["Skip to content", "Website", "Restore", "Queue", "History", "Settings"];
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

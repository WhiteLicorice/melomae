import { spawn, spawnSync } from "node:child_process";
import {
  copyFileSync,
  existsSync,
  mkdirSync,
  readFileSync,
  writeFileSync,
} from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { remote } from "webdriverio";

// The Linux package walk (ticket 28). This script drives one
// packaged Melomae binary (the .deb install or the AppImage) through
// the first-run flow, one CPU restore from the page, the decoded
// output file, the notices on the About screen, and Compare. The
// restore input is the licensed parity wav. Its recorded top end
// stands near 5 kHz. The walk proves on the decoded output
// that sound comes back and that the high band holds more energy
// than in the input. The runner has no sound device, so the
// honest Compare state is the no device state. The script records
// what it saw in one JSON file. It sets no test hook in the app.
// The data folders come from the XDG variables of the caller.
// E2E_FFMPEG is required. The walk fails without it.

const __dirname = dirname(fileURLToPath(import.meta.url));
const repoRoot = resolve(__dirname, "..", "..");

const HOST = "127.0.0.1";
const DRIVER_PORT = Number(process.env.E2E_DRIVER_PORT ?? "4744");
const NATIVE_PORT = Number(process.env.E2E_NATIVE_PORT ?? "4745");
const LABEL = process.env.E2E_LABEL ?? "package";
const APP_BINARY = process.env.E2E_APP_BINARY
  ? resolve(process.env.E2E_APP_BINARY)
  : "";
const TAURI_DRIVER =
  process.env.E2E_TAURI_DRIVER ??
  join(repoRoot, ".cache", "tauri-driver", "2.2.0", "bin", "tauri-driver");
const NATIVE_DRIVER = process.env.E2E_NATIVE_DRIVER ?? "WebKitWebDriver";
const WORK_DIR = process.env.E2E_WORK_DIR
  ? resolve(process.env.E2E_WORK_DIR)
  : join(repoRoot, "test-results", `linux-${LABEL}`);
const SHOT_DIR = join(WORK_DIR, "shots");
const REPORT_FILE = join(WORK_DIR, "linux-packages-measurements.json");
const INPUT_DIR = join(WORK_DIR, "input");
const OUTPUT_DIR = join(WORK_DIR, "output");
const FIXTURE = join(INPUT_DIR, "input_wav.wav");
const FIXTURE_SAMPLES = 44100 * 6;
const FFMPEG_BIN = process.env.E2E_FFMPEG ?? "";

const measurements = {
  label: LABEL,
  appBinary: APP_BINARY,
  tauriDriver: TAURI_DRIVER,
  nativeDriver: NATIVE_DRIVER,
  steps: {},
  screenshots: [],
};
let browser = null;
let driver = null;
let driverStderr = "";

function sleep(ms) {
  return new Promise((resolvePromise) => setTimeout(resolvePromise, ms));
}

// The restore input. Its source is JusperLee/Apollo, first
// commit d72b12c on 2024-09-07, still present at e84bcac. The
// license is CC BY-SA 4.0, as part of the Apollo repository.
// Separate rights in the recording were not confirmed. The
// license lines stand in models/README.md under the parity
// input. The recorded top end stands cut at about 5 kHz from
// the source asserts. Cuts of fixtures/ori_wav.wav at four
// cutoffs were measured and rejected. Apollo ran on each cut
// and synthesized nothing above it.
function copyFixture() {
  if (!FFMPEG_BIN) {
    throw new Error("E2E_FFMPEG is required for this walk");
  }
  const source = process.env.E2E_SOURCE_WAV
    ? resolve(process.env.E2E_SOURCE_WAV)
    : join(repoRoot, "tools", "parity", "input_wav.wav");
  if (!existsSync(source)) {
    throw new Error(`fixture source not found: ${source}. Run git lfs pull`);
  }
  copyFileSync(source, FIXTURE);
}

function decodePcm(file, rawName) {
  const rawPath = join(WORK_DIR, rawName);
  const decoded = spawnSync(
    FFMPEG_BIN,
    [
      "-v", "error", "-y", "-i", file,
      "-ar", "44100", "-f", "s16le", rawPath,
    ],
    { encoding: "utf8" },
  );
  if (decoded.status !== 0) {
    throw new Error(`ffmpeg could not decode ${file}: ${decoded.stderr}`);
  }
  const buffer = readFileSync(rawPath);
  const samples = new Int16Array(buffer.length / 2);
  for (let i = 0; i < samples.length; i++) {
    samples[i] = buffer.readInt16LE(i * 2);
  }
  return samples;
}

function decodePcmMono(file, rawName) {
  const rawPath = join(WORK_DIR, rawName);
  const decoded = spawnSync(
    FFMPEG_BIN,
    [
      "-v", "error", "-y", "-i", file,
      "-ac", "1", "-ar", "44100", "-f", "s16le", rawPath,
    ],
    { encoding: "utf8" },
  );
  if (decoded.status !== 0) {
    throw new Error(`ffmpeg could not decode ${file}: ${decoded.stderr}`);
  }
  const buffer = readFileSync(rawPath);
  const samples = new Int16Array(buffer.length / 2);
  for (let i = 0; i < samples.length; i++) {
    samples[i] = buffer.readInt16LE(i * 2);
  }
  return samples;
}

function measurePcm(samples) {
  const size = 4096;
  const hop = 2048;
  const rate = 44100;
  const cutoff = 6000;
  const power = new Float64Array(size / 2);
  const re = new Float64Array(size);
  const im = new Float64Array(size);
  let frames = 0;
  for (let start = 0; start + size <= samples.length; start += hop) {
    re.fill(0);
    im.fill(0);
    for (let i = 0; i < size; i++) {
      const win = 0.5 - 0.5 * Math.cos((2 * Math.PI * i) / (size - 1));
      re[i] = samples[start + i] * win;
    }
    for (let i = 1, j = 0; i < size; i++) {
      let bit = size >> 1;
      for (; j & bit; bit >>= 1) j ^= bit;
      j |= bit;
      if (i < j) {
        const tr = re[i];
        re[i] = re[j];
        re[j] = tr;
        const ti = im[i];
        im[i] = im[j];
        im[j] = ti;
      }
    }
    for (let len = 2; len <= size; len <<= 1) {
      const ang = (-2 * Math.PI) / len;
      const wr = Math.cos(ang);
      const wi = Math.sin(ang);
      const half = len >> 1;
      for (let i = 0; i < size; i += len) {
        let cwr = 1;
        let cwi = 0;
        for (let k = 0; k < half; k++) {
          const ur = re[i + k];
          const ui = im[i + k];
          const vr = re[i + k + half];
          const vi = im[i + k + half];
          const tr = vr * cwr - vi * cwi;
          const ti = vr * cwi + vi * cwr;
          re[i + k] = ur + tr;
          im[i + k] = ui + ti;
          re[i + k + half] = ur - tr;
          im[i + k + half] = ui - ti;
          const nextWr = cwr * wr - cwi * wi;
          cwi = cwr * wi + cwi * wr;
          cwr = nextWr;
        }
      }
    }
    for (let k = 0; k < size / 2; k++) {
      power[k] += re[k] * re[k] + im[k] * im[k];
    }
    frames++;
  }
  let total = 0;
  let high = 0;
  const binHz = rate / size;
  for (let k = 0; k < power.length; k++) {
    total += power[k];
    if (k * binHz >= cutoff) high += power[k];
  }
  let sum = 0;
  for (const sample of samples) sum += sample * sample;
  return {
    frames,
    rms: Math.sqrt(sum / Math.max(1, samples.length)),
    highShare: total > 0 ? high / total : 0,
  };
}

// The golden compare. Both sample sets are interleaved
// stereo s16. The distance reads in float units. The app
// restores in one 10 s chunk. The golden used 6 s chunks
// with 1 s overlap on an 18 s tiled input. The settings
// differ at the five second boundary. The stock golden
// holds the degraded edges in the first half second, and
// the mirror repair changes that half second on purpose.
// The measured distance there reads max 0.180 over the
// first quarter second and max 0.0157 over the second
// quarter second. Each later quarter second up to 5.5 s
// reads at most 0.00037. The compare therefore runs from
// 0.5 s to 5 s. The measured correct distance over the
// first five seconds reads max 0.00036 and RMSE 0.000021.
// An input copy reads RMSE 0.0395. White noise and a pure
// tone read RMSE 0.20. A shifted output reads RMSE
// 0.0467. The limits sit between the correct case and
// every bad case with a wide margin on both sides. No
// output hash is pinned. Runtime code paths differ across
// processors. The last bits may differ.
export const GOLDEN_LIMITS = { maxAbs: 0.002, rmse: 0.0002 };
export const GOLDEN_COMPARE_START_FRAMES = 44100 / 2;
export const GOLDEN_COMPARE_FRAMES = 44100 * 5;

export function comparePcm(actual, expected, frames, startFrames = 0) {
  const count = frames * 2;
  const offset = startFrames * 2;
  let maxAbs = 0;
  let sumSq = 0;
  for (let i = 0; i < count; i++) {
    const diff = (actual[offset + i] - expected[offset + i]) / 32768;
    const abs = Math.abs(diff);
    if (abs > maxAbs) maxAbs = abs;
    sumSq += diff * diff;
  }
  return { maxAbs, rmse: Math.sqrt(sumSq / count) };
}

// The early tenths check. The golden compare cannot see
// the last samples. A tenth there can sit 1105 samples
// (25 ms) early against the input and still pass every
// compare that ends at five seconds. This check reads
// every tenth of one channel, the start included. It
// compares the output with the input below 5 kHz, as the
// engine check does. Three moving average passes of width
// nine samples give the lowpass. A tenth counts as early
// only when the early correlation reaches 0.8 and beats
// the aligned correlation by at least 0.15. Silence and
// parts below an RMS of 1e-4 decide nothing. The last
// tenth reads a short window, because the input holds no
// samples past the file end for a full early window.
export const EARLY_SHIFT_SAMPLES = 1105;
export const EARLY_TENTH_SAMPLES = 4410;
// The last three tenths are allowed to sit early. Apollo
// gives that output itself for the six-second parity
// clip. No segment start, segment end, or mirror length
// tried changes it. The fault predates the checked
// repair. B-080 records a repair idea. Any other early
// tenth fails.
export const EARLY_ALLOWED_END_TENTHS = 3;

function reflectedIndex(position, length) {
  if (length === 1) return 0;
  const period = 2 * (length - 1);
  let folded = ((position % period) + period) % period;
  if (folded > length - 1) folded = period - folded;
  return folded;
}

function boxPass(samples) {
  const length = samples.length;
  const output = new Float64Array(length);
  if (length === 0) return output;
  let sum = 0;
  for (let position = -4; position <= 4; position++) {
    sum += samples[reflectedIndex(position, length)];
  }
  for (let index = 0; index < length; index++) {
    output[index] = sum / 9;
    const remove = index - 4;
    const add = index + 5;
    const removeIndex = remove < 0 ? reflectedIndex(remove, length) : remove;
    const addIndex = add >= length ? reflectedIndex(add, length) : add;
    sum -= samples[removeIndex];
    sum += samples[addIndex];
  }
  return output;
}

function lowpassSamples(samples) {
  const scaled = new Float64Array(samples.length);
  for (let i = 0; i < samples.length; i++) scaled[i] = samples[i] / 32768;
  return boxPass(boxPass(boxPass(scaled)));
}

function pearsonAt(left, leftStart, right, rightStart, count) {
  let meanLeft = 0;
  let meanRight = 0;
  for (let i = 0; i < count; i++) {
    meanLeft += left[leftStart + i];
    meanRight += right[rightStart + i];
  }
  meanLeft /= count;
  meanRight /= count;
  let numerator = 0;
  let spreadLeft = 0;
  let spreadRight = 0;
  for (let i = 0; i < count; i++) {
    const da = left[leftStart + i] - meanLeft;
    const db = right[rightStart + i] - meanRight;
    numerator += da * db;
    spreadLeft += da * da;
    spreadRight += db * db;
  }
  if (spreadLeft <= 0 || spreadRight <= 0) return null;
  return numerator / Math.sqrt(spreadLeft * spreadRight);
}

export function earlyTenths(inputSamples, outputSamples) {
  const length = Math.min(inputSamples.length, outputSamples.length);
  const tenths = Math.floor(length / EARLY_TENTH_SAMPLES);
  if (tenths === 0) return [];
  const lowInput = lowpassSamples(inputSamples.subarray(0, length));
  const lowOutput = lowpassSamples(outputSamples.subarray(0, length));
  const early = [];
  for (let tenth = 0; tenth < tenths; tenth++) {
    const start = tenth * EARLY_TENTH_SAMPLES;
    const width = Math.min(
      EARLY_TENTH_SAMPLES,
      length - start,
      length - start - EARLY_SHIFT_SAMPLES,
    );
    if (width <= 0) continue;
    let energy = 0;
    for (let i = 0; i < width; i++) {
      const value = lowOutput[start + i];
      energy += value * value;
    }
    if (Math.sqrt(energy / width) < 1e-4) continue;
    const aligned = pearsonAt(lowOutput, start, lowInput, start, width);
    const atEarlyShift = pearsonAt(
      lowOutput,
      start,
      lowInput,
      start + EARLY_SHIFT_SAMPLES,
      width,
    );
    if (aligned === null || atEarlyShift === null) continue;
    if (atEarlyShift >= 0.8 && atEarlyShift - aligned >= 0.15) {
      early.push(tenth);
    }
  }
  return early;
}

export function disallowedEarlyTenths(inputSamples, outputSamples) {
  const length = Math.min(inputSamples.length, outputSamples.length);
  const tenths = Math.floor(length / EARLY_TENTH_SAMPLES);
  const firstAllowed = tenths - EARLY_ALLOWED_END_TENTHS;
  return earlyTenths(inputSamples, outputSamples).filter(
    (tenth) => tenth < firstAllowed,
  );
}

function channelSamples(interleaved, channel) {
  const frames = Math.floor(interleaved.length / 2);
  const samples = new Int16Array(frames);
  for (let i = 0; i < frames; i++) samples[i] = interleaved[i * 2 + channel];
  return samples;
}

export function goldenComparePasses(result) {
  return (
    result.maxAbs <= GOLDEN_LIMITS.maxAbs &&
    result.rmse <= GOLDEN_LIMITS.rmse
  );
}

async function waitForDriver(timeoutMs = 30000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    try {
      const response = await fetch(`http://${HOST}:${DRIVER_PORT}/status`);
      if (response.ok) return;
    } catch {
      // Wait for tauri-driver to bind.
    }
    await sleep(150);
  }
  throw new Error("tauri-driver did not answer in time");
}

async function stopDriver() {
  if (!driver || driver.exitCode !== null) return;
  try {
    process.kill(-driver.pid, "SIGTERM");
  } catch {
    try {
      driver.kill("SIGTERM");
    } catch {
      // The process already ended.
    }
  }
  const deadline = Date.now() + 3000;
  while (Date.now() < deadline && driver.exitCode === null) {
    await sleep(100);
  }
  if (driver.exitCode === null) {
    try {
      process.kill(-driver.pid, "SIGKILL");
    } catch {
      // The process already ended.
    }
  }
}

function spawnDriver() {
  return spawn(
    TAURI_DRIVER,
    [
      "--port",
      String(DRIVER_PORT),
      "--native-port",
      String(NATIVE_PORT),
      "--native-driver",
      NATIVE_DRIVER,
      "--native-host",
      HOST,
    ],
    { stdio: ["ignore", "pipe", "pipe"], detached: true },
  );
}

async function shot(name) {
  const file = join(SHOT_DIR, `${LABEL}-${name}.png`);
  await browser.saveScreenshot(file);
  measurements.screenshots.push(file);
  return file;
}

async function headingIs(text, timeoutMs = 20000) {
  await browser.waitUntil(
    async () => (await browser.$("h1").getText().catch(() => "")) === text,
    { timeout: timeoutMs, timeoutMsg: `Heading did not become ${text}` },
  );
}

async function clickButton(text) {
  const button = await browser.$(
    `//button[normalize-space(.)='${text}']`,
  );
  await button.click();
}

async function invoke(cmd, args) {
  return browser.execute(
    async (command, commandArgs) => {
      try {
        const value = await window.__TAURI_INTERNALS__.invoke(
          command,
          commandArgs,
        );
        return { ok: true, value };
      } catch (error) {
        return { ok: false, error: String(error) };
      }
    },
    cmd,
    args ?? {},
  );
}

const PROBE = process.env.E2E_PROBE === "1";

function probeSample() {
  try {
    const pidOut = spawnSync("pgrep", ["-x", "melomae"], { encoding: "utf8" });
    const pid = (pidOut.stdout ?? "").trim().split("\n")[0];
    if (!pid) return null;
    const stat = readFileSync(`/proc/${pid}/stat`, "utf8");
    const rest = stat.slice(stat.lastIndexOf(")") + 2).split(" ");
    const cpuJiffies = Number(rest[11]) + Number(rest[12]);
    const status = readFileSync(`/proc/${pid}/status`, "utf8");
    const threads = Number(status.match(/^Threads:\s+(\d+)/m)?.[1] ?? 0);
    return { cpuJiffies, threads };
  } catch {
    return null;
  }
}

function startBenchmarkProbe() {
  if (!PROBE) return null;
  const samples = [];
  const timer = setInterval(() => {
    const sample = probeSample();
    if (sample) samples.push({ ...sample, at: Date.now() });
  }, 1000);
  return { timer, samples };
}

function stopBenchmarkProbe(probe) {
  if (!probe) return;
  clearInterval(probe.timer);
  const usable = probe.samples;
  if (usable.length < 2) {
    measurements.steps.benchmarkProbe = { samples: usable.length };
    return;
  }
  const first = usable[0];
  const last = usable[usable.length - 1];
  let nproc = null;
  let cpuModel = null;
  try {
    nproc = Number(spawnSync("nproc", [], { encoding: "utf8" }).stdout.trim());
  } catch {
    nproc = null;
  }
  try {
    cpuModel =
      readFileSync("/proc/cpuinfo", "utf8").match(/model name\s*:\s*(.+)/)?.[1] ??
      null;
  } catch {
    cpuModel = null;
  }
  measurements.steps.benchmarkProbe = {
    samples: usable.length,
    maxThreads: Math.max(...usable.map((sample) => sample.threads)),
    cpuSeconds: (last.cpuJiffies - first.cpuJiffies) / 100,
    wallSeconds: (last.at - first.at) / 1000,
    nproc,
    cpuModel,
  };
}

async function runSetup() {
  await headingIs("What it does");
  measurements.steps.firstRunStep1 = "What it does";
  await shot("01-first-run");
  await clickButton("Continue");

  await headingIs("Where to save");
  const folderInput = await browser.$("#setup-output-folder");
  await folderInput.setValue(OUTPUT_DIR);
  await sleep(200);
  await clickButton("Continue");

  await headingIs("How fast", 20000);
  measurements.steps.benchmarkPage =
    await browser.execute(() => document.body.innerText.slice(0, 400));
  await shot("02-benchmark");
  const probe = startBenchmarkProbe();
  try {
    await browser.waitUntil(
      async () =>
        browser.execute(() => {
          const text = document.body.innerText ?? "";
          const alertShown =
            document.querySelectorAll("[role='alert']").length > 0;
          return /4-minute track/.test(text) || alertShown;
        }),
      { timeout: 240000, timeoutMsg: "Benchmark gave no result and no alert" },
    );
  } finally {
    stopBenchmarkProbe(probe);
  }
  measurements.steps.benchmarkText = await browser.execute(() =>
    document.body.innerText.slice(0, 600),
  );
  const appState = await invoke("get_app_state");
  measurements.steps.appState = appState;
  if (!appState.ok || appState.value?.model?.state !== "ready") {
    throw new Error(`Model is not ready: ${JSON.stringify(appState)}`);
  }
  await clickButton("Continue");
  await browser.waitUntil(
    async () => (await browser.$$("nav[aria-label='Primary'] button")).length === 4,
    { timeout: 20000, timeoutMsg: "Main shell did not open" },
  );
  measurements.steps.setupComplete = true;
}

async function runScan() {
  const scan = await browser.execute(async (roots) => {
    const inv = window.__TAURI_INTERNALS__.invoke;
    const transformCb = window.__TAURI_INTERNALS__.transformCallback;
    return await new Promise((resolveDone) => {
      const onEvent = transformCb((raw) => {
        const event =
          raw && typeof raw === "object" && "message" in raw ? raw.message : raw;
        if (!event || typeof event !== "object") return;
        if (
          event?.payload?.kind === "scanFinished" ||
          event?.payload?.kind === "failed"
        ) {
          inv("list_triage_items")
            .then((items) =>
              resolveDone({
                ok: event.payload.kind === "scanFinished",
                items,
                payload: event.payload,
              }),
            )
            .catch((error) => resolveDone({ ok: false, error: String(error) }));
        }
      });
      inv("start_scan", { roots, onEvent: `__CHANNEL__:${onEvent}` }).catch(
        (error) => resolveDone({ ok: false, error: String(error) }),
      );
    });
  }, [INPUT_DIR]);
  measurements.steps.scan = {
    ok: scan.ok,
    items: (scan.items ?? []).map((item) => ({
      path: item.path,
      verdict: item.verdict,
    })),
  };
  if (!scan.ok || (scan.items ?? []).length < 1) {
    throw new Error(`Scan failed: ${JSON.stringify(scan)}`);
  }
  await browser.refresh();
  await browser.waitUntil(
    async () =>
      browser.execute(
        () => document.querySelectorAll(".restore-row").length >= 1,
      ),
    { timeout: 30000, timeoutMsg: "Restore rows did not render" },
  );
}

async function runRestore() {
  await clickButton("Restore");
  await sleep(300);
  await browser.execute(() => {
    const rows = [...document.querySelectorAll(".restore-row")];
    for (const row of rows) {
      const nameSpan = row.querySelector(".restore-file-name");
      const titlePath = nameSpan?.getAttribute("title") ?? "";
      const baseName = titlePath.split(/[\\/]/).pop() ?? "";
      const checkbox = row.querySelector('input[type="checkbox"]');
      if (!checkbox || checkbox.disabled) continue;
      const shouldCheck = baseName === "input_wav.wav";
      if (checkbox.checked !== shouldCheck) checkbox.click();
    }
  });
  await sleep(200);
  await shot("03-restore-selected");
  await browser.execute(() => {
    const button = document.querySelector(".restore-start-group .btn-primary");
    if (!button || button.disabled) {
      throw new Error("Start button is not usable");
    }
    button.click();
  });
  await headingIs("Queue", 30000);

  const deadline = Date.now() + 600000;
  let job = null;
  while (Date.now() < deadline) {
    const result = await invoke("list_jobs");
    const jobs = result.ok ? result.value : [];
    job = jobs.find((entry) => entry.inputPath?.endsWith("input_wav.wav")) ?? null;
    if (job?.state === "done" && job.outputPath && existsSync(job.outputPath)) {
      break;
    }
    if (job?.state === "failed" || job?.state === "cancelled") {
      throw new Error(`Restore job ended ${job.state}: ${JSON.stringify(job)}`);
    }
    await sleep(2000);
  }
  if (!job || job.state !== "done") {
    throw new Error(`Restore did not finish: ${JSON.stringify(job)}`);
  }
  const outputBytes = readFileSync(job.outputPath);
  const head = outputBytes.subarray(0, 4).toString("ascii");
  if (head !== "fLaC") {
    throw new Error(`Output is not FLAC (head ${head})`);
  }
  if (outputBytes.length <= 42) {
    throw new Error(`Output holds no complete FLAC stream (${outputBytes.length} bytes)`);
  }
  // The STREAMINFO data stands at byte 18. It holds the sample
  // rate and the total sample count of the whole stream.
  const streamInfo = {
    sampleRate:
      (outputBytes[18] << 12) | (outputBytes[19] << 4) | (outputBytes[20] >> 4),
    totalSamples:
      (outputBytes[21] & 0x0f) * 2 ** 32 +
      outputBytes[22] * 2 ** 24 +
      outputBytes[23] * 65536 +
      outputBytes[24] * 256 +
      outputBytes[25],
  };
  if (streamInfo.sampleRate !== 44100) {
    throw new Error(`Output sample rate is ${streamInfo.sampleRate}, not 44100`);
  }
  if (streamInfo.totalSamples !== FIXTURE_SAMPLES) {
    throw new Error(
      `Output holds ${streamInfo.totalSamples} samples, the input holds ${FIXTURE_SAMPLES}`,
    );
  }
  const provenance = job.provenance ?? "";
  if (!provenance.includes("device=cpu") || !provenance.includes("model=apollo")) {
    throw new Error(`Provenance does not name the CPU run: ${provenance}`);
  }
  measurements.steps.restore = {
    jobId: job.id,
    state: job.state,
    outputPath: job.outputPath,
    outputSize: outputBytes.length,
    outputHead: head,
    streamInfo,
    provenance,
  };
  // Decode the whole input and the whole output. A header plus
  // corrupt audio fails here. The decoded lengths must equal
  // the fixture length. The output must hold real sound. It
  // must differ from the input. Its high band must hold more
  // energy than the input high band. Limits keep a wide margin
  // under the measured parity numbers. No hash is pinned.
  const inputSamples = decodePcmMono(FIXTURE, "input.raw");
  const outputSamples = decodePcmMono(job.outputPath, "output.raw");
  if (inputSamples.length !== FIXTURE_SAMPLES) {
    throw new Error(
      `Decoded input holds ${inputSamples.length} samples, expected ${FIXTURE_SAMPLES}`,
    );
  }
  if (outputSamples.length !== FIXTURE_SAMPLES) {
    throw new Error(
      `Decoded output holds ${outputSamples.length} samples, expected ${FIXTURE_SAMPLES}`,
    );
  }
  const inputMeasure = measurePcm(inputSamples);
  const outputMeasure = measurePcm(outputSamples);
  let differing = 0;
  for (let i = 0; i < outputSamples.length; i++) {
    if (outputSamples[i] !== inputSamples[i]) differing++;
  }
  const diffFraction = differing / outputSamples.length;
  measurements.steps.restore.decodedSamples = outputSamples.length;
  measurements.steps.restore.measure = {
    input: inputMeasure,
    output: outputMeasure,
    diffFraction,
  };
  if (outputMeasure.rms < 0.5 * inputMeasure.rms) {
    throw new Error(
      `Output RMS ${outputMeasure.rms} is under half the input RMS ${inputMeasure.rms}`,
    );
  }
  if (diffFraction < 0.8) {
    throw new Error(`Output differs from the input in only ${diffFraction} of samples`);
  }
  const highLimit = Math.max(10 * inputMeasure.highShare, 0.005);
  if (outputMeasure.highShare < highLimit) {
    throw new Error(
      `Output high share ${outputMeasure.highShare} is under the limit ${highLimit}`,
    );
  }
  // Compare every channel of the decoded output with the
  // stock golden from 0.5 s to 5 s. Noise, a tone, a copy
  // of the input, and a shifted output all miss the limits
  // by a wide margin. See comparePcm.
  const goldenPath = process.env.E2E_GOLDEN_WAV
    ? resolve(process.env.E2E_GOLDEN_WAV)
    : join(repoRoot, "tools", "parity", "golden.wav");
  const goldenSamples = decodePcm(goldenPath, "golden.raw");
  const outputInterleaved = decodePcm(job.outputPath, "output-stereo.raw");
  if (goldenSamples.length < GOLDEN_COMPARE_FRAMES * 2) {
    throw new Error("Golden file holds too few samples for the compare");
  }
  if (outputInterleaved.length !== FIXTURE_SAMPLES * 2) {
    throw new Error(
      `Decoded stereo output holds ${outputInterleaved.length} samples, expected ${FIXTURE_SAMPLES * 2}`,
    );
  }
  const goldenCompare = comparePcm(
    outputInterleaved,
    goldenSamples,
    GOLDEN_COMPARE_FRAMES - GOLDEN_COMPARE_START_FRAMES,
    GOLDEN_COMPARE_START_FRAMES,
  );
  measurements.steps.restore.goldenCompare = {
    frames: GOLDEN_COMPARE_FRAMES - GOLDEN_COMPARE_START_FRAMES,
    startFrames: GOLDEN_COMPARE_START_FRAMES,
    ...goldenCompare,
  };
  if (!goldenComparePasses(goldenCompare)) {
    throw new Error(
      `Output differs from the golden: max ${goldenCompare.maxAbs} rmse ${goldenCompare.rmse}`,
    );
  }
  // No tenth may sit 1105 samples early against the
  // input, in either channel, outside the allowed end
  // tenths. See earlyTenths and EARLY_ALLOWED_END_TENTHS.
  const inputInterleaved = decodePcm(FIXTURE, "input-stereo.raw");
  const earlyPerChannel = [];
  const disallowedPerChannel = [];
  for (let channel = 0; channel < 2; channel++) {
    const inputChannel = channelSamples(inputInterleaved, channel);
    const outputChannel = channelSamples(outputInterleaved, channel);
    earlyPerChannel.push(earlyTenths(inputChannel, outputChannel));
    disallowedPerChannel.push(
      disallowedEarlyTenths(inputChannel, outputChannel),
    );
  }
  measurements.steps.restore.earlyTenths = {
    shiftSamples: EARLY_SHIFT_SAMPLES,
    perChannel: earlyPerChannel,
    disallowedPerChannel,
  };
  const disallowedTotal =
    disallowedPerChannel[0].length + disallowedPerChannel[1].length;
  if (disallowedTotal > 0) {
    throw new Error(
      `Output sits ${EARLY_SHIFT_SAMPLES} samples early in disallowed tenth(s): ${JSON.stringify(disallowedPerChannel)}`,
    );
  }
  await shot("04-queue-done");
  return job;
}

async function runNotices() {
  await clickButton("Settings");
  await sleep(300);
  const aboutButtons = await browser.$$(
    "//button[normalize-space(.)='About']",
  );
  if (aboutButtons.length < 1) {
    throw new Error("About button not found on Settings");
  }
  await aboutButtons[aboutButtons.length - 1].click();
  await browser.waitUntil(
    async () => (await browser.$("#heading-about")).isDisplayed(),
    { timeout: 20000, timeoutMsg: "About screen did not open" },
  );
  await shot("05-about");
  const notices = {};
  for (const link of ["thirdPartyNotices", "modelNotice", "licenseExceptions"]) {
    notices[link] = await invoke("open_link", { link });
  }
  measurements.steps.notices = notices;
  for (const [link, outcome] of Object.entries(notices)) {
    const text = outcome.ok ? "" : outcome.error;
    if (text.includes("does not exist")) {
      throw new Error(`Notice ${link} is missing: ${text}`);
    }
  }
  await clickButton("Third-party notices");
  await sleep(1000);
  const pageText = await browser.execute(
    () => document.body.innerText.slice(0, 800),
  );
  measurements.steps.noticesPageText = pageText;
  if (pageText.includes("does not exist")) {
    throw new Error(`Notices click reported a missing file: ${pageText}`);
  }
}

async function runCompare(job) {
  const queueNav = await browser.$(
    "//nav[@aria-label='Primary']//button[normalize-space(.)='Queue']",
  );
  await queueNav.click();
  await browser.waitUntil(
    async () => (await browser.$("#heading-queue")).isDisplayed(),
    { timeout: 20000, timeoutMsg: "Queue did not open" },
  );
  const buttons = await browser.$$("[data-compare-source]");
  const wanted = `job:${job.id}`;
  let opened = false;
  for (const button of buttons) {
    if ((await button.getAttribute("data-compare-source")) === wanted) {
      await button.click();
      opened = true;
      break;
    }
  }
  if (!opened) {
    throw new Error(`No Compare button for ${wanted}`);
  }
  await browser.waitUntil(
    async () => (await browser.$("#heading-compare")).isDisplayed(),
    { timeout: 20000, timeoutMsg: "Compare did not open" },
  );
  await browser.waitUntil(
    async () =>
      browser.execute(() => {
        const text = document.body.innerText ?? "";
        return /No sound device|no output sound device/i.test(text);
      }),
    { timeout: 90000, timeoutMsg: "No device state did not appear" },
  );
  measurements.steps.compare = await browser.execute(() => ({
    hasNoSoundDevice: /No sound device/.test(document.body.innerText ?? ""),
    hasNoOutputAlert: /no output sound device/i.test(
      document.body.innerText ?? "",
    ),
    text: (document.body.innerText ?? "").slice(0, 800),
  }));
  await shot("06-compare-no-device");
}

async function main() {
  if (!APP_BINARY) throw new Error("E2E_APP_BINARY is required");
  if (!existsSync(APP_BINARY)) {
    throw new Error(`App binary not found: ${APP_BINARY}`);
  }
  if (!FFMPEG_BIN) {
    throw new Error("E2E_FFMPEG is required for this walk");
  }
  mkdirSync(INPUT_DIR, { recursive: true });
  mkdirSync(OUTPUT_DIR, { recursive: true });
  mkdirSync(SHOT_DIR, { recursive: true });
  copyFixture();

  driver = spawnDriver();
  driver.stderr.on("data", (chunk) => {
    driverStderr += chunk.toString();
  });
  try {
    await waitForDriver();
    browser = await remote({
      hostname: HOST,
      port: DRIVER_PORT,
      path: "/",
      logLevel: "error",
      connectionRetryTimeout: 240000,
      connectionRetryCount: 1,
      capabilities: { "tauri:options": { application: APP_BINARY } },
    });
    await browser.setWindowSize(1100, 720);
    await runSetup();
    await runScan();
    const job = await runRestore();
    await runNotices();
    await runCompare(job);
    measurements.passed = true;
    console.log(`linux-packages ${LABEL}: passed`);
  } catch (error) {
    measurements.passed = false;
    measurements.error = String(error?.stack ?? error);
    measurements.driverStderrTail = driverStderr.slice(-2000);
    throw error;
  } finally {
    writeFileSync(REPORT_FILE, `${JSON.stringify(measurements, null, 2)}\n`);
    try {
      if (browser) await browser.deleteSession();
    } catch {
      // The session may already be gone.
    }
    browser = null;
    await stopDriver();
    driver = null;
  }
}

const isMain =
  process.argv[1] &&
  import.meta.url === pathToFileURL(resolve(process.argv[1])).href;
if (isMain) {
  main().catch((error) => {
    console.error(error);
    process.exit(1);
  });
}

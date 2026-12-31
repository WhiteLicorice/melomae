import { spawn, spawnSync } from "node:child_process";
import {
  existsSync,
  mkdirSync,
  readFileSync,
  writeFileSync,
} from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { remote } from "webdriverio";

// The Linux package walk (ticket 28). This script drives one
// packaged Melomae binary (the .deb install or the AppImage) through
// the first-run flow, one short CPU restore from the page, the
// output file, the notices on the About screen, and Compare with a
// silent file. The runner has no sound device, so the honest
// Compare state is the no device state. The script records what it
// saw in one JSON file. It sets no test hook in the app. The data
// folders come from the XDG variables of the caller.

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
const FIXTURE = join(INPUT_DIR, "silent.wav");
const FIXTURE_SAMPLES = 44100 * 3;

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

function writeSilentWav(path) {
  const rate = 44100;
  const seconds = 3;
  const samples = rate * seconds;
  const dataSize = samples * 2;
  const buffer = Buffer.alloc(44 + dataSize);
  buffer.write("RIFF", 0, "ascii");
  buffer.writeUInt32LE(36 + dataSize, 4);
  buffer.write("WAVE", 8, "ascii");
  buffer.write("fmt ", 12, "ascii");
  buffer.writeUInt32LE(16, 16);
  buffer.writeUInt16LE(1, 20);
  buffer.writeUInt16LE(1, 22);
  buffer.writeUInt32LE(rate, 24);
  buffer.writeUInt32LE(rate * 2, 28);
  buffer.writeUInt16LE(2, 32);
  buffer.writeUInt16LE(16, 34);
  buffer.write("data", 36, "ascii");
  buffer.writeUInt32LE(dataSize, 40);
  writeFileSync(path, buffer);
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
      const shouldCheck = baseName === "silent.wav";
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
    job = jobs.find((entry) => entry.inputPath?.endsWith("silent.wav")) ?? null;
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
  const ffmpeg = process.env.E2E_FFMPEG ?? "";
  if (ffmpeg) {
    // Decode the whole output. A header plus corrupt audio
    // fails here. The decoded length must equal the input.
    const decodedPath = join(WORK_DIR, "decoded.wav");
    const decoded = spawnSync(
      ffmpeg,
      ["-v", "error", "-y", "-i", job.outputPath, "-c:a", "pcm_s16le", decodedPath],
      { encoding: "utf8" },
    );
    if (decoded.status !== 0) {
      throw new Error(`ffmpeg could not decode the output: ${decoded.stderr}`);
    }
    const wav = readFileSync(decodedPath);
    let samples = null;
    let offset = 12;
    while (offset + 8 <= wav.length) {
      const chunkId = wav.toString("ascii", offset, offset + 4);
      const chunkSize = wav.readUInt32LE(offset + 4);
      if (chunkId === "data") {
        samples = chunkSize / 2;
        break;
      }
      offset += 8 + chunkSize + (chunkSize % 2);
    }
    if (samples !== FIXTURE_SAMPLES) {
      throw new Error(
        `Decoded output holds ${samples} samples, the input holds ${FIXTURE_SAMPLES}`,
      );
    }
    measurements.steps.restore.decodedSamples = samples;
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
  mkdirSync(INPUT_DIR, { recursive: true });
  mkdirSync(OUTPUT_DIR, { recursive: true });
  mkdirSync(SHOT_DIR, { recursive: true });
  writeSilentWav(FIXTURE);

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

main().catch((error) => {
  console.error(error);
  process.exit(1);
});

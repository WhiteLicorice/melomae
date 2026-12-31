// Installer proof driver for ticket 27 (R75 fix round).
//
// The windows-installer workflow runs this driver against the
// installed app on a throwaway GitHub runner. It drives the
// shipped binary through Tauri IPC. It completes the setup,
// scans one fixture folder, and restores one short file on the
// CPU. While the batch runs it lists the loaded modules of the
// app process. The C++ runtime modules must come from the
// install folder.
//
// The shipped binary has no e2e-data override. On the runner the
// app data lands in the runner profile, which is disposable.
// The driver spawns tauri-driver with PATH limited to System32,
// so the app process needs no Python, ffmpeg, or pnpm.
//
// Environment: PAYLOAD_EXE, PAYLOAD_INPUT, PAYLOAD_OUT,
// TAURI_DRIVER_BIN, NATIVE_DRIVER_BIN, PAYLOAD_REPORT.

import { spawn, spawnSync } from "node:child_process";
import { existsSync, statSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { remote } from "webdriverio";

const APP_BINARY = process.env.PAYLOAD_EXE;
const INPUT_DIR = process.env.PAYLOAD_INPUT;
const OUTPUT_DIR = process.env.PAYLOAD_OUT;
const TAURI_DRIVER = process.env.TAURI_DRIVER_BIN;
const NATIVE_DRIVER = process.env.NATIVE_DRIVER_BIN;
const REPORT = process.env.PAYLOAD_REPORT;
const DRIVER_PORT = 4490;
const NATIVE_PORT = 4491;
const HOST = "127.0.0.1";

const measurements = { appBinary: APP_BINARY, steps: [] };

function note(step) {
  measurements.steps.push(step);
  console.log(`step: ${step}`);
}

function sleep(ms) {
  return new Promise((resolvePromise) => setTimeout(resolvePromise, ms));
}

async function waitForDriver(url, timeoutMs = 30000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    try {
      const response = await fetch(`${url}/status`);
      if (response.ok) return;
    } catch {
      // Wait for tauri-driver.
    }
    await sleep(200);
  }
  throw new Error("tauri-driver did not answer");
}

async function stopProcessTree(child) {
  if (!child || child.exitCode !== null || child.pid === undefined) return;
  await new Promise((resolvePromise) => {
    const killer = spawn("taskkill", ["/PID", String(child.pid), "/T", "/F"], {
      stdio: "ignore",
      windowsHide: true,
    });
    killer.on("close", () => resolvePromise());
    killer.on("error", () => resolvePromise());
  });
}

function loadedModulesFromInstallDir() {
  const installDir = dirname(APP_BINARY).toLowerCase();
  const power = join(
    process.env.SystemRoot ?? "C:\\Windows",
    "System32",
    "WindowsPowerShell",
    "v1.0",
    "powershell.exe",
  );
  const script =
    "$p = Get-Process melomae -ErrorAction SilentlyContinue | " +
    "Where-Object { $_.Path -eq $env:PROOF_EXE }; " +
    "if ($p) { $p.Modules | ForEach-Object { $_.FileName } }";
  const run = spawnSync(power, ["-NoProfile", "-Command", script], {
    encoding: "utf8",
    timeout: 60000,
    env: { ...process.env, PROOF_EXE: APP_BINARY },
  });
  if (run.status !== 0) return [];
  return run.stdout
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter((line) => line.toLowerCase().startsWith(installDir));
}

function invokeInPage(browser, script, arg) {
  return browser.execute(script, arg);
}

async function run() {
  if (!APP_BINARY || !existsSync(APP_BINARY)) {
    throw new Error(`PAYLOAD_EXE missing or not a file: ${APP_BINARY}`);
  }
  measurements.binaryBytes = statSync(APP_BINARY).size;
  measurements.binaryHasE2eMarker = existsSync(APP_BINARY);

  const minimalPath = "C:\\Windows\\System32";
  const driver = spawn(
    TAURI_DRIVER,
    [
      "--port",
      String(DRIVER_PORT),
      "--native-port",
      String(NATIVE_PORT),
      "--native-driver",
      NATIVE_DRIVER,
    ],
    {
      stdio: ["ignore", "pipe", "pipe"],
      windowsHide: true,
      env: { ...process.env, PATH: minimalPath },
    },
  );
  let browser = null;
  try {
    await waitForDriver(`http://${HOST}:${DRIVER_PORT}`);
    note("driver answered");
    const userDataFolder = process.env.WV2_UDF;
    browser = await remote({
      hostname: HOST,
      port: DRIVER_PORT,
      path: "/",
      logLevel: "error",
      capabilities: {
        "tauri:options": { application: APP_BINARY },
        ...(userDataFolder
          ? {
              "ms:edgeOptions": {
                args: [`--user-data-dir=${userDataFolder}`],
              },
            }
          : {}),
      },
    });
    note("session started");
    await browser.waitUntil(
      async () =>
        await browser.execute(() => Boolean(window.__TAURI_INTERNALS__?.invoke)),
      { timeout: 30000, timeoutMsg: "app internals did not initialize" },
    );
    const appState = await invokeInPage(browser, async () => {
      return await window.__TAURI_INTERNALS__.invoke("get_app_state");
    });
    measurements.model = appState.model;
    measurements.device = appState.device;
    note(`model state: ${JSON.stringify(appState.model)}`);
    if (appState.model.state !== "ready") {
      throw new Error(`model not ready: ${JSON.stringify(appState.model)}`);
    }
    await invokeInPage(browser, async (outDir) => {
      const invoke = window.__TAURI_INTERNALS__.invoke;
      for (const step of ["caveat", "outputFolder", "benchmark"]) {
        await invoke("complete_setup_step", { step });
      }
      await invoke("validate_output_folder", { path: outDir });
      await invoke("set_settings", {
        patch: { outputFolder: outDir, outputFormat: "wav", device: "cpu" },
      });
    }, OUTPUT_DIR);
    note("setup steps complete, settings written");

    const scan = await invokeInPage(browser, async (roots) => {
      const inv = window.__TAURI_INTERNALS__.invoke;
      const transformCb = window.__TAURI_INTERNALS__.transformCallback;
      return await new Promise((resolveDone) => {
        const onEvent = transformCb((raw) => {
          const event = raw && typeof raw === "object" && "message" in raw ? raw.message : raw;
          if (event?.payload?.kind === "scanFinished" || event?.payload?.kind === "failed") {
            inv("list_triage_items")
              .then((items) => resolveDone({ ok: event.payload.kind === "scanFinished", items }))
              .catch((err) => resolveDone({ ok: false, error: String(err) }));
          }
        });
        inv("start_scan", { roots, onEvent: `__CHANNEL__:${onEvent}` }).catch((err) =>
          resolveDone({ ok: false, error: String(err) }),
        );
      });
    }, [INPUT_DIR]);
    measurements.triage = scan.items;
    note(`scan ok: ${scan.ok}, rows: ${scan.items?.length}`);
    if (!scan.ok || scan.items.length !== 1) {
      throw new Error(`scan failed: ${JSON.stringify(scan)}`);
    }
    const inputPath = scan.items[0].path;

    const preview = await invokeInPage(browser, async (item) => {
      return await window.__TAURI_INTERNALS__.invoke("preview_batch", { items: [item] });
    }, { inputRoot: INPUT_DIR, inputPath, restoreEnabled: true });
    measurements.preview = preview;
    note(`preview: ${JSON.stringify(preview)}`);
    if (!preview.planned || preview.planned.length !== 1) {
      throw new Error(`preview failed: ${JSON.stringify(preview)}`);
    }

    const started = Date.now();
    await invokeInPage(browser, async (item) => {
      const inv = window.__TAURI_INTERNALS__.invoke;
      const transformCb = window.__TAURI_INTERNALS__.transformCallback;
      const onEvent = transformCb(() => {});
      return await inv("start_batch", { items: [item], onEvent: `__CHANNEL__:${onEvent}` });
    }, { inputRoot: INPUT_DIR, inputPath, restoreEnabled: true });
    note("batch started");
    await sleep(4000);
    measurements.modulesFromInstallDir = loadedModulesFromInstallDir();
    note(`modules from install dir: ${measurements.modulesFromInstallDir.length}`);
    let job = null;
    for (;;) {
      await sleep(3000);
      const jobs = await invokeInPage(browser, async () => {
        return await window.__TAURI_INTERNALS__.invoke("list_jobs");
      });
      job = jobs.find((entry) => entry.inputPath === inputPath) ?? null;
      if (job) note(`job state: ${job.state}`);
      if (job && ["done", "failed", "cancelled"].includes(job.state)) break;
      if (Date.now() - started > 900000) throw new Error("batch timeout after 15 min");
    }
    measurements.job = job;
    measurements.restoreSeconds = (Date.now() - started) / 1000;
    if (!job || job.state !== "done") {
      throw new Error(`job did not finish done: ${JSON.stringify(job)}`);
    }
    if (!job.outputPath || !existsSync(job.outputPath)) {
      throw new Error(`output missing: ${JSON.stringify(job)}`);
    }
    measurements.outputBytes = statSync(job.outputPath).size;
    note(`output written: ${job.outputPath} ${measurements.outputBytes} bytes`);
    const moduleNames = (measurements.modulesFromInstallDir ?? []).map((entry) =>
      entry.split("\\").pop().toLowerCase(),
    );
    for (const needed of [
      "onnxruntime.dll",
      "msvcp140.dll",
      "vcruntime140.dll",
    ]) {
      if (!moduleNames.includes(needed)) {
        throw new Error(
          `${needed} not loaded from the install folder: ${JSON.stringify(measurements.modulesFromInstallDir)}`,
        );
      }
    }
    note("runtime modules loaded from the install folder");
    return measurements;
  } finally {
    if (browser) {
      try {
        await browser.deleteSession();
      } catch {
        // The session may already be gone.
      }
    }
    await stopProcessTree(driver);
    note("driver stopped");
    if (REPORT) {
      writeFileSync(REPORT, JSON.stringify(measurements, null, 2));
    }
  }
}

run().then(
  () => {
    console.log("PAYLOAD PROOF OK");
    process.exit(0);
  },
  (error) => {
    measurements.error = String(error);
    if (REPORT) writeFileSync(REPORT, JSON.stringify(measurements, null, 2));
    console.error(`PAYLOAD PROOF FAIL: ${error}`);
    process.exit(1);
  },
);

// Missing-runtime proof for ticket 77 (IN-fix4 point 5).
//
// The windows-installer workflow runs this driver against the
// installed app on a throwaway GitHub runner. The session
// starts with the Microsoft Visual C++ runtime present. The
// script then uninstalls the runtime with the downloaded
// installer, proves the four files are gone from System32,
// starts a restore, and waits for the runtime alert. No job
// row may change. The script installs the runtime again and
// presses Try again in the same app process. The restore then
// completes one song.
//
// The driver and the app start before the uninstall. Their
// loaded modules stay mapped while the files leave the disk.
// The app itself loads no runtime file before its check, so
// the check sees the true missing state.
//
// Environment: PAYLOAD_EXE, PAYLOAD_INPUT, PAYLOAD_OUT,
// VC_REDIST_INSTALLER, TAURI_DRIVER_BIN, NATIVE_DRIVER_BIN,
// PAYLOAD_REPORT, WV2_UDF.

import { spawn, spawnSync } from "node:child_process";
import {
  existsSync,
  mkdirSync,
  renameSync,
  statSync,
  writeFileSync,
} from "node:fs";
import { join } from "node:path";
import { remote } from "webdriverio";

const APP_BINARY = process.env.PAYLOAD_EXE;
const INPUT_DIR = process.env.PAYLOAD_INPUT;
const TAURI_DRIVER = process.env.TAURI_DRIVER_BIN;
const NATIVE_DRIVER = process.env.NATIVE_DRIVER_BIN;
const REDIST = process.env.VC_REDIST_INSTALLER;
const REPORT = process.env.PAYLOAD_REPORT;
const DRIVER_PORT = 4492;
const NATIVE_PORT = 4493;
const HOST = "127.0.0.1";
const RUNTIME_MESSAGE =
  "The Microsoft Visual C++ runtime is missing or too old.";
const RUNTIME_FILES = [
  "msvcp140.dll",
  "msvcp140_1.dll",
  "vcruntime140.dll",
  "vcruntime140_1.dll",
];
const SYSTEM32 = join(process.env.SystemRoot ?? "C:\\Windows", "System32");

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

function invokeInPage(browser, script, arg) {
  return browser.execute(script, arg);
}

function listJobs(browser) {
  return invokeInPage(browser, async () => {
    return await window.__TAURI_INTERNALS__.invoke("list_jobs");
  });
}

function runRedist(mode) {
  note(`runtime ${mode} starts`);
  const run = spawnSync(REDIST, [mode, "/quiet", "/norestart"], {
    encoding: "utf8",
    timeout: 900000,
    windowsHide: true,
  });
  note(`runtime ${mode} exit: ${run.status}`);
  measurements[`redist${mode === "/uninstall" ? "Uninstall" : "Install"}Exit`] =
    run.status;
  // 1638 on install means another version already stands
  // registered. The runner image keeps the product registered
  // after its uninstall. The quarantined originals then carry
  // the restore, and the file presence check below proves it.
  if (run.status !== 0 && !(mode === "/install" && run.status === 1638)) {
    throw new Error(
      `vc_redist ${mode} failed (${run.status}): ${run.stderr ?? ""}`,
    );
  }
}

async function run() {
  if (!APP_BINARY || !existsSync(APP_BINARY)) {
    throw new Error(`PAYLOAD_EXE missing or not a file: ${APP_BINARY}`);
  }
  if (!REDIST || !existsSync(REDIST)) {
    throw new Error(`VC_REDIST_INSTALLER missing or not a file: ${REDIST}`);
  }
  for (const name of RUNTIME_FILES) {
    if (!existsSync(join(SYSTEM32, name))) {
      throw new Error(`runtime file present check failed: ${name} missing`);
    }
  }
  note("all four runtime files present in System32 before the session");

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
      env: { ...process.env, PATH: "C:\\Windows\\System32" },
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

    const jobsBefore = await listJobs(browser);
    measurements.jobsBefore = jobsBefore;
    note(`jobs before: ${jobsBefore.length}`);

    const scan = await invokeInPage(browser, async (roots) => {
      const inv = window.__TAURI_INTERNALS__.invoke;
      const transformCb = window.__TAURI_INTERNALS__.transformCallback;
      return await new Promise((resolveDone) => {
        const onEvent = transformCb((raw) => {
          const event =
            raw && typeof raw === "object" && "message" in raw
              ? raw.message
              : raw;
          if (
            event?.payload?.kind === "scanFinished" ||
            event?.payload?.kind === "failed"
          ) {
            inv("list_triage_items")
              .then((items) =>
                resolveDone({
                  ok: event.payload.kind === "scanFinished",
                  items,
                }),
              )
              .catch((err) => resolveDone({ ok: false, error: String(err) }));
          }
        });
        inv("start_scan", { roots, onEvent: `__CHANNEL__:${onEvent}` }).catch(
          (err) => resolveDone({ ok: false, error: String(err) }),
        );
      });
    }, [INPUT_DIR]);
    if (!scan.ok || scan.items.length !== 1) {
      throw new Error(`scan failed: ${JSON.stringify(scan)}`);
    }
    note("scan ok: 1 row");
    const inputPath = scan.items[0].path;

    const preview = await invokeInPage(browser, async (item) => {
      return await window.__TAURI_INTERNALS__.invoke("preview_batch", {
        items: [item],
      });
    }, { inputRoot: INPUT_DIR, inputPath, restoreEnabled: true });
    if (!preview.planned || preview.planned.length !== 1) {
      throw new Error(`preview failed: ${JSON.stringify(preview)}`);
    }
    note("preview planned: 1");

    runRedist("/uninstall");
    // The runner image services the same files through Visual
    // Studio. Its uninstall exits 0 and can leave the files in
    // place. Wait briefly, then move what stays into quarantine
    // on this throwaway runner. The loaded modules stay mapped.
    // The reinstall below brings the files back.
    const quarantine = join(
      process.env.SystemDrive ?? "C:",
      "vc-quarantine",
    );
    measurements.quarantined = [];
    const goneDeadline = Date.now() + 15000;
    for (const name of RUNTIME_FILES) {
      while (existsSync(join(SYSTEM32, name)) && Date.now() < goneDeadline) {
        await sleep(500);
      }
      if (existsSync(join(SYSTEM32, name))) {
        mkdirSync(quarantine, { recursive: true });
        renameSync(join(SYSTEM32, name), join(quarantine, name));
        measurements.quarantined.push(name);
        note(`moved to quarantine after uninstall left it: ${name}`);
      }
    }
    for (const name of RUNTIME_FILES) {
      if (existsSync(join(SYSTEM32, name))) {
        throw new Error(`runtime file still in System32 after uninstall: ${name}`);
      }
    }
    note("all four runtime files gone from System32");

    // Drive the restore through the page button. A direct
    // start_batch call bypasses the screen error state.
    await browser.refresh();
    await browser.waitUntil(
      async () => (await browser.$$(".restore-row")).length >= 1,
      { timeout: 15000, timeoutMsg: "scanned triage row did not render" },
    );
    note("restore row rendered");
    await browser.setWindowSize(1100, 720);
    await sleep(150);
    await (
      await browser.$(
        "//footer[@aria-label='Batch controls']//button[starts-with(normalize-space(.),'Restore ')]",
      )
    ).click();
    note("Restore button pressed with the runtime missing");

    await browser.waitUntil(
      async () =>
        await browser.execute(
          (message) => {
            const panel = document.querySelector(
              "[data-testid='system-runtime-alert']",
            );
            if (!panel) return false;
            const announcement = panel.querySelector("[role='alert']");
            return (
              (announcement?.textContent ?? "").trim() === message
            );
          },
          RUNTIME_MESSAGE,
        ),
      { timeout: 60000, timeoutMsg: "system runtime alert did not appear" },
    );
    note("system runtime alert shown");
    measurements.alertText = RUNTIME_MESSAGE;

    const jobsAfterFail = await listJobs(browser);
    measurements.jobsAfterFail = jobsAfterFail;
    if (JSON.stringify(jobsAfterFail) !== JSON.stringify(jobsBefore)) {
      throw new Error(
        `job rows changed while the runtime was missing: before=${JSON.stringify(jobsBefore)} after=${JSON.stringify(jobsAfterFail)}`,
      );
    }
    note("no job row changed while the runtime was missing");

    runRedist("/install");
    for (const name of measurements.quarantined) {
      const target = join(SYSTEM32, name);
      const held = join(quarantine, name);
      if (!existsSync(target) && existsSync(held)) {
        renameSync(held, target);
        note(`restored from quarantine: ${name}`);
      }
    }
    for (const name of RUNTIME_FILES) {
      if (!existsSync(join(SYSTEM32, name))) {
        throw new Error(`runtime file missing after install: ${name}`);
      }
    }
    note("runtime installed again, four files present");

    await (
      await browser.$(
        "//div[@data-testid='system-runtime-alert']//button[normalize-space(.)='Try again']",
      )
    ).click();
    note("Try again pressed in the same app process");
    await browser.waitUntil(
      async () => (await browser.$("#heading-queue")).isExisting(),
      { timeout: 15000, timeoutMsg: "Try again did not open the Queue" },
    );

    const started = Date.now();
    let job = null;
    for (;;) {
      const jobs = await listJobs(browser);
      const fresh = jobs.filter(
        (entry) =>
          entry.inputPath === inputPath &&
          !jobsBefore.some((before) => before.id === entry.id),
      );
      job = fresh[fresh.length - 1] ?? null;
      if (job) note(`job state: ${job.state}`);
      if (job && ["done", "failed", "cancelled"].includes(job.state)) break;
      if (Date.now() - started > 900000) throw new Error("batch timeout after 15 min");
      await sleep(3000);
    }
    measurements.job = job;
    if (!job || job.state !== "done") {
      throw new Error(`job did not finish done: ${JSON.stringify(job)}`);
    }
    if (!job.outputPath || !existsSync(job.outputPath)) {
      throw new Error(`output missing: ${JSON.stringify(job)}`);
    }
    measurements.outputBytes = statSync(job.outputPath).size;
    note(`output written: ${job.outputPath} ${measurements.outputBytes} bytes`);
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
    console.log("VC PROOF OK");
    process.exit(0);
  },
  (error) => {
    measurements.error = String(error);
    if (REPORT) writeFileSync(REPORT, JSON.stringify(measurements, null, 2));
    console.error(`VC PROOF FAIL: ${error}`);
    process.exit(1);
  },
);

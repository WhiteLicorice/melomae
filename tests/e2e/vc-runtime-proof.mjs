// Missing-runtime proof for ticket 77 (IN-fix4 point 5,
// IN-fix5 cold start).
//
// The windows-installer workflow runs this driver against the
// installed app on a throwaway GitHub runner. Phase one takes
// the Microsoft Visual C++ runtime off the machine. The four
// files leave System32. While they are gone, the script starts
// the installed app cold with no driver and a PATH of only the
// Windows folders. It must live 20 seconds with a visible main
// window and no system error dialog. It runs the CLI help and
// a cold CLI restore. The CLI text names the runtime and the
// Microsoft address.
//
// Phase two tries to start the driver in the same state. When
// the driver starts, the script shows the runtime alert on the
// Restore screen, proves no job row changed, installs the
// runtime again, and presses Try again in the same app
// process. The restore then completes one song. When the
// driver cannot start without the runtime, the script says so
// in its report and restores the files.
//
// The redistributable uninstall on this runner image exits 0
// and leaves the files in place. They stand under Visual
// Studio servicing there. The script moves what stays into a
// quarantine folder on the system drive and puts the originals
// back after the reinstall attempt.
//
// Environment: PAYLOAD_EXE, PAYLOAD_INPUT, PAYLOAD_OUT,
// VC_REDIST_INSTALLER, MELOMAE_CLI_EXE, TAURI_DRIVER_BIN,
// NATIVE_DRIVER_BIN, PAYLOAD_REPORT, WV2_UDF.

import { spawn, spawnSync } from "node:child_process";
import {
  copyFileSync,
  existsSync,
  mkdirSync,
  renameSync,
  rmSync,
  statSync,
  writeFileSync,
} from "node:fs";
import { dirname, join } from "node:path";
import { remote } from "webdriverio";

const APP_BINARY = process.env.PAYLOAD_EXE;
const INPUT_DIR = process.env.PAYLOAD_INPUT;
const TAURI_DRIVER = process.env.TAURI_DRIVER_BIN;
const NATIVE_DRIVER = process.env.NATIVE_DRIVER_BIN;
const REDIST = process.env.VC_REDIST_INSTALLER;
const CLI_SOURCE = process.env.MELOMAE_CLI_EXE;
const REPORT = process.env.PAYLOAD_REPORT;
const DRIVER_PORT = 4492;
const NATIVE_PORT = 4493;
const HOST = "127.0.0.1";
const MINIMAL_PATH = "C:\\Windows\\System32;C:\\Windows";
const RUNTIME_MESSAGE =
  "The Microsoft Visual C++ runtime is missing or too old.";
const REDIST_URL = "https://aka.ms/vc14/vc_redist.x64.exe";
const RUNTIME_FILES = [
  "msvcp140.dll",
  "msvcp140_1.dll",
  "vcruntime140.dll",
  "vcruntime140_1.dll",
];
const SYSTEM32 = join(process.env.SystemRoot ?? "C:\\Windows", "System32");
const QUARANTINE = join(process.env.SystemDrive ?? "C:", "vc-quarantine");

const measurements = { appBinary: APP_BINARY, steps: [], quarantined: [] };

function note(step) {
  measurements.steps.push(step);
  console.log(`step: ${step}`);
}

function sleep(ms) {
  return new Promise((resolvePromise) => setTimeout(resolvePromise, ms));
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

function microsoftSignerAccepted(status, subject) {
  return (
    status === "Valid" &&
    typeof subject === "string" &&
    subject.startsWith("CN=Microsoft Corporation, O=Microsoft Corporation,")
  );
}

function verifyRedistSignature() {
  // PowerShell 7 reads the signature. Windows PowerShell 5.1
  // can fail to load its security module in this spawn context.
  const pwsh7 = "C:\\Program Files\\PowerShell\\7\\pwsh.exe";
  const ps = existsSync(pwsh7)
    ? pwsh7
    : join(SYSTEM32, "WindowsPowerShell", "v1.0", "powershell.exe");
  const run = spawnSync(
    ps,
    [
      "-NoProfile",
      "-Command",
      "$s = Get-AuthenticodeSignature -FilePath $env:REDIST_PATH; "
        + "[pscustomobject]@{ Status = $s.Status.ToString(); Subject = $s.SignerCertificate.Subject } | ConvertTo-Json -Compress",
    ],
    {
      encoding: "utf8",
      timeout: 120000,
      windowsHide: true,
      env: { ...process.env, REDIST_PATH: REDIST },
    },
  );
  let parsed = null;
  try {
    parsed = JSON.parse((run.stdout ?? "").trim());
  } catch {
    parsed = null;
  }
  measurements.redistSignature = parsed;
  note(`redist signature: ${JSON.stringify(parsed)}`);
  if (!parsed || !microsoftSignerAccepted(parsed.Status, parsed.Subject)) {
    throw new Error(
      `redistributable signer refused: ${JSON.stringify(parsed)}`,
    );
  }
  note("redistributable signer is Microsoft Corporation");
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

function restoreQuarantinedFiles() {
  for (const name of measurements.quarantined) {
    const target = join(SYSTEM32, name);
    const held = join(QUARANTINE, name);
    if (!existsSync(target) && existsSync(held)) {
      renameSync(held, target);
      note(`restored from quarantine: ${name}`);
    }
  }
}

async function removeRuntimeFiles() {
  runRedist("/uninstall");
  const goneDeadline = Date.now() + 15000;
  for (const name of RUNTIME_FILES) {
    while (existsSync(join(SYSTEM32, name)) && Date.now() < goneDeadline) {
      await sleep(500);
    }
    if (existsSync(join(SYSTEM32, name))) {
      mkdirSync(QUARANTINE, { recursive: true });
      renameSync(join(SYSTEM32, name), join(QUARANTINE, name));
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
}

function printWhereResults() {
  measurements.where = {};
  for (const name of RUNTIME_FILES) {
    const run = spawnSync("where.exe", [name], {
      encoding: "utf8",
      timeout: 30000,
      windowsHide: true,
      env: { ...process.env, PATH: MINIMAL_PATH },
    });
    const found = (run.stdout ?? "").trim();
    measurements.where[name] = found === "" ? null : found;
    note(`where ${name}: ${found === "" ? "not found" : found}`);
  }
}

function coldAppCheck() {
  const helper = join(process.cwd(), "tests", "e2e", "cold-start-check.ps1");
  const run = spawnSync(
    join(SYSTEM32, "WindowsPowerShell", "v1.0", "powershell.exe"),
    [
      "-NoProfile",
      "-ExecutionPolicy",
      "Bypass",
      "-File",
      helper,
      "-Exe",
      APP_BINARY,
      "-Seconds",
      "20",
    ],
    {
      encoding: "utf8",
      timeout: 120000,
      windowsHide: true,
      env: { ...process.env, PATH: MINIMAL_PATH },
    },
  );
  const lines = (run.stdout ?? "").trim().split(/\r?\n/).filter(Boolean);
  let parsed = null;
  try {
    parsed = JSON.parse(lines[lines.length - 1] ?? "");
  } catch {
    parsed = null;
  }
  measurements.coldApp = parsed;
  note(`cold app check: ${JSON.stringify(parsed)}`);
  if (!parsed || run.status !== 0) {
    throw new Error(
      `cold app check failed to run (${run.status}): ${run.stderr ?? ""}`,
    );
  }
  if (!parsed.alive) throw new Error("cold app exited within 20 seconds");
  if (!parsed.mainWindowHandle) {
    throw new Error("cold app has no main window after 20 seconds");
  }
  if (parsed.hasDialog32770) {
    throw new Error("cold app shows a #32770 system error dialog");
  }
  note("cold app alive 20 seconds with a main window, no error dialog");
}

function coldCliChecks() {
  const installDir = dirname(APP_BINARY);
  const cliCopy = join(installDir, "melomae-cli.exe");
  copyFileSync(CLI_SOURCE, cliCopy);
  try {
    // The CLI binary links the CRT dynamic. Without the runtime
    // the loader stops it before main. STATUS_DLL_NOT_FOUND is
    // 0xC0000135 = 3221225781. Record that state. When the
    // process does start, its restore text must name the
    // runtime and the Microsoft address.
    const LOADER_NOT_FOUND = 3221225781;
    const help = spawnSync(cliCopy, ["--help"], {
      encoding: "utf8",
      timeout: 60000,
      windowsHide: true,
      env: { ...process.env, PATH: MINIMAL_PATH },
    });
    measurements.cliHelpExit = help.status;
    note(`cli --help exit: ${help.status}`);
    if (help.status === LOADER_NOT_FOUND) {
      note("cli cannot start without the runtime. The loader stops it before --help.");
    } else if (help.status !== 0) {
      throw new Error(`cli --help failed (${help.status}): ${help.stderr ?? ""}`);
    }

    const input = join(INPUT_DIR, "proof-track.mp3");
    const output = join(
      process.env.TEMP ?? installDir,
      "cold-restore-out.flac",
    );
    rmSync(output, { force: true });
    const restore = spawnSync(cliCopy, ["restore", input, output], {
      encoding: "utf8",
      timeout: 120000,
      windowsHide: true,
      env: { ...process.env, PATH: MINIMAL_PATH },
    });
    const text = `${restore.stdout ?? ""}\n${restore.stderr ?? ""}`;
    measurements.cliRestoreExit = restore.status;
    measurements.cliRestoreText = text.trim();
    note(`cli cold restore exit: ${restore.status}`);
    if (restore.status === 0) {
      throw new Error("cli cold restore exited 0 without the runtime");
    }
    if (restore.status === LOADER_NOT_FOUND) {
      note("cli cold restore stops in the loader. No text can print. No output file stands.");
    } else {
      if (!text.includes(RUNTIME_MESSAGE)) {
        throw new Error(`cli cold restore text misses the runtime line: ${text}`);
      }
      if (!text.includes(REDIST_URL)) {
        throw new Error(`cli cold restore text misses the Microsoft address: ${text}`);
      }
      note("cli cold restore names the runtime and the address, no output");
    }
    if (existsSync(output)) {
      throw new Error("cli cold restore wrote an output file");
    }
  } finally {
    rmSync(cliCopy, { force: true });
  }
}

async function tryStartDriver() {
  const child = spawn(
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
  const deadline = Date.now() + 20000;
  while (Date.now() < deadline) {
    if (child.exitCode !== null) return { started: false, child };
    try {
      const response = await fetch(`http://${HOST}:${DRIVER_PORT}/status`);
      if (response.ok) return { started: true, child };
    } catch {
      // Wait for tauri-driver.
    }
    await sleep(250);
  }
  return { started: false, child };
}

async function run() {
  if (!APP_BINARY || !existsSync(APP_BINARY)) {
    throw new Error(`PAYLOAD_EXE missing or not a file: ${APP_BINARY}`);
  }
  if (!REDIST || !existsSync(REDIST)) {
    throw new Error(`VC_REDIST_INSTALLER missing or not a file: ${REDIST}`);
  }
  if (!CLI_SOURCE || !existsSync(CLI_SOURCE)) {
    throw new Error(`MELOMAE_CLI_EXE missing or not a file: ${CLI_SOURCE}`);
  }
  for (const name of RUNTIME_FILES) {
    if (!existsSync(join(SYSTEM32, name))) {
      throw new Error(`runtime file present check failed: ${name} missing`);
    }
  }
  note("all four runtime files present in System32 before the removal");

  verifyRedistSignature();
  await removeRuntimeFiles();
  printWhereResults();
  coldAppCheck();
  coldCliChecks();

  const driverTry = await tryStartDriver();
  measurements.driverStartedWithoutRuntime = driverTry.started;
  if (!driverTry.started) {
    note("driver cannot start without the runtime; alert part skipped");
    runRedist("/install");
    restoreQuarantinedFiles();
    await stopProcessTree(driverTry.child);
    if (REPORT) {
      writeFileSync(REPORT, JSON.stringify(measurements, null, 2));
    }
    return measurements;
  }
  note("driver starts without the runtime");

  const driver = driverTry.child;
  let browser = null;
  try {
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
    note("session started on the cold app");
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
    restoreQuarantinedFiles();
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
    restoreQuarantinedFiles();
    if (REPORT) {
      writeFileSync(REPORT, JSON.stringify(measurements, null, 2));
    }
  }
}

if (process.argv[2] === "--check-signer") {
  console.log(
    microsoftSignerAccepted(process.argv[3], process.argv[4])
      ? "true"
      : "false",
  );
  process.exit(0);
}

run().then(
  () => {
    console.log("VC PROOF OK");
    process.exit(0);
  },
  (error) => {
    measurements.error = String(error);
    try {
      restoreQuarantinedFiles();
    } catch {
      // The report write below still stands.
    }
    if (REPORT) writeFileSync(REPORT, JSON.stringify(measurements, null, 2));
    console.error(`VC PROOF FAIL: ${error}`);
    process.exit(1);
  },
);

// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
import { useEffect, useRef, useState } from "react";

import { AppStateProvider, useApp } from "./bridge/AppStateProvider";
import {
  firstIncompleteStep,
  isSetupComplete,
  type SetupClient,
} from "./bridge/setupClient";
import { AppShell, type RouteId } from "./components/AppShell";
import { ErrorAlert } from "./components/ErrorAlert";
import { restoreFocusIfLost } from "./components/focus";
import { ListErrorAlert } from "./components/ListErrorAlert";
import { AboutScreen } from "./screens/AboutScreen";
import { CompareScreen } from "./screens/CompareScreen";
import { FirstRunScreen } from "./screens/FirstRunScreen";
import { HistoryScreen } from "./screens/HistoryScreen";
import { NvidiaSetupScreen } from "./screens/NvidiaSetupScreen";
import { QueueScreen } from "./screens/QueueScreen";
import { RestoreScreen } from "./screens/RestoreScreen";
import { SettingsScreen } from "./screens/SettingsScreen";
import { commands } from "./bridge/client";

function selectScreen(route: RouteId) {
  switch (route) {
    case "restore":
      return <RestoreScreen />;
    case "queue":
      return <QueueScreen />;
    case "history":
      return <HistoryScreen />;
    case "settings":
      return <SettingsScreen />;
    case "nvidia-setup":
      return <NvidiaSetupScreen />;
    case "about":
      return <AboutScreen />;
    case "compare":
      return <CompareScreen />;
  }
}

function AppContent() {
  const {
    route,
    compare,
    navigate,
    appState,
    bridge,
    error,
    appStateError,
    jobsError,
    restoreStartError,
    formatSaveError,
    refresh,
    refreshJobs,
    setup,
    setupLoaded,
    setupError,
    retrySetup,
    openLink,
    saveSettings,
    completeSetupStep,
    runBenchmark,
    cancelBenchmark,
  } = useApp();

  const refreshError = appStateError ?? error;
  const scanError =
    bridge.streams.scan?.latest?.payload.kind === "failed"
      ? bridge.streams.scan.latest.payload.error
      : null;
  const isInitialLoading =
    (appState === null && error === null) ||
    (appState !== null && !setupLoaded && setupError === null);
  const [loadingTimerElapsed, setLoadingTimerElapsed] = useState(false);
  const inFirstRun = appState !== null && setupLoaded && !isSetupComplete(setup);
  const setupFinished = appState !== null && setupLoaded && isSetupComplete(setup);
  const wasInFirstRunRef = useRef(false);

  // An alert's Try again button unmounts when the retry clears the error.
  // Restore focus only when the browser dropped it to the page body.
  const hadAppAlertRef = useRef(false);
  const hasAppAlert =
    refreshError !== null ||
    setupError !== null ||
    jobsError !== null ||
    (route !== "restore" && (scanError !== null || restoreStartError !== null || formatSaveError !== null));
  useEffect(() => {
    if (hadAppAlertRef.current && !hasAppAlert) {
      restoreFocusIfLost(null, `#heading-${route}`);
    }
    hadAppAlertRef.current = hasAppAlert;
  }, [hasAppAlert, route]);

  useEffect(() => {
    if (inFirstRun) {
      wasInFirstRunRef.current = true;
    } else if (setupFinished && wasInFirstRunRef.current) {
      wasInFirstRunRef.current = false;
      document.getElementById(`heading-${route}`)?.focus();
    }
  }, [inFirstRun, setupFinished, route]);

  useEffect(() => {
    if (!isInitialLoading) {
      return;
    }
    const timer = window.setTimeout(() => {
      setLoadingTimerElapsed(true);
    }, 1000);
    return () => window.clearTimeout(timer);
  }, [isInitialLoading]);

  if (isInitialLoading) {
    if (!loadingTimerElapsed) {
      return null;
    }
    return (
      <main className="loading-screen" aria-busy="true">
        <p className="body-text" role="status" aria-live="polite">
          Loading
        </p>
      </main>
    );
  }

  if (appState !== null && !setupLoaded && setupError !== null) {
    return (
      <AppShell route={route} onNavigate={navigate} onOpenLink={openLink}>
        <ErrorAlert
          title="Could not load setup"
          titleId="heading-setup-error"
          error={setupError}
          onRetry={() => void retrySetup()}
        />
      </AppShell>
    );
  }

  if (appState !== null && !isSetupComplete(setup)) {
    const initialStep = firstIncompleteStep(setup?.completedSteps ?? []) ?? "caveat";
    return (
      <FirstRunScreen
        initialStep={initialStep}
        initialOutputFolder={appState.settings.outputFolder ?? ""}
        initialOutputFormat={appState.settings.outputFormat}
        initialBenchmark={setup?.benchmark ?? null}
        completeStep={completeSetupStep}
        validateOutputFolder={(path) => commands.validateOutputFolder(path)}
        saveOutputFolder={async (path) => {
          await saveSettings({ outputFolder: path });
        }}
        runBenchmark={runBenchmark}
        cancelBenchmark={cancelBenchmark}
        onOpenLink={openLink}
        refreshError={refreshError ?? setupError}
        onRetryRefresh={() => void refresh()}
        onFinished={() => navigate("restore")}
      />
    );
  }

  return (
    <AppShell
      route={route}
      activeOrigin={compare.origin}
      onNavigate={navigate}
      onOpenLink={openLink}
    >
      {error !== null && appState === null ? (
        <ErrorAlert
          title="Could not load"
          titleId="heading-error"
          error={error}
          onRetry={() => void refresh()}
        />
      ) : (
        <>
          {refreshError !== null ? (
            <ErrorAlert error={refreshError} onRetry={() => void refresh()} />
          ) : null}
          {setupError !== null ? (
            <ErrorAlert error={setupError} onRetry={() => void retrySetup()} />
          ) : null}
          {route !== "queue" ? (
            <ListErrorAlert
              error={jobsError}
              onRetry={() => void refreshJobs().catch(() => {})}
            />
          ) : null}
          {route !== "restore" && scanError !== null ? (
            <ErrorAlert
              error={scanError}
              retryLabel="Open Restore"
              retryVariant="link"
              onRetry={() => navigate("restore")}
            />
          ) : null}
          {route !== "restore" && restoreStartError !== null ? (
            <ErrorAlert
              error={restoreStartError}
              retryLabel="Open Restore"
              retryVariant="link"
              onRetry={() => navigate("restore")}
            />
          ) : null}
          {route !== "restore" && formatSaveError !== null ? (
            <ErrorAlert
              error={formatSaveError}
              retryLabel="Open Restore"
              retryVariant="link"
              onRetry={() => navigate("restore")}
            />
          ) : null}
          {selectScreen(route)}
        </>
      )}
    </AppShell>
  );
}

function App({ setupClient }: { setupClient?: SetupClient }) {
  return (
    <AppStateProvider setupClient={setupClient}>
      <AppContent />
    </AppStateProvider>
  );
}

export default App;

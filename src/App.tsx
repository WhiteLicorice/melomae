import { AppStateProvider, useApp } from "./bridge/AppStateProvider";
import {
  firstIncompleteStep,
  isSetupComplete,
  type SetupClient,
} from "./bridge/setupClient";
import { AppShell, type RouteId } from "./components/AppShell";
import { ErrorAlert } from "./components/ErrorAlert";
import { ListErrorAlert } from "./components/ListErrorAlert";
import { AboutScreen } from "./screens/AboutScreen";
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
  }
}

function AppContent() {
  const {
    route,
    navigate,
    appState,
    error,
    appStateError,
    jobsError,
    triageError,
    refresh,
    refreshJobs,
    refreshTriage,
    setup,
    setupLoaded,
    setupError,
    retrySetup,
    saveSettings,
    completeSetupStep,
    runBenchmark,
    cancelBenchmark,
  } = useApp();

  const refreshError = appStateError ?? error;

  if (appState !== null && !setupLoaded) {
    if (setupError !== null) {
      return (
        <AppShell route={route} onNavigate={navigate}>
          <ErrorAlert
            title="Could not load setup"
            titleId="heading-setup-error"
            error={setupError}
            onRetry={() => void retrySetup()}
          />
        </AppShell>
      );
    }
    return null;
  }

  if (appState !== null && !isSetupComplete(setup)) {
    const initialStep = firstIncompleteStep(setup?.completedSteps ?? []) ?? "caveat";
    return (
      <FirstRunScreen
        initialStep={initialStep}
        initialOutputFolder={appState.settings.outputFolder ?? ""}
        initialBenchmark={setup?.benchmark ?? null}
        completeStep={completeSetupStep}
        validateOutputFolder={(path) => commands.validateOutputFolder(path)}
        saveOutputFolder={async (path) => {
          await saveSettings({ outputFolder: path });
        }}
        runBenchmark={runBenchmark}
        cancelBenchmark={cancelBenchmark}
        refreshError={refreshError}
        onRetryRefresh={() => void refresh()}
        onFinished={() => navigate("restore")}
      />
    );
  }

  return (
    <AppShell route={route} onNavigate={navigate}>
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
          {route !== "queue" ? (
            <>
              <ListErrorAlert
                error={jobsError}
                onRetry={() => void refreshJobs().catch(() => {})}
              />
              <ListErrorAlert
                error={triageError}
                onRetry={() => void refreshTriage().catch(() => {})}
              />
            </>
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

import { AppStateProvider, useApp } from "./bridge/AppStateProvider";
import {
  firstIncompleteStep,
  isSetupComplete,
  type SetupClient,
} from "./bridge/setupClient";
import { AppShell, type RouteId } from "./components/AppShell";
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
    refresh,
    setup,
    setupLoaded,
    saveSettings,
    completeSetupStep,
    runBenchmark,
    cancelBenchmark,
  } = useApp();

  if (appState !== null && setupLoaded && !isSetupComplete(setup)) {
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
        onFinished={() => navigate("restore")}
      />
    );
  }

  return (
    <AppShell route={route} onNavigate={navigate}>
      {error !== null && appState === null ? (
        <section className="panel error-banner" aria-labelledby="heading-error">
          <h1 id="heading-error" className="screen-title" tabIndex={-1}>
            Melomae could not load
          </h1>
          <p className="body-text" role="alert">
            {error.message}
          </p>
          <div className="error-actions">
            <button
              type="button"
              className="btn btn-primary"
              onClick={() => void refresh()}
            >
              Try again
            </button>
          </div>
          <details className="disclosure">
            <summary className="disclosure-summary">Details</summary>
            <pre className="detail-pre mono">{error.detail}</pre>
          </details>
        </section>
      ) : (
        selectScreen(route)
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

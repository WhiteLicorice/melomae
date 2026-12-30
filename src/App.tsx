import { AppStateProvider, useApp } from "./bridge/AppStateProvider";
import { AppShell, type RouteId } from "./components/AppShell";
import { HistoryScreen } from "./screens/HistoryScreen";
import { QueueScreen } from "./screens/QueueScreen";
import { RestoreScreen } from "./screens/RestoreScreen";
import { SettingsScreen } from "./screens/SettingsScreen";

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
  }
}

function AppContent() {
  const { route, navigate, appState, error, refresh } = useApp();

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

function App() {
  return (
    <AppStateProvider>
      <AppContent />
    </AppStateProvider>
  );
}

export default App;

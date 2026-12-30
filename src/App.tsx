import { useEffect, useRef, useState } from "react";

import type {
  AppStateView,
  CommandError,
  SettingsPatch,
  SettingsView,
} from "./bindings";
import { attachAll, commands, loadAppState } from "./bridge/client";
import {
  applyEnvelope,
  applySnapshot,
  createBridgeState,
  type BridgeState,
} from "./bridge/reducer";
import { AppShell, type RouteId } from "./components/AppShell";
import { SettingsScreen } from "./components/SettingsScreen";

const ROUTE_LABELS: Record<RouteId, string> = {
  restore: "Restore",
  queue: "Queue",
  history: "History",
  settings: "Settings",
};

function isCommandError(value: unknown): value is CommandError {
  return (
    typeof value === "object" &&
    value !== null &&
    "code" in value &&
    "message" in value &&
    "detail" in value
  );
}

function parseRoute(hash: string): RouteId | null {
  const raw = hash.replace(/^#\/?/, "").toLowerCase();
  if (
    raw === "restore" ||
    raw === "queue" ||
    raw === "history" ||
    raw === "settings"
  ) {
    return raw;
  }
  return null;
}

function PlaceholderScreen({
  id,
  title,
  message,
}: {
  id: RouteId;
  title: string;
  message: string;
}) {
  return (
    <section className="screen" aria-labelledby={`heading-${id}`}>
      <header className="screen-header">
        <h1 id={`heading-${id}`} className="screen-title" tabIndex={-1}>
          {title}
        </h1>
      </header>
      <p className="body-text">{message}</p>
    </section>
  );
}

function renderScreen(
  route: RouteId,
  appState: AppStateView | null,
  onSaveSettings: (patch: SettingsPatch) => Promise<SettingsView>,
) {
  switch (route) {
    case "restore":
      return (
        <PlaceholderScreen
          id="restore"
          title="Restore"
          message="Not ready yet"
        />
      );
    case "queue":
      return (
        <PlaceholderScreen
          id="queue"
          title="Queue"
          message="Not ready yet"
        />
      );
    case "history":
      return (
        <PlaceholderScreen
          id="history"
          title="History"
          message="Not ready yet"
        />
      );
    case "settings":
      if (appState === null) {
        return (
          <section className="screen" aria-labelledby="heading-settings">
            <header className="screen-header">
              <h1 id="heading-settings" className="screen-title" tabIndex={-1}>
                Settings
              </h1>
            </header>
            <p className="body-text">Loading</p>
          </section>
        );
      }
      return (
        <SettingsScreen
          settings={appState.settings}
          device={appState.device}
          model={appState.model}
          onSave={onSaveSettings}
        />
      );
  }
}

function App() {
  const [route, setRoute] = useState<RouteId>(
    () => parseRoute(window.location.hash) ?? "restore",
  );
  const [appState, setAppState] = useState<AppStateView | null>(null);
  const [error, setError] = useState<CommandError | null>(null);
  const [loadAttempt, setLoadAttempt] = useState(0);
  const [, setBridge] = useState<BridgeState>(createBridgeState);
  const shouldFocusHeading = useRef(false);

  useEffect(() => {
    const onHashChange = () => {
      const parsed = parseRoute(window.location.hash);
      if (parsed !== null) {
        shouldFocusHeading.current = true;
        setRoute(parsed);
      }
    };
    window.addEventListener("hashchange", onHashChange);
    return () => window.removeEventListener("hashchange", onHashChange);
  }, []);

  useEffect(() => {
    document.title = `${ROUTE_LABELS[route]} - Melomae`;
    if (shouldFocusHeading.current) {
      shouldFocusHeading.current = false;
      document.getElementById(`heading-${route}`)?.focus();
    }
  }, [route]);

  useEffect(() => {
    let alive = true;
    loadAppState()
      .then(async (state) => {
        if (!alive) {
          return;
        }
        setAppState(state);
        setBridge((prev) => applySnapshot(prev, state.processStartId));
        if (state.running.length > 0) {
          await attachAll((event) => {
            if (alive) {
              setBridge((prev) => applyEnvelope(prev, event));
            }
          });
        }
      })
      .catch((caught: unknown) => {
        if (alive && isCommandError(caught)) {
          setError(caught);
        }
      });
    return () => {
      alive = false;
    };
  }, [loadAttempt]);

  const handleNavigate = (next: RouteId) => {
    shouldFocusHeading.current = true;
    setRoute(next);
    window.location.hash = `#/${next}`;
  };

  const handleRetry = () => {
    setError(null);
    setLoadAttempt((n) => n + 1);
  };

  const handleSaveSettings = async (
    patch: SettingsPatch,
  ): Promise<SettingsView> => {
    if (typeof patch.outputFolder === "string" && patch.outputFolder.length > 0) {
      await commands.validateOutputFolder(patch.outputFolder);
    }
    const updated = await commands.setSettings(patch);
    setAppState((prev) =>
      prev === null
        ? prev
        : {
            ...prev,
            settings: updated,
            device: { ...prev.device, configured: updated.device },
          },
    );
    return updated;
  };

  return (
    <AppShell route={route} onNavigate={handleNavigate}>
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
              onClick={handleRetry}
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
        renderScreen(route, appState, handleSaveSettings)
      )}
    </AppShell>
  );
}

export default App;

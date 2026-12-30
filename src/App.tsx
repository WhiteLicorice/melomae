import { useEffect, useState } from "react";

import type { AppStateView_Serialize, CommandError } from "./bindings";
import { attachAll, loadAppState } from "./bridge/client";
import {
  applyEnvelope,
  applySnapshot,
  createBridgeState,
  type BridgeState,
} from "./bridge/reducer";
import { AppShell, type RouteId } from "./components/AppShell";

function isCommandError(value: unknown): value is CommandError {
  return (
    typeof value === "object" &&
    value !== null &&
    "code" in value &&
    "message" in value &&
    "detail" in value
  );
}

function readHashRoute(): RouteId {
  const raw = window.location.hash.replace(/^#\/?/, "").toLowerCase();
  if (
    raw === "restore" ||
    raw === "queue" ||
    raw === "history" ||
    raw === "settings"
  ) {
    return raw;
  }
  return "restore";
}

function PlaceholderScreen({
  title,
  message,
}: {
  title: string;
  message: string;
}) {
  return (
    <section className="screen" aria-labelledby={`heading-${title.toLowerCase()}`}>
      <header className="screen-header">
        <h1 id={`heading-${title.toLowerCase()}`} className="screen-title">
          {title}
        </h1>
      </header>
      <p className="body-text">{message}</p>
    </section>
  );
}

function renderScreen(route: RouteId) {
  switch (route) {
    case "restore":
      return (
        <PlaceholderScreen
          title="Restore"
          message="This screen is not ready yet. You will add folders, review file measurements, and start restore jobs here."
        />
      );
    case "queue":
      return (
        <PlaceholderScreen
          title="Queue"
          message="This screen is not ready yet. Running and waiting jobs, progress, and cancel controls will appear here."
        />
      );
    case "history":
      return (
        <PlaceholderScreen
          title="History"
          message="This screen is not ready yet. Past restores and their details will appear here."
        />
      );
    case "settings":
      return (
        <PlaceholderScreen
          title="Settings"
          message="This screen is not ready yet. Output, restore, and playback settings will appear here."
        />
      );
  }
}

function App() {
  const [route, setRoute] = useState<RouteId>(readHashRoute);
  const [, setAppState] = useState<AppStateView_Serialize | null>(null);
  const [error, setError] = useState<CommandError | null>(null);
  const [, setBridge] = useState<BridgeState>(createBridgeState);

  useEffect(() => {
    const onHashChange = () => setRoute(readHashRoute());
    window.addEventListener("hashchange", onHashChange);
    return () => window.removeEventListener("hashchange", onHashChange);
  }, []);

  useEffect(() => {
    let alive = true;
    loadAppState()
      .then(async (state) => {
        if (!alive) {
          return;
        }
        setAppState(state);
        setBridge((prev) => applySnapshot(prev, state.processStartId));
        if (state.running !== null) {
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
  }, []);

  const handleNavigate = (next: RouteId) => {
    setRoute(next);
    window.location.hash = `#/${next}`;
  };

  return (
    <AppShell route={route} onNavigate={handleNavigate}>
      {error !== null ? (
        <div className="panel error-banner" role="alert">
          <p className="body-text">{error.message}</p>
          <details className="disclosure">
            <summary className="disclosure-summary">Details</summary>
            <pre className="detail-pre mono">{error.detail}</pre>
          </details>
        </div>
      ) : null}
      {renderScreen(route)}
    </AppShell>
  );
}

export default App;

import { useEffect, useState } from "react";

import "./App.css";
import type { AppStateView, CommandError } from "./bindings";
import { attachAll, loadAppState } from "./bridge/client";
import {
  applyEnvelope,
  applySnapshot,
  createBridgeState,
  type BridgeState,
} from "./bridge/reducer";

function isCommandError(value: unknown): value is CommandError {
  return (
    typeof value === "object" &&
    value !== null &&
    "code" in value &&
    "message" in value &&
    "detail" in value
  );
}

function modelLine(state: AppStateView): string {
  if (state.model.state === "ready") {
    return "Model ready";
  }
  if (state.model.state === "wrong_hash") {
    return "Model file has the wrong hash";
  }
  return "Model missing";
}

function App() {
  const [appState, setAppState] = useState<AppStateView | null>(null);
  const [error, setError] = useState<CommandError | null>(null);
  const [, setBridge] = useState<BridgeState>(createBridgeState);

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
  }, []);

  return (
    <main className="container">
      <h1>Melomae</h1>
      <p>Restore your music collection on your own machine.</p>
      {error !== null ? (
        <div>
          <p role="alert">{error.message}</p>
          <details>
            <summary>Details</summary>
            <pre>{error.detail}</pre>
          </details>
        </div>
      ) : appState !== null ? (
        <div>
          <p>{modelLine(appState)}</p>
          <p>Device: {appState.device.configured}</p>
          <p>Output format: {appState.settings.outputFormat}</p>
          {appState.running.length > 0 ? (
            <p>{appState.running.map((run) => run.kind).join(", ")} running</p>
          ) : null}
        </div>
      ) : (
        <p>Loading</p>
      )}
    </main>
  );
}

export default App;

// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
import React from "react";
import ReactDOM from "react-dom/client";
import "./styles/tokens.css";
import "./styles/shared.css";
import "./App.css";
import App from "./App";
import { installBrowserMenuGuard } from "./browserMenuGuard";
import { ErrorBoundary } from "./components/ErrorBoundary";

installBrowserMenuGuard();

ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
  <React.StrictMode>
    <ErrorBoundary>
      <App />
    </ErrorBoundary>
  </React.StrictMode>,
);

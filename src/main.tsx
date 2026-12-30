import React from "react";
import ReactDOM from "react-dom/client";
import "./styles/tokens.css";
import "./styles/shared.css";
import "./App.css";
import App from "./App";
import { ErrorBoundary } from "./components/ErrorBoundary";

ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
  <React.StrictMode>
    <ErrorBoundary>
      <App />
    </ErrorBoundary>
  </React.StrictMode>,
);

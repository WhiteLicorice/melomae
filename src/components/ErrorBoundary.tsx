// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
import { Component, type ReactNode } from "react";

interface ErrorBoundaryProps {
  children: ReactNode;
  onReload?: () => void;
}

interface ErrorBoundaryState {
  error: Error | null;
  copied: boolean;
}

function defaultReload(): void {
  window.location.reload();
}

export class ErrorBoundary extends Component<
  ErrorBoundaryProps,
  ErrorBoundaryState
> {
  state: ErrorBoundaryState = {
    error: null,
    copied: false,
  };

  static getDerivedStateFromError(error: Error): ErrorBoundaryState {
    return { error, copied: false };
  }

  private handleReload = (): void => {
    const reload = this.props.onReload ?? defaultReload;
    reload();
  };

  private handleCopy = async (): Promise<void> => {
    const detail = this.detailText();
    try {
      if (navigator.clipboard?.writeText) {
        await navigator.clipboard.writeText(detail);
        this.setState({ copied: true });
      }
    } catch {
      this.setState({ copied: false });
    }
  };

  private detailText(): string {
    const { error } = this.state;
    if (error === null) {
      return "";
    }
    return error.stack ? `${error.message}\n\n${error.stack}` : error.message;
  }

  render(): ReactNode {
    if (this.state.error === null) {
      return this.props.children;
    }

    return (
      <main className="error-boundary" id="main-content" tabIndex={-1}>
        <section className="panel error-card" aria-labelledby="error-title">
          <h1 id="error-title" className="screen-title">
            Melomae stopped unexpectedly
          </h1>
          <p role="alert" className="body-text">
            Something went wrong while showing this screen. Reload the app to
            continue.
          </p>
          <div className="error-actions">
            <button
              type="button"
              className="btn btn-primary"
              onClick={this.handleReload}
            >
              Reload
            </button>
          </div>
          <details className="disclosure" open>
            <summary className="disclosure-summary">Details</summary>
            <pre className="detail-pre mono">{this.detailText()}</pre>
            <button
              type="button"
              className="btn"
              onClick={() => void this.handleCopy()}
            >
              {this.state.copied ? "Copied details" : "Copy details"}
            </button>
          </details>
        </section>
      </main>
    );
  }
}

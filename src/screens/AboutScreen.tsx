import { useState } from "react";

import { version } from "../../package.json";
import type { CudaView } from "../bindings";
import { useApp } from "../bridge/AppStateProvider";
import {
  toSetupError,
  type LinkId,
  type SetupCommandError,
} from "../bridge/setupClient";
import "./AboutScreen.css";

interface AboutViewProps {
  version: string;
  cuda: CudaView;
  onOpenLink: (link: LinkId) => Promise<void>;
  onOpenCudaAgreement: (index: number) => Promise<void>;
  onOpenCudaLicenses: () => Promise<void>;
  onBack: () => void;
}

export function AboutView({
  version,
  cuda,
  onOpenLink,
  onOpenCudaAgreement,
  onOpenCudaLicenses,
  onBack,
}: AboutViewProps) {
  const [error, setError] = useState<SetupCommandError | null>(null);

  const runAction = async (work: () => Promise<void>) => {
    setError(null);
    try {
      await work();
    } catch (caught: unknown) {
      setError(toSetupError(caught, "This link is not available yet."));
    }
  };

  return (
    <section className="screen" aria-labelledby="heading-about">
      <div className="back-row">
        <button type="button" className="link-btn" onClick={onBack}>
          Back to Settings
        </button>
      </div>

      <header className="screen-header">
        <h1 id="heading-about" className="screen-title" tabIndex={-1}>
          About
        </h1>
      </header>

      {error !== null ? (
        <div className="panel error-banner" role="alert">
          <p className="body-text">{error.message}</p>
          <details className="disclosure">
            <summary className="disclosure-summary">Details</summary>
            <pre className="detail-pre mono">{error.detail}</pre>
          </details>
        </div>
      ) : null}

      <section className="panel about-panel" aria-labelledby="sec-about-melomae">
        <h2 id="sec-about-melomae" className="section-title about-panel-title">
          Melomae
        </h2>
        <div className="about-rows">
          <div className="about-row">
            <span className="field-label">Version</span>
            <span className="about-value mono tabular">{version}</span>
          </div>
          <div className="about-row">
            <span className="field-label">License</span>
            <div className="about-value">
              <button
                type="button"
                className="link-btn"
                onClick={() => void runAction(() => onOpenLink("gpl3"))}
              >
                GPL-3.0-only
              </button>
            </div>
          </div>
          <div className="about-row">
            <span className="field-label">Source</span>
            <div className="about-value">
              <button
                type="button"
                className="link-btn"
                onClick={() => void runAction(() => onOpenLink("melomaeSource"))}
              >
                Source code
              </button>
            </div>
          </div>
        </div>
      </section>

      <section className="panel about-panel" aria-labelledby="sec-about-apollo">
        <h2 id="sec-about-apollo" className="section-title about-panel-title">
          Apollo
        </h2>
        <div className="about-rows">
          <div className="about-row">
            <span className="field-label">Creators</span>
            <span className="about-value body-text">
              Kai Li, Yi Luo (Look2Hear, Tsinghua University, Tencent AI Lab)
            </span>
          </div>
          <div className="about-row">
            <span className="field-label">License</span>
            <div className="about-value">
              <button
                type="button"
                className="link-btn"
                onClick={() => void runAction(() => onOpenLink("ccBySa4"))}
              >
                CC BY-SA 4.0
              </button>
            </div>
          </div>
          <div className="about-row">
            <span className="field-label">Source</span>
            <div className="about-value">
              <button
                type="button"
                className="link-btn"
                onClick={() => void runAction(() => onOpenLink("apolloSource"))}
              >
                Apollo source
              </button>
              <button
                type="button"
                className="link-btn"
                onClick={() => void runAction(() => onOpenLink("apolloModel"))}
              >
                Model weights
              </button>
            </div>
          </div>
          <div className="about-row">
            <span className="field-label">Changes</span>
            <span className="about-value body-text">
              Converted to ONNX. Real STFT and iSTFT.
            </span>
          </div>
          <div className="about-row">
            <span className="field-label">Endorsement</span>
            <span className="about-value body-text">
              No endorsement by the Apollo authors, Tsinghua University, or Tencent AI Lab.
            </span>
          </div>
          <div className="about-row">
            <span className="field-label">Warranty</span>
            <span className="about-value body-text">
              Provided as-is, without warranty.
            </span>
          </div>
          <div className="about-caveat">
            <p className="body-text">
              Melomae generates plausible high frequencies from patterns in its training data.
            </p>
            <p className="body-text">
              It does not restore lost original data, so the result is an approximation.
            </p>
          </div>
        </div>
      </section>

      {cuda.consent === "accepted" ? (
        <section className="panel about-panel" aria-labelledby="sec-about-nvidia">
          <h2 id="sec-about-nvidia" className="section-title about-panel-title">
            NVIDIA
          </h2>
          <div className="about-rows">
            {cuda.agreements.map((item, index) => (
              <div key={item.component} className="about-row">
                <span className="field-label">{item.component}</span>
                <div className="about-value">
                  <button
                    type="button"
                    className="link-btn"
                    onClick={() =>
                      void runAction(() => onOpenCudaAgreement(index))
                    }
                  >
                    {item.agreement}
                  </button>
                </div>
              </div>
            ))}
            {cuda.installed ? (
              <div className="about-row">
                <span className="field-label">Installed licenses</span>
                <div className="about-value">
                  <button
                    type="button"
                    className="btn"
                    onClick={() => void runAction(onOpenCudaLicenses)}
                  >
                    Open licenses folder
                  </button>
                </div>
              </div>
            ) : null}
          </div>
        </section>
      ) : null}

      <section className="panel about-panel" aria-labelledby="sec-about-notices">
        <h2 id="sec-about-notices" className="section-title about-panel-title">
          Notices
        </h2>
        <div className="about-rows">
          <div className="about-row">
            <span className="field-label">Bundled code</span>
            <div className="about-value">
              <button
                type="button"
                className="link-btn"
                onClick={() =>
                  void runAction(() => onOpenLink("thirdPartyNotices"))
                }
              >
                Third-party notices
              </button>
            </div>
          </div>
          <div className="about-row">
            <span className="field-label">Model</span>
            <div className="about-value">
              <button
                type="button"
                className="link-btn"
                onClick={() => void runAction(() => onOpenLink("modelNotice"))}
              >
                Model notice
              </button>
            </div>
          </div>
          <div className="about-row">
            <span className="field-label">Permissions</span>
            <div className="about-value">
              <button
                type="button"
                className="link-btn"
                onClick={() =>
                  void runAction(() => onOpenLink("licenseExceptions"))
                }
              >
                License exceptions
              </button>
            </div>
          </div>
        </div>
      </section>
    </section>
  );
}

export function AboutScreen() {
  const {
    appState,
    openLink,
    openCudaAgreement,
    openCudaLicenses,
    navigate,
  } = useApp();

  if (appState === null) {
    return (
      <section className="screen" aria-labelledby="heading-about">
        <header className="screen-header">
          <h1 id="heading-about" className="screen-title" tabIndex={-1}>
            About
          </h1>
        </header>
        <p className="body-text">Loading</p>
      </section>
    );
  }

  return (
    <AboutView
      version={version}
      cuda={appState.cuda}
      onOpenLink={openLink}
      onOpenCudaAgreement={openCudaAgreement}
      onOpenCudaLicenses={openCudaLicenses}
      onBack={() => navigate("settings")}
    />
  );
}

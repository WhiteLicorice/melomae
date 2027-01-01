// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
import {
  cleanup,
  fireEvent,
  render,
  screen,
  within,
} from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import type { CudaView } from "../bindings";
import { AboutView } from "./AboutScreen";

const baseCuda: CudaView = {
  consent: "not_asked",
  agreements: [
    {
      component: "CUDA Runtime 12.9.79 (cudart)",
      agreement: "NVIDIA Software License Agreement and CUDA Supplement",
      url: "https://docs.nvidia.com/cuda/archive/12.9.1/eula/index.html",
    },
  ],
  otherComponents: [],
  installed: false,
  libDir: null,
  restartNeeded: false,
};

function makeProps(overrides: Partial<Parameters<typeof AboutView>[0]> = {}) {
  return {
    version: "0.1.0",
    cuda: baseCuda,
    onOpenLink: vi.fn(async () => {}),
    onOpenCudaAgreement: vi.fn(async () => {}),
    onOpenCudaLicenses: vi.fn(async () => {}),
    onBack: vi.fn(),
    ...overrides,
  };
}

describe("AboutView", () => {
  afterEach(() => {
    cleanup();
  });

  it("shows Melomae, Apollo CC BY-SA 4.0 credit, no endorsement, and Notices without NVIDIA before acceptance", () => {
    const props = makeProps();
    render(<AboutView {...props} />);

    expect(screen.getByRole("heading", { level: 1, name: "About" })).toBeInTheDocument();
    expect(screen.getByText("0.1.0")).toBeInTheDocument();
    expect(screen.getByText(/Kai Li, Yi Luo/)).toBeInTheDocument();
    expect(screen.getByText(/Converted to ONNX/)).toBeInTheDocument();
    const apolloSection = screen.getByRole("region", { name: "Apollo" });
    expect(within(apolloSection).getByText(/No endorsement/i)).toBeInTheDocument();
    expect(
      within(apolloSection).getByText(/No endorsement.*Tsinghua University/i),
    ).toBeInTheDocument();
    expect(
      within(apolloSection).getByText(/No endorsement.*Tencent AI Lab/i),
    ).toBeInTheDocument();
    expect(
      within(apolloSection).getByText(/does not restore lost original data/i),
    ).toBeInTheDocument();
    const melomaeSection = screen.getByRole("region", { name: "Melomae" });
    expect(
      within(melomaeSection).queryByText(/does not restore lost original data/i),
    ).not.toBeInTheDocument();

    // NVIDIA section must stay hidden before acceptance.
    expect(screen.queryByRole("heading", { name: "NVIDIA" })).not.toBeInTheDocument();
    expect(screen.queryByText("CUDA Runtime 12.9.79 (cudart)")).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "GPL-3.0-only" }));
    expect(props.onOpenLink).toHaveBeenCalledWith("gpl3");

    fireEvent.click(screen.getByRole("button", { name: "CC BY-SA 4.0" }));
    expect(props.onOpenLink).toHaveBeenCalledWith("ccBySa4");

    fireEvent.click(screen.getByRole("button", { name: "Third-party notices" }));
    expect(props.onOpenLink).toHaveBeenCalledWith("thirdPartyNotices");

    fireEvent.click(screen.getByRole("button", { name: "Model notice" }));
    expect(props.onOpenLink).toHaveBeenCalledWith("modelNotice");

    fireEvent.click(screen.getByRole("button", { name: "License exceptions" }));
    expect(props.onOpenLink).toHaveBeenCalledWith("licenseExceptions");

    fireEvent.click(screen.getByRole("button", { name: "Apollo source" }));
    expect(props.onOpenLink).toHaveBeenCalledWith("apolloSource");

    fireEvent.click(screen.getByRole("button", { name: "Model weights" }));
    expect(props.onOpenLink).toHaveBeenCalledWith("apolloModel");

    fireEvent.click(screen.getByRole("button", { name: "Source code" }));
    expect(props.onOpenLink).toHaveBeenCalledWith("melomaeSource");
  });

  it("hides NVIDIA when declined and shows components only after acceptance", () => {
    const props = makeProps({ cuda: { ...baseCuda, consent: "declined" } });
    const { rerender } = render(<AboutView {...props} />);
    expect(screen.queryByRole("heading", { name: "NVIDIA" })).not.toBeInTheDocument();

    rerender(
      <AboutView
        {...props}
        cuda={{ ...baseCuda, consent: "accepted", installed: true, libDir: "C:\\cuda\\lib", restartNeeded: false }}
      />,
    );
    expect(screen.getByRole("heading", { name: "NVIDIA" })).toBeInTheDocument();
    expect(screen.getByText("CUDA Runtime 12.9.79 (cudart)")).toBeInTheDocument();
    fireEvent.click(
      screen.getByRole("button", {
        name: "NVIDIA Software License Agreement and CUDA Supplement",
      }),
    );
    expect(props.onOpenCudaAgreement).toHaveBeenCalledWith(0);

    fireEvent.click(screen.getByRole("button", { name: "Open licenses folder" }));
    expect(props.onOpenCudaLicenses).toHaveBeenCalledTimes(1);
  });

  it("shows the next-step fallback sentence when a link fails with a plain rejection", async () => {
    const props = makeProps({
      onOpenLink: vi.fn().mockRejectedValue(new Error("no browser")),
    });
    render(<AboutView {...props} />);

    fireEvent.click(screen.getByRole("button", { name: "Third-party notices" }));
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "Melomae could not open that link. Check that a browser is installed, and try again.",
    );
    expect(screen.getByText("Details")).toBeInTheDocument();
  });

  it("shows a plain error banner when a link fails with link_unavailable", async () => {
    const props = makeProps({
      onOpenLink: vi.fn().mockRejectedValue({
        code: "link_unavailable",
        message: "That link or file is not available. Check that a browser is installed, or reinstall Melomae to restore the file.",
        detail: "notice missing",
      }),
    });
    render(<AboutView {...props} />);

    fireEvent.click(screen.getByRole("button", { name: "Third-party notices" }));
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "That link or file is not available. Check that a browser is installed, or reinstall Melomae to restore the file.",
    );
    expect(screen.getByText("notice missing")).toBeInTheDocument();
  });

  it("hides Details when error detail is empty, whitespace, or duplicates message", async () => {
    const onOpenLink = vi
      .fn()
      .mockRejectedValueOnce({
        code: "link_unavailable",
        message: "This link is not available yet.",
        detail: "",
      })
      .mockRejectedValueOnce({
        code: "link_unavailable",
        message: "This link is not available yet.",
        detail: "   ",
      })
      .mockRejectedValueOnce({
        code: "link_unavailable",
        message: "This link is not available yet.",
        detail: "This link is not available yet.",
      });
    render(<AboutView {...makeProps({ onOpenLink })} />);

    for (let i = 0; i < 3; i += 1) {
      fireEvent.click(screen.getByRole("button", { name: "Third-party notices" }));
      expect(await screen.findByRole("alert")).toHaveTextContent(
        "This link is not available yet.",
      );
      expect(screen.queryByText("Details")).not.toBeInTheDocument();
    }
  });
});

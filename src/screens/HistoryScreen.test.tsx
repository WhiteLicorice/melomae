// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { CompareSource, HistoryListView, HistoryRowView } from "../bindings";
import { HistoryScreen, HistoryScreenView } from "./HistoryScreen";
import {
  clearHistoryViewSnapshot,
  HISTORY_VIEW_STORAGE_KEY,
  historyRowHeightForWidth,
  historyRowModeForWidth,
  resetHistoryViewState,
  saveHistoryViewSnapshot,
} from "./history/historyModel";

const mockListHistoryPage = vi.fn();
const mockGetHistoryDetail = vi.fn();
const mockListHistory = vi.fn();
const mockOpenCompare = vi.fn();
const mockNavigate = vi.fn();

vi.mock("../bridge/client", () => ({
  commands: {
    listHistoryPage: (...args: unknown[]) => mockListHistoryPage(...args),
    getHistoryDetail: (...args: unknown[]) => mockGetHistoryDetail(...args),
    listHistory: (...args: unknown[]) => mockListHistory(...args),
  },
}));

vi.mock("../bridge/AppStateProvider", () => ({
  useApp: () => ({
    route: "history",
    navigate: mockNavigate,
    openCompare: mockOpenCompare,
    pendingCompareOpener: null,
    consumeCompareOpener: vi.fn(),
    historyVersion: 0,
    bridge: { processStartId: 1, streams: {} },
  }),
}));

function makeRow(overrides: Partial<HistoryRowView> = {}): HistoryRowView {
  const id = overrides.id ?? 1;
  return {
    id,
    recordedAt: 1_767_189_900 - (100 - id) * 60,
    fileName: `track-${String(id).padStart(4, "0")}.mp3`,
    verdict: "restore",
    outputFormat: "flac",
    device: "cpu",
    result: "restored",
    inputPath: `D:\\Music\\Album\\track-${String(id).padStart(4, "0")}.mp3`,
    outputPath: `D:\\Output\\Album\\track-${String(id).padStart(4, "0")}.flac`,
    inputSha256: "a".repeat(64),
    settings: "chunk 20s: reserve 1 bytes, predicted inference peak 2 bytes",
    provenance: `melomae=0.1.0 model=apollo sha256=${"b".repeat(12)} device=cpu`,
    comparePossible: true,
    compareReason: null,
    ...overrides,
  };
}

function makePage(
  rows: HistoryRowView[],
  nextCursor: number | null = null,
  total: number = rows.length,
): HistoryListView {
  return { rows, nextCursor, total };
}

function makeDeferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

describe("HistoryScreen", () => {
  const originalClientHeight = Object.getOwnPropertyDescriptor(
    HTMLElement.prototype,
    "clientHeight",
  );
  const originalClientWidth = Object.getOwnPropertyDescriptor(
    HTMLElement.prototype,
    "clientWidth",
  );
  const originalScrollHeight = Object.getOwnPropertyDescriptor(
    HTMLElement.prototype,
    "scrollHeight",
  );
  const originalClipboard = Object.getOwnPropertyDescriptor(
    navigator,
    "clipboard",
  );

  beforeEach(() => {
    clearHistoryViewSnapshot();
    mockListHistoryPage.mockReset();
    mockGetHistoryDetail.mockReset();
    mockListHistory.mockReset();
    mockOpenCompare.mockReset();
    mockNavigate.mockReset();

    Object.defineProperty(HTMLElement.prototype, "clientHeight", {
      configurable: true,
      get(this: HTMLElement) {
        if (this.classList?.contains("history-grid-viewport")) return 400;
        return 0;
      },
    });
    Object.defineProperty(HTMLElement.prototype, "clientWidth", {
      configurable: true,
      get(this: HTMLElement) {
        if (this.classList?.contains("history-grid-viewport")) return 820;
        return 0;
      },
    });
    Object.defineProperty(HTMLElement.prototype, "scrollHeight", {
      configurable: true,
      get(this: HTMLElement) {
        if (this.classList?.contains("history-grid-viewport")) return 3600;
        return 0;
      },
    });
  });

  afterEach(() => {
    cleanup();
    vi.useRealTimers();
    if (originalClientHeight) {
      Object.defineProperty(HTMLElement.prototype, "clientHeight", originalClientHeight);
    }
    if (originalClientWidth) {
      Object.defineProperty(HTMLElement.prototype, "clientWidth", originalClientWidth);
    }
    if (originalScrollHeight) {
      Object.defineProperty(HTMLElement.prototype, "scrollHeight", originalScrollHeight);
    }
    if (originalClipboard) {
      Object.defineProperty(navigator, "clipboard", originalClipboard);
    }
  });

  it("shows empty state with one status line and a button to Restore", async () => {
    mockListHistoryPage.mockResolvedValue(makePage([], null, 0));
    render(<HistoryScreen />);

    expect(await screen.findByText("No restores yet.")).toBeInTheDocument();
    const restoreBtn = screen.getByRole("button", { name: "Open Restore" });
    fireEvent.click(restoreBtn);
    expect(mockNavigate).toHaveBeenCalledWith("restore");
    expect(mockListHistory).not.toHaveBeenCalled();
  });

  it("shows loading status only after 1 second", async () => {
    vi.useFakeTimers();
    const deferred = makeDeferred<HistoryListView>();
    mockListHistoryPage.mockReturnValue(deferred.promise);

    render(<HistoryScreen />);
    expect(screen.queryByRole("status")).not.toBeInTheDocument();

    await act(async () => {
      vi.advanceTimersByTime(999);
    });
    expect(screen.queryByText("Loading")).not.toBeInTheDocument();

    await act(async () => {
      vi.advanceTimersByTime(1);
    });
    expect(screen.getByText("Loading")).toBeInTheDocument();

    await act(async () => {
      deferred.resolve(makePage([makeRow({ id: 1 })]));
    });
  });

  it("shows error state with retry when the initial page fails", async () => {
    mockListHistoryPage
      .mockRejectedValueOnce({
        code: "store_error",
        message: "Melomae could not read history. Try again.",
        detail: "database is locked",
      })
      .mockResolvedValueOnce(makePage([makeRow({ id: 5, fileName: "recovered-song.mp3" })]));

    render(<HistoryScreen />);
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "Melomae could not read history. Try again.",
    );
    fireEvent.click(screen.getByRole("button", { name: "Try again" }));
    expect(await screen.findByText("recovered-song.mp3")).toBeInTheDocument();
  });

  it("shows the format with its remembered bitrate, such as MP3 320", async () => {
    mockListHistoryPage.mockResolvedValue(
      makePage(
        [
          makeRow({
            id: 1,
            fileName: "song.mp3",
            outputFormat: "mp3",
            bitrateKbps: 320,
            result: "restored",
          }),
        ],
        null,
        1,
      ),
    );
    render(<HistoryScreen />);
    const grid = await screen.findByRole("grid", { name: "History" });
    expect(within(grid).getByText("MP3 320")).toBeInTheDocument();
  });

  it("shows an Ogg Vorbis bitrate as approximate, such as Ogg ~500", async () => {
    mockListHistoryPage.mockResolvedValue(
      makePage(
        [
          makeRow({
            id: 1,
            fileName: "song.ogg",
            outputFormat: "ogg",
            bitrateKbps: 500,
            result: "restored",
          }),
        ],
        null,
        1,
      ),
    );
    render(<HistoryScreen />);
    const grid = await screen.findByRole("grid", { name: "History" });
    expect(within(grid).getByText("Ogg ~500")).toBeInTheDocument();
  });

  it("renders table columns newest first with Restore verdict labels, empty device name, and encode-only result", async () => {
    const rows = [
      makeRow({
        id: 5,
        fileName: "newest.mp3",
        verdict: "restore",
        outputFormat: "flac",
        device: "gpu",
        result: "restored",
      }),
      makeRow({
        id: 4,
        fileName: "high.mp3",
        verdict: "low-benefit",
        outputFormat: "wav",
        device: "cpu",
        result: "restored",
      }),
      makeRow({
        id: 3,
        fileName: "converted.flac",
        verdict: "suspect-lossless",
        outputFormat: "opus",
        device: null,
        result: "restored",
        comparePossible: false,
        compareReason: "encode_only",
      }),
      makeRow({
        id: 2,
        fileName: "full.flac",
        verdict: "lossless",
        outputFormat: null,
        device: null,
        result: "skipped",
        comparePossible: false,
        compareReason: "not_restored",
      }),
      makeRow({
        id: 1,
        fileName: "broken.mp3",
        verdict: "unreadable",
        outputFormat: null,
        device: null,
        result: "failed",
        comparePossible: false,
        compareReason: "not_restored",
      }),
    ];
    mockListHistoryPage.mockResolvedValue(makePage(rows, null, 5));
    render(<HistoryScreen />);

    const grid = await screen.findByRole("grid", { name: "History" });
    const headers = within(grid).getAllByRole("columnheader").map((h) => h.textContent?.trim());
    expect(headers).toEqual(["Date", "File", "Verdict", "Format", "Device", "Result", "Compare"]);

    const renderedRows = within(grid).getAllByRole("row").slice(1);
    expect(renderedRows).toHaveLength(5);
    expect(renderedRows[0]).toHaveTextContent("newest.mp3");
    expect(renderedRows[0]).toHaveTextContent("Can restore");
    expect(renderedRows[0]).toHaveTextContent("FLAC");
    expect(renderedRows[0]).toHaveTextContent("GPU");
    expect(renderedRows[0]).toHaveTextContent("Restored");

    expect(renderedRows[1]).toHaveTextContent("Little to gain");
    expect(renderedRows[1]).toHaveTextContent("WAV");
    expect(renderedRows[1]).toHaveTextContent("CPU");

    expect(renderedRows[2]).toHaveTextContent("Looks converted");
    expect(renderedRows[2]).toHaveTextContent("Opus");
    expect(renderedRows[2]).toHaveTextContent("Encoded only");
    expect(within(renderedRows[2]).getByText("No device")).toBeInTheDocument();

    expect(renderedRows[3]).toHaveTextContent("Already full bandwidth");
    expect(renderedRows[3]).toHaveTextContent("Skipped");
    // Empty format/device cells carry history-cell-empty so compact mode hides "-" visually while keeping sr-only text.
    expect(renderedRows[3].querySelector(".history-cell-format")).toHaveClass("history-cell-empty");
    expect(renderedRows[3].querySelector(".history-cell-device")).toHaveClass("history-cell-empty");
    expect(within(renderedRows[3]).getByText("No format")).toBeInTheDocument();
    expect(within(renderedRows[3]).getByText("No device")).toBeInTheDocument();
    expect(renderedRows[0].querySelector(".history-cell-format")).not.toHaveClass("history-cell-empty");
    expect(renderedRows[0].querySelector(".history-cell-device")).not.toHaveClass("history-cell-empty");
    // Unavailable compare rows show plain reason text and no button in the list.
    expect(within(renderedRows[3]).queryByRole("button", { name: /Compare/i })).not.toBeInTheDocument();
    expect(within(renderedRows[3]).getByText("Not restored")).toBeInTheDocument();
    expect(within(renderedRows[2]).getAllByText("Encoded only")).toHaveLength(2);

    expect(renderedRows[4]).toHaveTextContent("Can't read");
    expect(renderedRows[4]).toHaveTextContent("Failed");
    // Rows must use top (not transform) and a fixed height so prefers-reduced-motion never collapses them.
    expect(renderedRows[0].style.top).toBe("0px");
    expect(renderedRows[1].style.top).toBe("36px");
    expect(renderedRows[0].style.height).toBe("36px");
    expect(renderedRows[1].style.height).toBe("36px");
    expect(renderedRows[0].style.transform).toBe("");
    expect(mockListHistory).not.toHaveBeenCalled();

    // No banned extra filters, delete, or export controls.
    expect(screen.queryByRole("button", { name: /delete/i })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /export/i })).not.toBeInTheDocument();
    expect(screen.queryByLabelText(/date/i)).not.toBeInTheDocument();
    expect(screen.queryByLabelText(/verdict/i)).not.toBeInTheDocument();
    expect(screen.queryByLabelText(/format/i)).not.toBeInTheDocument();
    expect(screen.queryByLabelText(/result/i)).not.toBeInTheDocument();
  });

  it("virtualizes 5,000 rows and prefetches the next cursor page before the end", async () => {
    const allRows = Array.from({ length: 5000 }, (_, i) =>
      makeRow({ id: 5000 - i, fileName: `song-${5000 - i}.mp3` }),
    );
    const listHistoryPage = vi.fn(
      async (limit: number, cursor: number | null) => {
        const start =
          cursor === null ? 0 : allRows.findIndex((r) => r.id < cursor);
        if (start === -1) {
          return makePage([], null, 5000);
        }
        const slice = allRows.slice(start, start + limit);
        const nextCursor =
          start + limit < allRows.length ? slice[slice.length - 1].id : null;
        return makePage(slice, nextCursor, 5000);
      },
    );

    render(
      <HistoryScreenView
        listHistoryPage={listHistoryPage}
        getHistoryDetail={async (id) => allRows.find((r) => r.id === id)!}
        onOpenCompare={mockOpenCompare}
        onNavigateRestore={mockNavigate}
        persistState={false}
      />,
    );

    expect(await screen.findByText("song-5000.mp3")).toBeInTheDocument();
    expect(listHistoryPage).toHaveBeenCalledWith(100, null, null);
    const visibleRowCount = screen.getAllByRole("row").length - 1;
    expect(visibleRowCount).toBeGreaterThan(0);
    expect(visibleRowCount).toBeLessThan(50);

    // Scroll close to the end of the first 100 loaded rows (not the very bottom).
    const viewport = document.querySelector(".history-grid-viewport") as HTMLElement;
    fireEvent.scroll(viewport, { target: { scrollTop: 75 * 36 } });

    await waitFor(() => {
      expect(listHistoryPage).toHaveBeenCalledWith(100, 4901, null);
    });
    expect(mockListHistory).not.toHaveBeenCalled();
  });

  it("keeps loaded rows on a failed next page and retries in place", async () => {
    const page1 = Array.from({ length: 100 }, (_, i) =>
      makeRow({ id: 200 - i, fileName: `first-${200 - i}.mp3` }),
    );
    const page2 = Array.from({ length: 20 }, (_, i) =>
      makeRow({ id: 100 - i, fileName: `second-${100 - i}.mp3` }),
    );
    const listHistoryPage = vi
      .fn()
      .mockResolvedValueOnce(makePage(page1, 101, 120))
      .mockRejectedValueOnce({
        code: "store_error",
        message: "Melomae could not load more history. Try again.",
        detail: "disk read error",
      })
      .mockResolvedValueOnce(makePage(page2, null, 120));

    render(
      <HistoryScreenView
        listHistoryPage={listHistoryPage}
        getHistoryDetail={async (id) => makeRow({ id })}
        onOpenCompare={mockOpenCompare}
        onNavigateRestore={mockNavigate}
        persistState={false}
      />,
    );

    expect(await screen.findByText("first-200.mp3")).toBeInTheDocument();
    const viewport = document.querySelector(".history-grid-viewport") as HTMLElement;
    fireEvent.scroll(viewport, { target: { scrollTop: 80 * 36 } });

    expect(await screen.findByRole("alert")).toHaveTextContent(
      "Melomae could not load more history. Try again.",
    );
    // Existing loaded rows stay mounted.
    expect(document.querySelectorAll("[data-history-id]").length).toBeGreaterThan(0);

    fireEvent.click(screen.getByRole("button", { name: "Try again" }));
    await waitFor(() => {
      expect(listHistoryPage).toHaveBeenCalledTimes(3);
    });
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });

  it("drops late filter responses and shows match count plus empty clear button", async () => {
    const initial = makePage([makeRow({ id: 1, fileName: "alpha.mp3" })], null, 1);
    const oldDeferred = makeDeferred<HistoryListView>();
    const newDeferred = makeDeferred<HistoryListView>();
    const emptyDeferred = makeDeferred<HistoryListView>();

    const listHistoryPage = vi.fn(
      (_limit: number, _cursor: number | null, nameFilter: string | null) => {
        if (nameFilter === null) return Promise.resolve(initial);
        if (nameFilter === "old") return oldDeferred.promise;
        if (nameFilter === "new") return newDeferred.promise;
        if (nameFilter === "zzz") return emptyDeferred.promise;
        return Promise.resolve(initial);
      },
    );

    render(
      <HistoryScreenView
        listHistoryPage={listHistoryPage}
        getHistoryDetail={async () => makeRow({ id: 1 })}
        onOpenCompare={mockOpenCompare}
        onNavigateRestore={mockNavigate}
        persistState={false}
      />,
    );

    expect(await screen.findByText("alpha.mp3")).toBeInTheDocument();
    expect(screen.getByText("1 song")).toBeInTheDocument();

    const input = screen.getByLabelText("Find");
    expect(input).toHaveAttribute("type", "search");
    fireEvent.change(input, { target: { value: "old" } });
    fireEvent.change(input, { target: { value: "new" } });

    await act(async () => {
      newDeferred.resolve(
        makePage(
          [
            makeRow({ id: 2, fileName: "new-one.mp3" }),
            makeRow({ id: 3, fileName: "new-two.mp3" }),
          ],
          null,
          2,
        ),
      );
    });
    expect(await screen.findByText("new-one.mp3")).toBeInTheDocument();
    expect(screen.getByText("2 of 2")).toBeInTheDocument();

    // Late answer for "old" must be dropped.
    await act(async () => {
      oldDeferred.resolve(
        makePage([makeRow({ id: 9, fileName: "stale-old.mp3" })], null, 1),
      );
    });
    expect(screen.queryByText("stale-old.mp3")).not.toBeInTheDocument();
    expect(screen.getByText("new-one.mp3")).toBeInTheDocument();
    expect(screen.getByText("2 of 2")).toBeInTheDocument();

    // No match state with one status line and Clear filter button.
    fireEvent.change(input, { target: { value: "zzz" } });
    await act(async () => {
      emptyDeferred.resolve(makePage([], null, 0));
    });
    expect(await screen.findByText("No matching files.")).toBeInTheDocument();
    expect(screen.getByText("0 of 1")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Clear filter" }));
    expect(await screen.findByText("alpha.mp3")).toBeInTheDocument();
    expect(input).toHaveValue("");
  });

  it("opens details with mono fields, confirms provenance copy, and closes with Esc returning focus to row", async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText },
    });

    const row = makeRow({
      id: 42,
      fileName: "detail-track.mp3",
      inputPath: "D:\\In\\detail-track.mp3",
      outputPath: "D:\\Out\\detail-track.flac",
      inputSha256: "f".repeat(64),
      settings: "chunk=20s device=cpu",
      provenance: "melomae=0.1.0 model=apollo sha256=deadbeef device=cpu",
    });
    mockListHistoryPage.mockResolvedValue(makePage([row], null, 1));
    mockGetHistoryDetail.mockResolvedValue(row);

    render(<HistoryScreen />);
    const gridRow = (await screen.findByText("detail-track.mp3")).closest(
      "[role='row']",
    ) as HTMLElement;

    fireEvent.click(gridRow);
    const panel = await screen.findByRole("region", {
      name: "Details for detail-track.mp3",
    });
    expect(within(panel).getByText("D:\\In\\detail-track.mp3")).toHaveClass("mono");
    expect(within(panel).getByText("D:\\Out\\detail-track.flac")).toHaveClass("mono");
    expect(within(panel).getByText("f".repeat(64))).toHaveClass("mono");
    expect(within(panel).getByText("chunk=20s device=cpu")).toHaveClass("mono");
    const provEl = within(panel).getByText(row.provenance!);
    expect(provEl).toHaveClass("mono");

    const copyBtn = within(panel).getByRole("button", { name: /Copy/i });
    await act(async () => {
      fireEvent.click(copyBtn);
    });
    expect(writeText).toHaveBeenCalledWith(row.provenance);
    expect(await within(panel).findByRole("button", { name: /Copied/i })).toBeInTheDocument();

    fireEvent.keyDown(panel, { key: "Escape" });
    expect(
      screen.queryByRole("region", { name: "Details for detail-track.mp3" }),
    ).not.toBeInTheDocument();
    expect(gridRow).toHaveFocus();
  });

  it("calls openCompare with history source, keeps disabled Compare reachable with reason, and preserves state on return", async () => {
    const rows = [
      makeRow({ id: 10, fileName: "good-song.mp3", comparePossible: true, compareReason: null }),
      makeRow({
        id: 9,
        fileName: "missing-src.mp3",
        comparePossible: false,
        compareReason: "input_missing",
      }),
    ];
    const onOpenCompare = vi.fn<(s: CompareSource, o: "queue" | "history") => void>();
    const listHistoryPage = vi.fn().mockResolvedValue(makePage(rows, null, 2));
    const getHistoryDetail = vi.fn(async (id: number) => rows.find((r) => r.id === id)!);

    const { unmount } = render(
      <HistoryScreenView
        listHistoryPage={listHistoryPage}
        getHistoryDetail={getHistoryDetail}
        onOpenCompare={onOpenCompare}
        onNavigateRestore={mockNavigate}
      />,
    );

    expect(await screen.findByText("good-song.mp3")).toBeInTheDocument();

    // Filter + open details + scroll position.
    const filter = screen.getByLabelText("Find");
    fireEvent.change(filter, { target: { value: "song" } });
    await waitFor(() => {
      expect(listHistoryPage).toHaveBeenCalledWith(100, null, "song");
    });

    const viewport = document.querySelector(".history-grid-viewport") as HTMLElement;
    fireEvent.scroll(viewport, { target: { scrollTop: 36 } });

    const goodRow = (await screen.findByText("good-song.mp3")).closest(
      "[role='row']",
    ) as HTMLElement;
    fireEvent.click(goodRow);
    expect(
      await screen.findByRole("region", { name: "Details for good-song.mp3" }),
    ).toBeInTheDocument();

    // Enabled Compare button calls openCompare with exact shape.
    const compareGood = screen.getByRole("button", { name: "Compare good-song.mp3" });
    fireEvent.click(compareGood);
    expect(onOpenCompare).toHaveBeenCalledWith(
      { kind: "history", history_id: 10 },
      "history",
    );

    // Unavailable compare row shows plain reason in the list with no disabled button.
    const missingRow = (await screen.findByText("missing-src.mp3")).closest(
      "[role='row']",
    ) as HTMLElement;
    expect(
      within(missingRow).queryByRole("button", { name: "Compare missing-src.mp3" }),
    ).not.toBeInTheDocument();
    expect(within(missingRow).getByText("Source missing")).toBeInTheDocument();

    // Details panel keeps the disabled Compare button linked to the full reason.
    fireEvent.click(missingRow);
    const missingPanel = await screen.findByRole("region", {
      name: "Details for missing-src.mp3",
    });
    const compareMissing = within(missingPanel).getByRole("button", {
      name: "Compare missing-src.mp3",
    });
    expect(compareMissing).toHaveAttribute("aria-disabled", "true");
    expect(compareMissing).not.toBeDisabled();
    const describedId = compareMissing.getAttribute("aria-describedby");
    expect(describedId).toBeTruthy();
    expect(document.getElementById(describedId!)).toHaveTextContent(
      "The source file of that restore is gone. Melomae cannot play a compare without it.",
    );
    fireEvent.click(compareMissing);
    expect(onOpenCompare).toHaveBeenCalledTimes(1);

    // Re-open good-song details before simulating navigation away to Compare and returning.
    fireEvent.click(goodRow);
    expect(
      await screen.findByRole("region", { name: "Details for good-song.mp3" }),
    ).toBeInTheDocument();

    // Simulate navigating away to Compare and returning.
    unmount();
    render(
      <HistoryScreenView
        listHistoryPage={listHistoryPage}
        getHistoryDetail={getHistoryDetail}
        onOpenCompare={onOpenCompare}
        onNavigateRestore={mockNavigate}
      />,
    );

    expect(screen.getByLabelText("Find")).toHaveValue("song");
    expect(
      await screen.findByRole("region", { name: "Details for good-song.mp3" }),
    ).toBeInTheDocument();
    const restoredViewport = document.querySelector(
      ".history-grid-viewport",
    ) as HTMLElement;
    expect(restoredViewport.scrollTop).toBe(36);
  });

  it("supports single tab stop with arrow keys, Home, End, Page Up, Page Down, and Enter", async () => {
    const rows = Array.from({ length: 30 }, (_, i) =>
      makeRow({ id: 30 - i, fileName: `row-${30 - i}.mp3` }),
    );
    mockListHistoryPage.mockResolvedValue(makePage(rows, null, 30));
    mockGetHistoryDetail.mockImplementation(async (id: number) =>
      rows.find((r) => r.id === id)!,
    );

    render(<HistoryScreen />);
    const grid = await screen.findByRole("grid", { name: "History" });
    expect(await screen.findByText("row-30.mp3")).toBeInTheDocument();

    // Exactly one tab stop inside the grid.
    const tabStops = grid.querySelectorAll('[tabindex="0"]');
    expect(tabStops).toHaveLength(1);

    const firstRow = tabStops[0] as HTMLElement;
    firstRow.focus();
    expect(firstRow).toHaveTextContent("row-30.mp3");

    fireEvent.keyDown(grid, { key: "ArrowDown" });
    expect(document.activeElement).toHaveTextContent("row-29.mp3");

    fireEvent.keyDown(grid, { key: "ArrowUp" });
    expect(document.activeElement).toHaveTextContent("row-30.mp3");

    fireEvent.keyDown(grid, { key: "PageDown" });
    expect(document.activeElement?.getAttribute("data-history-id")).not.toBe("30");

    fireEvent.keyDown(grid, { key: "PageUp" });
    expect(document.activeElement).toHaveTextContent("row-30.mp3");

    fireEvent.keyDown(grid, { key: "End" });
    const viewport = grid.querySelector(".history-grid-viewport") as HTMLElement;
    fireEvent.scroll(viewport, { target: { scrollTop: 30 * 36 } });
    await waitFor(() => {
      expect(document.activeElement).toHaveTextContent("row-1.mp3");
    });

    fireEvent.keyDown(grid, { key: "Home" });
    fireEvent.scroll(viewport, { target: { scrollTop: 0 } });
    await waitFor(() => {
      expect(document.activeElement).toHaveTextContent("row-30.mp3");
    });

    // ArrowRight moves to Compare button, ArrowLeft returns to row.
    fireEvent.keyDown(document.activeElement!, { key: "ArrowRight" });
    expect(document.activeElement).toHaveAttribute(
      "aria-label",
      "Compare row-30.mp3",
    );
    fireEvent.keyDown(document.activeElement!, { key: "ArrowLeft" });
    expect(document.activeElement).toHaveTextContent("row-30.mp3");

    // Enter opens details.
    fireEvent.keyDown(document.activeElement!, { key: "Enter" });
    expect(
      await screen.findByRole("region", { name: "Details for row-30.mp3" }),
    ).toBeInTheDocument();
  });

  it("prepends newly finished jobs without moving what a scrolled user reads", async () => {
    const initialRows = Array.from({ length: 20 }, (_, i) =>
      makeRow({ id: 20 - i, fileName: `old-${20 - i}.mp3` }),
    );
    const updatedRows = [
      makeRow({ id: 22, fileName: "brand-new-22.mp3" }),
      makeRow({ id: 21, fileName: "brand-new-21.mp3" }),
      ...initialRows,
    ];
    const listHistoryPage = vi
      .fn()
      .mockResolvedValueOnce(makePage(initialRows, null, 20))
      .mockResolvedValueOnce(makePage(updatedRows.slice(0, 100), null, 22));

    const { rerender } = render(
      <HistoryScreenView
        listHistoryPage={listHistoryPage}
        getHistoryDetail={async (id) => updatedRows.find((r) => r.id === id)!}
        onOpenCompare={mockOpenCompare}
        onNavigateRestore={mockNavigate}
        refreshSignal="0"
        persistState={false}
      />,
    );

    expect(await screen.findByText("old-20.mp3")).toBeInTheDocument();
    const viewport = document.querySelector(".history-grid-viewport") as HTMLElement;
    fireEvent.scroll(viewport, { target: { scrollTop: 360 } });
    expect(viewport.scrollTop).toBe(360);

    // Signal a finished job while the user reads.
    rerender(
      <HistoryScreenView
        listHistoryPage={listHistoryPage}
        getHistoryDetail={async (id) => updatedRows.find((r) => r.id === id)!}
        onOpenCompare={mockOpenCompare}
        onNavigateRestore={mockNavigate}
        refreshSignal="1"
        persistState={false}
      />,
    );

    await waitFor(() => {
      expect(listHistoryPage).toHaveBeenCalledTimes(2);
    });
    // 2 new rows * 36 px = 72 px added to scrollTop so visible row stays in place.
    await waitFor(() => {
      expect(viewport.scrollTop).toBe(432);
    });
    expect(screen.getByText("22 songs")).toBeInTheDocument();
  });

  it("coalesces 50 rapid finishes during a slow refresh and never drops the last finish", async () => {
    const initialRows = Array.from({ length: 20 }, (_, i) =>
      makeRow({ id: 20 - i, fileName: `base-${20 - i}.mp3` }),
    );
    let currentDbRows = initialRows.slice();
    const pendingDefers: Array<{ resolve: (v: HistoryListView) => void; limit: number }> = [];
    const listHistoryPage = vi.fn((limit: number, cursor: number | null) => {
      if (cursor === null && pendingDefers.length === 0 && currentDbRows.length === 20) {
        return Promise.resolve(makePage(initialRows, null, 20));
      }
      const d = makeDeferred<HistoryListView>();
      pendingDefers.push({ resolve: d.resolve, limit });
      return d.promise;
    });

    const { rerender } = render(
      <HistoryScreenView
        listHistoryPage={listHistoryPage}
        getHistoryDetail={async (id) => currentDbRows.find((r) => r.id === id)!}
        onOpenCompare={mockOpenCompare}
        onNavigateRestore={mockNavigate}
        refreshSignal="0"
        persistState={false}
      />,
    );

    expect(await screen.findByText("base-20.mp3")).toBeInTheDocument();
    const viewport = document.querySelector(".history-grid-viewport") as HTMLElement;
    fireEvent.scroll(viewport, { target: { scrollTop: 180 } });

    // Fire 50 finishes while the first head refresh stays slow/pending.
    for (let i = 1; i <= 50; i++) {
      currentDbRows = [
        makeRow({ id: 20 + i, fileName: `new-${20 + i}.mp3` }),
        ...currentDbRows,
      ];
      rerender(
        <HistoryScreenView
          listHistoryPage={listHistoryPage}
          getHistoryDetail={async (id) => currentDbRows.find((r) => r.id === id)!}
          onOpenCompare={mockOpenCompare}
          onNavigateRestore={mockNavigate}
          refreshSignal={String(i)}
          persistState={false}
        />,
      );
    }

    // Only one refresh should be in flight for all 50 signals so far.
    expect(pendingDefers).toHaveLength(1);
    const snapshotAfterFirst = currentDbRows.slice(0, 100);
    // Resolve the slow first refresh with only the first new row.
    await act(async () => {
      pendingDefers[0].resolve(makePage([makeRow({ id: 21, fileName: "new-21.mp3" }), ...initialRows], null, 21));
    });

    // Exactly one queued follow-up refresh runs to catch up through id 70.
    await waitFor(() => {
      expect(pendingDefers).toHaveLength(2);
    });
    await act(async () => {
      pendingDefers[1].resolve(makePage(snapshotAfterFirst, null, 70));
    });

    await waitFor(() => {
      expect(screen.getByText("70 songs")).toBeInTheDocument();
    });
    // Initial load (1) + slow refresh (1) + coalesced final refresh (1) = 3 calls total.
    expect(listHistoryPage).toHaveBeenCalledTimes(3);
    // Reading position shifted by 50 * 36 = 1800 px.
    expect(viewport.scrollTop).toBe(1980);
  });

  it("refreshes the filtered denominator and hides non-matching arrivals", async () => {
    const initialAll = [
      makeRow({ id: 5, fileName: "song-one.mp3" }),
      makeRow({ id: 4, fileName: "other-a.mp3" }),
      makeRow({ id: 3, fileName: "song-two.mp3" }),
      makeRow({ id: 2, fileName: "other-b.mp3" }),
      makeRow({ id: 1, fileName: "other-c.mp3" }),
    ];
    let db = initialAll.slice();
    const listHistoryPage = vi.fn(
      async (limit: number, cursor: number | null, nameFilter: string | null) => {
        const matched = nameFilter
          ? db.filter((r) => r.fileName.toLowerCase().includes(nameFilter.toLowerCase()))
          : db;
        const start = cursor === null ? 0 : matched.findIndex((r) => r.id < cursor);
        const slice = start === -1 ? [] : matched.slice(start, start + limit);
        const nextCursor =
          start !== -1 && start + limit < matched.length
            ? slice[slice.length - 1].id
            : null;
        return makePage(slice, nextCursor, matched.length);
      },
    );

    const { rerender } = render(
      <HistoryScreenView
        listHistoryPage={listHistoryPage}
        getHistoryDetail={async (id) => db.find((r) => r.id === id)!}
        onOpenCompare={mockOpenCompare}
        onNavigateRestore={mockNavigate}
        refreshSignal="0"
        persistState={false}
      />,
    );

    expect(await screen.findByText("5 songs")).toBeInTheDocument();
    fireEvent.change(screen.getByLabelText("Find"), { target: { value: "song" } });
    expect(await screen.findByText("2 of 5")).toBeInTheDocument();

    // A non-matching row arrives.
    db = [makeRow({ id: 6, fileName: "ambient-noise.mp3" }), ...db];
    rerender(
      <HistoryScreenView
        listHistoryPage={listHistoryPage}
        getHistoryDetail={async (id) => db.find((r) => r.id === id)!}
        onOpenCompare={mockOpenCompare}
        onNavigateRestore={mockNavigate}
        refreshSignal="1"
        persistState={false}
      />,
    );

    await waitFor(() => {
      expect(screen.getByText("2 of 6")).toBeInTheDocument();
    });
    expect(screen.queryByText("ambient-noise.mp3")).not.toBeInTheDocument();
  });

  it("jumps to the oldest song on End using max page size 500 and cancels on key press", async () => {
    const allRows = Array.from({ length: 1200 }, (_, i) =>
      makeRow({ id: 1200 - i, fileName: `end-${1200 - i}.mp3` }),
    );
    const listHistoryPage = vi.fn(
      async (limit: number, cursor: number | null) => {
        const start = cursor === null ? 0 : allRows.findIndex((r) => r.id < cursor);
        const slice = start === -1 ? [] : allRows.slice(start, start + limit);
        const nextCursor =
          start !== -1 && start + limit < allRows.length
            ? slice[slice.length - 1].id
            : null;
        return makePage(slice, nextCursor, allRows.length);
      },
    );

    render(
      <HistoryScreenView
        listHistoryPage={listHistoryPage}
        getHistoryDetail={async (id) => allRows.find((r) => r.id === id)!}
        onOpenCompare={mockOpenCompare}
        onNavigateRestore={mockNavigate}
        persistState={false}
      />,
    );

    const grid = await screen.findByRole("grid", { name: "History" });
    expect(await screen.findByText("end-1200.mp3")).toBeInTheDocument();
    const firstRow = grid.querySelector('[tabindex="0"]') as HTMLElement;
    firstRow.focus();

    fireEvent.keyDown(firstRow, { key: "End" });
    await waitFor(() => {
      expect(listHistoryPage).toHaveBeenCalledWith(500, 1101, null);
    });
    await waitFor(() => {
      expect(listHistoryPage).toHaveBeenCalledWith(500, 601, null);
    });
    await waitFor(() => {
      expect(listHistoryPage).toHaveBeenCalledWith(500, 101, null);
    });
    const viewport = grid.querySelector(".history-grid-viewport") as HTMLElement;
    fireEvent.scroll(viewport, { target: { scrollTop: 1200 * 36 } });
    await waitFor(() => {
      expect(document.activeElement).toHaveTextContent("end-1.mp3");
    });
  });

  it("cancels an in-flight End jump on key press and keeps arrived rows", async () => {
    const allRows = Array.from({ length: 1200 }, (_, i) =>
      makeRow({ id: 1200 - i, fileName: `cancel-${1200 - i}.mp3` }),
    );
    const secondPage = makeDeferred<HistoryListView>();
    const listHistoryPage = vi.fn(
      (limit: number, cursor: number | null) => {
        if (cursor === null) {
          return Promise.resolve(makePage(allRows.slice(0, limit), allRows[limit - 1].id, allRows.length));
        }
        if (cursor === 1101) {
          return Promise.resolve(makePage(allRows.slice(100, 100 + limit), allRows[100 + limit - 1].id, allRows.length));
        }
        return secondPage.promise;
      },
    );

    render(
      <HistoryScreenView
        listHistoryPage={listHistoryPage}
        getHistoryDetail={async (id) => allRows.find((r) => r.id === id)!}
        onOpenCompare={mockOpenCompare}
        onNavigateRestore={mockNavigate}
        persistState={false}
      />,
    );

    const grid = await screen.findByRole("grid", { name: "History" });
    const firstRow = grid.querySelector('[tabindex="0"]') as HTMLElement;
    firstRow.focus();

    fireEvent.keyDown(firstRow, { key: "End" });
    await waitFor(() => {
      expect(listHistoryPage).toHaveBeenCalledWith(500, 601, null);
    });

    // User presses ArrowDown while the second 500-row batch is still pending.
    fireEvent.keyDown(firstRow, { key: "ArrowDown" });
    await act(async () => {
      secondPage.resolve(makePage(allRows.slice(600, 1100), 101, allRows.length));
    });

    // It must not request the third batch (cursor 101) after cancellation.
    expect(listHistoryPage).not.toHaveBeenCalledWith(500, 101, null);
    // Rows that already arrived (600) stay loaded.
    expect(grid.getAttribute("aria-rowcount")).toBe("1201");
    expect(grid.querySelector('[data-history-id="1199"]')).toHaveFocus();
  });

  it("opens details with Space on a row", async () => {
    const row = makeRow({ id: 7, fileName: "space-song.mp3" });
    mockListHistoryPage.mockResolvedValue(makePage([row], null, 1));
    mockGetHistoryDetail.mockResolvedValue(row);

    render(<HistoryScreen />);
    const gridRow = (await screen.findByText("space-song.mp3")).closest(
      "[role='row']",
    ) as HTMLElement;
    gridRow.focus();

    const event = new KeyboardEvent("keydown", {
      key: " ",
      bubbles: true,
      cancelable: true,
    });
    const notCancelled = gridRow.dispatchEvent(event);
    expect(notCancelled).toBe(false);
    expect(
      await screen.findByRole("region", { name: "Details for space-song.mp3" }),
    ).toBeInTheDocument();
  });

  it("marks table inert and moves focus to details when overlay opens at narrow widths", async () => {
    const origMatchMedia = window.matchMedia;
    window.matchMedia = vi.fn().mockImplementation((query: string) => ({
      matches: query.includes("959px"),
      media: query,
      onchange: null,
      addEventListener: vi.fn(),
      removeEventListener: vi.fn(),
      addListener: vi.fn(),
      removeListener: vi.fn(),
      dispatchEvent: vi.fn(),
    }));
    try {
      const rows = [
        makeRow({ id: 2, fileName: "top-row.mp3" }),
        makeRow({ id: 1, fileName: "second-row.mp3" }),
      ];
      mockListHistoryPage.mockResolvedValue(makePage(rows, null, 2));
      mockGetHistoryDetail.mockImplementation(async (id: number) =>
        rows.find((r) => r.id === id)!,
      );

      render(<HistoryScreen />);
      const topRow = (await screen.findByText("top-row.mp3")).closest(
        "[role='row']",
      ) as HTMLElement;
      fireEvent.click(topRow);

      const panel = await screen.findByRole("region", {
        name: "Details for top-row.mp3",
      });
      const tableWrap = document.querySelector(".history-table-wrap") as HTMLElement;
      expect(tableWrap.hasAttribute("inert")).toBe(true);
      await waitFor(() => {
        expect(panel.contains(document.activeElement)).toBe(true);
      });

      fireEvent.keyDown(panel, { key: "Escape" });
      await waitFor(() => {
        expect(screen.queryByRole("region", { name: "Details for top-row.mp3" })).not.toBeInTheDocument();
      });
      expect(tableWrap.hasAttribute("inert")).toBe(false);
      expect(topRow).toHaveFocus();
    } finally {
      window.matchMedia = origMatchMedia;
    }
  });

  it("uses one row height for each width range", () => {
    expect(historyRowHeightForWidth(750)).toBe(68);
    expect(historyRowHeightForWidth(800)).toBe(68);
    expect(historyRowHeightForWidth(900)).toBe(52);
    expect(historyRowHeightForWidth(969)).toBe(52);
    expect(historyRowHeightForWidth(970)).toBe(36);
    expect(historyRowHeightForWidth(1100)).toBe(36);
    expect(historyRowModeForWidth(480)).toBe("tiny");
    expect(historyRowModeForWidth(828)).toBe("compact");
    expect(historyRowModeForWidth(829)).toBe("stacked");
    expect(historyRowModeForWidth(969)).toBe("stacked");
    expect(historyRowModeForWidth(970)).toBe("wide");
  });

  it("stacks Format and Device under the file name in the stacked table (SX3)", async () => {
    const originalTableClientWidth = Object.getOwnPropertyDescriptor(
      HTMLElement.prototype,
      "clientWidth",
    );
    Object.defineProperty(HTMLElement.prototype, "clientWidth", {
      configurable: true,
      get(this: HTMLElement) {
        if (this.classList?.contains("history-table-wrap")) return 900;
        if (this.classList?.contains("history-grid-viewport")) return 820;
        return 0;
      },
    });
    try {
      const rows = [
        makeRow({
          id: 4,
          fileName: "both.flac",
          outputFormat: "flac",
          device: "gpu",
          result: "restored",
        }),
        makeRow({
          id: 3,
          fileName: "neither.flac",
          outputFormat: null,
          device: null,
          result: "skipped",
          comparePossible: false,
          compareReason: "not_restored",
        }),
        makeRow({
          id: 2,
          fileName: "format-only.flac",
          outputFormat: "opus",
          device: null,
          result: "restored",
          comparePossible: false,
          compareReason: "encode_only",
        }),
        makeRow({
          id: 1,
          fileName: "device-only.flac",
          outputFormat: null,
          device: "cpu",
          result: "restored",
        }),
      ];
      mockListHistoryPage.mockResolvedValue(makePage(rows, null, 4));
      render(<HistoryScreen />);

      const grid = await screen.findByRole("grid", { name: "History" });
      await waitFor(() => {
        expect(
          within(grid)
            .getAllByRole("columnheader")
            .map((h) => h.textContent?.trim()),
        ).toEqual(["Date", "File", "Verdict", "Result", "Compare"]);
      });
      const renderedRows = within(grid).getAllByRole("row").slice(1);
      expect(renderedRows).toHaveLength(4);
      expect(renderedRows.every((row) => row.style.height === "52px")).toBe(
        true,
      );
      expect(renderedRows[0].style.top).toBe("0px");
      expect(renderedRows[1].style.top).toBe("52px");
      expect(renderedRows[3].style.top).toBe("156px");
      expect(
        (grid.querySelector(".history-grid-spacer") as HTMLElement).style.height,
      ).toBe("208px");

      const bothMeta = renderedRows[0].querySelector(".history-file-meta");
      expect(bothMeta).not.toBeNull();
      expect(bothMeta?.textContent).toContain("Format FLAC");
      expect(bothMeta?.textContent).toContain("Device GPU");
      expect(
        Array.from(bothMeta?.querySelectorAll(".sr-only") ?? []).map((el) =>
          el.textContent?.trim(),
        ),
      ).toEqual(["Format", "Device"]);

      // A missing value says nothing in the second line, with no dash.
      expect(renderedRows[1].querySelector(".history-file-meta")).toBeNull();
      expect(renderedRows[1].textContent).not.toContain("No format");
      expect(renderedRows[1].textContent).not.toContain("No device");
      expect(renderedRows[1].querySelector(".history-cell-format")).toBeNull();
      expect(renderedRows[1].querySelector(".history-cell-device")).toBeNull();

      const formatMeta = renderedRows[2].querySelector(".history-file-meta");
      expect(formatMeta?.textContent).toContain("Format Opus");
      expect(formatMeta?.textContent).not.toContain("Device");
      expect(formatMeta?.textContent).not.toContain("·");
      expect(formatMeta?.textContent).not.toContain("-");

      const deviceMeta = renderedRows[3].querySelector(".history-file-meta");
      expect(deviceMeta?.textContent).toContain("Device CPU");
      expect(deviceMeta?.textContent).not.toContain("Format");
      expect(deviceMeta?.textContent).not.toContain("·");
      expect(deviceMeta?.textContent).not.toContain("-");
    } finally {
      if (originalTableClientWidth) {
        Object.defineProperty(
          HTMLElement.prototype,
          "clientWidth",
          originalTableClientWidth,
        );
      }
    }
  });

  it("persists History filter, scroll, open details, and focus in sessionStorage across reload", async () => {
    window.sessionStorage.clear();
    const rows = [
      makeRow({ id: 2, fileName: "saved-song.mp3" }),
      makeRow({ id: 1, fileName: "other-song.mp3" }),
    ];
    const listHistoryPage = vi.fn().mockResolvedValue(makePage(rows, null, 2));
    const getHistoryDetail = vi.fn(async (id: number) => rows.find((r) => r.id === id)!);

    const { unmount } = render(
      <HistoryScreenView
        listHistoryPage={listHistoryPage}
        getHistoryDetail={getHistoryDetail}
        onOpenCompare={mockOpenCompare}
        onNavigateRestore={mockNavigate}
        persistState
      />,
    );

    expect(await screen.findByText("saved-song.mp3")).toBeInTheDocument();
    fireEvent.change(screen.getByLabelText("Find"), { target: { value: "saved" } });
    const rowEl = (await screen.findByText("saved-song.mp3")).closest(
      "[role='row']",
    ) as HTMLElement;
    fireEvent.click(rowEl);
    await screen.findByRole("region", { name: "Details for saved-song.mp3" });
    unmount();

    // Simulate a full page reload: clear in-memory module state only, keep sessionStorage.
    resetHistoryViewState();
    render(
      <HistoryScreenView
        listHistoryPage={listHistoryPage}
        getHistoryDetail={getHistoryDetail}
        onOpenCompare={mockOpenCompare}
        onNavigateRestore={mockNavigate}
        persistState
      />,
    );

    expect(await screen.findByLabelText("Find")).toHaveValue("saved");
    expect(
      await screen.findByRole("region", { name: "Details for saved-song.mp3" }),
    ).toBeInTheDocument();
  });

  it("shows a song that finishes while the first page loads after that page resolves", async () => {
    const firstPage = makeDeferred<HistoryListView>();
    const initialRows = [makeRow({ id: 5, fileName: "old-5.mp3" })];
    const updatedRows = [
      makeRow({ id: 6, fileName: "finished-6.mp3" }),
      ...initialRows,
    ];
    const listHistoryPage = vi
      .fn()
      .mockReturnValueOnce(firstPage.promise)
      .mockResolvedValueOnce(makePage(updatedRows, null, 6));
    const detail = async (id: number) => updatedRows.find((r) => r.id === id)!;

    const { rerender } = render(
      <HistoryScreenView
        listHistoryPage={listHistoryPage}
        getHistoryDetail={detail}
        onOpenCompare={mockOpenCompare}
        onNavigateRestore={mockNavigate}
        refreshSignal="0"
        persistState={false}
      />,
    );
    await waitFor(() => expect(listHistoryPage).toHaveBeenCalledTimes(1));

    rerender(
      <HistoryScreenView
        listHistoryPage={listHistoryPage}
        getHistoryDetail={detail}
        onOpenCompare={mockOpenCompare}
        onNavigateRestore={mockNavigate}
        refreshSignal="1"
        persistState={false}
      />,
    );

    await act(async () => {
      firstPage.resolve(makePage(initialRows, null, 5));
    });

    await waitFor(() => expect(listHistoryPage).toHaveBeenCalledTimes(2));
    expect(await screen.findByText("finished-6.mp3")).toBeInTheDocument();
    expect(screen.getByText("6 songs")).toBeInTheDocument();
  });

  it("keeps a finish that arrives during a filtered first page load", async () => {
    const initialRows = [
      makeRow({ id: 5, fileName: "song-one.mp3" }),
      makeRow({ id: 4, fileName: "other-a.mp3" }),
      makeRow({ id: 3, fileName: "song-two.mp3" }),
      makeRow({ id: 2, fileName: "other-b.mp3" }),
      makeRow({ id: 1, fileName: "other-c.mp3" }),
    ];
    let db = initialRows.slice();
    const filteredLoad = makeDeferred<HistoryListView>();
    let filteredCalls = 0;
    const listHistoryPage = vi.fn(
      (limit: number, cursor: number | null, nameFilter: string | null) => {
        const matched = nameFilter
          ? db.filter((r) =>
              r.fileName.toLowerCase().includes(nameFilter.toLowerCase()),
            )
          : db;
        const start = cursor === null ? 0 : matched.findIndex((r) => r.id < cursor);
        const slice = start === -1 ? [] : matched.slice(start, start + limit);
        const nextCursor =
          start !== -1 && start + limit < matched.length
            ? slice[slice.length - 1].id
            : null;
        if (nameFilter === "song") {
          filteredCalls += 1;
          if (filteredCalls === 1) {
            return filteredLoad.promise;
          }
        }
        return Promise.resolve(makePage(slice, nextCursor, matched.length));
      },
    );
    const detail = async (id: number) => db.find((r) => r.id === id)!;

    const { rerender } = render(
      <HistoryScreenView
        listHistoryPage={listHistoryPage}
        getHistoryDetail={detail}
        onOpenCompare={mockOpenCompare}
        onNavigateRestore={mockNavigate}
        refreshSignal="0"
        persistState={false}
      />,
    );
    expect(await screen.findByText("5 songs")).toBeInTheDocument();

    fireEvent.change(screen.getByLabelText("Find"), { target: { value: "song" } });
    await waitFor(() => expect(filteredCalls).toBe(1));

    rerender(
      <HistoryScreenView
        listHistoryPage={listHistoryPage}
        getHistoryDetail={detail}
        onOpenCompare={mockOpenCompare}
        onNavigateRestore={mockNavigate}
        refreshSignal="1"
        persistState={false}
      />,
    );

    // The filtered first page answers with the rows from before the finish.
    const beforeFinish = initialRows.filter((r) => r.fileName.includes("song"));
    db = [makeRow({ id: 6, fileName: "song-new.mp3" }), ...db];
    await act(async () => {
      filteredLoad.resolve(makePage(beforeFinish, null, beforeFinish.length));
    });

    expect(await screen.findByText("song-new.mp3")).toBeInTheDocument();
    expect(screen.getByText("3 of 6")).toBeInTheDocument();
    expect(screen.queryByText("other-a.mp3")).not.toBeInTheDocument();
    expect(filteredCalls).toBe(2);
  });

  it("keeps a finish that arrives while the stored place is restored after Compare", async () => {
    clearHistoryViewSnapshot();
    window.sessionStorage.setItem(
      HISTORY_VIEW_STORAGE_KEY,
      JSON.stringify({
        filterText: "",
        scrollTop: 0,
        rowHeight: 36,
        focusedId: 5,
        openDetailId: null,
        loadedCount: 5,
        total: 5,
        unfilteredTotal: 5,
        refreshSignal: "0",
      }),
    );
    const storedRows = Array.from({ length: 5 }, (_, i) =>
      makeRow({ id: 5 - i, fileName: `stored-${5 - i}.mp3` }),
    );
    const updatedRows = [
      makeRow({ id: 6, fileName: "stored-finished-6.mp3" }),
      ...storedRows,
    ];
    const restorePage = makeDeferred<HistoryListView>();
    const listHistoryPage = vi
      .fn()
      .mockReturnValueOnce(restorePage.promise)
      .mockResolvedValueOnce(makePage(updatedRows, null, 6));
    const detail = async (id: number) => updatedRows.find((r) => r.id === id)!;

    const { rerender } = render(
      <HistoryScreenView
        listHistoryPage={listHistoryPage}
        getHistoryDetail={detail}
        onOpenCompare={mockOpenCompare}
        onNavigateRestore={mockNavigate}
        refreshSignal="0"
        persistState
      />,
    );
    await waitFor(() => expect(listHistoryPage).toHaveBeenCalledTimes(1));
    expect(listHistoryPage).toHaveBeenCalledWith(500, null, null);

    rerender(
      <HistoryScreenView
        listHistoryPage={listHistoryPage}
        getHistoryDetail={detail}
        onOpenCompare={mockOpenCompare}
        onNavigateRestore={mockNavigate}
        refreshSignal="1"
        persistState
      />,
    );
    await act(async () => {
      restorePage.resolve(makePage(storedRows, null, 5));
    });

    await waitFor(() => expect(listHistoryPage).toHaveBeenCalledTimes(2));
    expect(await screen.findByText("stored-finished-6.mp3")).toBeInTheDocument();
    expect(screen.getByText("6 songs")).toBeInTheDocument();
  });

  it("keeps a finish that arrives when the first load fails and is tried again", async () => {
    const initialRows = [makeRow({ id: 5, fileName: "retry-old-5.mp3" })];
    const updatedRows = [
      makeRow({ id: 6, fileName: "retry-finished-6.mp3" }),
      ...initialRows,
    ];
    const firstLoad = makeDeferred<HistoryListView>();
    const listHistoryPage = vi
      .fn()
      .mockReturnValueOnce(firstLoad.promise)
      .mockResolvedValueOnce(makePage(initialRows, null, 5))
      .mockResolvedValueOnce(makePage(updatedRows, null, 6));
    const detail = async (id: number) => updatedRows.find((r) => r.id === id)!;

    const { rerender } = render(
      <HistoryScreenView
        listHistoryPage={listHistoryPage}
        getHistoryDetail={detail}
        onOpenCompare={mockOpenCompare}
        onNavigateRestore={mockNavigate}
        refreshSignal="0"
        persistState={false}
      />,
    );
    await waitFor(() => expect(listHistoryPage).toHaveBeenCalledTimes(1));

    rerender(
      <HistoryScreenView
        listHistoryPage={listHistoryPage}
        getHistoryDetail={detail}
        onOpenCompare={mockOpenCompare}
        onNavigateRestore={mockNavigate}
        refreshSignal="1"
        persistState={false}
      />,
    );
    await act(async () => {
      firstLoad.reject({
        code: "store_error",
        message: "Melomae could not read history. Try again.",
        detail: "database is locked",
      });
    });
    expect(await screen.findByRole("alert")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Try again" }));

    expect(await screen.findByText("retry-finished-6.mp3")).toBeInTheDocument();
    expect(screen.getByText("6 songs")).toBeInTheDocument();
    expect(listHistoryPage).toHaveBeenCalledTimes(3);
  });

  it("Check 4 part 2: returning from Compare at overlay width with details open focuses the details heading", async () => {
    const origMatchMedia = window.matchMedia;
    window.matchMedia = vi.fn().mockImplementation((query: string) => ({
      matches: query.includes("959px"),
      media: query,
      onchange: null,
      addEventListener: vi.fn(),
      removeEventListener: vi.fn(),
      addListener: vi.fn(),
      removeListener: vi.fn(),
      dispatchEvent: vi.fn(),
    }));
    try {
      const rows = [
        makeRow({ id: 5, fileName: "overlay-opener.mp3" }),
        makeRow({ id: 4, fileName: "overlay-other.mp3" }),
      ];
      saveHistoryViewSnapshot({
        filterText: "",
        rows,
        nextCursor: null,
        total: 2,
        unfilteredTotal: 2,
        loaded: true,
        scrollTop: 0,
        rowHeight: 36,
        focusedId: 5,
        openDetailId: 5,
        refreshSignal: "0",
      });
      const listHistoryPage = vi.fn();
      const consume = vi.fn();
      render(
        <HistoryScreenView
          listHistoryPage={listHistoryPage}
          getHistoryDetail={async (id: number) => rows.find((r) => r.id === id)!}
          onOpenCompare={mockOpenCompare}
          onNavigateRestore={mockNavigate}
          pendingCompareOpener={{
            origin: "history",
            source: { kind: "history", history_id: 5 },
            selector: "[data-compare-source='history:5']",
          }}
          onConsumeCompareOpener={consume}
          refreshSignal="0"
        />,
      );

      const panelHeading = await screen.findByRole("heading", {
        level: 2,
        name: "overlay-opener.mp3",
      });
      const tableWrap = document.querySelector(".history-table-wrap") as HTMLElement;
      expect(tableWrap.hasAttribute("inert")).toBe(true);
      await waitFor(() => {
        expect(document.activeElement).toBe(panelHeading);
      });
      expect(consume).toHaveBeenCalled();
    } finally {
      window.matchMedia = origMatchMedia;
    }
  });
});

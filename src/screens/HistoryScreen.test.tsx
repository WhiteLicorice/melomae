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
import { resetHistoryViewState } from "./history/historyModel";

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
    resetHistoryViewState();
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
});

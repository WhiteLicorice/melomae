import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type KeyboardEvent as ReactKeyboardEvent,
} from "react";
import { useVirtualizer } from "@tanstack/react-virtual";

import type {
  CommandError,
  CompareSource,
  HistoryListView,
  HistoryRowView,
} from "../bindings";
import { useApp, type CompareOpener } from "../bridge/AppStateProvider";
import { commands } from "../bridge/client";
import { toCommandError } from "../bridge/errors";
import { ErrorAlert } from "../components/ErrorAlert";
import { restoreFocusIfLost } from "../components/focus";
import { VERDICT_META } from "./restore/triageModel";
import { VerdictShape } from "./restore/VerdictShape";
import {
  HistoryDetailPanel,
  HistoryResultShape,
} from "./history/HistoryDetailPanel";
import {
  compareReasonShort,
  deriveTerminalJobSignal,
  formatDevice,
  formatHistoryCount,
  formatOutputFormat,
  formatRecordedAt,
  getHistoryViewSnapshot,
  HISTORY_LOADING_DELAY_MS,
  HISTORY_MAX_HEAD_PAGES,
  HISTORY_PAGE_SIZE,
  HISTORY_PREFETCH_ROWS,
  HISTORY_ROW_HEIGHT,
  historyResultMeta,
  historyRowHeightForWidth,
  mergeUniqueById,
  saveHistoryViewSnapshot,
} from "./history/historyModel";
import "./HistoryScreen.css";

function EmptyCell({ label }: { label: string }) {
  return (
    <>
      <span aria-hidden="true">-</span>
      <span className="sr-only">{label}</span>
    </>
  );
}

export interface HistoryScreenViewProps {
  listHistoryPage: (
    limit: number,
    cursor: number | null,
    nameFilter: string | null,
  ) => Promise<HistoryListView>;
  getHistoryDetail: (historyId: number) => Promise<HistoryRowView>;
  onOpenCompare: (source: CompareSource, origin: "queue" | "history") => void;
  onNavigateRestore: () => void;
  pendingCompareOpener?: CompareOpener | null;
  onConsumeCompareOpener?: () => void;
  refreshSignal?: string | number;
  persistState?: boolean;
}

export function HistoryScreenView({
  listHistoryPage,
  getHistoryDetail,
  onOpenCompare,
  onNavigateRestore,
  pendingCompareOpener = null,
  onConsumeCompareOpener,
  refreshSignal = "0",
  persistState = true,
}: HistoryScreenViewProps) {
  const signalText = String(refreshSignal);
  const initialSnapshot = useMemo(
    () => (persistState ? getHistoryViewSnapshot() : null),
    // Read snapshot once on mount only.
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [],
  );

  const [filterText, setFilterText] = useState(
    () => initialSnapshot?.filterText ?? "",
  );
  const [rows, setRows] = useState<HistoryRowView[]>(
    () => initialSnapshot?.rows ?? [],
  );
  const [nextCursor, setNextCursor] = useState<number | null>(
    () => initialSnapshot?.nextCursor ?? null,
  );
  const [total, setTotal] = useState<number>(
    () => initialSnapshot?.total ?? 0,
  );
  const [unfilteredTotal, setUnfilteredTotal] = useState<number | null>(
    () => initialSnapshot?.unfilteredTotal ?? null,
  );
  const [loaded, setLoaded] = useState<boolean>(
    () => initialSnapshot?.loaded ?? false,
  );
  const [loadingInitial, setLoadingInitial] = useState<boolean>(
    () => !(initialSnapshot?.loaded ?? false),
  );
  const [showInitialLoading, setShowInitialLoading] = useState(false);
  const [loadingMore, setLoadingMore] = useState(false);
  const [showLoadingMore, setShowLoadingMore] = useState(false);
  const [initialError, setInitialError] = useState<CommandError | null>(null);
  const [loadMoreError, setLoadMoreError] = useState<CommandError | null>(null);
  const [headRefreshError, setHeadRefreshError] = useState<CommandError | null>(
    null,
  );
  const [openDetailId, setOpenDetailId] = useState<number | null>(
    () => initialSnapshot?.openDetailId ?? null,
  );
  const [detailRow, setDetailRow] = useState<HistoryRowView | null>(() => {
    if (!initialSnapshot || initialSnapshot.openDetailId === null) {
      return null;
    }
    return (
      initialSnapshot.rows.find((r) => r.id === initialSnapshot.openDetailId) ??
      null
    );
  });
  const [detailError, setDetailError] = useState<CommandError | null>(null);
  const [focusedId, setFocusedId] = useState<number | null>(
    () => initialSnapshot?.focusedId ?? null,
  );
  const [pendingFocusId, setPendingFocusId] = useState<number | null>(null);
  const [rowHeight, setRowHeight] = useState<number>(HISTORY_ROW_HEIGHT);

  const aliveRef = useRef(true);
  const filterGenRef = useRef(0);
  const detailGenRef = useRef(0);
  const loadingMoreRef = useRef(false);
  const headRefreshingRef = useRef(false);
  const filterTextRef = useRef(filterText);
  const rowsRef = useRef(rows);
  const nextCursorRef = useRef(nextCursor);
  const totalRef = useRef(total);
  const unfilteredTotalRef = useRef(unfilteredTotal);
  const loadedRef = useRef(loaded);
  const focusedIdRef = useRef(focusedId);
  const openDetailIdRef = useRef(openDetailId);
  const scrollTopRef = useRef(initialSnapshot?.scrollTop ?? 0);
  const pendingScrollRestoreRef = useRef<number | null>(
    initialSnapshot && initialSnapshot.scrollTop > 0
      ? initialSnapshot.scrollTop
      : null,
  );
  const pendingScrollAdjustRef = useRef(0);
  const lastHandledSignalRef = useRef(
    initialSnapshot ? initialSnapshot.refreshSignal : signalText,
  );
  const hasMountedFetchRef = useRef(initialSnapshot?.loaded ?? false);
  const focusDetailOnOpenRef = useRef(false);

  const [scrollEl, setScrollEl] = useState<HTMLDivElement | null>(null);
  const scrollRef = useRef<HTMLDivElement | null>(null);
  const setViewportRef = useCallback((el: HTMLDivElement | null) => {
    scrollRef.current = el;
    setScrollEl(el);
  }, []);
  const filterInputRef = useRef<HTMLInputElement | null>(null);
  const detailHeadingRef = useRef<HTMLHeadingElement | null>(null);
  const tableWrapRef = useRef<HTMLDivElement | null>(null);

  filterTextRef.current = filterText;
  rowsRef.current = rows;
  nextCursorRef.current = nextCursor;
  totalRef.current = total;
  unfilteredTotalRef.current = unfilteredTotal;
  loadedRef.current = loaded;
  focusedIdRef.current = focusedId;
  openDetailIdRef.current = openDetailId;

  useEffect(() => {
    aliveRef.current = true;
    return () => {
      aliveRef.current = false;
      filterGenRef.current += 1;
      detailGenRef.current += 1;
      if (persistState) {
        saveHistoryViewSnapshot({
          filterText: filterTextRef.current,
          rows: rowsRef.current,
          nextCursor: nextCursorRef.current,
          total: totalRef.current,
          unfilteredTotal: unfilteredTotalRef.current,
          loaded: loadedRef.current,
          scrollTop: scrollTopRef.current,
          focusedId: focusedIdRef.current,
          openDetailId: openDetailIdRef.current,
          refreshSignal: lastHandledSignalRef.current,
        });
      }
    };
  }, [persistState]);

  // Measure table container width so JS rowHeight matches CSS container breakpoints exactly.
  useEffect(() => {
    const el = tableWrapRef.current;
    if (!el || typeof ResizeObserver === "undefined") {
      return;
    }
    const update = () => {
      setRowHeight(historyRowHeightForWidth(el.clientWidth));
    };
    update();
    const observer = new ResizeObserver(update);
    observer.observe(el);
    return () => observer.disconnect();
  }, [loaded, rows.length]);

  const activeFilter = filterText.length > 0 ? filterText : null;

  const fetchFirstPage = useCallback(
    async (filterValue: string | null) => {
      const gen = ++filterGenRef.current;
      loadingMoreRef.current = false;
      headRefreshingRef.current = false;
      setLoadingInitial(true);
      setLoadingMore(false);
      setInitialError(null);
      setLoadMoreError(null);
      setHeadRefreshError(null);

      try {
        const page = await listHistoryPage(HISTORY_PAGE_SIZE, null, filterValue);
        if (!aliveRef.current || gen !== filterGenRef.current) {
          return;
        }
        setRows(page.rows);
        setNextCursor(page.nextCursor ?? null);
        setTotal(page.total);
        if (filterValue === null) {
          setUnfilteredTotal(page.total);
        }
        setLoaded(true);
        setLoadingInitial(false);
        setInitialError(null);
        setFocusedId((prev) => {
          if (prev !== null && page.rows.some((r) => r.id === prev)) {
            return prev;
          }
          return page.rows[0]?.id ?? null;
        });
        if (scrollRef.current && scrollTopRef.current !== 0) {
          scrollRef.current.scrollTop = 0;
          scrollTopRef.current = 0;
        }
        restoreFocusIfLost(
          document.getElementById("heading-history"),
          "#heading-history",
        );
      } catch (caught: unknown) {
        if (!aliveRef.current || gen !== filterGenRef.current) {
          return;
        }
        setLoadingInitial(false);
        setInitialError(
          toCommandError(caught, "Melomae could not read history. Try again."),
        );
      }
    },
    [listHistoryPage],
  );

  // Initial load on mount unless restored from snapshot.
  useEffect(() => {
    if (!hasMountedFetchRef.current) {
      hasMountedFetchRef.current = true;
      void fetchFirstPage(activeFilter);
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // Delay loading indicators for 1 second.
  useEffect(() => {
    if (!loadingInitial) {
      setShowInitialLoading(false);
      return;
    }
    const timer = window.setTimeout(() => {
      setShowInitialLoading(true);
    }, HISTORY_LOADING_DELAY_MS);
    return () => window.clearTimeout(timer);
  }, [loadingInitial]);

  useEffect(() => {
    if (!loadingMore) {
      setShowLoadingMore(false);
      return;
    }
    const timer = window.setTimeout(() => {
      setShowLoadingMore(true);
    }, HISTORY_LOADING_DELAY_MS);
    return () => window.clearTimeout(timer);
  }, [loadingMore]);

  const loadNextPage = useCallback(async () => {
    const cursor = nextCursorRef.current;
    if (cursor === null || loadingMoreRef.current) {
      return;
    }
    const gen = filterGenRef.current;
    const filterValue =
      filterTextRef.current.length > 0 ? filterTextRef.current : null;
    loadingMoreRef.current = true;
    setLoadingMore(true);
    setLoadMoreError(null);

    try {
      const page = await listHistoryPage(HISTORY_PAGE_SIZE, cursor, filterValue);
      if (!aliveRef.current || gen !== filterGenRef.current) {
        return;
      }
      setRows((prev) => mergeUniqueById(prev, page.rows));
      setNextCursor(page.nextCursor ?? null);
      setTotal(page.total);
      if (filterValue === null) {
        setUnfilteredTotal(page.total);
      }
      setLoadMoreError(null);
    } catch (caught: unknown) {
      if (!aliveRef.current || gen !== filterGenRef.current) {
        return;
      }
      setLoadMoreError(
        toCommandError(
          caught,
          "Melomae could not load more history. Try again.",
        ),
      );
    } finally {
      if (aliveRef.current && gen === filterGenRef.current) {
        loadingMoreRef.current = false;
        setLoadingMore(false);
      }
    }
  }, [listHistoryPage]);

  const refreshHead = useCallback(async () => {
    if (headRefreshingRef.current) {
      return;
    }
    const gen = filterGenRef.current;
    const filterValue =
      filterTextRef.current.length > 0 ? filterTextRef.current : null;
    const existing = rowsRef.current;

    if (!loadedRef.current) {
      return;
    }

    if (existing.length === 0) {
      await fetchFirstPage(filterValue);
      return;
    }

    headRefreshingRef.current = true;
    setHeadRefreshError(null);
    try {
      const previousMaxId = existing[0].id;
      const existingIds = new Set(existing.map((r) => r.id));
      const collected: HistoryRowView[] = [];
      let cursor: number | null = null;
      let latestTotal = totalRef.current;
      let overlapped = false;
      let lastNextCursor: number | null = null;

      for (let pageIndex = 0; pageIndex < HISTORY_MAX_HEAD_PAGES; pageIndex++) {
        const page = await listHistoryPage(HISTORY_PAGE_SIZE, cursor, filterValue);
        if (!aliveRef.current || gen !== filterGenRef.current) {
          return;
        }
        if (pageIndex === 0) {
          latestTotal = page.total;
        }
        lastNextCursor = page.nextCursor ?? null;

        for (const row of page.rows) {
          if (existingIds.has(row.id) || row.id <= previousMaxId) {
            overlapped = true;
            break;
          }
          collected.push(row);
        }
        if (overlapped || lastNextCursor === null) {
          break;
        }
        cursor = lastNextCursor;
      }

      if (!overlapped && collected.length >= HISTORY_PAGE_SIZE * HISTORY_MAX_HEAD_PAGES) {
        // Large gap: reload first page so no row is skipped.
        await fetchFirstPage(filterValue);
        return;
      }

      if (collected.length > 0) {
        const prevScrollTop = scrollRef.current?.scrollTop ?? scrollTopRef.current;
        if (prevScrollTop > 0) {
          pendingScrollAdjustRef.current += collected.length * rowHeight;
        }
        const uniqueCollected: HistoryRowView[] = [];
        const seenNew = new Set<number>();
        for (const row of collected) {
          if (!seenNew.has(row.id)) {
            seenNew.add(row.id);
            uniqueCollected.push(row);
          }
        }
        setRows((prev) => [...uniqueCollected, ...prev]);
      }
      setTotal(latestTotal);
      if (filterValue === null) {
        setUnfilteredTotal(latestTotal);
      }
      setHeadRefreshError(null);
    } catch (caught: unknown) {
      if (!aliveRef.current || gen !== filterGenRef.current) {
        return;
      }
      setHeadRefreshError(
        toCommandError(
          caught,
          "Melomae could not refresh history. Try again.",
        ),
      );
    } finally {
      if (aliveRef.current && gen === filterGenRef.current) {
        headRefreshingRef.current = false;
      }
    }
  }, [fetchFirstPage, rowHeight, listHistoryPage]);

  // Refresh head when a job finishes while the screen is open or while away.
  useEffect(() => {
    if (signalText !== lastHandledSignalRef.current) {
      lastHandledSignalRef.current = signalText;
      void refreshHead();
    }
  }, [signalText, refreshHead]);

  const handleFilterChange = (nextValue: string) => {
    setFilterText(nextValue);
    filterTextRef.current = nextValue;
    setOpenDetailId(null);
    setDetailRow(null);
    setDetailError(null);
    pendingScrollRestoreRef.current = null;
    pendingScrollAdjustRef.current = 0;
    scrollTopRef.current = 0;
    void fetchFirstPage(nextValue.length > 0 ? nextValue : null);
  };

  const handleClearFilter = () => {
    handleFilterChange("");
    filterInputRef.current?.focus();
  };

  const openDetailsForRow = useCallback(
    (row: HistoryRowView, focusPanel: boolean) => {
      const gen = ++detailGenRef.current;
      focusDetailOnOpenRef.current = focusPanel;
      setFocusedId(row.id);
      setOpenDetailId(row.id);
      setDetailRow(row);
      setDetailError(null);

      void getHistoryDetail(row.id)
        .then((fresh) => {
          if (!aliveRef.current || gen !== detailGenRef.current) {
            return;
          }
          setDetailRow(fresh);
          setDetailError(null);
          setRows((prev) =>
            prev.map((item) => (item.id === fresh.id ? fresh : item)),
          );
        })
        .catch((caught: unknown) => {
          if (!aliveRef.current || gen !== detailGenRef.current) {
            return;
          }
          setDetailError(
            toCommandError(
              caught,
              "Melomae could not refresh these details. Try again.",
            ),
          );
        });
    },
    [getHistoryDetail],
  );

  // Move focus to the detail heading only when opened by Enter.
  useEffect(() => {
    if (openDetailId !== null && focusDetailOnOpenRef.current) {
      focusDetailOnOpenRef.current = false;
      detailHeadingRef.current?.focus();
    }
  }, [openDetailId]);

  const safeFocusedIndex = useMemo(() => {
    if (rows.length === 0) {
      return -1;
    }
    if (focusedId !== null) {
      const match = rows.findIndex((r) => r.id === focusedId);
      if (match !== -1) {
        return match;
      }
    }
    return 0;
  }, [rows, focusedId]);

  const isCompactLayout = rowHeight > HISTORY_ROW_HEIGHT;

  // TanStack Virtual returns non-memoizable helpers by design.
  // eslint-disable-next-line react-hooks/incompatible-library
  const virtualizer = useVirtualizer({
    count: rows.length,
    getScrollElement: () => scrollEl,
    estimateSize: () => rowHeight,
    getItemKey: (index) => rows[index]?.id ?? index,
    overscan: 8,
    initialOffset: initialSnapshot?.scrollTop ?? 0,
    scrollPaddingStart: isCompactLayout ? 0 : HISTORY_ROW_HEIGHT,
    initialRect: { width: 820, height: 460 },
    observeElementRect: (instance, cb) => {
      const el = instance.scrollElement;
      if (!el) {
        return;
      }
      const report = () => {
        const rect = el.getBoundingClientRect();
        const width = el.clientWidth || rect.width || 820;
        const height = el.clientHeight || rect.height || 460;
        cb({ width, height });
      };
      report();
      if (typeof ResizeObserver === "undefined") {
        return;
      }
      const observer = new ResizeObserver(report);
      observer.observe(el);
      return () => observer.disconnect();
    },
  });

  useEffect(() => {
    virtualizer.measure();
  }, [rowHeight, virtualizer]);

  const virtualRows = virtualizer.getVirtualItems();

  // Keep viewport reading position unchanged when new rows arrive above.
  useLayoutEffect(() => {
    if (pendingScrollAdjustRef.current > 0 && scrollRef.current) {
      const delta = pendingScrollAdjustRef.current;
      pendingScrollAdjustRef.current = 0;
      const nextScrollTop = scrollRef.current.scrollTop + delta;
      scrollRef.current.scrollTop = nextScrollTop;
      scrollTopRef.current = nextScrollTop;
    }
  }, [rows]);

  // Restore saved scroll position when returning from Compare.
  useLayoutEffect(() => {
    if (
      loaded &&
      rows.length > 0 &&
      pendingScrollRestoreRef.current !== null &&
      scrollRef.current
    ) {
      const target = pendingScrollRestoreRef.current;
      pendingScrollRestoreRef.current = null;
      scrollRef.current.scrollTop = target;
      scrollTopRef.current = target;
    }
  }, [loaded, rows.length]);

  // Restore focus to the Compare button (or row) when returning from Compare.
  useEffect(() => {
    if (
      !pendingCompareOpener ||
      pendingCompareOpener.origin !== "history" ||
      pendingCompareOpener.source.kind !== "history" ||
      !loaded
    ) {
      return;
    }
    const targetHistoryId = pendingCompareOpener.source.history_id;
    const listIdx = rows.findIndex((r) => r.id === targetHistoryId);
    const focusTarget = () => {
      const btn = document.querySelector<HTMLElement>(
        `[data-compare-source="history:${targetHistoryId}"]`,
      );
      if (btn && btn.isConnected) {
        btn.focus();
        onConsumeCompareOpener?.();
        return true;
      }
      const rowEl = document.querySelector<HTMLElement>(
        `[data-history-id="${targetHistoryId}"]`,
      );
      if (rowEl && rowEl.isConnected) {
        rowEl.focus();
        onConsumeCompareOpener?.();
        return true;
      }
      return false;
    };
    if (focusTarget()) {
      setFocusedId(targetHistoryId);
      return;
    }
    if (listIdx >= 0) {
      setFocusedId(targetHistoryId);
      virtualizer.scrollToIndex(listIdx, { align: "auto" });
      const timer = window.setTimeout(() => {
        if (!focusTarget()) {
          onConsumeCompareOpener?.();
          document.getElementById("heading-history")?.focus();
        }
      }, 0);
      return () => window.clearTimeout(timer);
    }
    onConsumeCompareOpener?.();
    document.getElementById("heading-history")?.focus();
  }, [pendingCompareOpener, loaded, rows, virtualizer, onConsumeCompareOpener]);

  // Prefetch next cursor page before reaching the end.
  useEffect(() => {
    if (
      rows.length === 0 ||
      nextCursor === null ||
      loadingMore ||
      loadMoreError !== null
    ) {
      return;
    }
    const lastVisible = virtualRows[virtualRows.length - 1];
    if (lastVisible && lastVisible.index >= rows.length - HISTORY_PREFETCH_ROWS) {
      void loadNextPage();
    }
  }, [virtualRows, rows.length, nextCursor, loadingMore, loadMoreError, loadNextPage]);

  const handleViewportScroll = useCallback(() => {
    const el = scrollRef.current;
    if (!el) {
      return;
    }
    scrollTopRef.current = el.scrollTop;
    if (
      nextCursorRef.current === null ||
      loadingMoreRef.current ||
      loadMoreError !== null
    ) {
      return;
    }
    const remainingPx = el.scrollHeight - (el.scrollTop + el.clientHeight);
    const thresholdPx = HISTORY_PREFETCH_ROWS * rowHeight;
    if (remainingPx <= thresholdPx) {
      void loadNextPage();
    }
  }, [rowHeight, loadMoreError, loadNextPage]);

  const focusRowByIndex = useCallback(
    (index: number) => {
      const target = rows[index];
      if (!target) {
        return;
      }
      setFocusedId(target.id);
      virtualizer.scrollToIndex(index);
      const el = scrollRef.current?.querySelector<HTMLElement>(
        `[data-history-id="${target.id}"]`,
      );
      if (el) {
        setPendingFocusId(null);
        el.focus();
      } else {
        setPendingFocusId(target.id);
      }
    },
    [rows, virtualizer],
  );

  const focusRowById = useCallback(
    (id: number) => {
      const index = rowsRef.current.findIndex((r) => r.id === id);
      if (index !== -1) {
        focusRowByIndex(index);
        return;
      }
      restoreFocusIfLost(
        document.getElementById("heading-history"),
        "#heading-history",
      );
    },
    [focusRowByIndex],
  );

  useEffect(() => {
    if (pendingFocusId === null) {
      return;
    }
    const el = scrollRef.current?.querySelector<HTMLElement>(
      `[data-history-id="${pendingFocusId}"]`,
    );
    if (el) {
      setPendingFocusId(null);
      el.focus();
    }
  }, [pendingFocusId, virtualRows]);

  const closeDetails = useCallback(() => {
    const closingId = openDetailIdRef.current;
    detailGenRef.current += 1;
    setOpenDetailId(null);
    setDetailRow(null);
    setDetailError(null);
    if (closingId !== null) {
      focusRowById(closingId);
    }
  }, [focusRowById]);

  const handleGridKeyDown = useCallback(
    (event: ReactKeyboardEvent<HTMLElement>) => {
      if (rows.length === 0) {
        return;
      }
      if (event.key === "Escape" && openDetailIdRef.current !== null) {
        event.preventDefault();
        closeDetails();
        return;
      }

      const target = event.target as HTMLElement | null;
      const compareBtn = target?.closest<HTMLElement>("[data-compare-btn]");
      const rowEl = target?.closest<HTMLElement>("[data-history-id]");
      const current = safeFocusedIndex >= 0 ? safeFocusedIndex : 0;

      if (compareBtn && event.key === "ArrowLeft") {
        event.preventDefault();
        rowEl?.focus();
        return;
      }

      if (event.key === "ArrowRight" && rowEl && !compareBtn) {
        const btn = rowEl.querySelector<HTMLElement>("[data-compare-btn]");
        if (btn) {
          event.preventDefault();
          btn.focus();
        }
        return;
      }

      if (compareBtn && (event.key === "Enter" || event.key === " ")) {
        return;
      }

      if (event.key === "ArrowDown") {
        event.preventDefault();
        focusRowByIndex(Math.min(rows.length - 1, current + 1));
      } else if (event.key === "ArrowUp") {
        event.preventDefault();
        focusRowByIndex(Math.max(0, current - 1));
      } else if (event.key === "PageDown") {
        event.preventDefault();
        const pageStep = Math.max(
          1,
          Math.floor(
            ((scrollRef.current?.clientHeight ?? rowHeight * 10) - rowHeight) /
              rowHeight,
          ),
        );
        focusRowByIndex(Math.min(rows.length - 1, current + pageStep));
      } else if (event.key === "PageUp") {
        event.preventDefault();
        const pageStep = Math.max(
          1,
          Math.floor(
            ((scrollRef.current?.clientHeight ?? rowHeight * 10) - rowHeight) /
              rowHeight,
          ),
        );
        focusRowByIndex(Math.max(0, current - pageStep));
      } else if (event.key === "Home") {
        event.preventDefault();
        focusRowByIndex(0);
      } else if (event.key === "End") {
        event.preventDefault();
        focusRowByIndex(rows.length - 1);
      } else if (event.key === "Enter" && rowEl && !compareBtn) {
        const row = rows[current];
        if (row) {
          event.preventDefault();
          openDetailsForRow(row, true);
        }
      }
    },
    [rows, safeFocusedIndex, rowHeight, closeDetails, focusRowByIndex, openDetailsForRow],
  );

  const hasFilter = filterText.length > 0;
  const activeDetailRow =
    openDetailId !== null
      ? (detailRow && detailRow.id === openDetailId
          ? detailRow
          : rows.find((r) => r.id === openDetailId) ?? null)
      : null;

  const showToolbar =
    loaded && (rows.length > 0 || hasFilter || loadingInitial || initialError !== null);

  return (
    <section
      className="screen history-screen"
      aria-labelledby="heading-history"
    >
      <header className="screen-header history-header">
        <h1 id="heading-history" className="screen-title" tabIndex={-1}>
          History
        </h1>
        {loaded && (rows.length > 0 || hasFilter) ? (
          <span
            className="screen-header-status body-text muted-text tabular"
            aria-live="polite"
          >
            {formatHistoryCount(total, hasFilter, unfilteredTotal)}
          </span>
        ) : null}
      </header>

      {showToolbar ? (
        <div className="history-toolbar">
          <label htmlFor="history-filter" className="field-label history-filter-label">
            Find
          </label>
          <input
            ref={filterInputRef}
            id="history-filter"
            type="search"
            className="field-input history-filter-input"
            value={filterText}
            onChange={(event) => handleFilterChange(event.target.value)}
            autoComplete="off"
            spellCheck={false}
          />
          {hasFilter && rows.length > 0 ? (
            <button
              type="button"
              className="btn history-clear-btn"
              onClick={handleClearFilter}
            >
              Clear filter
            </button>
          ) : null}
        </div>
      ) : null}

      {headRefreshError !== null ? (
        <ErrorAlert
          error={headRefreshError}
          onRetry={() => void refreshHead()}
        />
      ) : null}

      {initialError !== null && rows.length === 0 ? (
        <ErrorAlert
          error={initialError}
          onRetry={() => void fetchFirstPage(activeFilter)}
        />
      ) : !loaded && showInitialLoading ? (
        <div className="history-loading" role="status" aria-live="polite">
          <p className="body-text">Loading</p>
        </div>
      ) : loaded && rows.length === 0 && !hasFilter && initialError === null ? (
        <div className="panel history-empty">
          <p className="body-text" role="status">
            No restores yet.
          </p>
          <div>
            <button
              type="button"
              className="btn btn-primary"
              onClick={onNavigateRestore}
            >
              Open Restore
            </button>
          </div>
        </div>
      ) : loaded && rows.length === 0 && hasFilter && initialError === null ? (
        <div className="panel history-empty">
          <p className="body-text" role="status">
            No matching files.
          </p>
          <div>
            <button
              type="button"
              className="btn"
              onClick={handleClearFilter}
            >
              Clear filter
            </button>
          </div>
        </div>
      ) : loaded && rows.length > 0 ? (
        <div
          className={
            activeDetailRow
              ? "history-content history-content-split"
              : "history-content"
          }
        >
          <div ref={tableWrapRef} className="history-table-wrap">
            <div
              role="grid"
              aria-label="History"
              aria-rowcount={Math.max(total, rows.length) + 1}
              className="history-grid"
              onKeyDown={handleGridKeyDown}
            >
              <div
                ref={setViewportRef}
                className="history-grid-viewport"
                onScroll={handleViewportScroll}
              >
                <div
                  role="row"
                  aria-rowindex={1}
                  className="history-grid-header"
                >
                  <div role="columnheader" className="history-col-header">
                    Date
                  </div>
                  <div role="columnheader" className="history-col-header">
                    File
                  </div>
                  <div role="columnheader" className="history-col-header">
                    Verdict
                  </div>
                  <div role="columnheader" className="history-col-header">
                    Format
                  </div>
                  <div role="columnheader" className="history-col-header">
                    Device
                  </div>
                  <div role="columnheader" className="history-col-header">
                    Result
                  </div>
                  <div role="columnheader" className="history-col-header history-col-header-compare">
                    Compare
                  </div>
                </div>

                <div role="rowgroup" className="history-grid-body">
                  <div
                    className="history-grid-spacer"
                    style={{ height: `${virtualizer.getTotalSize()}px` }}
                  >
                    {virtualRows.map((virtualRow) => {
                      const index = virtualRow.index;
                      const row = rows[index];
                      if (!row) {
                        return null;
                      }
                      const isSelected = openDetailId === row.id;
                      const isFocused = index === safeFocusedIndex;
                      const dateText = formatRecordedAt(row.recordedAt);
                      const verdictMeta = row.verdict
                        ? VERDICT_META[row.verdict]
                        : null;
                      const formatLabel = formatOutputFormat(row.outputFormat);
                      const deviceLabel = formatDevice(row.device);
                      const resultMeta = historyResultMeta(row);

                      return (
                        <div
                          key={row.id}
                          role="row"
                          aria-rowindex={index + 2}
                          aria-selected={isSelected}
                          data-index={index}
                          data-history-id={row.id}
                          tabIndex={isFocused ? 0 : -1}
                          className={
                            isSelected
                              ? "history-row history-row-selected"
                              : "history-row"
                          }
                          style={{
                            top: `${virtualRow.start}px`,
                            height: `${rowHeight}px`,
                          }}
                          onFocus={() => setFocusedId(row.id)}
                          onClick={() => openDetailsForRow(row, false)}
                        >
                          <div role="gridcell" className="history-cell history-cell-date tabular">
                            {dateText}
                          </div>
                          <div
                            role="gridcell"
                            className="history-cell history-cell-file"
                            title={row.inputPath}
                          >
                            <span className="history-file-name">
                              {row.fileName}
                            </span>
                          </div>
                          <div role="gridcell" className="history-cell history-cell-verdict">
                            {verdictMeta && row.verdict ? (
                              <span className={`history-state-inline restore-tone-${verdictMeta.tone}`}>
                                <VerdictShape verdict={row.verdict} />
                                <span className="history-state-text">
                                  {verdictMeta.label}
                                </span>
                              </span>
                            ) : (
                              <EmptyCell label="No verdict" />
                            )}
                          </div>
                          <div
                            role="gridcell"
                            className={
                              formatLabel
                                ? "history-cell history-cell-format"
                                : "history-cell history-cell-format history-cell-empty"
                            }
                          >
                            {formatLabel ?? <EmptyCell label="No format" />}
                          </div>
                          <div
                            role="gridcell"
                            className={
                              deviceLabel
                                ? "history-cell history-cell-device"
                                : "history-cell history-cell-device history-cell-empty"
                            }
                          >
                            {deviceLabel ?? <EmptyCell label="No device" />}
                          </div>
                          <div role="gridcell" className="history-cell history-cell-result">
                            <span className={`history-state-inline restore-tone-${resultMeta.tone}`}>
                              <HistoryResultShape meta={resultMeta} />
                              <span className="history-state-text">
                                {resultMeta.label}
                              </span>
                            </span>
                          </div>
                          <div role="gridcell" className="history-cell history-cell-compare">
                            {row.comparePossible ? (
                              <button
                                type="button"
                                data-compare-btn="true"
                                data-compare-source={`history:${row.id}`}
                                tabIndex={-1}
                                className="btn history-compare-btn"
                                aria-label={`Compare ${row.fileName}`}
                                onClick={(event) => {
                                  event.stopPropagation();
                                  onOpenCompare(
                                    { kind: "history", history_id: row.id },
                                    "history",
                                  );
                                }}
                              >
                                Compare
                              </button>
                            ) : (
                              <span className="history-compare-reason">
                                {compareReasonShort(row.compareReason)}
                              </span>
                            )}
                          </div>
                        </div>
                      );
                    })}
                  </div>
                </div>
              </div>
            </div>

            {showLoadingMore ? (
              <div className="history-footer-status" role="status" aria-live="polite">
                <span className="muted-text">Loading more</span>
              </div>
            ) : null}

            {loadMoreError !== null ? (
              <div className="history-footer-error">
                <ErrorAlert
                  error={loadMoreError}
                  onRetry={() => void loadNextPage()}
                />
              </div>
            ) : null}
          </div>

          {activeDetailRow ? (
            <HistoryDetailPanel
              row={activeDetailRow}
              headingRef={detailHeadingRef}
              detailError={detailError}
              onRetryDetail={() => openDetailsForRow(activeDetailRow, false)}
              onClose={closeDetails}
            />
          ) : null}
        </div>
      ) : null}
    </section>
  );
}

export function HistoryScreen() {
  const {
    navigate,
    openCompare,
    pendingCompareOpener,
    consumeCompareOpener,
    historyVersion,
    bridge,
  } = useApp();
  const refreshSignal = useMemo(
    () => deriveTerminalJobSignal(historyVersion, bridge),
    [historyVersion, bridge],
  );
  const handleNavigateRestore = useCallback(() => {
    navigate("restore");
  }, [navigate]);

  return (
    <HistoryScreenView
      listHistoryPage={(limit, cursor, nameFilter) =>
        commands.listHistoryPage(limit, cursor, nameFilter)
      }
      getHistoryDetail={(historyId) => commands.getHistoryDetail(historyId)}
      onOpenCompare={openCompare}
      onNavigateRestore={handleNavigateRestore}
      pendingCompareOpener={pendingCompareOpener}
      onConsumeCompareOpener={consumeCompareOpener}
      refreshSignal={refreshSignal}
    />
  );
}

// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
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
  HISTORY_END_PAGE_SIZE,
  HISTORY_LOADING_DELAY_MS,
  HISTORY_MAX_HEAD_PAGES,
  HISTORY_PAGE_SIZE,
  HISTORY_PREFETCH_ROWS,
  HISTORY_ROW_HEIGHT,
  historyResultMeta,
  historyRowHeightForMode,
  historyRowModeForWidth,
  loadHistoryStoredSnapshot,
  mergeUniqueById,
  saveHistoryViewSnapshot,
  type HistoryRowMode,
  type HistoryStoredSnapshot,
} from "./history/historyModel";
import "./HistoryScreen.css";

function getOverlayMediaMatch(): boolean {
  if (typeof window === "undefined" || typeof window.matchMedia !== "function") {
    return false;
  }
  return window.matchMedia("(max-width: 959px)").matches;
}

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
  const initialMountState = useMemo(() => {
    if (!persistState) {
      return { snapshot: null, stored: null };
    }
    const snapshot = getHistoryViewSnapshot();
    const stored = snapshot ? null : loadHistoryStoredSnapshot();
    return { snapshot, stored };
    // Read snapshot once on mount only.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);
  const initialSnapshot = initialMountState.snapshot;
  const initialStored = initialMountState.stored;

  const [filterText, setFilterText] = useState(
    () => initialSnapshot?.filterText ?? initialStored?.filterText ?? "",
  );
  const [rows, setRows] = useState<HistoryRowView[]>(
    () => initialSnapshot?.rows ?? [],
  );
  const [nextCursor, setNextCursor] = useState<number | null>(
    () => initialSnapshot?.nextCursor ?? null,
  );
  const [total, setTotal] = useState<number>(
    () => initialSnapshot?.total ?? initialStored?.total ?? 0,
  );
  const [unfilteredTotal, setUnfilteredTotal] = useState<number | null>(
    () => initialSnapshot?.unfilteredTotal ?? initialStored?.unfilteredTotal ?? null,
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
    () => initialSnapshot?.openDetailId ?? initialStored?.openDetailId ?? null,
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
    () => initialSnapshot?.focusedId ?? initialStored?.focusedId ?? null,
  );
  const [pendingFocusId, setPendingFocusId] = useState<number | null>(null);
  const [rowMode, setRowMode] = useState<HistoryRowMode>("wide");
  const [layoutReady, setLayoutReady] = useState(false);
  const [isOverlayViewport, setIsOverlayViewport] = useState<boolean>(
    getOverlayMediaMatch,
  );
  const rowHeight = historyRowHeightForMode(rowMode);

  const aliveRef = useRef(true);
  const filterGenRef = useRef(0);
  const detailGenRef = useRef(0);
  const loadingMoreRef = useRef(false);
  const headRefreshingRef = useRef(false);
  const firstPageInFlightRef = useRef(false);
  const endJumpGenRef = useRef(0);
  const endJumpActiveRef = useRef(false);
  const [pendingEndFocus, setPendingEndFocus] = useState(false);
  const pendingSignalRef = useRef(signalText);
  const startHeadRefreshRef = useRef<() => void>(() => {});
  const filterTextRef = useRef(filterText);
  const rowsRef = useRef(rows);
  const nextCursorRef = useRef(nextCursor);
  const totalRef = useRef(total);
  const unfilteredTotalRef = useRef(unfilteredTotal);
  const loadedRef = useRef(loaded);
  const focusedIdRef = useRef(focusedId);
  const openDetailIdRef = useRef(openDetailId);
  const rowHeightRef = useRef(rowHeight);
  const savedRowHeightRef = useRef<number | null>(
    initialSnapshot?.rowHeight ?? initialStored?.rowHeight ?? null,
  );
  const scrollTopRef = useRef(
    initialSnapshot?.scrollTop ?? initialStored?.scrollTop ?? 0,
  );
  const pendingScrollRestoreRef = useRef<number | null>(
    (initialSnapshot?.scrollTop ?? initialStored?.scrollTop ?? 0) > 0
      ? (initialSnapshot?.scrollTop ?? initialStored?.scrollTop ?? 0)
      : null,
  );
  const pendingScrollAdjustRef = useRef(0);
  const lastHandledSignalRef = useRef(
    initialSnapshot
      ? initialSnapshot.refreshSignal
      : initialStored
        ? initialStored.refreshSignal
        : signalText,
  );
  const hasMountedFetchRef = useRef(initialSnapshot?.loaded ?? false);
  const focusDetailOnOpenRef = useRef(false);
  const lastScrolledOpenerKeyRef = useRef<string | null>(null);
  const openerMissingTimerRef = useRef<number | null>(null);

  const [scrollEl, setScrollEl] = useState<HTMLDivElement | null>(null);
  const scrollRef = useRef<HTMLDivElement | null>(null);
  const setViewportRef = useCallback((el: HTMLDivElement | null) => {
    scrollRef.current = el;
    setScrollEl(el);
  }, []);
  const filterInputRef = useRef<HTMLInputElement | null>(null);
  const detailHeadingRef = useRef<HTMLHeadingElement | null>(null);
  const tableWrapRef = useRef<HTMLDivElement | null>(null);
  const pendingAlertFocusRef = useRef<"head" | "initial" | "more" | "detail" | null>(
    null,
  );

  filterTextRef.current = filterText;
  rowsRef.current = rows;
  nextCursorRef.current = nextCursor;
  totalRef.current = total;
  unfilteredTotalRef.current = unfilteredTotal;
  loadedRef.current = loaded;
  focusedIdRef.current = focusedId;
  openDetailIdRef.current = openDetailId;
  rowHeightRef.current = rowHeight;

  useEffect(() => {
    aliveRef.current = true;
    return () => {
      aliveRef.current = false;
      filterGenRef.current += 1;
      detailGenRef.current += 1;
      endJumpGenRef.current += 1;
      endJumpActiveRef.current = false;
      if (openerMissingTimerRef.current !== null) {
        window.clearTimeout(openerMissingTimerRef.current);
        openerMissingTimerRef.current = null;
      }
      if (persistState) {
        saveHistoryViewSnapshot({
          filterText: filterTextRef.current,
          rows: rowsRef.current,
          nextCursor: nextCursorRef.current,
          total: totalRef.current,
          unfilteredTotal: unfilteredTotalRef.current,
          loaded: loadedRef.current,
          scrollTop: scrollTopRef.current,
          rowHeight: rowHeightRef.current,
          focusedId: focusedIdRef.current,
          openDetailId: openDetailIdRef.current,
          refreshSignal: lastHandledSignalRef.current,
        });
      }
    };
  }, [persistState]);

  // Track overlay breakpoint (< 960 px) so covered table becomes inert.
  useEffect(() => {
    if (typeof window === "undefined" || typeof window.matchMedia !== "function") {
      return;
    }
    const mq = window.matchMedia("(max-width: 959px)");
    const onChange = () => {
      setIsOverlayViewport(mq.matches);
    };
    onChange();
    if (typeof mq.addEventListener === "function") {
      mq.addEventListener("change", onChange);
      return () => mq.removeEventListener("change", onChange);
    }
    mq.addListener(onChange);
    return () => mq.removeListener(onChange);
  }, []);

  // Measure table container width before paint so JS rowMode class and rowHeight share one source.
  useLayoutEffect(() => {
    const el = tableWrapRef.current;
    if (!el) {
      return;
    }
    const update = () => {
      setRowMode(historyRowModeForWidth(el.clientWidth));
      setLayoutReady(true);
    };
    update();
    if (typeof ResizeObserver === "undefined") {
      return;
    }
    const observer = new ResizeObserver(update);
    observer.observe(el);
    return () => observer.disconnect();
  }, [loaded, rows.length]);

  const activeFilter = filterText.length > 0 ? filterText : null;

  const cancelEndJump = useCallback(() => {
    if (endJumpActiveRef.current) {
      endJumpActiveRef.current = false;
      endJumpGenRef.current += 1;
      loadingMoreRef.current = false;
      setLoadingMore(false);
      setPendingEndFocus(false);
    }
  }, []);

  const fetchFirstPage = useCallback(
    async (filterValue: string | null) => {
      const gen = ++filterGenRef.current;
      firstPageInFlightRef.current = true;
      endJumpGenRef.current += 1;
      endJumpActiveRef.current = false;
      setPendingEndFocus(false);
      loadingMoreRef.current = false;
      headRefreshingRef.current = false;
      setLoadingInitial(true);
      setLoadingMore(false);
      setInitialError(null);
      setLoadMoreError(null);
      setHeadRefreshError(null);

      try {
        const shouldReadUnfiltered =
          filterValue !== null && unfilteredTotalRef.current === null;
        const [page, unfilteredPage] = await Promise.all([
          listHistoryPage(HISTORY_PAGE_SIZE, null, filterValue),
          shouldReadUnfiltered
            ? listHistoryPage(1, null, null)
            : Promise.resolve(null),
        ]);
        if (!aliveRef.current || gen !== filterGenRef.current) {
          return;
        }
        rowsRef.current = page.rows;
        nextCursorRef.current = page.nextCursor ?? null;
        setRows(page.rows);
        setNextCursor(page.nextCursor ?? null);
        setTotal(page.total);
        if (filterValue === null) {
          setUnfilteredTotal(page.total);
        } else if (unfilteredPage !== null) {
          setUnfilteredTotal(unfilteredPage.total);
        }
        setLoaded(true);
        loadedRef.current = true;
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
      } finally {
        if (aliveRef.current && gen === filterGenRef.current) {
          firstPageInFlightRef.current = false;
          if (pendingSignalRef.current !== lastHandledSignalRef.current) {
            startHeadRefreshRef.current();
          }
        }
      }
    },
    [listHistoryPage],
  );

  const restoreFromStorage = useCallback(
    async (stored: HistoryStoredSnapshot) => {
      const gen = ++filterGenRef.current;
      firstPageInFlightRef.current = true;
      const filterValue =
        stored.filterText.length > 0 ? stored.filterText : null;
      const targetCount = Math.max(stored.loadedCount, HISTORY_PAGE_SIZE);
      setLoadingInitial(true);
      setInitialError(null);
      try {
        const collected: HistoryRowView[] = [];
        const seenIds = new Set<number>();
        let cursor: number | null = null;
        let lastTotal = stored.total;
        let lastUnfiltered: number | null = stored.unfilteredTotal;
        let pageIndex = 0;

        while (collected.length < targetCount) {
          const [page, unfilteredPage]: [HistoryListView, HistoryListView | null] =
            await Promise.all([
              listHistoryPage(HISTORY_END_PAGE_SIZE, cursor, filterValue),
              pageIndex === 0 && filterValue !== null
                ? listHistoryPage(1, null, null)
                : Promise.resolve(null),
            ]);
          if (!aliveRef.current || gen !== filterGenRef.current) {
            return;
          }
          for (const row of page.rows) {
            if (!seenIds.has(row.id)) {
              seenIds.add(row.id);
              collected.push(row);
            }
          }
          lastTotal = page.total;
          if (filterValue === null) {
            lastUnfiltered = page.total;
          } else if (unfilteredPage !== null) {
            lastUnfiltered = unfilteredPage.total;
          }
          cursor = page.nextCursor ?? null;
          pageIndex += 1;
          if (cursor === null || page.rows.length === 0) {
            break;
          }
        }

        setRows(collected);
        rowsRef.current = collected;
        nextCursorRef.current = cursor;
        setNextCursor(cursor);
        setTotal(lastTotal);
        if (lastUnfiltered !== null) {
          setUnfilteredTotal(lastUnfiltered);
        }
        setLoaded(true);
        loadedRef.current = true;
        setLoadingInitial(false);
        setInitialError(null);
        setFocusedId((prev) => {
          if (prev !== null && collected.some((r) => r.id === prev)) {
            return prev;
          }
          return collected[0]?.id ?? null;
        });
        if (stored.openDetailId !== null) {
          const match = collected.find((r) => r.id === stored.openDetailId);
          if (match) {
            setDetailRow(match);
          }
        }
      } catch (caught: unknown) {
        if (!aliveRef.current || gen !== filterGenRef.current) {
          return;
        }
        setLoadingInitial(false);
        setInitialError(
          toCommandError(caught, "Melomae could not read history. Try again."),
        );
      } finally {
        if (aliveRef.current && gen === filterGenRef.current) {
          firstPageInFlightRef.current = false;
          if (pendingSignalRef.current !== lastHandledSignalRef.current) {
            startHeadRefreshRef.current();
          }
        }
      }
    },
    [listHistoryPage],
  );

  // Initial load on mount unless restored from snapshot.
  useEffect(() => {
    if (!hasMountedFetchRef.current) {
      hasMountedFetchRef.current = true;
      if (initialStored !== null) {
        void restoreFromStorage(initialStored);
      } else {
        void fetchFirstPage(activeFilter);
      }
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
    if (
      headRefreshingRef.current ||
      !loadedRef.current ||
      firstPageInFlightRef.current
    ) {
      return;
    }
    const gen = filterGenRef.current;
    const filterValue =
      filterTextRef.current.length > 0 ? filterTextRef.current : null;
    const existing = rowsRef.current;
    const targetSignal = pendingSignalRef.current;
    lastHandledSignalRef.current = targetSignal;
    headRefreshingRef.current = true;
    setHeadRefreshError(null);

    try {
      if (existing.length === 0) {
        const [page, unfilteredPage] = await Promise.all([
          listHistoryPage(HISTORY_PAGE_SIZE, null, filterValue),
          filterValue !== null
            ? listHistoryPage(1, null, null)
            : Promise.resolve(null),
        ]);
        if (!aliveRef.current || gen !== filterGenRef.current) {
          return;
        }
        rowsRef.current = page.rows;
        nextCursorRef.current = page.nextCursor ?? null;
        setRows(page.rows);
        setNextCursor(page.nextCursor ?? null);
        setTotal(page.total);
        if (filterValue === null) {
          setUnfilteredTotal(page.total);
        } else if (unfilteredPage !== null) {
          setUnfilteredTotal(unfilteredPage.total);
        }
        setHeadRefreshError(null);
        return;
      }

      const previousMaxId = existing[0].id;
      const existingIds = new Set(existing.map((r) => r.id));
      const collected: HistoryRowView[] = [];
      let cursor: number | null = null;
      let latestTotal = totalRef.current;
      let latestUnfilteredTotal = unfilteredTotalRef.current;
      let overlapped = false;
      let lastNextCursor: number | null = null;

      for (let pageIndex = 0; pageIndex < HISTORY_MAX_HEAD_PAGES; pageIndex++) {
        const [page, unfilteredPage]: [HistoryListView, HistoryListView | null] =
          await Promise.all([
            listHistoryPage(HISTORY_PAGE_SIZE, cursor, filterValue),
            pageIndex === 0 && filterValue !== null
              ? listHistoryPage(1, null, null)
              : Promise.resolve(null),
          ]);
        if (!aliveRef.current || gen !== filterGenRef.current) {
          return;
        }
        if (pageIndex === 0) {
          latestTotal = page.total;
          if (filterValue === null) {
            latestUnfilteredTotal = page.total;
          } else if (unfilteredPage !== null) {
            latestUnfilteredTotal = unfilteredPage.total;
          }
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
        const [page, unfilteredPage] = await Promise.all([
          listHistoryPage(HISTORY_PAGE_SIZE, null, filterValue),
          filterValue !== null
            ? listHistoryPage(1, null, null)
            : Promise.resolve(null),
        ]);
        if (!aliveRef.current || gen !== filterGenRef.current) {
          return;
        }
        rowsRef.current = page.rows;
        nextCursorRef.current = page.nextCursor ?? null;
        setRows(page.rows);
        setNextCursor(page.nextCursor ?? null);
        setTotal(page.total);
        if (filterValue === null) {
          setUnfilteredTotal(page.total);
        } else if (unfilteredPage !== null) {
          setUnfilteredTotal(unfilteredPage.total);
        }
        setHeadRefreshError(null);
        return;
      }

      if (collected.length > 0) {
        const uniqueCollected: HistoryRowView[] = [];
        const seenNew = new Set<number>();
        for (const row of collected) {
          if (!seenNew.has(row.id)) {
            seenNew.add(row.id);
            uniqueCollected.push(row);
          }
        }
        const prevScrollTop = scrollRef.current?.scrollTop ?? scrollTopRef.current;
        if (prevScrollTop > 0) {
          pendingScrollAdjustRef.current += uniqueCollected.length * rowHeight;
        }
        const nextRows = [
          ...uniqueCollected,
          ...rowsRef.current.filter((r) => !seenNew.has(r.id)),
        ];
        rowsRef.current = nextRows;
        setRows(nextRows);
      }
      setTotal(latestTotal);
      if (latestUnfilteredTotal !== null) {
        setUnfilteredTotal(latestUnfilteredTotal);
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
        if (pendingSignalRef.current !== lastHandledSignalRef.current) {
          startHeadRefreshRef.current();
        }
      }
    }
  }, [rowHeight, listHistoryPage]);

  startHeadRefreshRef.current = () => {
    void refreshHead();
  };

  // Refresh head when a job finishes while the screen is open or while away.
  // Coalesce overlapping finishes so only one refresh runs at a time and none is lost.
  useEffect(() => {
    pendingSignalRef.current = signalText;
    if (
      signalText !== lastHandledSignalRef.current &&
      !headRefreshingRef.current
    ) {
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
      focusDetailOnOpenRef.current = focusPanel || isOverlayViewport;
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
    [getHistoryDetail, isOverlayViewport],
  );

  // Move focus to the detail heading when opened by keyboard or as an overlay.
  useEffect(() => {
    if (openDetailId !== null && focusDetailOnOpenRef.current) {
      focusDetailOnOpenRef.current = false;
      detailHeadingRef.current?.focus();
    }
  }, [openDetailId]);

  // If viewport shrinks into overlay mode while details are open, move focus out of the inert table.
  useEffect(() => {
    if (
      isOverlayViewport &&
      openDetailId !== null &&
      tableWrapRef.current?.contains(document.activeElement)
    ) {
      detailHeadingRef.current?.focus();
    }
  }, [isOverlayViewport, openDetailId]);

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

  const hasStickyHeader = rowMode === "wide" || rowMode === "stacked";

  // TanStack Virtual returns non-memoizable helpers by design.
  // eslint-disable-next-line react-hooks/incompatible-library
  const virtualizer = useVirtualizer({
    count: rows.length,
    getScrollElement: () => scrollEl,
    estimateSize: () => rowHeight,
    getItemKey: (index) => rows[index]?.id ?? index,
    overscan: 8,
    initialOffset:
      initialSnapshot?.scrollTop ?? initialStored?.scrollTop ?? 0,
    scrollPaddingStart: hasStickyHeader ? HISTORY_ROW_HEIGHT : 0,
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

  // Restore saved scroll position when returning from Compare or after reload.
  // Scale proportionally if the window crossed a row-height breakpoint while away.
  useLayoutEffect(() => {
    if (
      loaded &&
      layoutReady &&
      rows.length > 0 &&
      pendingScrollRestoreRef.current !== null &&
      scrollRef.current
    ) {
      const savedTop = pendingScrollRestoreRef.current;
      const savedHeight = savedRowHeightRef.current;
      pendingScrollRestoreRef.current = null;
      const target =
        savedHeight && savedHeight > 0 && savedHeight !== rowHeight
          ? Math.round((savedTop / savedHeight) * rowHeight)
          : savedTop;
      scrollRef.current.scrollTop = target;
      scrollTopRef.current = target;
    }
  }, [loaded, layoutReady, rows.length, rowHeight]);

  // Restore focus to the Compare button (or row) when returning from Compare.
  // Wait for layoutReady so breakpoint-crossing resizes scroll with the true rowHeight.
  useEffect(() => {
    if (
      !pendingCompareOpener ||
      pendingCompareOpener.origin !== "history" ||
      pendingCompareOpener.source.kind !== "history" ||
      !loaded ||
      !layoutReady
    ) {
      return;
    }
    const targetHistoryId = pendingCompareOpener.source.history_id;
    const clearMissingTimer = () => {
      if (openerMissingTimerRef.current !== null) {
        window.clearTimeout(openerMissingTimerRef.current);
        openerMissingTimerRef.current = null;
      }
    };
    if (isOverlayViewport && openDetailId !== null) {
      const detailHeading = detailHeadingRef.current;
      if (detailHeading) {
        clearMissingTimer();
        lastScrolledOpenerKeyRef.current = null;
        detailHeading.focus();
        setFocusedId(targetHistoryId);
        onConsumeCompareOpener?.();
        return;
      }
    }
    const listIdx = rows.findIndex((r) => r.id === targetHistoryId);
    const focusTarget = () => {
      const btn = document.querySelector<HTMLElement>(
        `[data-compare-source="history:${targetHistoryId}"]`,
      );
      if (btn && btn.isConnected) {
        clearMissingTimer();
        lastScrolledOpenerKeyRef.current = null;
        btn.focus();
        onConsumeCompareOpener?.();
        return true;
      }
      const rowEl = document.querySelector<HTMLElement>(
        `[data-history-id="${targetHistoryId}"]`,
      );
      if (rowEl && rowEl.isConnected) {
        clearMissingTimer();
        lastScrolledOpenerKeyRef.current = null;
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
      const scrollKey = `${targetHistoryId}:${rowHeight}`;
      if (lastScrolledOpenerKeyRef.current !== scrollKey) {
        lastScrolledOpenerKeyRef.current = scrollKey;
        virtualizer.scrollToIndex(listIdx, { align: "auto" });
      }
      clearMissingTimer();
      openerMissingTimerRef.current = window.setTimeout(() => {
        openerMissingTimerRef.current = null;
        if (!focusTarget()) {
          lastScrolledOpenerKeyRef.current = null;
          onConsumeCompareOpener?.();
          document.getElementById("heading-history")?.focus();
        }
      }, 150);
      return clearMissingTimer;
    }
    clearMissingTimer();
    lastScrolledOpenerKeyRef.current = null;
    onConsumeCompareOpener?.();
    document.getElementById("heading-history")?.focus();
  }, [
    pendingCompareOpener,
    loaded,
    layoutReady,
    rows,
    rowHeight,
    virtualRows,
    virtualizer,
    onConsumeCompareOpener,
    isOverlayViewport,
    openDetailId,
  ]);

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

  useEffect(() => {
    if (pendingFocusId === null) {
      return;
    }
    if (openDetailId !== null && isOverlayViewport) {
      return;
    }
    const el = scrollRef.current?.querySelector<HTMLElement>(
      `[data-history-id="${pendingFocusId}"]`,
    );
    if (el) {
      setPendingFocusId(null);
      el.focus();
    }
  }, [pendingFocusId, virtualRows, openDetailId, isOverlayViewport]);

  const closeDetails = useCallback(() => {
    const closingId = openDetailIdRef.current;
    detailGenRef.current += 1;
    setOpenDetailId(null);
    setDetailRow(null);
    setDetailError(null);
    if (closingId !== null) {
      const index = rowsRef.current.findIndex((r) => r.id === closingId);
      if (index !== -1) {
        setFocusedId(closingId);
        virtualizer.scrollToIndex(index);
        setPendingFocusId(closingId);
      } else {
        restoreFocusIfLost(
          document.getElementById("heading-history"),
          "#heading-history",
        );
      }
    }
  }, [virtualizer]);

  const jumpToOldestRow = useCallback(async () => {
    if (nextCursorRef.current === null) {
      if (rowsRef.current.length > 0) {
        const lastIdx = rowsRef.current.length - 1;
        const lastRow = rowsRef.current[lastIdx];
        setFocusedId(lastRow.id);
        setPendingEndFocus(true);
      }
      return;
    }
    if (endJumpActiveRef.current || loadingMoreRef.current) {
      return;
    }
    const filterGen = filterGenRef.current;
    const jumpGen = ++endJumpGenRef.current;
    const filterValue =
      filterTextRef.current.length > 0 ? filterTextRef.current : null;
    endJumpActiveRef.current = true;
    loadingMoreRef.current = true;
    setLoadingMore(true);
    setLoadMoreError(null);

    try {
      const seenIds = new Set<number>(rowsRef.current.map((r) => r.id));
      while (nextCursorRef.current !== null) {
        const cursor = nextCursorRef.current;
        const page = await listHistoryPage(
          HISTORY_END_PAGE_SIZE,
          cursor,
          filterValue,
        );
        if (
          !aliveRef.current ||
          jumpGen !== endJumpGenRef.current ||
          filterGen !== filterGenRef.current
        ) {
          return;
        }
        const added: HistoryRowView[] = [];
        for (const row of page.rows) {
          if (!seenIds.has(row.id)) {
            seenIds.add(row.id);
            added.push(row);
          }
        }
        if (added.length > 0) {
          const merged = rowsRef.current.concat(added);
          rowsRef.current = merged;
          setRows(merged);
        }
        nextCursorRef.current = page.nextCursor ?? null;
        setNextCursor(nextCursorRef.current);
        setTotal(page.total);
        if (filterValue === null) {
          setUnfilteredTotal(page.total);
        }
        if (page.rows.length === 0) {
          nextCursorRef.current = null;
          setNextCursor(null);
          break;
        }
      }
      setLoadMoreError(null);
      if (rowsRef.current.length > 0) {
        setPendingEndFocus(true);
      }
    } catch (caught: unknown) {
      if (
        !aliveRef.current ||
        jumpGen !== endJumpGenRef.current ||
        filterGen !== filterGenRef.current
      ) {
        return;
      }
      setLoadMoreError(
        toCommandError(
          caught,
          "Melomae could not load more history. Try again.",
        ),
      );
    } finally {
      if (
        aliveRef.current &&
        jumpGen === endJumpGenRef.current &&
        filterGen === filterGenRef.current
      ) {
        endJumpActiveRef.current = false;
        loadingMoreRef.current = false;
        setLoadingMore(false);
      }
    }
  }, [listHistoryPage]);

  useEffect(() => {
    if (!pendingEndFocus || rows.length === 0) {
      return;
    }
    setPendingEndFocus(false);
    const lastIdx = rows.length - 1;
    const lastRow = rows[lastIdx];
    setFocusedId(lastRow.id);
    virtualizer.scrollToIndex(lastIdx);
    const el = scrollRef.current?.querySelector<HTMLElement>(
      `[data-history-id="${lastRow.id}"]`,
    );
    if (el) {
      setPendingFocusId(null);
      el.focus();
    } else {
      setPendingFocusId(lastRow.id);
    }
  }, [pendingEndFocus, rows, virtualizer]);

  const handleGridKeyDown = useCallback(
    (event: ReactKeyboardEvent<HTMLElement>) => {
      if (rows.length === 0) {
        return;
      }
      if (event.key !== "End") {
        cancelEndJump();
      }
      if (event.key === "Escape" && openDetailIdRef.current !== null) {
        event.preventDefault();
        closeDetails();
        return;
      }
      if (openDetailIdRef.current !== null && isOverlayViewport) {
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
        if (nextCursorRef.current !== null) {
          void jumpToOldestRow();
        } else {
          focusRowByIndex(rows.length - 1);
        }
      } else if (
        (event.key === "Enter" || event.key === " " || event.key === "Spacebar") &&
        rowEl &&
        !compareBtn
      ) {
        const row = rows[current];
        if (row) {
          event.preventDefault();
          openDetailsForRow(row, true);
        }
      }
    },
    [rows, safeFocusedIndex, rowHeight, isOverlayViewport, cancelEndJump, closeDetails, focusRowByIndex, jumpToOldestRow, openDetailsForRow],
  );

  // A retry button in an alert unmounts when its retry succeeds. Restore the
  // focus only when the browser dropped it to the page body.
  useEffect(() => {
    const pending = pendingAlertFocusRef.current;
    if (pending === null) {
      return;
    }
    const alertStillShown =
      pending === "head"
        ? headRefreshError !== null
        : pending === "initial"
          ? initialError !== null
          : pending === "more"
            ? loadMoreError !== null
            : detailError !== null;
    if (alertStillShown) {
      return;
    }
    pendingAlertFocusRef.current = null;
    restoreFocusIfLost(
      pending === "detail"
        ? detailHeadingRef.current
        : filterInputRef.current,
      "#heading-history",
    );
  }, [headRefreshError, initialError, loadMoreError, detailError]);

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
          onRetry={() => {
            pendingAlertFocusRef.current = "head";
            void refreshHead();
          }}
        />
      ) : null}

      {initialError !== null && rows.length === 0 ? (
        <ErrorAlert
          error={initialError}
          onRetry={() => {
            pendingAlertFocusRef.current = "initial";
            void fetchFirstPage(activeFilter);
          }}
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
          <div
            ref={tableWrapRef}
            className={`history-table-wrap history-layout-${rowMode}`}
            inert={activeDetailRow !== null && isOverlayViewport ? true : undefined}
          >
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
                onWheel={cancelEndJump}
                onPointerDown={cancelEndJump}
                onTouchMove={cancelEndJump}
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
                  {rowMode !== "stacked" ? (
                    <>
                      <div role="columnheader" className="history-col-header">
                        Format
                      </div>
                      <div role="columnheader" className="history-col-header">
                        Device
                      </div>
                    </>
                  ) : null}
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
                      const formatLabel = formatOutputFormat(row.outputFormat, row.bitrateKbps);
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
                            {rowMode === "stacked" &&
                            (formatLabel || deviceLabel) ? (
                              <span className="history-file-meta">
                                {formatLabel ? (
                                  <>
                                    <span className="sr-only">Format </span>
                                    <span>{formatLabel}</span>
                                  </>
                                ) : null}
                                {formatLabel && deviceLabel ? (
                                  <span aria-hidden="true"> · </span>
                                ) : null}
                                {deviceLabel ? (
                                  <>
                                    <span className="sr-only">Device </span>
                                    <span>{deviceLabel}</span>
                                  </>
                                ) : null}
                              </span>
                            ) : null}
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
                          {rowMode !== "stacked" ? (
                            <>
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
                            </>
                          ) : null}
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
                  onRetry={() => {
                    pendingAlertFocusRef.current = "more";
                    void loadNextPage();
                  }}
                />
              </div>
            ) : null}
          </div>

          {activeDetailRow ? (
            <HistoryDetailPanel
              row={activeDetailRow}
              headingRef={detailHeadingRef}
              detailError={detailError}
              onRetryDetail={() => {
                pendingAlertFocusRef.current = "detail";
                openDetailsForRow(activeDetailRow, false);
              }}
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

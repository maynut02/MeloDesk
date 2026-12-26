import {
  Fragment,
  memo,
  useCallback,
  useEffect,
  useId,
  useLayoutEffect,
  useMemo,
  useReducer,
  useRef,
  useState,
  type CSSProperties,
  type FormEvent,
  type KeyboardEvent,
} from "react";
import button from "@/components/Button.module.css";
import { CloseIcon, HistoryIcon, SearchIcon } from "@/components/icons";
import { LyricsMark } from "@/components/LyricsMark";
import { MarqueeText, useRowFlow } from "@/components/MarqueeText";
import { CollectionMenu, type CollectionMenuHandle } from "@/components/music/CollectionMenu";
import { Cover } from "@/components/music/Cover";
import { PlayingBars } from "@/components/player/PlayingBars";
import { useNowPlaying, usePlayingState } from "@/components/player/nowPlayingContext";
import scrollFade from "@/components/ScrollFade.module.css";
import skeleton from "@/components/Skeleton.module.css";
import { TrackMenu, type TrackMenuHandle } from "@/components/tracks/TrackMenu";
import { api } from "@/lib/api";
import { getLyricsRevision, markLyricsPresence, useHasLyrics } from "@/lib/lyricsPresence";
import { displaySubtitle, type MusicLink, type SearchSuggestions } from "@/lib/music";
import { musicHref, searchHref } from "@/lib/routes";
import { addSearchHistory, removeSearchHistory, useSearchHistory } from "@/lib/searchHistory";
import { trackMeta, type SongPreview, type Track } from "@/lib/song";
import { isVideoId, smallThumbnailUrl, videoIdFromLink } from "@/lib/youtube";
import { useRouter } from "@/router";
import { useMorphDuration } from "./morphDuration";
import { revealOrder } from "./reveal";
import styles from "./TopBar.module.css";

const MAX_PREVIEWS = 200;
const MAX_SUGGESTIONS = 100;
/** 영상 ID별 미리보기. "missing"은 YouTube에 없는 영상이다. 한 번 받은 값은 다시 요청하지 않는다. */
const previews = new Map<string, SongPreview | "missing">();
/** 검색어별 YouTube Music 자동완성(추천 검색어 + 바로가기 카드). 계정 변경 시 초기화한다. */
const suggestionsCache = new Map<string, SearchSuggestions>();
api.onAccountSessionChange(() => suggestionsCache.clear());

function setBounded<K, V>(map: Map<K, V>, key: K, value: V, limit: number): void {
  if (map.has(key)) map.delete(key);
  else if (map.size >= limit) {
    const oldest = map.keys().next().value;
    if (oldest !== undefined) map.delete(oldest);
  }
  map.set(key, value);
}

/** 입력이 멈춘 뒤 이만큼 기다렸다가 자동완성을 묻는다. */
const SEARCH_DELAY_MS = 180;
/** 자동완성이 비었을 때 fallback 곡 검색 개수 */
const DROPDOWN_RESULTS = 6;
/** 아무 항목도 고르지 않은 상태. 이때 Enter는 검색 결과 화면으로 간다. */
const NONE = -1;

type SongRow = {
  videoId: string;
  title: string;
  artist: string;
  durationSec: number | null;
  artTrack?: boolean;
  meta: string;
  hasLyrics: boolean;
};

type DropdownEntry =
  | { kind: "query"; text: string; history: boolean }
  | { kind: "song"; row: SongRow }
  | { kind: "link"; link: MusicLink };

function previewRow(preview: SongPreview): SongRow {
  return {
    videoId: preview.videoId,
    title: preview.title,
    artist: preview.artist,
    durationSec: null,
    artTrack: preview.artTrack ?? undefined,
    meta: preview.artist,
    hasLyrics: preview.hasLyrics,
  };
}

function trackRow(track: Track): SongRow {
  return {
    videoId: track.videoId,
    title: track.title,
    artist: track.artist,
    durationSec: track.durationSec,
    artTrack: track.artTrack,
    meta: trackMeta(track, { showPlays: false }),
    hasLyrics: false,
  };
}

function entriesFromSuggestions(suggestions: SearchSuggestions): DropdownEntry[] {
  const entries: DropdownEntry[] = [];
  for (const q of suggestions.queries.slice(0, 6)) {
    entries.push({ kind: "query", text: q.text, history: q.history });
  }
  for (const card of suggestions.items.slice(0, 6)) {
    if (card.kind === "song") {
      entries.push({ kind: "song", row: trackRow(card.track) });
    } else if (card.kind === "album" || card.kind === "artist" || card.kind === "playlist") {
      entries.push({ kind: "link", link: card });
    }
  }
  return entries;
}

/**
 * 입력 읽기.
 * - linkId: YouTube 링크의 영상. 그 영상 하나만 보여 준다.
 * - maybeId: 영상 ID 모양(11자)의 글자. 낱말일 수도 있어 검색하면서, 그런 영상이 실제로 있으면 맨 위에 함께 보여 준다.
 * - query: 검색할 글자. 링크면 비어 있다.
 */
function readInput(text: string): { linkId: string | null; maybeId: string | null; query: string } {
  const trimmed = text.trim();
  const linkId = videoIdFromLink(trimmed);
  if (linkId) return { linkId, maybeId: null, query: "" };
  return { linkId: null, maybeId: isVideoId(trimmed) ? trimmed : null, query: trimmed };
}

async function fetchUnifiedSuggestions(query: string): Promise<SearchSuggestions> {
  try {
    const res = await api.searchSuggestions(query);
    if (res.queries.length > 0 || res.items.length > 0) return res;
  } catch {
    // 자동완성 실패 시 곡 검색으로 폴백한다.
  }
  const revision = getLyricsRevision();
  const page = await api.searchSongs(query, 0, DROPDOWN_RESULTS);
  if (revision === getLyricsRevision()) {
    for (const item of page.results) {
      if (item.hasLyrics) markLyricsPresence(item.videoId, true);
    }
  }
  return {
    queries: [],
    items: page.results.map((r) => ({
      kind: "song",
      track: {
        videoId: r.videoId,
        title: r.title,
        artist: r.artist,
        durationSec: r.durationSec,
        artTrack: r.artTrack,
      },
    })),
  };
}

type Props = {
  /** 처음 입력칸에 채워 둘 값. 검색 결과 화면에서 지금 검색어를 보여 줄 때 쓴다. */
  initialValue?: string;
  /** 상단 바가 좁아 평소에는 단일 원형 돋보기 버튼으로 접어 두고, 클릭·단축키 시 스포트라이트(Command Palette)로 띄운다. */
  compact?: boolean;
};

/**
 * YouTube Music 통합 검색칸.
 * - `/` 또는 `Ctrl+K` 단축키로 어느 화면에서나 즉시 포커스할 수 있다(시작 시 자동 포커스 없음).
 * - 검색어를 입력하면 YouTube Music 공식 자동완성(추천/최근 검색어 + 노래·아티스트·앨범·플레이리스트 바로가기)을 함께 보여 준다.
 * - YouTube 링크나 11자 영상 ID는 즉시 미리보기하여 바로 재생할 수 있다.
 */
export const SearchBox = memo(function SearchBox({ initialValue = "", compact = false }: Props) {
  const router = useRouter();
  const nowPlaying = useNowPlaying();
  const scopeRef = useRef<HTMLDivElement>(null);
  const inputRef = useRef<HTMLInputElement>(null);
  const triggerRef = useRef<HTMLButtonElement>(null);
  const panelRef = useRef<HTMLDivElement>(null);
  const menuRef = useRef<TrackMenuHandle>(null);
  const collectionMenuRef = useRef<CollectionMenuHandle>(null);
  const panelId = useId();
  const optionId = (index: number) => (index === NONE ? `${panelId}-all` : `${panelId}-option-${index}`);
  const [value, setValue] = useState(initialValue);
  const [compactOpen, setCompactOpen] = useState(false);
  const [spotlightMounted, setSpotlightMounted] = useState(false);
  const [wasCompact, setWasCompact] = useState(compact);
  if (compact !== wasCompact) {
    setWasCompact(compact);
    if (!compact) {
      setCompactOpen(false);
      setSpotlightMounted(false);
    }
  }
  if (compact && compactOpen && !spotlightMounted) {
    setSpotlightMounted(true);
  }
  const [focused, setFocused] = useState(false);
  const [dismissed, setDismissed] = useState(false);
  const [historyRequested, setHistoryRequested] = useState(false);
  const history = useSearchHistory();
  const [failedKey, setFailedKey] = useState<string | null>(null);
  const [lastSuggestions, setLastSuggestions] = useState<SearchSuggestions | null>(null);
  const [active, setActive] = useState({ key: "", index: NONE });
  const [shownValue, setShownValue] = useState(initialValue);
  const [cacheVersion, refresh] = useReducer((count: number) => count + 1, 0);
  const compactRef = useRef(compact);
  useLayoutEffect(() => {
    compactRef.current = compact;
  });

  useEffect(() => {
    if (document.activeElement === inputRef.current) setFocused(true);
  }, []);

  // 좁은 창에서 돋보기 버튼이나 단축키로 검색칸을 펼치면 페인트 직전에 바로 포커스한다.
  useLayoutEffect(() => {
    if (!compact || !compactOpen) return;
    const input = inputRef.current;
    if (!input) return;
    input.focus();
    input.select();
  }, [compact, compactOpen]);

  // 전역 `/` 및 `Ctrl+K` 단축키로 검색칸 포커스 (입력 중·IME 조합·대화상자 열린 상태는 무시)
  useEffect(() => {
    const onGlobalKeyDown = (event: globalThis.KeyboardEvent) => {
      if (event.defaultPrevented || event.isComposing) return;
      if (document.querySelector("dialog[open]")) return;
      const isSlash = event.code === "Slash" && !event.shiftKey && !event.ctrlKey && !event.altKey && !event.metaKey;
      const isCtrlK = (event.ctrlKey || event.metaKey) && !event.altKey && !event.shiftKey && event.code === "KeyK";
      if (!isSlash && !isCtrlK) return;
      if (isSlash && event.target instanceof Element && event.target.closest("input, textarea, select, [contenteditable]")) {
        return;
      }
      event.preventDefault();
      setFocused(true);
      setDismissed(false);
      setHistoryRequested(true);
      if (compactRef.current) {
        setCompactOpen(true);
      }
      const input = inputRef.current;
      if (!input) return;
      input.focus();
      input.select();
    };
    window.addEventListener("keydown", onGlobalKeyDown);
    return () => window.removeEventListener("keydown", onGlobalKeyDown);
  }, []);

  const open = (compact ? compactOpen : focused) && !dismissed && (value.trim() !== "" || historyRequested);
  const [hasOpened, setHasOpened] = useState(open);
  if (open && !hasOpened) setHasOpened(true);
  if (open && value !== shownValue) setShownValue(value);
  useMorphDuration(panelRef, open && !compact, { triggerRef: inputRef });

  const { linkId, maybeId, query } = readInput(value);
  const lookupId = linkId ?? maybeId;

  useEffect(() => {
    if (!lookupId || previews.has(lookupId)) return;
    const controller = new AbortController();
    api.songPreview(lookupId).then(
      (preview) => {
        setBounded(previews, lookupId, preview ?? "missing", MAX_PREVIEWS);
        refresh();
      },
      () => {
        if (!controller.signal.aborted) setFailedKey(`id:${lookupId}`);
      },
    );
    return () => controller.abort();
  }, [lookupId]);

  useEffect(() => {
    if (!open || !query || suggestionsCache.has(query)) return;
    const controller = new AbortController();
    const timer = setTimeout(() => {
      if (suggestionsCache.has(query)) return;
      fetchUnifiedSuggestions(query).then(
        (res) => {
          setBounded(suggestionsCache, query, res, MAX_SUGGESTIONS);
          if (controller.signal.aborted) refresh();
          else setLastSuggestions(res);
        },
        () => {
          if (!controller.signal.aborted) setFailedKey(`q:${query}`);
        },
      );
    }, SEARCH_DELAY_MS);
    return () => {
      clearTimeout(timer);
      controller.abort();
    };
  }, [open, query]);

  const displayValue = open ? value : shownValue;
  const displayHistory = displayValue.trim() === "";
  const { linkId: displayId, maybeId: displayMaybeId, query: displayQuery } = readInput(displayValue);
  const contentKey = displayHistory ? "history" : displayId ? `id:${displayId}` : `q:${displayQuery}`;

  const { entries, skeletonRows, stale, message } = useMemo(() => {
    // cacheVersion ensures memo recomputes when module-level previews/suggestionsCache finish loading.
    void cacheVersion;
    let nextEntries: DropdownEntry[] = [];
    let nextSkeletonRows = 0;
    let nextStale = false;
    let nextMessage: string | null = null;

    if (displayHistory) {
      if (history.length === 0) nextMessage = "최근 검색어가 없습니다.";
    } else if (displayId) {
      const preview = previews.get(displayId);
      if (preview === "missing") nextMessage = "영상을 찾을 수 없습니다.";
      else if (preview) nextEntries = [{ kind: "song", row: previewRow(preview) }];
      else if (failedKey === contentKey) {
        nextEntries = [
          {
            kind: "song",
            row: { videoId: displayId, title: displayId, artist: "", durationSec: null, meta: "정보를 불러올 수 없습니다", hasLyrics: false },
          },
        ];
      } else nextSkeletonRows = 1;
    } else {
      const cached = suggestionsCache.get(displayQuery);
      if (cached) {
        nextEntries = entriesFromSuggestions(cached);
        if (nextEntries.length === 0) nextMessage = "검색 결과가 없습니다.";
      } else if (failedKey === contentKey) {
        nextMessage = "일시적인 오류가 발생했습니다. 잠시 후 다시 시도해 주세요.";
      } else if (lastSuggestions && (lastSuggestions.queries.length > 0 || lastSuggestions.items.length > 0)) {
        nextEntries = entriesFromSuggestions(lastSuggestions);
        nextStale = true;
      } else {
        nextSkeletonRows = 3;
      }

      const idPreview = displayMaybeId ? previews.get(displayMaybeId) : undefined;
      if (idPreview && idPreview !== "missing") {
        const idRow = previewRow(idPreview);
        const rest = nextStale
          ? []
          : nextEntries.filter((entry) => entry.kind !== "song" || entry.row.videoId !== idRow.videoId);
        nextEntries = [{ kind: "song", row: idRow }, ...rest];
        if (nextStale) nextSkeletonRows = 3;
        nextStale = false;
        nextMessage = null;
      }
    }
    return { entries: nextEntries, skeletonRows: nextSkeletonRows, stale: nextStale, message: nextMessage };
  }, [cacheVersion, contentKey, displayHistory, displayId, displayMaybeId, displayQuery, failedKey, history.length, lastSuggestions]);

  const choosable = displayHistory ? history.length : stale ? 0 : entries.length;
  const idFound = displayMaybeId !== null && entries[0]?.kind === "song" && entries[0].row.videoId === displayMaybeId;
  const defaultIndex = displayId || idFound ? 0 : NONE;
  const activeIndex = active.key === contentKey && active.index < choosable ? active.index : defaultIndex;
  const chosenEntry = !displayHistory && activeIndex >= 0 ? (entries[activeIndex] ?? null) : null;
  const chosenHistory = displayHistory ? (history[activeIndex] ?? null) : null;
  const showAll = !displayHistory && !displayId && message !== "검색 결과가 없습니다.";

  const activeOptionId = optionId(activeIndex);
  useEffect(() => {
    if (open) document.getElementById(activeOptionId)?.scrollIntoView({ block: "nearest" });
  }, [open, activeOptionId]);

  const closeCompactSearch = useCallback((returnFocus = false) => {
    setCompactOpen(false);
    setFocused(false);
    setHistoryRequested(false);
    if (returnFocus) {
      queueMicrotask(() => triggerRef.current?.focus());
    }
  }, []);

  // 스포트라이트가 열린 동안 초점이 바깥(document.body 등)으로 빠져 있어도 Escape로 닫히고 아래 화면으로 새지 않게 한다.
  useEffect(() => {
    if (!compact || !compactOpen) return;
    const onDocumentKeyDown = (event: globalThis.KeyboardEvent) => {
      if (event.key !== "Escape" || event.defaultPrevented || event.isComposing) return;
      if (scopeRef.current?.querySelector(":popover-open")) return;
      event.preventDefault();
      event.stopPropagation();
      closeCompactSearch(true);
    };
    document.addEventListener("keydown", onDocumentKeyDown);
    return () => document.removeEventListener("keydown", onDocumentKeyDown);
  }, [compact, compactOpen, closeCompactSearch]);

  const playSong = (row: SongRow | string, fromQuery?: string) => {
    if (fromQuery) addSearchHistory(fromQuery);
    if (typeof row === "string") {
      nowPlaying.play(row);
    } else {
      nowPlaying.play(
        row.videoId,
        row.artist ? { title: row.title, artist: row.artist, durationSec: row.durationSec, artTrack: row.artTrack } : undefined,
      );
    }
    setValue(initialValue);
    setCompactOpen(false);
    inputRef.current?.blur();
  };

  const openLink = (link: MusicLink, fromQuery?: string) => {
    if (fromQuery) addSearchHistory(fromQuery);
    setValue(initialValue);
    setCompactOpen(false);
    inputRef.current?.blur();
    router.push(musicHref(link));
  };

  const showResults = (text: string) => {
    addSearchHistory(text);
    setCompactOpen(false);
    inputRef.current?.blur();
    router.push(searchHref(text));
  };

  const chooseEntry = (entry: DropdownEntry) => {
    if (stale) return;
    if (entry.kind === "query") {
      showResults(entry.text);
    } else if (entry.kind === "song") {
      const from = displayId || entry.row.videoId === displayMaybeId ? undefined : displayQuery;
      playSong(entry.row, from);
    } else {
      openLink(entry.link, displayQuery || undefined);
    }
  };

  const chooseEntryRef = useRef(chooseEntry);
  useLayoutEffect(() => {
    chooseEntryRef.current = chooseEntry;
  });
  const handleChooseEntry = useCallback((entry: DropdownEntry) => chooseEntryRef.current(entry), []);
  const handleSongMenu = useCallback((row: SongRow, point: { x: number; y: number }) => {
    menuRef.current?.open(
      {
        videoId: row.videoId,
        title: row.title,
        artist: row.artist,
        durationSec: row.durationSec,
        artTrack: row.artTrack,
      },
      point,
    );
  }, []);
  const handleLinkMenu = useCallback((link: MusicLink, point: { x: number; y: number }) => {
    if (link.kind === "album" || link.kind === "playlist") {
      collectionMenuRef.current?.open({ kind: link.kind, id: link.id, title: link.title }, point);
    }
  }, []);
  const handleTrackMenuNavigate = useCallback(() => {
    setValue(initialValue);
    setDismissed(true);
    setCompactOpen(false);
    setFocused(false);
    setHistoryRequested(false);
    inputRef.current?.blur();
  }, [initialValue]);

  const submit = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    if (linkId) {
      if (previews.get(linkId) !== "missing") {
        const first = entries[0];
        if (first?.kind === "song") playSong(first.row);
        else playSong(linkId);
      }
      return;
    }
    if (!query) {
      if (open && chosenHistory) showResults(chosenHistory);
      return;
    }
    if (open && chosenEntry) chooseEntry(chosenEntry);
    else showResults(query);
  };

  const onScopeKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    if (event.key !== "Escape" || event.defaultPrevented || event.nativeEvent.isComposing) return;
    // 열려 있는 곡·컬렉션 컨텍스트 메뉴가 있으면 그 메뉴가 먼저 Escape를 처리한다.
    if (event.currentTarget.querySelector(":popover-open")) return;
    // 좁은 창에서 스포트라이트가 닫힌 채 돋보기 버튼에 초점이 있을 때는 Escape를 소비하지 않는다.
    if (compact && !compactOpen) return;
    event.preventDefault();
    event.stopPropagation();
    event.nativeEvent.stopPropagation();
    if (compact) {
      closeCompactSearch(true);
    } else if (open) {
      setDismissed(true);
      inputRef.current?.focus();
    } else if (value) {
      setValue("");
      inputRef.current?.focus();
    } else if (document.activeElement instanceof HTMLElement) {
      document.activeElement.blur();
    }
  };

  const onKeyDown = (event: KeyboardEvent<HTMLInputElement>) => {
    if (event.key === "ArrowDown" && !open && !value.trim()) {
      event.preventDefault();
      setHistoryRequested(true);
      setDismissed(false);
      return;
    }
    if ((event.key === "ArrowDown" || event.key === "ArrowUp") && open && !displayId && choosable > 0) {
      event.preventDefault();
      const positions = choosable + 1;
      const step = event.key === "ArrowDown" ? 1 : -1;
      const next = ((activeIndex + 1 + step + positions) % positions) - 1;
      setActive({ key: contentKey, index: next });
    }
  };

  const firstCardIndex = entries.findIndex((e) => e.kind !== "query");
  const hasBothSections = firstCardIndex > 0;

  const showSearchForm = !compact || spotlightMounted;
  const panelHidden = compact ? dismissed : !open;

  return (
    <div
      ref={scopeRef}
      className={styles.searchScope}
      onKeyDown={onScopeKeyDown}
      onFocus={(event) => {
        if (!triggerRef.current?.contains(event.target as Node)) setFocused(true);
      }}
      onBlur={(event) => {
        if (event.currentTarget.contains(event.relatedTarget)) return;
        if (event.currentTarget.querySelector(":popover-open")) return;
        setFocused(false);
        setHistoryRequested(false);
        if (compact) setCompactOpen(false);
      }}
    >
      {compact ? (
        <button
          ref={triggerRef}
          type="button"
          className={`${button.icon} ${button.filled} ${button.muted} ${styles.menuButton} ${styles.searchCompactTrigger}`}
          aria-label="검색"
          aria-expanded={compactOpen}
          aria-pressed={compactOpen || value.trim() !== "" || undefined}
          data-tooltip=""
          data-shortcut="/"
          onPointerDown={(event) => event.preventDefault()}
          onClick={() => {
            if (compactOpen) {
              closeCompactSearch(true);
              return;
            }
            setFocused(true);
            setDismissed(false);
            setHistoryRequested(true);
            setCompactOpen(true);
          }}
        >
          <SearchIcon />
        </button>
      ) : null}
      {compact && spotlightMounted ? (
        <div
          className={styles.searchBackdrop}
          aria-hidden="true"
          hidden={!compactOpen}
          onPointerDown={(event) => {
            event.preventDefault();
            if (event.currentTarget.parentElement?.querySelector(":popover-open")) return;
            closeCompactSearch(true);
          }}
        />
      ) : null}
      {showSearchForm ? (
        <form
          className={styles.search}
          data-compact-spotlight={compact || undefined}
          hidden={compact ? !compactOpen : undefined}
          role="search"
          aria-label="검색"
          onSubmit={submit}
        >
          {compact ? <SearchIcon className={styles.searchLeadingIcon} aria-hidden="true" /> : null}
          <input
            ref={inputRef}
            type="text"
            className={value || compact ? `${styles.input} ${styles.hasClear}` : styles.input}
            value={value}
            onChange={(event) => {
              setValue(event.target.value);
              setDismissed(false);
              setHistoryRequested(true);
            }}
            onPointerDown={() => {
              setHistoryRequested(true);
              if (!value.trim()) setDismissed(false);
            }}
            onKeyDown={onKeyDown}
            placeholder="노래, 아티스트 검색 또는 YouTube 링크"
            aria-label="검색"
            role="combobox"
            aria-expanded={open}
            aria-controls={panelId}
            aria-autocomplete="list"
            aria-activedescendant={open && (activeIndex === NONE ? showAll : activeIndex < choosable) ? activeOptionId : undefined}
            autoComplete="off"
            spellCheck={false}
            enterKeyHint={linkId ? "go" : "search"}
          />
          {value ? (
            <button
              type="button"
              className={`${button.icon} ${button.muted} ${styles.clear}`}
              aria-label="검색어 지우기"
              data-tooltip=""
              onPointerDown={(event) => event.preventDefault()}
              onClick={() => {
                setValue("");
                setDismissed(false);
                setHistoryRequested(true);
                inputRef.current?.focus();
              }}
            >
              <CloseIcon />
            </button>
          ) : compact ? (
            <button
              type="button"
              className={`${button.icon} ${button.muted} ${styles.clear}`}
              aria-label="검색 닫기"
              data-tooltip=""
              onPointerDown={(event) => event.preventDefault()}
              onClick={() => closeCompactSearch(true)}
            >
              <CloseIcon />
            </button>
          ) : (
            <kbd className={styles.slashHint} aria-hidden="true">
              /
            </kbd>
          )}
        <div
          ref={panelRef}
          className={`${styles.morph} ${styles.searchPanel}`}
          data-show-all={showAll || undefined}
          data-history={displayHistory || undefined}
          hidden={panelHidden}
          onPointerDown={(event) => event.preventDefault()}
        >
          {hasOpened ? (
            <>
              {message && (
                <p className={`${styles.searchMessage} ${styles.reveal}`} style={revealOrder(0)} role="status">
                  {message}
                </p>
              )}
              <div
                id={panelId}
                role="listbox"
                aria-label={displayHistory ? "최근 검색어" : "검색 결과"}
                aria-busy={stale || skeletonRows > 0}
                className={styles.resultOptions}
              >
                {!message && (
                  <div className={`${styles.resultList} ${scrollFade.fade}`} data-stale={stale || undefined}>
                    {displayHistory
                      ? history.map((entry, index) => (
                          <div
                            key={entry}
                            id={optionId(index)}
                            role="option"
                            aria-selected={index === activeIndex}
                            className={`${styles.result} ${styles.historyEntry} ${styles.reveal}`}
                            style={revealOrder(index)}
                            onClick={() => showResults(entry)}
                          >
                            <HistoryIcon className={styles.suggestionIcon} />
                            <span className={styles.historyText}>{entry}</span>
                            {index === activeIndex && <kbd className={styles.enterHint}>Enter</kbd>}
                            <button
                              type="button"
                              className={`${button.icon} ${button.muted} ${styles.historyRemove}`}
                              aria-label={`최근 검색어 ‘${entry}’ 삭제`}
                              data-tooltip="삭제"
                              onClick={(event) => {
                                event.stopPropagation();
                                removeSearchHistory(entry);
                                inputRef.current?.focus();
                              }}
                            >
                              <CloseIcon />
                            </button>
                          </div>
                        ))
                      : entries.map((entry, index) => {
                          const divider =
                            hasBothSections && index === firstCardIndex ? (
                              <div key="divider" role="separator" className={styles.suggestionDivider} />
                            ) : null;
                          if (entry.kind === "query") {
                            return (
                              <Fragment key={`q:${entry.text}`}>
                                {divider}
                                <div
                                  id={optionId(index)}
                                  role="option"
                                  aria-selected={!stale && index === activeIndex}
                                  className={`${styles.result} ${styles.suggestionEntry} ${styles.reveal}`}
                                  style={revealOrder(index)}
                                  onClick={() => chooseEntry(entry)}
                                >
                                  {entry.history ? (
                                    <HistoryIcon className={styles.suggestionIcon} />
                                  ) : (
                                    <SearchIcon className={styles.suggestionIcon} />
                                  )}
                                  <span className={styles.historyText}>{entry.text}</span>
                                  {!stale && index === activeIndex && <kbd className={styles.enterHint}>Enter</kbd>}
                                </div>
                              </Fragment>
                            );
                          }
                          if (entry.kind === "song") {
                            const row = entry.row;
                            return (
                              <Fragment key={`song:${row.videoId}`}>
                                {divider}
                                <SongOption
                                  id={optionId(index)}
                                  entry={entry}
                                  row={row}
                                  selected={!stale && index === activeIndex}
                                  style={revealOrder(index)}
                                  onChoose={handleChooseEntry}
                                  onMenu={stale || !row.artist ? undefined : handleSongMenu}
                                />
                              </Fragment>
                            );
                          }
                          const link = entry.link;
                          const collectionKind = link.kind === "album" || link.kind === "playlist" ? link.kind : null;
                          return (
                            <Fragment key={`${link.kind}:${link.id}`}>
                              {divider}
                              <LinkOption
                                id={optionId(index)}
                                entry={entry}
                                link={link}
                                selected={!stale && index === activeIndex}
                                style={revealOrder(index)}
                                onChoose={handleChooseEntry}
                                onMenu={stale || collectionKind === null ? undefined : handleLinkMenu}
                              />
                            </Fragment>
                          );
                        })}
                    {Array.from({ length: skeletonRows }, (_, index) => {
                      const titleWidths = ["68%", "54%", "76%"];
                      const subWidths = ["42%", "34%", "48%"];
                      return (
                        <div
                          key={index}
                          className={`${styles.result} ${styles.reveal}`}
                          style={revealOrder(index)}
                          aria-hidden="true"
                        >
                          {displayId ? (
                            <img className={styles.thumb} src={smallThumbnailUrl(displayId)} alt="" width={48} height={48} decoding="async" />
                          ) : (
                            <span className={`${styles.thumb} ${skeleton.block}`} />
                          )}
                          <span className={styles.resultText}>
                            <span className={`${skeleton.block} ${styles.skeleton}`} style={{ width: titleWidths[index % titleWidths.length] }} />
                            <span
                              className={`${skeleton.block} ${skeleton.subtle} ${styles.skeletonSub}`}
                              style={{ width: subWidths[index % subWidths.length] }}
                            />
                          </span>
                        </div>
                      );
                    })}
                  </div>
                )}
                {showAll && (
                  <div
                    id={optionId(NONE)}
                    role="option"
                    aria-selected={activeIndex === NONE}
                    className={`${styles.result} ${styles.showAll} ${styles.reveal}`}
                    style={revealOrder(message ? 1 : Math.max(entries.length, skeletonRows))}
                    onClick={() => showResults(displayQuery)}
                  >
                    <span className={styles.resultText}>
                      <span className={styles.resultTitle}>‘{displayQuery}’ 검색 결과 모두 보기</span>
                    </span>
                    {activeIndex === NONE && <kbd className={styles.enterHint}>Enter</kbd>}
                  </div>
                )}
              </div>
            </>
          ) : null}
        </div>
      </form>
      ) : null}
      {hasOpened ? (
        <>
          <TrackMenu ref={menuRef} onNavigate={handleTrackMenuNavigate} />
          <CollectionMenu ref={collectionMenuRef} onNavigate={handleTrackMenuNavigate} />
        </>
      ) : null}
    </div>
  );
});

const SongLyricsMark = memo(function SongLyricsMark({ videoId, fallback }: { videoId: string; fallback: boolean }) {
  const hasLyrics = useHasLyrics(videoId, fallback);
  return hasLyrics ? <LyricsMark /> : null;
});

type OptionProps = {
  id: string;
  entry: DropdownEntry;
  row: SongRow;
  selected: boolean;
  style: CSSProperties;
  onChoose: (entry: DropdownEntry) => void;
  onMenu?: (row: SongRow, point: { x: number; y: number }) => void;
};

const SongOption = memo(function SongOption({ id, entry, row, selected, style, onChoose, onMenu }: OptionProps) {
  const playing = usePlayingState(row.videoId);
  const flow = useRowFlow();
  return (
    <div
      id={id}
      role="option"
      aria-selected={selected}
      aria-current={playing === null ? undefined : "true"}
      className={`${styles.result} ${styles.reveal}`}
      style={style}
      onPointerEnter={flow.handlers.onPointerEnter}
      onPointerLeave={flow.handlers.onPointerLeave}
      onClick={() => onChoose(entry)}
      onContextMenu={
        onMenu &&
        ((event) => {
          event.preventDefault();
          onMenu(row, { x: event.clientX, y: event.clientY });
        })
      }
    >
      <span className={styles.thumbBox}>
        <img className={styles.thumb} src={smallThumbnailUrl(row.videoId)} alt="" width={48} height={48} loading="lazy" decoding="async" />
        {playing === null ? null : <PlayingBars playing={playing} />}
      </span>
      <span className={styles.resultText}>
        <span className={styles.resultTitle}>
          <MarqueeText text={row.title} singleLine flowing={selected || flow.flowing} />
        </span>
        <span className={styles.resultMeta}>
          <span className={styles.resultMetaText}>{row.meta}</span>
          <SongLyricsMark videoId={row.videoId} fallback={row.hasLyrics} />
        </span>
      </span>
      {selected && <kbd className={styles.enterHint}>Enter</kbd>}
    </div>
  );
});

const KIND_FALLBACK: Record<MusicLink["kind"], string> = {
  artist: "아티스트",
  album: "앨범",
  playlist: "플레이리스트",
};

const LinkOption = memo(function LinkOption({
  id,
  entry,
  link,
  selected,
  style,
  onChoose,
  onMenu,
}: {
  id: string;
  entry: DropdownEntry;
  link: MusicLink;
  selected: boolean;
  style: CSSProperties;
  onChoose: (entry: DropdownEntry) => void;
  onMenu?: (link: MusicLink, point: { x: number; y: number }) => void;
}) {
  const flow = useRowFlow();
  const isArtist = link.kind === "artist";
  return (
    <div
      id={id}
      role="option"
      aria-selected={selected}
      className={`${styles.result} ${styles.reveal}`}
      style={style}
      onPointerEnter={flow.handlers.onPointerEnter}
      onPointerLeave={flow.handlers.onPointerLeave}
      onClick={() => onChoose(entry)}
      onContextMenu={
        onMenu &&
        ((event) => {
          event.preventDefault();
          onMenu(link, { x: event.clientX, y: event.clientY });
        })
      }
    >
      <Cover
        src={link.thumbnail}
        round={isArtist}
        className={isArtist ? `${styles.thumb} ${styles.thumbRound}` : styles.thumb}
      />
      <span className={styles.resultText}>
        <span className={styles.resultTitle}>
          <MarqueeText text={link.title} singleLine flowing={selected || flow.flowing} />
        </span>
        <span className={styles.resultMeta}>
          <span className={styles.resultMetaText}>{link.subtitle ? displaySubtitle(link.subtitle) : KIND_FALLBACK[link.kind]}</span>
        </span>
      </span>
      {selected && <kbd className={styles.enterHint}>Enter</kbd>}
    </div>
  );
});

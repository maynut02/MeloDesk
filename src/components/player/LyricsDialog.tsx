import { memo, useEffect, useId, useMemo, useRef, useState, type FormEvent } from "react";
import button from "@/components/Button.module.css";
import group from "@/components/ButtonGroup.module.css";
import { Dialog, DialogFooter, DialogList, DialogTextarea } from "@/components/Dialog";
import { MarqueeText, useRowFlow } from "@/components/MarqueeText";
import { SegmentedTabs, type TabOption } from "@/components/SegmentedTabs";
import skeleton from "@/components/Skeleton.module.css";
import { api } from "@/lib/api";
import { manualLyricsMode, readLyricsFile } from "@/lib/lyricsFile";
import type { LyricsSearch } from "@/lib/bridge";
import {
  buildSyncDraft,
  carryTranslations,
  EMPTY_SYNC_DRAFT,
  formatLrc,
  formatPlainFile,
  formatTime,
  parseManualLyrics,
  syncedLines,
  syncEditText,
  type SyncDraft,
} from "@/lib/lyrics";
import {
  shownLyricLines,
  type LyricLine,
  type LyricsCandidate,
  type LyricsHistoryEntry,
  type LyricsProviderFilter,
  type LyricsSource,
  type SaveLyricsRequest,
  type Song,
} from "@/lib/song";
import { showToast } from "@/lib/toast";
import { LyricsSync } from "./LyricsSync";
import type { Clock } from "./usePlaybackClock";
import type { Player } from "./usePlayer";
import { useDialogMounted, useLyricsMutation, useSongWhileOpen } from "./useSongWhileOpen";
import styles from "./LyricsDialog.module.css";
import sync from "./LyricsSync.module.css";

/** 영상 길이와 이 초 안이면 길이가 같다고 본다. */
const SAME_DURATION_SEC = 2;

type VisibleTab = "search" | "manual" | "history";
/** `"sync"`는 곡 메뉴에서 바로 싱크 맞추기 모드로 진입할 때 쓰는 별칭이다. */
export type LyricsTab = VisibleTab | "sync";

type Props = {
  song: Song;
  /** 영상 길이(초). 검색 결과를 길이가 가까운 순으로 정렬하는 데 쓴다. 모르면 0이다. */
  durationSec: number;
  /** 재생 엔진과 재생 시각. 직접 입력 탭의 싱크 맞추기 모드에서 시각을 찍는 데 쓴다. */
  player: Player;
  clock: Clock;
  open: boolean;
  /** 열 때 보일 탭 */
  initialTab: LyricsTab;
  onClose: () => void;
};

const TABS: readonly TabOption<VisibleTab>[] = [
  { value: "search", label: "가사 검색" },
  { value: "manual", label: "직접 입력" },
  { value: "history", label: "버전 기록" },
];

const PROVIDER_FILTERS: readonly (readonly [LyricsProviderFilter, string])[] = [
  ["all", "전체"],
  ["lrclib", "LRCLIB"],
  ["netease", "NetEase"],
  ["qqmusic", "QQ Music"],
];

const SOURCE_LABELS: Record<LyricsSource, string> = {
  lrclib: "LRCLIB",
  netease: "NetEase",
  qqmusic: "QQ Music",
  ytmusic: "YT Music",
  manual: "직접 입력",
};

const SAVED_AT = new Intl.DateTimeFormat("ko-KR", { dateStyle: "long", timeStyle: "short" });

function candidateKey(c: Pick<LyricsCandidate, "provider" | "id">): string {
  return `${c.provider}:${c.id}`;
}

function requestForCandidate(candidate: LyricsCandidate): SaveLyricsRequest | null {
  switch (candidate.provider) {
    case "lrclib": {
      const id = Number(candidate.id);
      return Number.isInteger(id) && id > 0 ? { source: "lrclib", lrclibId: id } : null;
    }
    case "netease": {
      const id = Number(candidate.id);
      return Number.isInteger(id) && id > 0 ? { source: "netease", songId: id } : null;
    }
    case "qqmusic":
      return candidate.id ? { source: "qqmusic", songMid: candidate.id } : null;
    case "ytmusic":
      return { source: "ytmusic" };
    default:
      return null;
  }
}

/**
 * 가사 추가·변경 창.
 * - 가사 검색: LRCLIB · NetEase · QQ Music(텐센트) 및 YouTube Music 공식 싱크 가사를 한 번에 검색해 선택 저장.
 * - 직접 입력: LRC/일반 가사 붙여넣기 저장 및 같은 탭 안에서 즉시 싱크 맞추기(LyricsSync) 전환.
 * - 버전 기록: 이전 가사·번역 스냅샷 복원.
 */
export const LyricsDialog = memo(function LyricsDialog(props: Props) {
  const mounted = useDialogMounted(props.open);
  if (!mounted) return null;
  return <LyricsDialogBody {...props} />;
});

function LyricsDialogBody({ song: playing, durationSec, player, clock, open, initialTab, onClose }: Props) {
  const song = useSongWhileOpen(playing, open);
  const label = song.lines.length > 0 ? "가사 변경" : "가사 추가";
  const heldDurationSec = song === playing ? durationSec : (song.info?.durationSec ?? 0);
  return (
    <Dialog song={song} open={open} onClose={onClose} label={label} wide>
      <LyricsEditor
        song={song}
        durationSec={heldDurationSec}
        live={song.videoId === playing.videoId}
        player={player}
        clock={clock}
        initialTab={initialTab}
        onSaved={onClose}
      />
    </Dialog>
  );
}

function replaceMessage(lineCount: number, translated: number, kept: number | null, own: number): string {
  const head = `현재 가사(${lineCount}줄)가 새 가사로 교체됩니다.`;
  if (translated === 0) return head;
  if (own > 0) return `${head} 번역은 새 가사에 적힌 ${own}줄로 바뀝니다.`;
  if (kept === null) return `${head} 번역 ${translated}줄은 새 가사에서 글이 같은 줄에 그대로 적용됩니다.`;
  if (kept === 0) {
    return `${head} 새 가사에 글이 같은 줄이 없어 번역 ${translated}줄은 적용되지 않습니다.`;
  }
  return `${head} 번역은 새 가사에서 글이 같은 ${kept}줄에 그대로 적용됩니다.`;
}

type EditorProps = Pick<Props, "song" | "durationSec" | "player" | "clock" | "initialTab"> & {
  live: boolean;
  onSaved: () => void;
};

function LyricsEditor({ song, durationSec, live, player, clock, initialTab, onSaved }: EditorProps) {
  const { saving, error: saveError, run } = useLyricsMutation(song.videoId, { onDone: onSaved });

  const tabsId = useId();
  const hasLyrics = song.lines.length > 0;
  const shown = shownLyricLines(song);
  const startInSync = initialTab === "sync";
  const startTab: VisibleTab = startInSync ? "manual" : initialTab;

  const [tab, setTab] = useState<VisibleTab>(startTab);
  const [enter, setEnter] = useState<"forward" | "back">();
  const [seen, setSeen] = useState<Partial<Record<VisibleTab, true>>>({ [startTab]: true });
  const [selectedCandidate, setSelectedCandidate] = useState<LyricsCandidate | null>(null);
  const [selectedHistory, setSelectedHistory] = useState<number | null>(null);

  const shownSynced = hasLyrics ? song.lyricsSynced : !!song.musicLyrics?.synced;
  const [initialManualText] = useState(() =>
    startInSync && shown.length ? (shownSynced ? formatLrc(shown) : formatPlainFile(shown)) : "",
  );
  const [text, setText] = useState(initialManualText);
  const fileInput = useRef<HTMLInputElement>(null);
  const [fileError, setFileError] = useState<string | null>(null);
  const [replacement, setReplacement] = useState<string | null>(null);
  const [reading, setReading] = useState(false);
  const [initialDraft] = useState(() =>
    startInSync && shown.length ? buildSyncDraft({ synced: shownSynced, lines: shown }) : EMPTY_SYNC_DRAFT,
  );
  const [syncDraft, setSyncDraft] = useState<SyncDraft>(initialDraft);
  const [draftText, setDraftText] = useState<string | null>(null);
  const enteredDraft = useRef(initialDraft);
  const [syncMode, setSyncMode] = useState(() => startInSync && shown.length > 0);
  const synced = useMemo(() => (tab === "manual" && syncMode ? syncedLines(syncDraft) : null), [tab, syncMode, syncDraft]);
  const manualText = useMemo(() => syncMode ? (synced ? formatLrc(synced) : "") : text, [syncMode, synced, text]);
  const { manual, carried, parseError } = useMemo(() => {
    try {
      const manual = manualText.trim() ? parseManualLyrics(manualText) : null;
      const carried = manual && !syncMode ? carryTranslations(song.lines, manual.lines) : null;
      return { manual, carried, parseError: null };
    } catch (error) {
      return { manual: null, carried: null, parseError: error instanceof Error ? error.message : "가사를 읽을 수 없습니다." };
    }
  }, [manualText, song.lines, syncMode]);
  const inputMode = manualLyricsMode(saving || reading, text, draftText, manual !== null);

  const request: SaveLyricsRequest | null =
    tab === "search"
      ? selectedCandidate
        ? requestForCandidate(selectedCandidate)
        : null
      : tab === "manual" && manual
        ? { source: "manual", text: manualText, preview: manual }
        : null;

  const restoring = tab === "history";
  const ready = restoring ? selectedHistory !== null : request !== null;

  const enterSyncMode = () => {
    const nextDraft = inputMode === "resume" ? syncDraft
      : inputMode === "sync" && manual ? buildSyncDraft({ ...manual, lines: carried?.lines ?? manual.lines }, syncDraft)
      : null;
    if (!nextDraft) return;
    enteredDraft.current = nextDraft;
    setSyncDraft(nextDraft);
    setSyncMode(true);
  };

  const exitSyncMode = () => {
    const edited = syncEditText(text, enteredDraft.current, syncDraft);
    setDraftText(edited);
    setText(edited);
    setSyncMode(false);
  };

  const send = async (): Promise<number> => {
    if (restoring) {
      if (selectedHistory !== null) await api.restoreLyrics(song.videoId, selectedHistory, song.lyricsVersion);
      return 0;
    }
    return request ? (await api.saveLyrics(song.videoId, request, song.lyricsVersion)).carried : 0;
  };

  const save = async () => {
    if (!ready) return;
    await run(async () => {
      const carried = await send();
      if (carried > 0) return () => showToast(`번역 ${carried}줄이 새 가사에 적용되었습니다`);
    });
  };

  const translated = useMemo(
    () => song.lines.reduce((count, line) => count + (line.translation ? 1 : 0), 0),
    [song.lines],
  );
  const incoming = tab === "manual" ? (syncMode ? synced : (manual?.lines ?? null)) : null;
  const kept = useMemo(
    () =>
      !incoming
        ? null
        : syncMode
          ? incoming.reduce((count, line) => count + (line.translation ? 1 : 0), 0)
          : carried?.carried ?? null,
    [incoming, syncMode, carried],
  );
  const own = useMemo(
    () => (tab === "manual" && !syncMode && incoming ? incoming.reduce((count, line) => count + (line.translation ? 1 : 0), 0) : 0),
    [tab, syncMode, incoming],
  );
  const confirm = !hasLyrics
    ? undefined
    : restoring
      ? {
          label: "이 버전으로 복원",
          message: `현재 가사(${song.lines.length}줄${translated > 0 ? `, 번역 ${translated}줄` : ""})가 선택한 버전으로 교체됩니다.`,
        }
      : { label: "가사 변경", message: replaceMessage(song.lines.length, translated, kept, own) };

  const hasStamped = syncDraft.lines.some((line) => line.startMs !== null);
  const manualDirty = text !== initialManualText || (syncDraft.lines !== initialDraft.lines && (hasStamped || (startInSync && shownSynced)));
  const applyFileText = (value: string) => {
    setText(value);
    setDraftText(null);
    setSyncDraft(EMPTY_SYNC_DRAFT);
    setReplacement(null);
  };
  const openFile = async (file: File) => {
    setReading(true);
    setFileError(null);
    try {
      const value = await readLyricsFile(file);
      if (manualDirty && text.trim()) setReplacement(value);
      else applyFileText(value);
    } catch (error) {
      setFileError(error instanceof Error ? error.message : "파일을 열 수 없습니다.");
    } finally {
      setReading(false);
    }
  };

  return (
    <>
      <SegmentedTabs
        options={TABS}
        value={tab}
        label="가사 등록 방법"
        idPrefix={tabsId}
        className={styles.tabs}
        onChange={(value, direction) => {
          setEnter(direction);
          setTab(value);
          setSeen((current) => ({ ...current, [value]: true }));
        }}
      />

      <div
        role="tabpanel"
        id={`${tabsId}-search-panel`}
        aria-labelledby={`${tabsId}-search`}
        className={styles.panel}
        data-enter={enter}
        hidden={tab !== "search"}
      >
        <LyricsSearchPicker
          song={song}
          durationSec={durationSec}
          selected={selectedCandidate}
          onSelect={setSelectedCandidate}
        />
      </div>

      <div
        role="tabpanel"
        id={`${tabsId}-manual-panel`}
        aria-labelledby={`${tabsId}-manual`}
        className={styles.panel}
        data-enter={enter}
        hidden={tab !== "manual"}
      >
        {syncMode ? (
          <LyricsSync
            song={song}
            live={live}
            active={tab === "manual" && syncMode}
            player={player}
            clock={clock}
            draft={syncDraft}
            onChange={setSyncDraft}
            onEditText={exitSyncMode}
          />
        ) : (
          <>
            <DialogTextarea
              id={`${tabsId}-lrc`}
              aria-label="가사 직접 입력"
              value={text}
              readOnly={reading}
              onChange={(event) => {
                setFileError(null);
                setReplacement(null);
                setText(event.target.value);
              }}
              placeholder={"[00:12.00] 첫 번째 줄 가사\n[00:16.40] 두 번째 줄 가사"}
              spellCheck={false}
            />
            <input
              hidden
              ref={fileInput}
              type="file"
              accept=".lrc,.txt"
              onChange={(event) => {
                const file = event.currentTarget.files?.[0];
                event.currentTarget.value = "";
                if (file) void openFile(file);
              }}
            />
            {replacement !== null ? (
              <div className={styles.manualBar}>
                <p className={styles.manualStatus}>입력한 가사를 바꿀까요?</p>
                <div className={styles.manualActions}>
                  <button type="button" className={button.pill} onClick={() => setReplacement(null)}>취소</button>
                  <button type="button" className={`${button.pill} ${button.primary}`} onClick={() => applyFileText(replacement)}>바꾸기</button>
                </div>
              </div>
            ) : (
              <div className={styles.manualBar}>
                <p className={styles.manualStatus} aria-live="polite">
                  {manual === null
                    ? null
                    : manual.lines.length === 0
                      ? "가사를 찾을 수 없습니다."
                      : manual.synced
                        ? `${manual.lines.length}줄 (싱크 있음)`
                        : `${manual.lines.length}줄 (싱크 없음)`}
                </p>
                <div className={styles.manualActions}>
                  <button
                    type="button"
                    className={`${button.pill} ${sync.button}`}
                    disabled={inputMode === "busy"}
                    onClick={() => fileInput.current?.click()}
                  >
                    파일 열기
                  </button>
                  {shown.length > 0 && !text.trim() ? (
                    <button
                      type="button"
                      className={`${button.pill} ${sync.button}`}
                      disabled={inputMode === "busy"}
                      onClick={() => applyFileText(shownSynced ? formatLrc(shown) : formatPlainFile(shown))}
                    >
                      현재 가사
                    </button>
                  ) : null}
                  <button
                    type="button"
                    className={`${button.pill} ${sync.button}`}
                    disabled={inputMode === "busy" || inputMode === "replace"}
                    onClick={enterSyncMode}
                  >
                    {inputMode === "resume" || (hasStamped && manual?.lines.length === syncDraft.lines.length) ? "이어서 맞추기" : "싱크 맞추기"}
                  </button>
                </div>
              </div>
            )}
          </>
        )}
      </div>

      <div
        role="tabpanel"
        id={`${tabsId}-history-panel`}
        aria-labelledby={`${tabsId}-history`}
        className={styles.panel}
        data-enter={enter}
        hidden={tab !== "history"}
      >
        {seen.history ? <HistoryPicker videoId={song.videoId} selected={selectedHistory} onSelect={setSelectedHistory} /> : null}
      </div>

      <DialogFooter
        key={`${tab}:${syncMode}:${selectedCandidate ? candidateKey(selectedCandidate) : ""}:${selectedHistory}`}
        error={(tab === "manual" ? fileError ?? parseError : null) ?? saveError}
        saving={saving}
        disabled={!ready || (tab === "manual" && (reading || replacement !== null))}
        onSave={save}
        label={restoring ? "복원" : "저장"}
        savingLabel={restoring ? "복원 중…" : "저장 중…"}
        confirm={confirm}
        unsaved={manualDirty ? "저장하지 않은 가사가 있습니다." : undefined}
      />
    </>
  );
}

type PickerProps = {
  song: Song;
  durationSec: number;
  selected: LyricsCandidate | null;
  onSelect: (candidate: LyricsCandidate | null) => void;
};

/** LRCLIB · NetEase · QQ Music 등 외부 가사 소스를 한 번에 병렬 검색한다. */
function LyricsSearchPicker({ song, durationSec, selected, onSelect }: PickerProps) {
  const [query, setQuery] = useState(() => defaultQuery(song));
  const [providerFilter, setProviderFilter] = useState<LyricsProviderFilter>("all");
  const [candidates, setCandidates] = useState<LyricsCandidate[] | null>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const reqIdRef = useRef(0);

  const fetchCandidates = (search: LyricsSearch, signal?: AbortSignal) => {
    const id = ++reqIdRef.current;
    void api.searchLyrics(search).then(
      (found) => {
        if (signal?.aborted || reqIdRef.current !== id) return;
        setCandidates(found);
        setError(null);
        setLoading(false);
        onSelect(null);
      },
      (caught: unknown) => {
        if (signal?.aborted || reqIdRef.current !== id) return;
        setError(caught instanceof Error ? caught.message : "가사를 검색할 수 없습니다. 잠시 후 다시 시도해 주세요.");
        setCandidates([]);
        setLoading(false);
        onSelect(null);
      },
    );
  };

  useEffect(() => {
    const controller = new AbortController();
    const { track, artist } = trackQuery(song);
    fetchCandidates({ track, artist, provider: "all", videoId: song.videoId }, controller.signal);
    return () => controller.abort();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const filtered = useMemo(() => {
    if (!candidates) return null;
    const base =
      providerFilter === "all"
        ? candidates
        : candidates.filter((c) => c.provider === providerFilter);
    return sortCandidates(base, durationSec);
  }, [candidates, providerFilter, durationSec]);

  const counts = useMemo(() => {
    const map: Record<LyricsProviderFilter, number> = { all: 0, lrclib: 0, netease: 0, qqmusic: 0 };
    if (!candidates) return map;
    map.all = candidates.length;
    for (const c of candidates) {
      if (c.provider === "lrclib") map.lrclib += 1;
      else if (c.provider === "netease") map.netease += 1;
      else if (c.provider === "qqmusic") map.qqmusic += 1;
    }
    return map;
  }, [candidates]);

  const onSubmit = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const trimmed = query.trim();
    if (!trimmed) return;
    setLoading(true);
    fetchCandidates({ q: trimmed, provider: "all", videoId: song.videoId });
  };

  const selectedKey = selected ? candidateKey(selected) : null;

  return (
    <>
      <form className={`${styles.searchForm} ${group.group}`} role="search" onSubmit={onSubmit}>
        <input
          className={styles.searchInput}
          value={query}
          onChange={(event) => setQuery(event.target.value)}
          aria-label="가사 검색어"
          placeholder="제목, 아티스트로 검색"
          enterKeyHint="search"
        />
        <button type="submit" className={button.pill} disabled={loading || !query.trim()}>
          검색
        </button>
      </form>

      <div className={styles.filterRow} role="group" aria-label="가사 출처 필터">
        {PROVIDER_FILTERS.map(([value, label]) => {
          const count = counts[value];
          const active = providerFilter === value;
          return (
            <button
              key={value}
              type="button"
              className={styles.filterChip}
              aria-pressed={active}
              onClick={() => {
                setProviderFilter(value);
                if (selected && value !== "all" && selected.provider !== value) onSelect(null);
              }}
            >
              <span>{label}</span>
              {candidates !== null && count > 0 ? <span className={styles.filterCount}>{count}</span> : null}
            </button>
          );
        })}
      </div>

      <DialogList aria-busy={loading}>
        {loading && candidates === null ? (
          <CandidateSkeletons />
        ) : error ? (
          <p className={styles.message}>{error}</p>
        ) : filtered && filtered.length === 0 ? (
          <p className={styles.message}>가사를 찾을 수 없습니다. 검색어를 바꾸거나 직접 입력해 주세요.</p>
        ) : (
          <div role="radiogroup" aria-label="검색 결과" className={styles.candidates} data-stale={loading || undefined}>
            {filtered?.map((candidate) => {
              const key = candidateKey(candidate);
              return (
                <CandidateOption
                  key={key}
                  candidate={candidate}
                  durationSec={durationSec}
                  checked={key === selectedKey}
                  onSelect={onSelect}
                />
              );
            })}
          </div>
        )}
      </DialogList>
    </>
  );
}

const CandidateOption = memo(function CandidateOption({
  candidate,
  durationSec,
  checked,
  onSelect,
}: {
  candidate: LyricsCandidate;
  durationSec: number;
  checked: boolean;
  onSelect: (candidate: LyricsCandidate) => void;
}) {
  const flow = useRowFlow();
  const hasDuration = durationSec > 0 && candidate.durationSec > 0;
  const diff = hasDuration ? Math.round(candidate.durationSec - durationSec) : null;
  const titleText = candidate.artistName
    ? `${candidate.trackName} - ${candidate.artistName}`
    : candidate.trackName;
  const meta = [
    candidate.albumName,
    candidate.durationSec > 0 ? formatTime(candidate.durationSec * 1000) : null,
    `${candidate.lineCount}줄`,
  ].filter(Boolean);
  return (
    <button
      type="button"
      role="radio"
      aria-checked={checked}
      className={styles.candidate}
      {...flow.handlers}
      onClick={() => onSelect(candidate)}
    >
      <span className={styles.candidateHead}>
        <span className={styles.candidateTitle}>
          <MarqueeText text={titleText} singleLine flowing={flow.flowing} />
        </span>
        <span className={styles.badge} data-provider={candidate.provider}>
          {SOURCE_LABELS[candidate.provider]}
        </span>
        {candidate.synced ? null : <span className={styles.badge}>싱크 없음</span>}
        {diff === null ? null : (
          <span className={styles.badge} data-match={Math.abs(diff) <= SAME_DURATION_SEC || undefined}>
            {Math.abs(diff) <= SAME_DURATION_SEC ? "길이 일치" : `${diff > 0 ? "+" : "−"}${Math.abs(diff)}초`}
          </span>
        )}
      </span>
      <span className={styles.candidateMeta}>{meta.join("\u2002")}</span>
      <PreviewLines lines={candidate.preview} synced={candidate.synced} />
    </button>
  );
});

const PreviewLines = memo(function PreviewLines({ lines, synced }: { lines: readonly LyricLine[]; synced: boolean }) {
  return (
    <span className={styles.preview}>
      {lines.map((line, index) => (
        <span key={index} className={styles.previewLine} data-plain={!synced || undefined}>
          {synced ? <span className={styles.previewTime}>{formatTime(line.startMs)}</span> : null}
          <span>
            {line.text}
            {line.translation ? <span className={styles.previewTranslation}>{line.translation}</span> : null}
          </span>
        </span>
      ))}
    </span>
  );
});

type HistoryPickerProps = {
  videoId: string;
  selected: number | null;
  onSelect: (id: number) => void;
};

function HistoryPicker({ videoId, selected, onSelect }: HistoryPickerProps) {
  const [entries, setEntries] = useState<LyricsHistoryEntry[] | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    const controller = new AbortController();
    void (async () => {
      try {
        const found = await api.lyricsHistory(videoId);
        if (!controller.signal.aborted) setEntries(found);
      } catch (caught) {
        if (controller.signal.aborted) return;
        setError(caught instanceof Error ? caught.message : "버전 기록을 불러올 수 없습니다.");
      }
    })();
    return () => controller.abort();
  }, [videoId]);

  return (
    <DialogList aria-busy={entries === null && error === null}>
      {error ? (
        <p className={styles.message}>{error}</p>
      ) : entries === null ? (
        <CandidateSkeletons />
      ) : entries.length === 0 ? (
        <p className={styles.message}>버전 기록이 없습니다.</p>
      ) : (
        <div role="radiogroup" aria-label="버전 기록" className={styles.candidates}>
          {entries.map((entry) => (
            <button
              key={entry.id}
              type="button"
              role="radio"
              aria-checked={entry.id === selected}
              className={styles.candidate}
              onClick={() => onSelect(entry.id)}
            >
              <span className={styles.candidateHead}>
                <span className={styles.candidateTitle}>{SAVED_AT.format(new Date(entry.savedAt))}에 저장됨</span>
              </span>
              <span className={styles.candidateMeta}>
                {[
                  SOURCE_LABELS[entry.source],
                  entry.synced ? null : "싱크 없음",
                  `${entry.lineCount}줄`,
                  entry.translatedCount > 0 ? `번역 ${entry.translatedCount}줄` : "번역 없음",
                ]
                  .filter(Boolean)
                  .join("\u2002")}
              </span>
              <PreviewLines lines={entry.preview} synced={entry.synced} />
            </button>
          ))}
        </div>
      )}
    </DialogList>
  );
}

function CandidateSkeletons() {
  return (
    <div className={styles.candidates} aria-hidden="true">
      {[0, 1, 2].map((index) => (
        <div key={index} className={styles.candidateSkeleton}>
          {["55%", "35%", "80%", "70%", "75%", "60%"].map((width, line) => (
            <span
              key={line}
              className={line === 0 ? `${skeleton.block} ${styles.skeleton}` : `${skeleton.block} ${skeleton.subtle} ${styles.skeleton}`}
              style={{ width }}
            />
          ))}
        </div>
      ))}
    </div>
  );
}

function trackQuery(song: Song): { track: string; artist: string } {
  const track = song.title.replace(/\s*[([](?:feat|ft)\.?[^)\]]*[)\]]/gi, "").trim() || song.title;
  const artist = song.artists[0] ?? song.artist;
  return { track, artist };
}

function defaultQuery(song: Song): string {
  const { track, artist } = trackQuery(song);
  return `${track} ${artist}`;
}

/**
 * 싱크 가사가 먼저 오고, YouTube Music 공식 싱크 매칭이 최상단에 놓인다.
 * 길이 정보가 있는 후보는 영상 길이와의 오차가 작을수록 위로, 길이 없는 후보(QQ Music)는 3초 오차급으로 균형 배치한다.
 */
function sortCandidates(candidates: LyricsCandidate[], durationSec: number): LyricsCandidate[] {
  const score = (c: LyricsCandidate) => {
    if (c.provider === "ytmusic") return -1;
    if (durationSec <= 0) return 0;
    return c.durationSec > 0 ? Math.abs(c.durationSec - durationSec) : 3;
  };
  return candidates.toSorted((a, b) => Number(b.synced) - Number(a.synced) || score(a) - score(b));
}

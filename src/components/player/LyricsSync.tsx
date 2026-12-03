import { memo, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type Dispatch, type PointerEvent, type SetStateAction } from "react";
import button from "@/components/Button.module.css";
import group from "@/components/ButtonGroup.module.css";
import { DialogList } from "@/components/Dialog";
import { PauseIcon, PlayIcon } from "@/components/icons";
import { carryTranslations, formatStamp, plainLyricLines, readLyricsText } from "@/lib/lyrics";
import { prefersReducedMotion } from "@/lib/motion";
import type { LyricLine, Song } from "@/lib/song";
import { useNowPlaying } from "./nowPlayingContext";
import type { Clock } from "./usePlaybackClock";
import type { Player } from "./usePlayer";
import dialog from "./LyricsDialog.module.css";
import styles from "./LyricsSync.module.css";

/** 시각의 단위(ms). LRC는 100분의 1초까지 적는다. 줄마다 시작 시각이 이만큼은 달라야 한다(lib/lyrics의 formatLrc). */
const STEP_MS = 10;
/** 찍은 시각을 한 번에 당기거나 미루는 양 */
const NUDGE_MS = 100;
/** ←·→ 키로 재생 위치를 옮기는 양 */
const SEEK_MS = 3000;

export type SyncLine = {
  text: string;
  /** 저장된 가사에서 물려받은 번역 */
  translation?: string;
  /** 줄이 시작되는 시각. 아직 찍지 않았으면 null */
  startMs: number | null;
  /** 줄이 끝나고 간주가 시작되는 시각. 표시하지 않았으면 null */
  endMs: number | null;
};

/** 직접 입력 탭의 싱크 맞추기 상태에서 쥐고 있는 줄·커서 상태. */
export type SyncDraft = {
  lines: SyncLine[];
  /** 다음에 시각을 찍을 줄. 끝까지 찍었으면 줄 수와 같다. */
  cursor: number;
};

export const EMPTY_SYNC_DRAFT: SyncDraft = { lines: [], cursor: 0 };

/**
 * 직접 입력 텍스트에서 싱크 맞추기 초안을 만든다.
 * - 입력이 이미 LRC(시각 포함)면 기존 시각·간주를 그대로 살려 필요한 줄만 다시 찍거나 미세 조정할 수 있다.
 * - 시간 없는 텍스트인데 이전 초안과 줄 수가 같으면(오타만 고친 경우) 기존에 찍어 둔 시각을 그대로 유지한다.
 */
export function buildSyncDraft(text: string, song: Song, previous?: SyncDraft): SyncDraft {
  const parsed = readLyricsText(text);
  if (parsed.synced && parsed.lines.length > 0) {
    const carried = carryTranslations(song.lines, parsed.lines).lines;
    const lines: SyncLine[] = carried.map((line) => ({
      text: line.text,
      startMs: line.startMs,
      endMs: line.endMs ?? null,
      ...(line.translation ? { translation: line.translation } : null),
    }));
    return { lines, cursor: 0 };
  }

  const texts = plainLyricLines(text);
  if (texts.length === 0) return EMPTY_SYNC_DRAFT;
  const carried = carryTranslations(
    song.lines,
    texts.map((lineText) => ({ startMs: 0, text: lineText })),
  ).lines;
  const keep = previous !== undefined && texts.length === previous.lines.length;
  const lines = texts.map((lineText, index): SyncLine => {
    const { translation } = carried[index];
    const { startMs, endMs } = keep ? previous.lines[index] : { startMs: null, endMs: null };
    return { text: lineText, startMs, endMs, ...(translation ? { translation } : null) };
  });
  const next = lines.findIndex((line) => line.startMs === null);
  return { lines, cursor: next < 0 ? lines.length : next };
}

/** 모든 줄에 시각을 찍었으면 그 가사, 아니면 null */
export function syncedLines(draft: SyncDraft): LyricLine[] | null {
  if (draft.lines.length === 0) return null;
  const lines: LyricLine[] = [];
  for (const { text, translation, startMs, endMs } of draft.lines) {
    if (startMs === null) return null;
    lines.push({ startMs, text, ...(translation ? { translation } : null), ...(endMs === null ? null : { endMs }) });
  }
  return lines;
}

function snap(ms: number): number {
  return Math.max(0, Math.round(ms / STEP_MS) * STEP_MS);
}

/** index 줄보다 앞(step -1)·뒤(step 1)에서 가장 가까운 찍힌 시작 시각 */
function nearestStart(lines: readonly SyncLine[], index: number, step: 1 | -1): number | null {
  for (let at = index + step; at >= 0 && at < lines.length; at += step) {
    const { startMs } = lines[at];
    if (startMs !== null) return startMs;
  }
  return null;
}

/** 지금 줄의 시작을 ms로 찍고 다음 줄로 간다. 앞줄보다 이르게는 찍히지 않는다. */
function stamped(draft: SyncDraft, ms: number): SyncDraft {
  const { lines, cursor } = draft;
  if (cursor >= lines.length) return draft;
  const before = nearestStart(lines, cursor, -1);
  const at = Math.max(snap(ms), before === null ? 0 : before + STEP_MS);
  return {
    ...draft,
    cursor: cursor + 1,
    lines: lines.map((line, index) => {
      if (index === cursor) return { ...line, startMs: at, endMs: null };
      if (index > cursor && line.startMs !== null && line.startMs <= at) return { ...line, startMs: null, endMs: null };
      if (index < cursor && line.endMs !== null && line.endMs > at) return { ...line, endMs: null };
      return line;
    }),
  };
}

/** 방금 찍은 줄(지금 줄의 앞줄)이 ms에 끝난다고 적는다. 그 뒤로 다음 줄까지가 간주로 보인다. */
function ended(draft: SyncDraft, ms: number): SyncDraft {
  const { lines, cursor } = draft;
  const start = lines[cursor - 1]?.startMs ?? null;
  if (start === null) return draft;
  const at = Math.max(snap(ms), start + STEP_MS);
  const after = nearestStart(lines, cursor - 1, 1);
  if (after !== null && at > after) return draft;
  return { ...draft, lines: lines.map((line, index) => (index === cursor - 1 ? { ...line, endMs: at } : line)) };
}

/** 마지막으로 한 일을 되돌린다: 앞줄에 적은 간주가 있으면 그것을, 없으면 앞줄의 시각을 지우고 그 줄로 돌아간다. */
function undone(draft: SyncDraft): SyncDraft {
  const { lines, cursor } = draft;
  const target = cursor - 1;
  if (target < 0) return draft;
  if (lines[target].endMs !== null) {
    return { ...draft, lines: lines.map((line, index) => (index === target ? { ...line, endMs: null } : line)) };
  }
  return {
    ...draft,
    cursor: target,
    lines: lines.map((line, index) => (index === target ? { ...line, startMs: null } : line)),
  };
}

/** 시각을 당기거나 미룰 줄: 지금 줄에 시각이 있으면 그 줄, 없으면 방금 찍은 앞줄. 없으면 -1 */
function nudgeTarget({ lines, cursor }: SyncDraft): number {
  if (startOf(lines, cursor) !== null) return cursor;
  return startOf(lines, cursor - 1) !== null ? cursor - 1 : -1;
}

/** index 줄에 찍힌 시작 시각. 그런 줄이 없거나 찍지 않았으면 null */
function startOf(lines: readonly SyncLine[], index: number): number | null {
  return lines[index]?.startMs ?? null;
}

/** 그 줄의 시각을 delta만큼 옮긴다. 앞뒤 줄의 시각과 간주 표시를 넘지 않는다. */
function nudged(draft: SyncDraft, delta: number): SyncDraft {
  const { lines } = draft;
  const target = nudgeTarget(draft);
  const start = lines[target]?.startMs ?? null;
  if (start === null) return draft;
  const before = nearestStart(lines, target, -1);
  const after = nearestStart(lines, target, 1);
  const low = Math.max(before === null ? 0 : before + STEP_MS, lines[target - 1]?.endMs ?? 0);
  const high = Math.min(after === null ? Infinity : after - STEP_MS, (lines[target].endMs ?? Infinity) - STEP_MS);
  const at = Math.max(low, Math.min(start + delta, high));
  return { ...draft, lines: lines.map((line, index) => (index === target ? { ...line, startMs: at } : line)) };
}

type Action = "stamp" | "end" | "undo" | "up" | "down" | "back" | "forward" | "toggle";

const KEYS: Partial<Record<string, Action>> = {
  Space: "stamp",
  Enter: "end",
  NumpadEnter: "end",
  Backspace: "undo",
  ArrowUp: "up",
  ArrowDown: "down",
  ArrowLeft: "back",
  ArrowRight: "forward",
  KeyK: "toggle",
};
const REPEATABLE: Partial<Record<Action, true>> = { up: true, down: true, back: true, forward: true };

function keepFocus(event: PointerEvent<HTMLButtonElement>): void {
  event.preventDefault();
}

type Props = {
  /** 가사를 맞추는 곡(창이 붙든 곡) */
  song: Song;
  /** 그 곡이 지금 재생 엔진에 있는 곡인지. 다음 곡으로 넘어갔으면 시각을 찍을 수 없다. */
  live: boolean;
  /** 이 칸이 보이는지(직접 입력 탭 + 싱크 모드). 보일 때만 키를 받는다. */
  active: boolean;
  player: Player;
  clock: Clock;
  draft: SyncDraft;
  onChange: Dispatch<SetStateAction<SyncDraft>>;
  /** 가사 수정 버튼 클릭 시 직접 입력 텍스트 화면으로 돌아간다. */
  onEditText: () => void;
};

/**
 * 직접 입력 탭 안의 싱크 맞추기 화면. 곡을 들으며 줄이 시작될 때마다 Space로 시각을 찍고,
 * "가사 수정"으로 언제든 텍스트 입력 화면으로 돌아갈 수 있다.
 */
export function LyricsSync({ song, live, active, player, clock, draft, onChange, onEditText }: Props) {
  const { playInQueue } = useNowPlaying();
  const { readMs, seek, togglePlay } = player;
  const { lines, cursor } = draft;
  const panelRef = useRef<HTMLDivElement>(null);
  const listRef = useRef<HTMLDivElement>(null);
  const tapRef = useRef<HTMLButtonElement>(null);
  const clockRef = useRef<HTMLSpanElement>(null);
  const paintRef = useRef<((ms: number) => void) | null>(null);
  const [sounding, setSounding] = useState(-1);

  const stampedLines = useMemo(() => {
    const result: { index: number; startMs: number }[] = [];
    for (let index = 0; index < lines.length; index += 1) {
      const startMs = lines[index].startMs;
      if (startMs !== null) result.push({ index, startMs });
    }
    return result;
  }, [lines]);
  const stampedCount = stampedLines.length;
  const nudgeIndex = nudgeTarget(draft);

  const jump = useCallback(
    (ms: number) => {
      seek(ms);
      paintRef.current?.(readMs());
    },
    [seek, readMs],
  );

  const handleSelectRow = useCallback(
    (index: number, startMs: number | null) => {
      onChange((current) => ({ ...current, cursor: index }));
      if (live && startMs !== null) jump(startMs);
    },
    [onChange, live, jump],
  );

  const act = (action: Action) => {
    if (action === "up" || action === "down") {
      const step = action === "up" ? -1 : 1;
      onChange((current) => ({ ...current, cursor: Math.max(0, Math.min(current.cursor + step, current.lines.length)) }));
      return;
    }
    if (!live) return;
    const now = readMs();
    switch (action) {
      case "stamp":
        onChange((current) => stamped(current, now));
        break;
      case "end":
        onChange((current) => ended(current, now));
        break;
      case "undo": {
        const next = undone(draft);
        if (next === draft) return;
        onChange(undone);
        jump(next.cursor === cursor ? (next.lines[cursor - 1].startMs ?? 0) : (nearestStart(next.lines, next.cursor, -1) ?? 0));
        break;
      }
      case "back":
        jump(now - SEEK_MS);
        break;
      case "forward":
        jump(now + SEEK_MS);
        break;
      case "toggle":
        togglePlay();
        break;
    }
  };

  const nudge = (delta: number) => {
    const next = nudged(draft, delta);
    if (next === draft) return;
    onChange((current) => nudged(current, delta));
    if (live) jump(next.lines[nudgeIndex].startMs ?? 0);
  };

  const actRef = useRef(act);
  useLayoutEffect(() => {
    actRef.current = act;
  });

  useEffect(() => {
    const host = panelRef.current?.closest("dialog");
    if (!active || !host) return;
    const actionOf = (event: KeyboardEvent): Action | null => {
      if (event.altKey || event.ctrlKey || event.metaKey || event.isComposing) return null;
      const target = event.target;
      if (!(target instanceof Element) || (target !== document.body && !host.contains(target))) return null;
      if (target.closest("input, textarea, select, [contenteditable]")) return null;
      const action = KEYS[event.code] ?? null;
      const presses = action === "stamp" || action === "end";
      if (presses && target !== tapRef.current && target.closest("button, a")) return null;
      return action;
    };
    const onKeyDown = (event: KeyboardEvent) => {
      const action = actionOf(event);
      if (!action) return;
      event.preventDefault();
      if (!event.repeat || REPEATABLE[action]) actRef.current(action);
    };
    const onKeyUp = (event: KeyboardEvent) => {
      if (actionOf(event)) event.preventDefault();
    };
    document.addEventListener("keydown", onKeyDown, true);
    document.addEventListener("keyup", onKeyUp, true);
    return () => {
      document.removeEventListener("keydown", onKeyDown, true);
      document.removeEventListener("keyup", onKeyUp, true);
    };
  }, [active]);

  useEffect(() => {
    if (active) tapRef.current?.focus({ preventScroll: true });
  }, [active]);

  useEffect(() => {
    if (!active) return;
    const row = listRef.current?.querySelector("[data-cursor]");
    const smooth = !prefersReducedMotion();
    row?.scrollIntoView({ block: "center", behavior: smooth ? "smooth" : "auto" });
  }, [active, cursor]);

  useEffect(() => {
    if (!active || !live) return;
    let lastStamp = "";
    let lastFound = -2;
    const paint = (ms: number) => {
      const stamp = formatStamp(ms);
      if (stamp !== lastStamp) {
        lastStamp = stamp;
        if (clockRef.current) clockRef.current.textContent = stamp;
      }
      let lo = 0;
      let hi = stampedLines.length - 1;
      let found = -1;
      while (lo <= hi) {
        const mid = (lo + hi) >> 1;
        if (stampedLines[mid].startMs <= ms) {
          found = stampedLines[mid].index;
          lo = mid + 1;
        } else {
          hi = mid - 1;
        }
      }
      if (found !== lastFound) {
        lastFound = found;
        setSounding(found);
      }
    };
    paintRef.current = paint;
    const unsubscribe = clock.subscribeFrame(paint);
    paint(readMs());
    return () => {
      paintRef.current = null;
      unsubscribe();
    };
  }, [clock, readMs, active, live, stampedLines]);

  const done = cursor >= lines.length;
  return (
    <div ref={panelRef} className={styles.root}>
      {live ? (
        <p className={dialog.hint}>
          Space 다음 줄 · Enter 간주 · Backspace 되돌리기 · ↑↓ 줄 이동 · ←→ 3초 · K 재생/일시정지
        </p>
      ) : (
        <p className={dialog.hint} role="status">
          다른 곡이 재생되고 있습니다.{" "}
          <button type="button" className={styles.link} onClick={() => playInQueue(song.videoId, song)}>
            이 곡 재생
          </button>
        </p>
      )}
      <div className={styles.bar}>
        <div className={group.group}>
          <button
            type="button"
            className={`${button.pill} ${styles.button} ${styles.icon}`}
            aria-label={player.playing ? "일시정지" : "재생"}
            data-tooltip=""
            data-shortcut="K"
            aria-disabled={!live || undefined}
            onPointerDown={keepFocus}
            onClick={() => act("toggle")}
          >
            {player.playing ? <PauseIcon /> : <PlayIcon />}
          </button>
          <button type="button" className={`${button.pill} ${styles.button}`} disabled={!live} onPointerDown={keepFocus} onClick={() => act("back")}>
            −3초
          </button>
          <button type="button" className={`${button.pill} ${styles.button}`} disabled={!live} onPointerDown={keepFocus} onClick={() => act("forward")}>
            +3초
          </button>
        </div>
        <span ref={clockRef} className={styles.clock}>
          {live ? formatStamp(readMs()) : "–:––.––"}
        </span>
        <p className={styles.count}>
          {stampedCount}/{lines.length}줄
        </p>
        <button type="button" className={`${button.pill} ${styles.button}`} onClick={onEditText}>
          가사 수정
        </button>
      </div>

      <DialogList ref={listRef}>
        <ol className={styles.lines}>
          {lines.map((line, index) => (
            <SyncRow
              key={index}
              index={index}
              line={line}
              isCursor={index === cursor}
              isSounding={live && index === sounding}
              onSelect={handleSelectRow}
            />
          ))}
        </ol>
      </DialogList>

      <div className={`${styles.keys} ${group.group}`}>
        <button
          type="button"
          className={`${button.pill} ${styles.button}`}
          disabled={!live || cursor === 0}
          onPointerDown={keepFocus}
          onClick={() => act("undo")}
        >
          되돌리기
        </button>
        <button
          type="button"
          className={`${button.pill} ${styles.button}`}
          disabled={!live || startOf(lines, cursor - 1) === null}
          onPointerDown={keepFocus}
          onClick={() => act("end")}
        >
          간주
        </button>
        <button
          type="button"
          className={`${button.pill} ${styles.button}`}
          aria-label="시각을 0.1초 당기기"
          disabled={nudgeIndex < 0}
          onPointerDown={keepFocus}
          onClick={() => nudge(-NUDGE_MS)}
        >
          −0.1초
        </button>
        <button
          type="button"
          className={`${button.pill} ${styles.button}`}
          aria-label="시각을 0.1초 미루기"
          disabled={nudgeIndex < 0}
          onPointerDown={keepFocus}
          onClick={() => nudge(NUDGE_MS)}
        >
          +0.1초
        </button>
        <button
          ref={tapRef}
          type="button"
          className={`${button.pill} ${styles.button} ${styles.tap}`}
          aria-disabled={!live || done}
          onClick={() => act("stamp")}
        >
          {done ? "모든 줄을 맞췄습니다" : "다음 줄 시작"}
        </button>
      </div>
    </div>
  );
}

const SyncRow = memo(function SyncRow({
  index,
  line,
  isCursor,
  isSounding,
  onSelect,
}: {
  index: number;
  line: SyncLine;
  isCursor: boolean;
  isSounding: boolean;
  onSelect: (index: number, startMs: number | null) => void;
}) {
  return (
    <li className={styles.item}>
      <button
        type="button"
        className={styles.line}
        aria-current={isCursor || undefined}
        data-cursor={isCursor || undefined}
        data-stamped={line.startMs !== null || undefined}
        data-sounding={isSounding || undefined}
        onPointerDown={keepFocus}
        onClick={() => onSelect(index, line.startMs)}
      >
        <span className={styles.stamp}>{line.startMs === null ? "–:––.––" : formatStamp(line.startMs)}</span>
        <span className={styles.words}>
          {line.text}
          {line.translation ? <span className={styles.sub}>{line.translation}</span> : null}
          {line.endMs === null ? null : <span className={styles.sub}>{formatStamp(line.endMs)}부터 간주</span>}
        </span>
      </button>
    </li>
  );
});

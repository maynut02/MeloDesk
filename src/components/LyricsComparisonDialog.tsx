import { useEffect, useMemo, useState } from "react";
import { api, apiErrorMessage } from "@/lib/api";
import { formatStamp, formatTime } from "@/lib/lyrics";
import { compareLyrics, indexLyrics, isChanged, type ComparisonIndex, type ComparisonRow, type LyricsPair } from "@/lib/lyricsComparison";
import button from "./Button.module.css";
import group from "./ButtonGroup.module.css";
import { Dialog } from "./Dialog";
import { CheckIcon } from "./icons";
import { LyricsPager, LYRICS_PAGE_SIZE } from "./LyricsPager";
import styles from "./LyricsComparisonDialog.module.css";

type Props = {
  token: string;
  videoId: string;
  title: string;
  selected: boolean;
  onChoose: (useBackup: boolean) => void;
  onClose: () => void;
};

type Load =
  | { state: "loading" }
  | { state: "comparing"; percent: number }
  | { state: "ready"; pair: LyricsPair; index: ComparisonIndex }
  | { state: "failed"; error: string };

function needsWorker({ current, backup }: LyricsPair) {
  // 보통 길이(최대 256 × 256칸)는 작업자를 띄우거나 진행 표시를 기다리지 않는다.
  if (current.lines.length + backup.lines.length > 512) return true;
  let characters = 0;
  for (const lines of [current.lines, backup.lines]) {
    for (const line of lines) {
      characters += line.text.length + (line.translation?.length ?? 0);
      if (characters > 64 * 1024) return true;
    }
  }
  return false;
}

function stamp(ms: number) {
  return ms % 10 === 0 ? formatStamp(ms) : `${formatTime(ms)}.${String(ms % 1000).padStart(3, "0")}`;
}

function Cell({ row, side, synced }: {
  row: ComparisonRow;
  side: keyof LyricsPair;
  synced: boolean;
}) {
  const line = row[side];
  if (!line) return <td className={styles.missing} aria-label="가사 없음">—</td>;
  return (
    <td>
      {(synced || line.startMs !== 0 || line.endMs !== undefined) && (
        <span className={styles.time} data-diff={row.timing || undefined}>
          {stamp(line.startMs)}{line.endMs !== undefined && ` – ${stamp(line.endMs)}`}
        </span>
      )}
      {line.stanza && <span className={styles.break} data-diff={row.stanza || undefined}>새 연</span>}
      <span data-diff={row.text || undefined}>{line.text || "간주"}</span>
      {line.translation !== undefined && (
        <span className={styles.translation} data-diff={row.translation || undefined}>{line.translation || "—"}</span>
      )}
    </td>
  );
}

function Comparison({ current, backup, index, selected, onChoose }: LyricsPair & Pick<Props, "selected" | "onChoose"> & {
  index: ComparisonIndex;
}) {
  const [onlyChanges, setOnlyChanges] = useState(true);
  const [page, setPage] = useState(0);
  const rows = useMemo(() => compareLyrics(current, backup, {
    index, onlyChanges, offset: page * LYRICS_PAGE_SIZE, limit: LYRICS_PAGE_SIZE,
  }), [current, backup, index, onlyChanges, page]);
  const count = onlyChanges ? index.changed.length : index.current.length;
  const showFilter = index.changed.length < index.current.length;
  return (
    <>
      <div className={styles.scroller} key={`${onlyChanges}:${page}`} tabIndex={0} role="region" aria-label="가사 비교">
        <table className={styles.table}>
          <thead>
            <tr>
              <th scope="col">현재 가사{!current.synced && <span>싱크 없음</span>}</th>
              <th scope="col">백업 가사{!backup.synced && <span>싱크 없음</span>}</th>
            </tr>
          </thead>
          <tbody>
            {rows.map((row, i) => (
              <tr key={i} data-changed={isChanged(row) || undefined}>
                <Cell row={row} side="current" synced={current.synced} />
                <Cell row={row} side="backup" synced={backup.synced} />
              </tr>
            ))}
          </tbody>
        </table>
      </div>
      <LyricsPager page={page} count={count} onChange={setPage} />
      <footer className={styles.footer}>
        {showFilter && (
          <button type="button" className={`${button.pill} ${button.quiet} ${styles.filter}`}
            aria-pressed={onlyChanges} onClick={() => { setPage(0); setOnlyChanges(!onlyChanges); }}>
            {onlyChanges && <CheckIcon />}차이만 보기
          </button>
        )}
        <div className={group.group}>
          <button type="button" className={button.pill} onClick={() => onChoose(false)}>
            {!selected && <CheckIcon />}현재 유지
          </button>
          <button type="button" className={`${button.pill} ${button.primary}`} onClick={() => onChoose(true)}>
            {selected && <CheckIcon />}백업 선택
          </button>
        </div>
      </footer>
    </>
  );
}

function LoadComparison({ token, videoId, selected, onChoose }: Pick<Props, "token" | "videoId" | "selected" | "onChoose">) {
  const [load, setLoad] = useState<Load>({ state: "loading" });
  useEffect(() => {
    let active = true;
    let worker: Worker | undefined;
    const stop = () => {
      active = false;
      worker?.terminate();
      worker = undefined;
    };
    const fail = () => {
      if (!active) return;
      stop();
      setLoad({ state: "failed", error: "가사를 비교하지 못했습니다. 창을 닫고 다시 시도해 주세요." });
    };
    api.compareLyricsBackup(token, videoId).then((pair) => {
      if (!active) return;
      if (!needsWorker(pair)) {
        setLoad({ state: "ready", pair, index: indexLyrics(pair.current, pair.backup) });
        return;
      }
      setLoad({ state: "comparing", percent: 0 });
      worker = new Worker(new URL("../lib/lyricsComparison.worker.ts", import.meta.url), { type: "module" });
      worker.onerror = worker.onmessageerror = fail;
      worker.onmessage = ({ data }: MessageEvent<number | ComparisonIndex>) => {
        if (!active) return;
        if (typeof data === "number") {
          setLoad({ state: "comparing", percent: data });
          return;
        }
        stop();
        setLoad({ state: "ready", pair, index: data });
      };
      worker.postMessage(pair);
    }, (reason) => {
      if (active) setLoad({ state: "failed", error: apiErrorMessage(reason, "가사를 불러오지 못했습니다.") });
    }).catch(fail);
    return stop;
  }, [token, videoId]);

  if (load.state === "failed") return <p role="alert">{load.error}</p>;
  if (load.state === "loading") return <p role="status">가사 불러오는 중…</p>;
  if (load.state === "comparing") return <p role="status">가사 비교 중…{load.percent > 0 && ` ${load.percent}%`}</p>;
  return <Comparison {...load.pair} index={load.index} selected={selected} onChoose={onChoose} />;
}

export function LyricsComparisonDialog({ token, videoId, title, selected, onChoose, onClose }: Props) {
  const [open, setOpen] = useState(true);
  return (
    <Dialog open={open} wide="fit" title={title} label={`${title} 가사 비교`} onClose={onClose}>
      <LoadComparison key={`${token}:${videoId}`} token={token} videoId={videoId} selected={selected}
        onChoose={(useBackup) => {
          onChoose(useBackup);
          setOpen(false);
        }} />
    </Dialog>
  );
}

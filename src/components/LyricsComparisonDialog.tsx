import { useEffect, useMemo, useState } from "react";
import { api, apiErrorMessage } from "@/lib/api";
import { formatStamp, formatTime } from "@/lib/lyrics";
import { compareLyrics, isChanged, type ComparisonRow } from "@/lib/lyricsComparison";
import type { Lyrics } from "@/lib/song";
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

type Pair = { current: Lyrics; backup: Lyrics };

function stamp(ms: number) {
  return ms % 10 === 0 ? formatStamp(ms) : `${formatTime(ms)}.${String(ms % 1000).padStart(3, "0")}`;
}

function Cell({ row, side, synced }: {
  row: ComparisonRow;
  side: keyof Pair;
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

function Comparison({ current, backup, selected, choose }: Pair & {
  selected: boolean;
  choose: (useBackup: boolean) => void;
}) {
  const rows = useMemo(() => compareLyrics(current, backup), [current, backup]);
  const [onlyChanges, setOnlyChanges] = useState(true);
  const [page, setPage] = useState(0);
  const changed = useMemo(() => rows.filter(isChanged), [rows]);
  const visible = onlyChanges ? changed : rows;
  const showFilter = changed.length < rows.length;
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
            {visible.slice(page * LYRICS_PAGE_SIZE, (page + 1) * LYRICS_PAGE_SIZE).map((row, i) => (
              <tr key={i} data-changed={isChanged(row) || undefined}>
                <Cell row={row} side="current" synced={current.synced} />
                <Cell row={row} side="backup" synced={backup.synced} />
              </tr>
            ))}
          </tbody>
        </table>
      </div>
      <LyricsPager page={page} count={visible.length} onChange={setPage} />
      <footer className={styles.footer}>
        {showFilter && (
          <button type="button" className={`${button.pill} ${button.quiet} ${styles.filter}`}
            aria-pressed={onlyChanges} onClick={() => { setPage(0); setOnlyChanges(!onlyChanges); }}>
            {onlyChanges && <CheckIcon />}차이만 보기
          </button>
        )}
        <div className={group.group}>
          <button type="button" className={button.pill} onClick={() => choose(false)}>
            {!selected && <CheckIcon />}현재 유지
          </button>
          <button type="button" className={`${button.pill} ${button.primary}`} onClick={() => choose(true)}>
            {selected && <CheckIcon />}백업 선택
          </button>
        </div>
      </footer>
    </>
  );
}

export function LyricsComparisonDialog({ token, videoId, title, selected, onChoose, onClose }: Props) {
  const [open, setOpen] = useState(true);
  const [pair, setPair] = useState<Pair | null>(null);
  const [error, setError] = useState("");
  useEffect(() => {
    let active = true;
    api.compareLyricsBackup(token, videoId).then(
      (result) => { if (active) setPair(result); },
      (reason) => { if (active) setError(apiErrorMessage(reason, "가사를 불러오지 못했습니다.")); },
    );
    return () => { active = false; };
  }, [token, videoId]);

  return (
    <Dialog open={open} wide="fit" title={title} label={`${title} 가사 비교`} onClose={onClose}>
      {pair ? (
        <Comparison {...pair} selected={selected} choose={(useBackup) => {
          onChoose(useBackup);
          setOpen(false);
        }} />
      ) : (
        <p role={error ? "alert" : "status"}>{error || "가사 불러오는 중…"}</p>
      )}
    </Dialog>
  );
}

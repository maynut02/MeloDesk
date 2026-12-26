import { useEffect, useRef, useState } from "react";
import { api, apiErrorMessage } from "@/lib/api";
import type { LyricsBackupPreview } from "@/lib/bridge";
import { markLyricsRestored } from "@/lib/lyricsPresence";
import { showToast } from "@/lib/toast";
import { Dialog, DialogFooter } from "./Dialog";
import button from "./Button.module.css";
import { CheckIcon } from "./icons";
import { LyricsComparisonDialog } from "./LyricsComparisonDialog";
import { LyricsPager, LYRICS_PAGE_SIZE } from "./LyricsPager";
import { useNowPlaying, useQueue } from "./player/nowPlayingContext";
import { useDialogMounted } from "./player/useSongWhileOpen";
import styles from "./LyricsRestoreDialog.module.css";

const listeners = new Set<(preview: LyricsBackupPreview) => void>();
let picking = false;

export async function openLyricsBackup() {
  if (picking) return;
  picking = true;
  try {
    const preview = await api.previewLyricsBackup();
    if (!preview) return;
    if (!preview.newSongs && !preview.duplicates.length) {
      void api.cancelLyricsBackup(preview.token).catch(() => {});
      showToast("가사가 모두 같습니다");
      return;
    }
    for (const listener of listeners) listener(preview);
  } catch (error) {
    showToast(apiErrorMessage(error, "백업을 열 수 없습니다."), "error");
  } finally {
    picking = false;
  }
}

export function LyricsRestoreDialog() {
  const [preview, setPreview] = useState<LyricsBackupPreview | null>(null);
  const [open, setOpen] = useState(false);
  const mounted = useDialogMounted(open);
  useEffect(() => {
    const show = (value: LyricsBackupPreview) => {
      setPreview(value);
      setOpen(true);
    };
    listeners.add(show);
    return () => { listeners.delete(show); };
  }, []);

  if (!mounted || !preview) return null;
  return (
    <Dialog open={open} title="백업 복원" onClose={() => {
      setOpen(false);
      void api.cancelLyricsBackup(preview.token).catch(() => {});
    }}>
      <RestoreForm key={preview.token} preview={preview} onDone={() => setOpen(false)} />
    </Dialog>
  );
}

type Duplicate = LyricsBackupPreview["duplicates"][number];

function DuplicateRow({ song, checked, disabled, onChange, onCompare }: {
  song: Duplicate;
  checked: boolean;
  disabled: boolean;
  onChange: () => void;
  onCompare: (title: string) => void;
}) {
  const row = useRef<HTMLDivElement>(null);
  const [meta, setMeta] = useState<{ title: string; artist: string } | null>(null);
  const { videoId, firstLine } = song;
  // Backups contain lyrics only. Look up titles as rows come into view.
  useEffect(() => {
    if (!row.current) return;
    let active = true;
    const observer = new IntersectionObserver(([entry]) => {
      if (!entry.isIntersecting || !active) return;
      observer.disconnect();
      void api.songPreview(videoId).then((result) => {
        if (active && result && result.title !== videoId) setMeta(result);
      }).catch(() => {});
    });
    observer.observe(row.current);
    return () => {
      active = false;
      observer.disconnect();
    };
  }, [videoId]);

  const title = meta?.title || firstLine || videoId;
  return (
    <div ref={row} className={styles.row}>
      <label className={styles.choice}>
        <input type="checkbox" checked={checked} onChange={onChange} disabled={disabled} />
        <CheckIcon className={styles.tick} />
        <span className={styles.song}>
          <span>{title}</span>
          <span className={styles.artist}>{meta?.artist || (firstLine || meta?.title ? videoId : "")}</span>
        </span>
      </label>
      <button
        type="button"
        className={`${button.pill} ${styles.compare}`}
        aria-label={`${title} 가사 비교`}
        disabled={disabled}
        onClick={() => onCompare(title)}
      >
        비교
      </button>
    </div>
  );
}

function RestoreForm({ preview, onDone }: { preview: LyricsBackupPreview; onDone: () => void }) {
  const { reload } = useNowPlaying();
  const queue = useQueue();
  const [selected, setSelected] = useState(() => new Set<string>());
  const [comparing, setComparing] = useState<{ videoId: string; title: string } | null>(null);
  const [saving, setSaving] = useState(false);
  const [page, setPage] = useState(0);
  const { newSongs, duplicates, token } = preview;
  const count = newSongs + selected.size;
  const allSelected = selected.size === duplicates.length;
  const toggle = (id: string) => {
    setSelected((current) => {
      const next = new Set(current);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  };
  const format = (n: number) => n.toLocaleString("ko-KR");

  const restore = async () => {
    if (saving) return;
    setSaving(true);
    try {
      const result = await api.applyLyricsBackup(token, [...selected]);
      markLyricsRestored(result.videoIds);
      const current = queue.tracks[queue.index];
      if (current && result.videoIds.includes(current.videoId)) reload(current.videoId);
      const replaced = result.videoIds.filter((id) => selected.has(id)).length;
      showToast(`가사 복원 완료: ${format(result.videoIds.length - replaced)}곡 추가, ${format(replaced)}곡 교체`, "success");
    } catch (error) {
      showToast(apiErrorMessage(error, "복원하지 못했습니다."), "error");
    } finally {
      onDone();
    }
  };

  return (
    <>
      {duplicates.length === 0 ? (
        <p className={styles.prompt}>{format(newSongs)}곡의 가사를 복원할까요?</p>
      ) : (
        <>
          <div className={styles.head}>
            <h3>덮어쓸 곡 <span aria-live="polite">{format(selected.size)}곡</span></h3>
            {duplicates.length > 1 && (
              <button
                className={`${button.pill} ${button.quiet} ${styles.selectAll}`}
                type="button"
                disabled={saving}
                onClick={() => setSelected(new Set(allSelected ? [] : duplicates.map((song) => song.videoId)))}
              >
                {allSelected ? "전체 해제" : "전체 선택"}
              </button>
            )}
          </div>
          <div key={page} role="group" aria-label="가사가 다른 곡" className={styles.list}>
            {duplicates.slice(page * LYRICS_PAGE_SIZE, (page + 1) * LYRICS_PAGE_SIZE).map((song) => (
              <DuplicateRow
                key={song.videoId}
                song={song}
                checked={selected.has(song.videoId)}
                disabled={saving}
                onChange={() => toggle(song.videoId)}
                onCompare={(title) => setComparing({ videoId: song.videoId, title })}
              />
            ))}
          </div>
          <LyricsPager page={page} count={duplicates.length} onChange={setPage} />
        </>
      )}
      <DialogFooter
        error={null}
        saving={saving}
        disabled={count === 0}
        status={duplicates.length && newSongs ? `새 가사 ${format(newSongs)}곡` : undefined}
        onSave={() => void restore()}
        label={duplicates.length && count ? `${format(count)}곡 복원` : "복원"}
        savingLabel="복원 중…"
      />
      {comparing && (
        <LyricsComparisonDialog
          token={token}
          videoId={comparing.videoId}
          title={comparing.title}
          selected={selected.has(comparing.videoId)}
          onChoose={(useBackup) => {
            if (selected.has(comparing.videoId) !== useBackup) toggle(comparing.videoId);
          }}
          onClose={() => setComparing(null)}
        />
      )}
    </>
  );
}

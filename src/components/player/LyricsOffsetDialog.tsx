import { memo, useEffect, useRef, useState } from "react";
import button from "@/components/Button.module.css";
import group from "@/components/ButtonGroup.module.css";
import { Dialog, DialogFooter } from "@/components/Dialog";
import { PauseIcon, PlayIcon } from "@/components/icons";
import { api } from "@/lib/api";
import { findLineIndex, MAX_SHIFT_MS, nextLyricCueMs } from "@/lib/lyrics";
import { markLyricsSaved } from "@/lib/lyricsPresence";
import type { Song } from "@/lib/song";
import { useNowPlaying } from "./nowPlayingContext";
import type { Clock } from "./usePlaybackClock";
import type { Player } from "./usePlayer";
import { useDialogMounted, useSongWhileOpen } from "./useSongWhileOpen";
import dialog from "./LyricsDialog.module.css";
import sync from "./LyricsSync.module.css";
import styles from "./LyricsOffsetDialog.module.css";

/** 버튼 하나가 한 번에 옮기는 양(ms). 음수는 가사를 당기고(빠르게) 양수는 미룬다(늦게). */
const STEPS: readonly number[] = [-500, -100, 100, 500];

type Props = {
  song: Song;
  /** 재생 엔진과 재생 시각. 조절한 가사가 노래와 맞는지 들으며 본다. */
  player: Player;
  clock: Clock;
  open: boolean;
  onClose: () => void;
};

/**
 * 싱크 조절 창. 시간이 붙은 가사 전체를 0.1초 단위로 당기거나 미룬다. LRCLIB 가사는 다른 음원(앨범, 뮤직비디오)에 맞춘 것이 많아
 * 영상과 일정하게 어긋나곤 한다. 조절한 만큼은 저장하기 전에도 이 창의 미리보기에 바로 보이고, 저장하면 조절하기 전 가사가 버전 기록에 남는다.
 */
export const LyricsOffsetDialog = memo(function LyricsOffsetDialog(props: Props) {
  const mounted = useDialogMounted(props.open);
  if (!mounted) return null;
  return <LyricsOffsetDialogBody {...props} />;
});

function LyricsOffsetDialogBody({ song: playing, player, clock, open, onClose }: Props) {
  const song = useSongWhileOpen(playing, open);
  return (
    <Dialog song={song} open={open} onClose={onClose} label="싱크 조절">
      <OffsetEditor
        song={song}
        live={song.videoId === playing.videoId}
        active={open}
        player={player}
        clock={clock}
        onSaved={onClose}
      />
    </Dialog>
  );
}

function seconds(ms: number): string {
  return (Math.abs(ms) / 1000).toFixed(1);
}

type EditorProps = Pick<Props, "song" | "player" | "clock"> & {
  /** 이 곡이 지금 재생 엔진에 있는 곡인지. 다음 곡으로 넘어갔으면 미리 볼 수 없다. */
  live: boolean;
  /** 창이 열려 있는지. 닫아도 이 편집기는 남아 있어, 닫힌 동안에는 재생 시각을 따라가지 않는다. */
  active: boolean;
  onSaved: () => void;
};

function OffsetEditor({ song, live, active, player, clock, onSaved }: EditorProps) {
  const { playInQueue, reload } = useNowPlaying();
  const { readMs } = player;
  // 저장 중에 창을 닫았다가 다시 열면 이 편집기는 새것으로 바뀐다. 늦게 끝난 옛 저장이 새 창을 닫지 않게 한다.
  const mountedRef = useRef(false);
  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);
  const { lines } = song;
  /** 가사를 늦추는 양(ms). 음수면 당긴다. */
  const [offsetMs, setOffsetMs] = useState(0);
  /** 조절한 가사로 볼 때 지금 재생 위치에서 불리는 줄. 첫 줄 전이면 -1이다. */
  const [index, setIndex] = useState(-1);
  const [saving, setSaving] = useState(false);
  const [saveError, setSaveError] = useState<string | null>(null);

  // 가사를 늦춘 만큼 재생 시각을 앞당겨 보면, 저장하지 않고도 조절한 가사의 줄을 찾을 수 있다.
  useEffect(() => {
    if (!live || !active) return;
    let lastIndex = -2;
    const paint = (ms: number) => {
      const next = findLineIndex(lines, ms - offsetMs);
      if (next !== lastIndex) {
        lastIndex = next;
        setIndex(next);
      }
    };
    const unsubscribe = clock.subscribeCue(
      (ms) => {
        const cue = nextLyricCueMs(lines, ms - offsetMs);
        return cue === null ? null : cue + offsetMs;
      },
      paint,
    );
    // 멈춰 있는 동안에는 시계가 알리지 않는다. 지금 위치로 한 번 그린다.
    paint(readMs());
    return unsubscribe;
  }, [clock, readMs, live, active, lines, offsetMs]);

  /** 그만큼 옮길 수 있는지. 첫 줄이 곡의 시작보다 앞으로 갈 수는 없다. */
  const allowed = (next: number) => lines.length > 0 && lines[0].startMs + next >= 0 && Math.abs(next) <= MAX_SHIFT_MS;

  const save = async () => {
    if (offsetMs === 0 || saving) return;
    setSaving(true);
    setSaveError(null);
    try {
      await api.shiftLyrics(song.videoId, offsetMs);
      markLyricsSaved(song.videoId, true);
      // 곡 데이터를 다시 받아 옮긴 가사를 띄운다. 재생은 멈추지 않는다.
      reload(song.videoId);
      if (mountedRef.current) onSaved();
    } catch (error) {
      if (mountedRef.current) setSaveError(error instanceof Error ? error.message : "저장에 실패했습니다.");
    } finally {
      if (mountedRef.current) setSaving(false);
    }
  };

  if (lines.length === 0 || !song.lyricsSynced) {
    return <p className={dialog.message}>싱크가 있는 가사가 없습니다. 가사에 먼저 싱크를 맞춰 주세요.</p>;
  }

  return (
    <>
      <p className={dialog.hint}>
        가사가 노래보다 늦게 나오면 −, 먼저 나오면 +를 눌러 주세요. 곡을 재생하면 조절한 가사가 아래에 바로 보입니다.
      </p>

      {live ? (
        // 앞줄, 지금 줄, 다음 줄. 줄이 바뀔 때마다 읽어 주면 시끄러우므로 화면 읽기 프로그램에는 알리지 않는다.
        <div className={styles.preview}>
          <p className={styles.near}>{lines[index - 1]?.text}</p>
          {/* 닫힌 사이 가사가 더 짧은 것으로 바뀌면, 다시 열어 줄을 새로 찾기 전까지 줄 번호가 가사 밖을 가리킬 수 있다. */}
          <p className={styles.now}>{lines[index]?.text ?? "···"}</p>
          <p className={styles.near}>{lines[index + 1]?.text}</p>
        </div>
      ) : (
        <p className={dialog.hint} role="status">
          다른 곡이 재생되고 있어 미리 볼 수 없습니다.{" "}
          <button type="button" className={sync.link} onClick={() => playInQueue(song.videoId, song)}>
            이 곡 재생
          </button>
        </p>
      )}

      <div className={styles.controls}>
        <button
          type="button"
          className={`${button.pill} ${sync.button} ${sync.icon}`}
          aria-label={player.playing ? "일시정지" : "재생"}
          data-tooltip=""
          aria-disabled={!live || undefined}
          onClick={() => {
            if (live) player.togglePlay();
          }}
        >
          {player.playing ? <PauseIcon /> : <PlayIcon />}
        </button>
        <div className={group.group}>
          {STEPS.map((step) => (
            <button
              key={step}
              type="button"
              className={`${button.pill} ${sync.button}`}
              aria-label={`가사를 ${seconds(step)}초 ${step < 0 ? "빠르게" : "늦게"}`}
              disabled={!allowed(offsetMs + step)}
              onClick={() => setOffsetMs(offsetMs + step)}
            >
              {step < 0 ? "−" : "+"}
              {seconds(step)}초
            </button>
          ))}
        </div>
      </div>
      <div className={styles.amount}>
        <p aria-live="polite">
          {offsetMs === 0 ? "조절하지 않았습니다." : `가사가 ${seconds(offsetMs)}초 ${offsetMs < 0 ? "빠르게" : "늦게"} 나옵니다.`}
        </p>
        <button type="button" className={sync.link} hidden={offsetMs === 0} onClick={() => setOffsetMs(0)}>
          되돌리기
        </button>
      </div>

      <DialogFooter
        error={saveError}
        status={offsetMs === 0 ? undefined : "조절하기 전 가사는 버전 기록에 보관됩니다."}
        saving={saving}
        disabled={offsetMs === 0}
        onSave={save}
        unsaved={offsetMs === 0 ? undefined : "저장하지 않은 싱크 조절이 있습니다."}
      />
    </>
  );
}

import { memo, useEffect, useRef, useState } from "react";
import { Dialog, DialogFooter } from "@/components/Dialog";
import { api } from "@/lib/api";
import { markLyricsSaved } from "@/lib/lyricsPresence";
import type { Song } from "@/lib/song";
import { useNowPlaying } from "./nowPlayingContext";
import { useDialogMounted, useSongWhileOpen } from "./useSongWhileOpen";
import dialog from "./LyricsDialog.module.css";

type Props = { song: Song; open: boolean; onClose: () => void };

/**
 * 가사 삭제를 한 번 더 묻는 창. 지운 가사는 버전 기록에 남아, 가사 추가 창의 버전 기록 탭에서 되돌릴 수 있다.
 */
export const LyricsDeleteDialog = memo(function LyricsDeleteDialog(props: Props) {
  const mounted = useDialogMounted(props.open);
  if (!mounted) return null;
  return <LyricsDeleteDialogBody {...props} />;
});

function LyricsDeleteDialogBody({ song: playing, open, onClose }: Props) {
  const song = useSongWhileOpen(playing, open);
  return (
    <Dialog song={song} open={open} onClose={onClose} label="가사 삭제">
      <DeleteConfirm song={song} onDone={onClose} />
    </Dialog>
  );
}

function DeleteConfirm({ song, onDone }: { song: Song; onDone: () => void }) {
  const { reload } = useNowPlaying();
  // 지우는 중에 창을 닫았다가 다시 열면 이 칸은 새것으로 바뀐다. 늦게 끝난 옛 요청이 새 창을 닫지 않게 한다.
  const mountedRef = useRef(false);
  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);
  const [deleting, setDeleting] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const translated = song.lines.filter((line) => line.translation).length;

  const remove = async () => {
    if (deleting) return;
    setDeleting(true);
    setError(null);
    try {
      await api.deleteLyrics(song.videoId);
      markLyricsSaved(song.videoId, false);
      // 곡 데이터를 다시 받아 가사를 거둔다. 재생은 멈추지 않는다.
      reload(song.videoId);
      if (mountedRef.current) onDone();
    } catch (caught) {
      if (mountedRef.current) setError(caught instanceof Error ? caught.message : "삭제에 실패했습니다.");
    } finally {
      if (mountedRef.current) setDeleting(false);
    }
  };

  return (
    <>
      <p className={dialog.message}>
        등록된 가사({song.lines.length}줄{translated > 0 ? `, 번역 ${translated}줄` : ""})를 삭제합니다. 삭제한 가사는 버전 기록에 보관되어 가사
        추가 창의 버전 기록 탭에서 복원할 수 있습니다. YouTube Music에 가사가 있는 곡은 그 가사가 대신 보입니다.
      </p>
      <DialogFooter
        error={error}
        saving={deleting}
        disabled={song.lines.length === 0}
        onSave={remove}
        label="삭제"
        savingLabel="삭제 중…"
      />
    </>
  );
}

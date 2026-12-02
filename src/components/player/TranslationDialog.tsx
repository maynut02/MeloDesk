import { memo, useCallback, useEffect, useId, useMemo, useRef, useState, type ClipboardEvent, type KeyboardEvent } from "react";
import { Dialog, DialogFooter, DialogList } from "@/components/Dialog";
import { api } from "@/lib/api";
import { formatTime } from "@/lib/lyrics";
import { markLyricsSaved } from "@/lib/lyricsPresence";
import type { Song } from "@/lib/song";
import { useNowPlaying } from "./nowPlayingContext";
import { useDialogMounted, useSongWhileOpen } from "./useSongWhileOpen";
import styles from "./TranslationDialog.module.css";

type Props = { song: Song; open: boolean; onClose: () => void };

/** 가사 번역 창. 저장된 가사의 줄마다 번역을 적어 DB에 저장한다. */
export const TranslationDialog = memo(function TranslationDialog(props: Props) {
  const mounted = useDialogMounted(props.open);
  if (!mounted) return null;
  return <TranslationDialogBody {...props} />;
});

function TranslationDialogBody({ song: playing, open, onClose }: Props) {
  const song = useSongWhileOpen(playing, open);
  const label = song.lines.some((line) => line.translation) ? "번역 수정" : "번역 추가";
  return (
    <Dialog song={song} open={open} onClose={onClose} label={label} wide>
      <TranslationEditor song={song} onSaved={onClose} />
    </Dialog>
  );
}

function TranslationEditor({ song, onSaved }: { song: Song; onSaved: () => void }) {
  const { reload } = useNowPlaying();
  // 저장 중에 창을 닫았다가 다시 열면 이 편집기는 새것으로 바뀐다. 늦게 끝난 옛 저장이 새 창을 닫지 않게 한다.
  const mountedRef = useRef(false);
  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);
  const idPrefix = useId();
  const fieldsRef = useRef<(HTMLTextAreaElement | null)[]>([]);
  const initial = useMemo(() => song.lines.map((line) => (line.translation ?? "").trim()), [song.lines]);
  const [translations, setTranslations] = useState(() => song.lines.map((line) => line.translation ?? ""));
  const [saving, setSaving] = useState(false);
  const [saveError, setSaveError] = useState<string | null>(null);

  // 창을 닫은 뒤에도 이 편집기는 남아 있다. 그사이 가사를 바꿔 줄 수가 줄었으면 넘치는 줄에는 처음 값이 없다.
  const changed = translations.some((text, index) => text.trim() !== (initial[index] ?? ""));
  const filled = translations.reduce((count, text) => count + (text.trim() ? 1 : 0), 0);

  const setAt = useCallback(
    (index: number, values: string[]) =>
      setTranslations((current) =>
        current.map((text, i) => (i >= index && i < index + values.length ? values[i - index] : text)),
      ),
    [],
  );

  const lineCount = song.lines.length;
  // 여러 줄을 붙여 넣으면 이 줄부터 한 줄씩 차례로 채운다. 가사 끝을 넘는 줄은 버린다.
  const onPaste = useCallback(
    (index: number, event: ClipboardEvent<HTMLTextAreaElement>) => {
      const pasted = event.clipboardData.getData("text/plain").replace(/\r\n?/g, "\n").replace(/\n+$/, "");
      if (!pasted.includes("\n")) return;
      event.preventDefault();
      const values = pasted.split("\n").map((text) => text.trim()).slice(0, lineCount - index);
      setAt(index, values);
      fieldsRef.current[Math.min(index + values.length, lineCount) - 1]?.focus();
    },
    [lineCount, setAt],
  );

  // 번역은 한 줄이다. Enter는 줄을 바꾸지 않고 다음 줄 칸으로 간다(Shift+Enter는 앞 칸).
  const onKeyDown = useCallback((index: number, event: KeyboardEvent<HTMLTextAreaElement>) => {
    if (event.key !== "Enter" || event.nativeEvent.isComposing) return;
    event.preventDefault();
    fieldsRef.current[event.shiftKey ? index - 1 : index + 1]?.focus();
  }, []);

  const onChangeLine = useCallback(
    (index: number, value: string) => setAt(index, [value.replace(/\n/g, " ")]),
    [setAt],
  );

  const registerField = useCallback((index: number, node: HTMLTextAreaElement | null) => {
    fieldsRef.current[index] = node;
  }, []);

  const save = async () => {
    if (!changed || saving) return;
    setSaving(true);
    setSaveError(null);
    try {
      await api.saveTranslations(
        song.videoId,
        translations.map((text) => text.trim()),
      );
      markLyricsSaved(song.videoId, true);
      // 곡 데이터를 다시 받아 번역을 띄운다. 재생은 멈추지 않는다.
      reload(song.videoId);
      if (mountedRef.current) onSaved();
    } catch (error) {
      if (mountedRef.current) setSaveError(error instanceof Error ? error.message : "저장에 실패했습니다.");
    } finally {
      if (mountedRef.current) setSaving(false);
    }
  };

  return (
    <>
      <DialogList>
        <ol className={styles.rows}>
          {song.lines.map((line, index) => (
            <TranslationRow
              key={index}
              index={index}
              id={`${idPrefix}-${index}`}
              timeLabel={song.lyricsSynced ? formatTime(line.startMs) : String(index + 1)}
              original={line.text}
              stanza={line.stanza}
              value={translations[index] ?? ""}
              registerField={registerField}
              onChangeLine={onChangeLine}
              onPasteLine={onPaste}
              onKeyDownLine={onKeyDown}
            />
          ))}
        </ol>
      </DialogList>

      <DialogFooter
        error={saveError}
        status={<span className={styles.count}>{`번역 ${filled}/${translations.length}줄`}</span>}
        saving={saving}
        disabled={!changed}
        onSave={save}
        unsaved={changed ? "저장하지 않은 번역이 있습니다." : undefined}
      />
    </>
  );
}

const TranslationRow = memo(function TranslationRow({
  index,
  id,
  timeLabel,
  original,
  stanza,
  value,
  registerField,
  onChangeLine,
  onPasteLine,
  onKeyDownLine,
}: {
  index: number;
  id: string;
  timeLabel: string;
  original: string;
  stanza?: boolean;
  value: string;
  registerField: (index: number, node: HTMLTextAreaElement | null) => void;
  onChangeLine: (index: number, value: string) => void;
  onPasteLine: (index: number, event: ClipboardEvent<HTMLTextAreaElement>) => void;
  onKeyDownLine: (index: number, event: KeyboardEvent<HTMLTextAreaElement>) => void;
}) {
  return (
    <li className={styles.row} data-stanza={stanza || undefined}>
      {/* 시각 없는 가사는 시각 자리에 줄 번호를 보인다. */}
      <span className={styles.time}>{timeLabel}</span>
      <label className={styles.original} htmlFor={id}>
        {original}
      </label>
      <textarea
        id={id}
        ref={(node) => registerField(index, node)}
        className={styles.field}
        rows={1}
        value={value}
        placeholder="번역"
        spellCheck={false}
        onChange={(event) => onChangeLine(index, event.target.value)}
        onPaste={(event) => onPasteLine(index, event)}
        onKeyDown={(event) => onKeyDownLine(index, event)}
      />
    </li>
  );
});

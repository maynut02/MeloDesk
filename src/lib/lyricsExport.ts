import { api, apiErrorMessage } from "./api";
import { formatLrc, formatPlainFile, MAX_LYRIC_LINES, parseManualLyrics } from "./lyrics";
import type { Lyrics, Track } from "./song";
import { showToast } from "./toast";

class LyricsFileError extends Error {}

export function lyricsFileText({ synced, lines }: Lyrics): string {
  try {
    if (lines.length > MAX_LYRIC_LINES) throw new Error("가사는 5,000줄까지 내보낼 수 있습니다.");
    // 읽을 때와 같은 LF 본문(마지막 줄바꿈 포함)으로 검사한 뒤 Windows용 CRLF로 바꾼다.
    const text = (synced ? formatLrc(lines) : formatPlainFile(lines)) + "\n";
    const reopened = parseManualLyrics(text);
    if (reopened.synced !== synced || reopened.lines.length !== lines.length || reopened.lines.some((line, i) =>
      line.text !== lines[i].text.trim() || line.translation !== lines[i].translation?.trim())) {
      throw new Error("이 파일 형식으로는 가사와 번역을 모두 보존할 수 없습니다.");
    }
    return text.replace(/\r?\n/g, "\r\n");
  } catch (error) {
    const reason = error instanceof Error ? error.message : "가사 파일을 다시 열 수 없습니다.";
    throw new LyricsFileError(`${reason} 설정의 ‘백업 및 복원’에서 JSON으로 전체 백업해 주세요.`);
  }
}

export async function exportLyrics(track: Track, shown?: Lyrics): Promise<void> {
  try {
    const lyrics = shown ?? await api.storedLyrics(track.videoId);
    if (!lyrics?.lines.length) {
      showToast("내보낼 가사가 없습니다.");
      return;
    }
    const name = [track.artist, track.title].filter(Boolean).join(" - ") || track.videoId;
    if (await api.exportLyrics(name, lyrics.synced, lyricsFileText(lyrics))) {
      showToast("가사를 저장했습니다.", "success");
    }
  } catch (error) {
    showToast(error instanceof LyricsFileError ? error.message : apiErrorMessage(error, "가사를 저장하지 못했습니다."), "error");
  }
}

export async function backupLyrics(): Promise<void> {
  try {
    if (await api.backupLyrics()) showToast("가사를 백업했습니다.", "success");
  } catch (error) {
    showToast(apiErrorMessage(error, "백업하지 못했습니다."), "error");
  }
}

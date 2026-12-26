import { api, apiErrorMessage } from "./api";
import { formatLrc, formatPlainFile } from "./lyrics";
import type { Lyrics, Track } from "./song";
import { showToast } from "./toast";

export function lyricsFileText({ synced, lines }: Lyrics): string {
  const text = synced ? formatLrc(lines) : formatPlainFile(lines);
  return text.replace(/\r?\n/g, "\r\n") + "\r\n";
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
  } catch {
    showToast("가사를 저장하지 못했습니다.", "error");
  }
}

export async function backupLyrics(): Promise<void> {
  try {
    if (await api.backupLyrics()) showToast("가사를 백업했습니다.", "success");
  } catch (error) {
    showToast(apiErrorMessage(error, "백업하지 못했습니다."), "error");
  }
}

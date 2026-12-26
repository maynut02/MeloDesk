import { Link } from "@/router";
import { memo, useMemo, type ReactNode } from "react";
import { ArtistLinks } from "@/components/ArtistLinks";
import { Dialog } from "@/components/Dialog";
import { formatTime } from "@/lib/lyrics";
import { musicHref, searchHref } from "@/lib/routes";
import type { Song } from "@/lib/song";
import pillLink from "@/components/PillLink.module.css";
import scrollFade from "@/components/ScrollFade.module.css";
import { useDialogMounted } from "./useSongWhileOpen";
import styles from "./SongInfoDialog.module.css";

/**
 * YouTube가 주는 영문 역할 이름 중 자주 나오는 것만 우리말로 바꾼다. 나머지는 그대로 보인다.
 * 소문자로 찾는다. 복수형("Vocals", "Drums")은 끝의 s를 뗀 것으로 한 번 더 찾으므로 단수형만 적는다.
 */
const ROLE_LABELS: Record<string, string> = {
  lyricist: "작사",
  author: "작사",
  composer: "작곡",
  "composer lyricist": "작사 및 작곡",
  writer: "작사 및 작곡",
  songwriter: "작사 및 작곡",
  arranger: "편곡",
  producer: "프로듀서",
  "co-producer": "공동 프로듀서",
  "executive producer": "총괄 프로듀서",
  "vocal producer": "보컬 프로듀서",
  remixer: "리믹스",
  "associated performer": "참여 연주",
  performer: "연주",
  "main artist": "메인 아티스트",
  "featured artist": "피처링",
  vocalist: "보컬",
  vocal: "보컬",
  "lead vocal": "리드 보컬",
  "background vocal": "코러스",
  "backing vocal": "코러스",
  chorus: "코러스",
  rap: "랩",
  piano: "피아노",
  keyboard: "키보드",
  synthesizer: "신시사이저",
  guitar: "기타",
  "acoustic guitar": "어쿠스틱 기타",
  "electric guitar": "일렉트릭 기타",
  bass: "베이스",
  "bass guitar": "베이스",
  drum: "드럼",
  percussion: "퍼커션",
  string: "스트링",
  violin: "바이올린",
  cello: "첼로",
  programming: "프로그래밍",
  programmer: "프로그래밍",
  "recording engineer": "녹음",
  engineer: "엔지니어",
  "mixing engineer": "믹싱",
  mixer: "믹싱",
  "mastering engineer": "마스터링",
  "music publisher": "음악 출판",
};

/** 묶음에 다른 역할이 함께 있으면 빼는 역할. 뒤따르는 역할("Vocal" 등)이 무엇을 했는지 이미 말해 준다. */
const GENERIC_ROLE = "associated performer";

/**
 * 크레딧의 역할 이름을 우리말로 바꾼다. 한 사람이 여러 역할을 맡으면 쉼표로 묶여 온다
 * ("Lyricist, Composer, Arranger" → "작사 · 작곡 · 편곡", "Associated Performer, Vocal" → "보컬").
 */
function roleLabel(role: string): string {
  const parts = role.split(",").map((part) => part.trim().replace(/\s+/g, " "));
  const specific = parts.filter((part) => part.toLowerCase() !== GENERIC_ROLE);
  return (specific.length > 0 ? specific : parts)
    .map((part) => {
      const key = part.toLowerCase();
      return ROLE_LABELS[key] ?? ROLE_LABELS[key.replace(/s$/, "")] ?? part;
    })
    .join("\u2002");
}

/** "2026-11-06" → "2026년 11월 6일" */
function formatReleaseDate(date: string): string {
  const match = /^(\d{4})-(\d{2})-(\d{2})$/.exec(date);
  return match ? `${match[1]}년 ${Number(match[2])}월 ${Number(match[3])}일` : date;
}

type Props = { song: Song; open: boolean; onClose: () => void };

/**
 * 곡 정보 창: 앨범·참여·발매일·길이·크레딧·저작권·유통사·가사 출처. 앨범과 사람 이름은 누르면 그 앨범·아티스트의 화면으로 간다.
 * YouTube Music이 화면으로 이어 주지 않은 것(앨범 없는 곡, 채널 없는 참여자)은 검색한다.
 */
export const SongInfoDialog = memo(function SongInfoDialog({ song, open, onClose }: Props) {
  const mounted = useDialogMounted(open);
  if (!mounted) return null;
  return <SongInfoDialogBody song={song} open={open} onClose={onClose} />;
});

function SongInfoDialogBody({ song, open, onClose }: Props) {
  const { info } = song;
  const rows = useMemo(() => {
    const list: { label: string; value: ReactNode }[] = [];
    if (info) {
      // 검색할 때는 앨범 이름만으로는 다른 곡이 섞이기 쉬워 첫 아티스트를 함께 찾는다.
      const albumHref = info.albumId
        ? musicHref({ kind: "album", id: info.albumId })
        : searchHref([info.album, song.artists[0]].filter(Boolean).join(" "));
      list.push({
        label: "앨범",
        value: (
          <Link href={albumHref} className={pillLink.link}>
            {info.album}
          </Link>
        ),
      });
      const others = info.contributors.filter((name) => !info.artists.includes(name));
      if (others.length > 0) list.push({ label: "참여 아티스트", value: <ArtistLinks names={others} ids={info.artistIds} /> });
      if (info.releaseDate) list.push({ label: "발매일", value: formatReleaseDate(info.releaseDate) });
      if (info.durationSec > 0) list.push({ label: "재생 시간", value: formatTime(info.durationSec * 1000) });
      for (const credit of info.credits) {
        list.push({ label: roleLabel(credit.role), value: <ArtistLinks names={credit.names} ids={info.artistIds} /> });
      }
      if (info.copyrights.length > 0) list.push({ label: "저작권", value: info.copyrights.join("\n") });
      if (info.distributor) list.push({ label: "유통사", value: info.distributor });
    }
    list.push({ label: "가사", value: describeLyrics(song) });
    return list;
  }, [info, song]);

  return (
    <Dialog song={song} open={open} onClose={onClose}>
      {info ? null : (
        <p className={styles.note}>YouTube Music 공식 음원이 아니어서 앨범, 발매일 등의 정보가 제공되지 않습니다.</p>
      )}
      {/* 바탕은 바깥 묶음에 두고 안쪽 목록만 스크롤한다. 흐림 마스크가 바탕까지 흐리지 않게 하려는 것이다. */}
      <div className={styles.box}>
        <dl className={`${styles.rows} ${scrollFade.fade}`}>
          {rows.map((row, index) => (
            <div key={index} className={styles.row}>
              <dt className={styles.label}>{row.label}</dt>
              <dd className={styles.value}>{row.value}</dd>
            </div>
          ))}
        </dl>
      </div>
    </Dialog>
  );
}

function describeLyrics(song: Song): ReactNode {
  if (!song.lyricsSource) {
    if (!song.musicLyrics) return "등록된 가사 없음";
    return song.musicLyrics.synced ? "YouTube Music 싱크 가사(저장 안 됨)" : "YouTube Music 가사(저장 안 됨)\u2002싱크 없음";
  }
  const unsynced = song.lyricsSynced ? "" : "\u2002싱크 없음";
  if (song.lyricsSource === "manual") return `직접 입력${unsynced}`;
  if (song.lyricsSource === "ytmusic") return `YouTube Music에서 가져옴${unsynced}`;
  if (song.lyricsSource === "netease") return `NetEase에서 가져옴${unsynced}`;
  if (song.lyricsSource === "qqmusic") return `QQ Music에서 가져옴${unsynced}`;
  return (
    <>
      <a href="https://lrclib.net" target="_blank" rel="noopener noreferrer" className={pillLink.link}>
        LRCLIB
      </a>
      에서 가져옴{unsynced}
    </>
  );
}

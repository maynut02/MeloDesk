import { useEffect, useRef, useState, type PointerEvent } from "react";
import { flushSync } from "react-dom";
import button from "@/components/Button.module.css";
import { IconSwap } from "@/components/IconSwap";
import { AppWindowIcon, NextIcon, PauseIcon, PlayIcon, PowerIcon, PreviousIcon } from "@/components/icons";
import { QUEUE_STORAGE_KEY, readStoredQueue } from "@/lib/queue";
import type { Track } from "@/lib/song";
import { APP_TITLE } from "@/lib/title";
import { TRAY_MENU_MARGIN } from "@/lib/tray";
import { smallThumbnailUrl } from "@/lib/youtube";
import styles from "./TrayMenu.module.css";

/** 현재 재생목록의 지금 곡. 앱 화면이 저장소에 적어 둔 것을 읽는다(같은 주소라 저장소가 같다). 없으면 null이다. */
function readCurrentTrack(): Track | null {
  const queue = readStoredQueue();
  return queue ? (queue.tracks[queue.index] ?? null) : null;
}

function sameTrackSummary(a: Track | null, b: Track | null): boolean {
  if (a === b) return true;
  if (!a || !b) return false;
  return a.videoId === b.videoId && a.title === b.title && a.artist === b.artist;
}

const runPrevious = () => window.tray.run("previous");
const runToggle = () => window.tray.run("toggle");
const runNext = () => window.tray.run("next");
const runOpen = () => window.tray.run("open");
const runQuit = () => window.tray.run("quit");
const closeOnOutsideDown = (event: PointerEvent<HTMLDivElement>) => {
  if (event.target === event.currentTarget) window.tray.close();
};

/** Esc로 닫고, 화살표로 버튼 사이를 오간다(OS 메뉴처럼). */
function onKeyDown(event: KeyboardEvent): void {
  if (event.key === "Escape") {
    window.tray.close();
    return;
  }
  const forward = event.key === "ArrowDown" || event.key === "ArrowRight";
  if (!forward && event.key !== "ArrowUp" && event.key !== "ArrowLeft") return;
  event.preventDefault();
  const buttons = [...document.querySelectorAll<HTMLButtonElement>("button:enabled")];
  const at = buttons.findIndex((btn) => btn === document.activeElement);
  const next = at === -1 ? (forward ? 0 : buttons.length - 1) : (at + (forward ? 1 : -1) + buttons.length) % buttons.length;
  buttons[next]?.focus();
}

/**
 * 알림 영역 아이콘의 재사용 메뉴: 지금 곡(표지·제목·아티스트), 이전 곡·재생/일시정지·다음 곡, 앱 열기, 종료.
 * Windows에서는 아이콘에 접근할 때 창을 준비한다. 첫 로드나 재사용 시 `tray:open`에 맞춰
 * 최신 곡과 메뉴 크기를 반영한 뒤 `tray:show`로 창을 표시한다.
 */
export function TrayMenu() {
  const [track, setTrack] = useState<Track | null>(readCurrentTrack);
  const [playing, setPlaying] = useState<boolean | null>(null);
  const [shown, setShown] = useState(false);
  const rootRef = useRef<HTMLDivElement>(null);
  const fontsReadyRef = useRef(false);
  const shownRef = useRef(false);
  const ready = playing !== null;

  useEffect(() => {
    shownRef.current = shown;
  }, [shown]);

  useEffect(() => {
    document.addEventListener("keydown", onKeyDown);
    return () => document.removeEventListener("keydown", onKeyDown);
  }, []);

  // 저장소 변경(열려 있는 동안 곡 전환), 재생 상태 변경, 재오픈/숨김 이벤트를 한 번에 구독한다.
  useEffect(() => {
    let live = true;
    const onStorage = (event: StorageEvent) => {
      // 재생 위치 저장(5초 주기) 등 무관한 저장소 변경에 숨겨진 트레이 창이 깨어나 JSON을 파싱하지 않도록 키를 거른다.
      if (event.key !== null && event.key !== QUEUE_STORAGE_KEY) return;
      const next = readCurrentTrack();
      setTrack((previous) => (sameTrackSummary(previous, next) ? previous : next));
    };
    window.addEventListener("storage", onStorage);

    const stopPlaying = window.tray.onPlaying((nextPlaying) => {
      if (live) setPlaying(nextPlaying);
    });
    let notified = false;
    const stopTrack = window.tray.onTrack((current) => {
      notified = true;
      if (live) setTrack(current);
    });
    void window.tray.status().then(({ playing, track }) => {
      if (!live) return;
      if (!notified && track) setTrack(track);
      setPlaying((known) => known ?? playing);
    });

    const stopHide = window.tray.onHide(() => {
      if (!live) return;
      setShown(false);
      if (document.activeElement instanceof HTMLElement) {
        document.activeElement.blur();
      }
    });

    const stopOpen = window.tray.onOpen(({ seq, playing: nextPlaying, track: backgroundTrack }) => {
      notified = true;
      if (!live) return;
      const syncAndReveal = () => {
        if (!live) return;
        const nextTrack = backgroundTrack ?? readCurrentTrack();
        flushSync(() => {
          setTrack((previous) => (sameTrackSummary(previous, nextTrack) ? previous : nextTrack));
          setPlaying(nextPlaying);
          setShown(false);
        });
        const root = rootRef.current;
        if (!root) return;
        // data-shown 제거 직후 레이아웃을 동기 측정해 최신 곡 기준 정확한 크기를 얻고 등장 애니메이션을 리셋한다.
        const { width, height } = root.getBoundingClientRect();
        flushSync(() => {
          setShown(true);
        });
        window.tray.show(width, height, seq);
      };

      if (fontsReadyRef.current) {
        syncAndReveal();
      } else {
        void document.fonts.ready.then(() => {
          fontsReadyRef.current = true;
          syncAndReveal();
        });
      }
    });

    return () => {
      live = false;
      window.removeEventListener("storage", onStorage);
      stopPlaying();
      stopTrack();
      stopHide();
      stopOpen();
    };
  }, []);

  useEffect(() => {
    const root = rootRef.current;
    if (!ready || !root) return;
    let live = true;
    const report = () => {
      const { width, height } = root.getBoundingClientRect();
      window.tray.show(width, height);
    };
    // 열려 있는 동안 크기가 바뀌면(곡이 생기거나 없어져 머리말이 바뀜) 다시 알린다.
    const observer = new ResizeObserver(() => {
      if (shownRef.current) report();
    });
    // 글꼴을 받은 뒤에 초기 예열 완료(또는 콜드 오픈)를 알린다.
    root.getBoundingClientRect();
    void document.fonts.ready.then(() => {
      if (!live) return;
      fontsReadyRef.current = true;
      setShown(true);
      report();
      observer.observe(root);
    });
    return () => {
      live = false;
      observer.disconnect();
    };
  }, [ready]);

  if (!ready) return null;
  return (
    <div
      ref={rootRef}
      className={styles.root}
      style={{ padding: TRAY_MENU_MARGIN }}
      data-shown={shown || undefined}
      // 그림자 자리(메뉴 바깥)를 누르면 닫는다.
      onPointerDown={closeOnOutsideDown}
    >
      <main className={styles.panel} aria-label={APP_TITLE}>
        {track ? (
          <div className={styles.now}>
            <img className={styles.thumb} src={smallThumbnailUrl(track.videoId)} width={48} height={48} decoding="async" alt="" draggable={false} />
            <div className={styles.nowText}>
              <p className={styles.title}>{track.title}</p>
              <p className={styles.artist}>{track.artist}</p>
            </div>
          </div>
        ) : (
          <p className={styles.idle}>재생 중인 곡이 없습니다</p>
        )}
        <div className={styles.transport}>
          <button type="button" className={`${button.icon} ${styles.skip}`} aria-label="이전 곡" disabled={!track} onClick={runPrevious}>
            <PreviousIcon />
          </button>
          <button
            type="button"
            className={`${button.icon} ${button.filled} ${styles.play}`}
            aria-label={playing ? "일시정지" : "재생"}
            disabled={!track}
            onClick={runToggle}
          >
            <IconSwap active={Boolean(playing)} on={<PauseIcon />} off={<PlayIcon />} />
          </button>
          <button type="button" className={`${button.icon} ${styles.skip}`} aria-label="다음 곡" disabled={!track} onClick={runNext}>
            <NextIcon />
          </button>
        </div>
        <div className={styles.divider} />
        <button type="button" className={styles.item} onClick={runOpen}>
          <AppWindowIcon className={styles.itemIcon} />
          {APP_TITLE} 열기
        </button>
        <button type="button" className={styles.item} onClick={runQuit}>
          <PowerIcon className={styles.itemIcon} />
          종료
        </button>
      </main>
    </div>
  );
}

import { useCallback, useMemo, useState } from "react";
import button from "@/components/Button.module.css";
import { RefreshIcon } from "@/components/icons";
import { ConnectNotice } from "@/components/music/ConnectNotice";
import { Section } from "@/components/Section";
import { SkeletonRows, useContentFade } from "@/components/tracks/SkeletonRows";
import { SongRows } from "@/components/tracks/SongRows";
import { useAccountStatus } from "@/lib/account";
import { api } from "@/lib/api";
import { sendFeedback, useAccountEpoch, useLibraryRevision } from "@/lib/library";
import type { HistoryTrack } from "@/lib/music";
import type { Track } from "@/lib/song";
import { useLoaded } from "@/lib/useLoaded";
import page from "../page.module.css";

const loadHistory = () => api.musicHistory();
const EMPTY_REMOVED: ReadonlySet<string> = new Set();

/**
 * 재생 기록: 연결한 계정의 YouTube Music 기록을 YouTube Music처럼 날짜 묶음("오늘", "어제", "이번 주")으로 보인다.
 * 이 앱에서 들은 곡도 YouTube Music으로 재생한 것이라 여기에 남는다. 줄을 누르면 그 곡을 재생하고, 곡 메뉴의 "기록에서 삭제"로 계정의 기록에서 지운다.
 */
export function HistoryView() {
  const account = useAccountStatus();
  // 계정을 바꾸면 앞 계정의 기록을 버리고 새로 받는다.
  const epoch = useAccountEpoch();
  return (
    <>
      <div className={page.top}>
        <h1 className={page.heading}>재생 기록</h1>
      </div>
      {account?.connected === false ? (
        <ConnectNotice>Google 계정을 연결하면 재생 기록이 표시됩니다.</ConnectNotice>
      ) : account?.connected ? (
        <Sections key={epoch} />
      ) : (
        <Loading />
      )}
    </>
  );
}

function Loading() {
  return (
    <div aria-busy="true" aria-label="불러오는 중">
      <SkeletonRows count={6} />
    </div>
  );
}

function Sections() {
  // 기록에서 지우면(계정의 것을 고치면) 새로 받는다. 이 화면으로 돌아올 때도 새로 받는다(useLoaded).
  const revision = useLibraryRevision();
  const loaded = useLoaded(loadHistory, "", revision);
  const contentFadeRef = useContentFade(loaded.state === "loading", loaded.state === "ready");
  /** 여기서 지운 줄의 표. 새로 받기 전에도 그 줄이 바로 사라지게 한다. */
  const [removed, setRemoved] = useState<ReadonlySet<string>>(EMPTY_REMOVED);

  const remove = useCallback((track: Track) => {
    const token = (track as HistoryTrack).removeToken;
    if (!token) return;
    setRemoved((current) => new Set(current).add(token));
    void sendFeedback(token, "기록에서 삭제되었습니다").then((done) => {
      if (done) return;
      setRemoved((current) => {
        const next = new Set(current);
        next.delete(token);
        return next;
      });
    });
  }, []);

  const sections = useMemo(() => {
    if (loaded.state !== "ready") return null;
    if (removed.size === 0) return loaded.value.filter((section) => section.tracks.length > 0);
    return loaded.value
      .map((section) => {
        const tracks = section.tracks.filter((track) => !track.removeToken || !removed.has(track.removeToken));
        return tracks.length === section.tracks.length ? section : { ...section, tracks };
      })
      .filter((section) => section.tracks.length > 0);
  }, [loaded, removed]);

  if (loaded.state === "loading") return <Loading />;
  if (loaded.state === "failed") {
    return (
      <div className={page.errorBox}>
        <p className={page.message}>재생 기록을 불러올 수 없습니다. 잠시 후 다시 시도해 주세요.</p>
        <button type="button" className={`${button.pill} ${button.quiet}`} onClick={loaded.retry}>
          <RefreshIcon />
          다시 시도
        </button>
      </div>
    );
  }

  if (!sections || sections.length === 0) {
    return <p className={page.message}>재생 기록이 없습니다. 재생한 곡이 여기에 표시됩니다.</p>;
  }
  return (
    <div ref={contentFadeRef}>
      {sections.map((section) => (
        <Section key={section.title} title={section.title}>
          <SongRows tracks={section.tracks} label={`재생 기록: ${section.title}`} onRemoveFromHistory={remove} />
        </Section>
      ))}
    </div>
  );
}

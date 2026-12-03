import { useRef, useState } from "react";
import button from "@/components/Button.module.css";
import { RefreshIcon } from "@/components/icons";
import { ConnectNotice } from "@/components/music/ConnectNotice";
import { Shelf, ShelvesSkeleton } from "@/components/music/Shelf";
import { PageScroll } from "@/components/PageScroll";
import { Backdrop } from "@/components/player/Backdrop";
import scrollFade from "@/components/ScrollFade.module.css";
import { useAccountStatus } from "@/lib/account";
import { api } from "@/lib/api";
import { useAccountEpoch, useLibraryRevision } from "@/lib/library";
import type { HomeChip } from "@/lib/music";
import { APP_TITLE, usePageTitle } from "@/lib/title";
import { useHorizontalDrag } from "@/lib/useDragScroll";
import { useLoaded } from "@/lib/useLoaded";
import page from "../page.module.css";

const loadHome = (params: string) => api.musicHome(params || undefined);
const EMPTY_CHIPS: readonly HomeChip[] = [];

function sameChips(a: readonly HomeChip[], b: readonly HomeChip[]): boolean {
  if (a === b) return true;
  if (a.length !== b.length) return false;
  for (let i = 0; i < a.length; i++) {
    if (a[i].label !== b[i].label || a[i].params !== b[i].params || a[i].selected !== b[i].selected) return false;
  }
  return true;
}

/**
 * 첫 화면. 연결한 계정의 YouTube Music 홈 추천(분위기·활동 필터 칩, 다시 듣기, 빠른 선곡, 맞춤 추천 앨범 등)을 묶음째 보인다.
 * 계정을 연결하지 않았으면 YouTube Music이 추천을 주지 않아 연결을 권한다. 곡 검색은 모든 화면이 함께 쓰는 위쪽 막대에서 한다(AppTopBar).
 */
export function HomePage() {
  usePageTitle(APP_TITLE);
  const account = useAccountStatus();
  return (
    <>
      <Backdrop />
      <PageScroll>
        <main className={page.main}>
          {account?.connected === false ? (
            <ConnectNotice>
              Google 계정을 연결하면 추천 음악과 보관함이 표시되고 음악을 재생할 수 있습니다.
            </ConnectNotice>
          ) : (
            <Feed connected={account?.connected === true} />
          )}
        </main>
      </PageScroll>
    </>
  );
}

function Feed({ connected }: { connected: boolean }) {
  const epoch = useAccountEpoch();
  return connected ? <Shelves key={epoch} /> : <ShelvesSkeleton />;
}

function Shelves() {
  const [chipParams, setChipParams] = useState("");
  const [cachedChips, setCachedChips] = useState<readonly HomeChip[]>(EMPTY_CHIPS);
  const chipsRef = useRef<HTMLDivElement>(null);
  const drag = useHorizontalDrag(chipsRef);
  const home = useLoaded(loadHome, chipParams, useLibraryRevision());

  const incomingChips = home.state === "ready" && home.value.chips.length > 0 ? home.value.chips : null;
  const chips = incomingChips && !sameChips(incomingChips, cachedChips) ? incomingChips : cachedChips;
  if (incomingChips && !sameChips(incomingChips, cachedChips)) {
    setCachedChips(incomingChips);
  }

  const hasExactChipMatch = chipParams !== "" && chips.some((chip) => chip.params === chipParams);

  return (
    <>
      {chips.length > 0 ? (
        <div
          ref={chipsRef}
          className={`${page.chips} ${scrollFade.sides}`}
          role="tablist"
          aria-label="분위기 및 활동 필터"
          {...drag}
        >
          {chips.map((chip) => {
            const active =
              chipParams !== "" &&
              (hasExactChipMatch ? chip.params === chipParams : home.state === "ready" && chip.selected);
            return (
              <button
                key={chip.label}
                type="button"
                role="tab"
                aria-selected={active}
                className={active ? `${page.chip} ${page.chipActive}` : page.chip}
                onClick={() => setChipParams(active ? "" : chip.params)}
              >
                {chip.label}
              </button>
            );
          })}
        </div>
      ) : null}
      {home.state === "loading" ? (
        <ShelvesSkeleton />
      ) : home.state === "failed" ? (
        <div className={page.errorBox}>
          <p className={page.message}>추천 음악을 불러올 수 없습니다. 잠시 후 다시 시도해 주세요.</p>
          <button type="button" className={`${button.pill} ${button.quiet}`} onClick={home.retry}>
            <RefreshIcon />
            다시 시도
          </button>
        </div>
      ) : home.value.shelves.length === 0 ? (
        <p className={page.message}>
          {chipParams
            ? "이 분류에 표시할 음악이 없습니다. 다른 분류를 선택해 보세요."
            : "추천 음악이 없습니다. 위 검색칸에서 노래를 찾을 수 있습니다."}
        </p>
      ) : (
        home.value.shelves.map((shelf, index) => (
          <Shelf key={`${chipParams}:${index}:${shelf.title}`} title={shelf.title} cards={shelf.cards} more={shelf.more} />
        ))
      )}
    </>
  );
}

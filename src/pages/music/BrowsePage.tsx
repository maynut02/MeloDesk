import button from "@/components/Button.module.css";
import { RefreshIcon } from "@/components/icons";
import { Shelf, ShelvesSkeleton } from "@/components/music/Shelf";
import { PageScroll } from "@/components/PageScroll";
import { Backdrop } from "@/components/player/Backdrop";
import { useContentFade } from "@/components/tracks/SkeletonRows";
import { api } from "@/lib/api";
import { usePageTitle } from "@/lib/title";
import { useLoaded } from "@/lib/useLoaded";
import page from "../page.module.css";

type Props = {
  /** YouTube Music 화면의 ID와 그 화면에 붙는 글자(lib/music의 BrowseTarget) */
  id: string;
  params: string;
  /** 화면의 이름. 없으면 YouTube Music이 준 이름을 쓴다(아티스트의 앨범 전체는 아티스트 이름, "차트" 등). */
  title?: string;
};

/** useLoaded의 key 하나에 ID와 붙는 글자를 함께 싣는다. ID에는 "?"가 없다. */
const loadBrowse = (key: string) => {
  const at = key.indexOf("?");
  return api.browse(key.slice(0, at), key.slice(at + 1));
};

/**
 * 카드를 모아 보이는 화면: 둘러보기(/explore)와 거기서 가는 화면들(최신 음악, 차트, 분위기 및 장르), 아티스트의 앨범 전체(/browse/ID).
 * YouTube Music이 그 화면에 놓은 순서대로 옆으로 넘기는 묶음과 다 펼친 목록을 보인다.
 */
export function BrowsePage({ id, params, title }: Props) {
  const browse = useLoaded(loadBrowse, `${id}?${params}`);
  const contentFadeRef = useContentFade(browse.state === "loading", browse.state === "ready");
  const heading = title ?? (browse.state === "ready" ? browse.value.title : "");
  usePageTitle(heading || "둘러보기");
  return (
    <>
      {/* 배경은 스크롤 칸 밖에 둔다. 안에 두면 스크롤 칸의 위아래 끝 흐림(마스크)이 배경(고정 위치)까지 자르고 흐린다. */}
      <Backdrop />
      <PageScroll>
        <main className={page.main}>
          {heading ? (
            <div className={page.top}>
              <h1 className={page.heading}>{heading}</h1>
            </div>
          ) : null}
          {browse.state === "loading" ? (
            <ShelvesSkeleton />
          ) : browse.state === "failed" ? (
            <div className={page.errorBox}>
              <p className={page.message}>화면을 불러올 수 없습니다. 잠시 후 다시 시도해 주세요.</p>
              <button type="button" className={`${button.pill} ${button.quiet}`} onClick={browse.retry}>
                <RefreshIcon />
                다시 시도
              </button>
            </div>
          ) : browse.value.shelves.length === 0 ? (
            <p className={page.message}>표시할 음악이 없습니다.</p>
          ) : (
            <div ref={contentFadeRef}>
              {browse.value.shelves.map((shelf, index) => (
                <Shelf key={`${index}:${shelf.title}`} title={shelf.title} cards={shelf.cards} more={shelf.more} grid={shelf.grid} />
              ))}
            </div>
          )}
        </main>
      </PageScroll>
    </>
  );
}

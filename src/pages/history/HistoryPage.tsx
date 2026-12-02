import { PageScroll } from "@/components/PageScroll";
import { Backdrop } from "@/components/player/Backdrop";
import { usePageTitle } from "@/lib/title";
import page from "../page.module.css";
import { HistoryView } from "./HistoryView";

/** 재생 기록 화면(/history). 기록은 연결한 계정의 YouTube Music 기록이다. */
export function HistoryPage() {
  usePageTitle("재생 기록");
  return (
    <>
      {/* 배경은 스크롤 칸 밖에 둔다. 안에 두면 스크롤 칸의 위아래 끝 흐림(마스크)이 배경(고정 위치)까지 자르고 흐린다. */}
      <Backdrop />
      <PageScroll>
        <main className={page.main}>
          <HistoryView />
        </main>
      </PageScroll>
    </>
  );
}

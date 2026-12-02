import { useLayoutEffect, useRef, type ReactNode } from "react";
import { playVideoId } from "@/lib/routes";
import styles from "./PageScroll.module.css";
import scrollFade from "./ScrollFade.module.css";

/** 페이지 스크롤 칸을 찾는 선택자. 화면 안 보임 판단(IntersectionObserver)의 기준으로 쓴다. */
export const PAGE_SCROLL_SELECTOR = "[data-page-scroll]";

/** 지금 기록 항목의 고유 키(Navigation API). 지원하지 않는 브라우저는 null이다. */
function currentEntryKey(): string | null {
  return window.navigation?.currentEntry?.key ?? null;
}

/**
 * 페이지 한 장의 스크롤 칸(PageScroll.module.css 참고). 문서가 아니라 이 칸이 스크롤한다.
 * 다른 페이지로 가면 router(PageOutlet)가 이 페이지를 숨겼다가(display: none) 돌아오면 다시 보이는데, 숨기는 동안 스크롤 위치가 0으로 돌아간다.
 * 그래서 기록 항목마다 스크롤 위치를 기억해 두었다가, 다시 보일 때(숨김이 풀리면 effect가 다시 실행된다) 그 항목의 자리로 되돌린다.
 * 뒤로·앞으로 가기로 돌아오면 보던 자리, 링크나 검색으로 같은 페이지를 새로 열면(새 기록 항목) 맨 위다.
 * 재생 패널을 펼친 기록 항목(/play/영상ID)에서는 이 페이지가 패널 아래에 깔린 것이므로 마지막으로 보던 자리다.
 * 기록 항목을 구별할 수 없는 브라우저는 늘 보던 자리로 돌아간다.
 */
export function PageScroll({ children }: { children: ReactNode }) {
  const ref = useRef<HTMLDivElement>(null);
  /** 기록 항목 키 → 스크롤 위치. 키를 모르면 null 칸 하나를 쓴다. */
  const savedRef = useRef(new Map<string | null, number>());
  /** 마지막으로 기억한 스크롤 위치 */
  const lastRef = useRef(0);

  useLayoutEffect(() => {
    const element = ref.current;
    if (!element) return;
    const saved = savedRef.current;
    const underPanel = playVideoId(window.location.pathname) !== null;
    element.scrollTop = saved.get(currentEntryKey()) ?? (underPanel ? lastRef.current : 0);
    const onScroll = () => {
      const top = element.scrollTop;
      saved.set(currentEntryKey(), top);
      lastRef.current = top;
    };
    element.addEventListener("scroll", onScroll, { passive: true });
    return () => element.removeEventListener("scroll", onScroll);
  }, []);

  return (
    <div ref={ref} className={`${styles.page} ${scrollFade.fade} ${scrollFade.deep}`} data-page-scroll="">
      {children}
    </div>
  );
}

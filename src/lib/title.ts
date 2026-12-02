import { useEffect } from "react";

/** 앱 이름. 따로 제목이 없는 화면(첫 화면)의 창 제목이다. */
export const APP_TITLE = "MeloDesk";

/** 지금 보이는 페이지의 제목 */
let pageTitle = APP_TITLE;
/** 페이지 위에 덮인 것(펼친 재생 패널)의 제목. 있으면 페이지 제목보다 앞선다. */
let coverTitle: string | null = null;

function apply(): void {
  const next = coverTitle ?? pageTitle;
  if (document.title !== next) document.title = next;
}

/**
 * 이 페이지의 창 제목. 페이지가 보이는 동안 걸린다(숨겼다 다시 보이면 effect가 다시 실행되어 제목도 돌아온다).
 * 재생 패널이 펼쳐져 있으면 창에는 패널의 제목이 보이고, 접으면 이 제목이 나온다.
 */
export function usePageTitle(title: string): void {
  useEffect(() => {
    pageTitle = title;
    apply();
  }, [title]);
}

/** 페이지를 덮은 것의 창 제목. null이면 덮지 않은 것이다(아래 페이지의 제목이 보인다). */
export function useCoverTitle(title: string | null): void {
  useEffect(() => {
    coverTitle = title;
    apply();
    return () => {
      coverTitle = null;
      apply();
    };
  }, [title]);
}

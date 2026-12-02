import { MAX_QUERY_LENGTH } from "@/lib/search";
import { usePage } from "@/router";
import { navPage } from "./navPages";
import { TopBar } from "./TopBar";

/**
 * 모든 페이지가 함께 쓰는 위쪽 막대. 페이지 밖(App)에 하나만 두어 페이지를 옮기거나 재생 패널을 펼치고 접어도
 * 같은 자리에 그대로 남는다. 펼친 재생 패널보다 위에 뜬다.
 * 입력칸에는 지금 보고 있는 페이지의 검색어를 채운다. 재생 패널이 펼쳐져 있으면 그 아래 깔린 페이지의 검색어다.
 * 앱 실행 시 자동 포커스는 끄고, `/` 또는 `Ctrl+K` 단축키로 언제든 바로 검색할 수 있다.
 */
export function AppTopBar() {
  // 재생 패널이 펼쳐져 주소가 /play/영상ID여도 router는 그 아래 깔린 페이지를 알려 준다.
  const page = new URL(usePage(), "http://page");
  const pagePath = page.pathname;
  const query = pagePath === "/search" ? (page.searchParams.get("q")?.trim().slice(0, MAX_QUERY_LENGTH) ?? "") : "";
  return <TopBar query={query} current={navPage(pagePath)} />;
}

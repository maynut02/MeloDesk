import { memo, useEffect } from "react";
import button from "@/components/Button.module.css";
import { ChevronLeftIcon, ChevronRightIcon } from "@/components/icons";
import { useCompactTopBar } from "@/lib/sidePanels";
import { refreshCurrentPage, useHistoryNav, useRouter } from "@/router";
import { NavMenu } from "./NavMenu";
import type { NavPage } from "./navPages";
import { SearchBox } from "./SearchBox";
import { SettingsMenu } from "./SettingsMenu";
import { WindowControls } from "./WindowControls";
import styles from "./TopBar.module.css";

type Props = {
  /** 입력칸에 채워 둘 검색어. 바뀌면 입력칸을 새 검색어로 다시 채운다. */
  query: string;
  /** 지금 보고 있는 화면: 첫 화면, 플레이리스트 화면(목록이나 그 안). 메뉴에서 그 항목을 밝혀 둔다. */
  current: NavPage | null;
};

/** 뒤로·앞으로 탐색 버튼만 따로 구독해 재생 패널 펼침·접힘 시 위쪽 막대 전체 재렌더를 피한다. */
const HistoryNav = memo(function HistoryNav() {
  const router = useRouter();
  const { canBack, canForward } = useHistoryNav();
  return (
    <div className={styles.navControls}>
      <button
        type="button"
        className={`${button.icon} ${button.filled} ${button.muted} ${styles.menuButton}`}
        aria-label="뒤로"
        data-tooltip=""
        data-shortcut="Alt+←"
        disabled={!canBack}
        onClick={router.back}
      >
        <ChevronLeftIcon />
      </button>
      <button
        type="button"
        className={`${button.icon} ${button.filled} ${button.muted} ${styles.menuButton}`}
        aria-label="앞으로"
        data-tooltip=""
        data-shortcut="Alt+→"
        disabled={!canForward}
        onClick={router.forward}
      >
        <ChevronRightIcon />
      </button>
    </div>
  );
});

/**
 * 창 맨 위 줄. 왼쪽 끝에 뒤로·앞으로 버튼, 가운데에 메뉴·검색칸·설정 메뉴, 오른쪽 끝에 창 버튼이 놓인다.
 * 창의 제목 표시줄 노릇도 한다: 빈 곳을 끌면 창이 움직이고, 두 번 누르면 화면에 꽉 차거나 되돌아온다.
 */
export const TopBar = memo(function TopBar({ query, current }: Props) {
  const compact = useCompactTopBar();

  // F5 또는 Ctrl+R: 문서 전체를 다시 불러와 오디오를 끊지 않고 현재 페이지의 음악 데이터만 새로고침한다.
  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.defaultPrevented) return;
      const isF5 = event.key === "F5" && !event.ctrlKey && !event.altKey && !event.metaKey;
      const isCtrlR = (event.ctrlKey || event.metaKey) && !event.altKey && !event.shiftKey && event.code === "KeyR";
      if (!isF5 && !isCtrlR) return;
      event.preventDefault();
      void refreshCurrentPage();
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, []);

  return (
    <header className={styles.bar} data-compact={compact || undefined}>
      <HistoryNav />
      <NavMenu current={current} compact={compact} />
      <SearchBox key={query} initialValue={query} compact={compact} />
      {!compact ? <SettingsMenu /> : null}
      <WindowControls compact={compact} />
    </header>
  );
});

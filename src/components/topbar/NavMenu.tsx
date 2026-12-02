import { Link } from "@/router";
import { memo, useRef, useState, type KeyboardEvent } from "react";
import button from "@/components/Button.module.css";
import { MenuIcon } from "@/components/icons";
import { useCovered } from "@/components/player/nowPlayingContext";
import { toggleSidePanel, useSidePanel } from "@/lib/settings";
import { useDockable } from "@/lib/sidePanels";
import { useMorphDuration } from "./morphDuration";
import { NAV_PAGES, type NavPage } from "./navPages";
import { revealOrder } from "./reveal";
import { useMenu } from "./useMenu";
import styles from "./TopBar.module.css";

type Props = {
  /** 지금 보고 있는 화면. 메뉴에서 그 항목을 밝혀 둔다. 보관함은 그 안의 플레이리스트 화면도 포함한다. */
  current: NavPage | null;
};

/**
 * 위쪽 막대 왼쪽의 메뉴 버튼.
 * 창이 넓으면 메뉴는 창 옆에 고정하는 패널이고(NavPanel) 이 버튼은 그 패널을 넣었다 뺀다(켜진 토글).
 * 창이 좁거나 펼친 재생 화면이 그 패널을 덮고 있으면, 설정 메뉴처럼 버튼이 그대로 커지며 펼쳐지고 그 안에 화면으로 가는 항목
 * (홈, 보관함, 재생 기록, 가사가 있는 곡)이 있다. 고르면 메뉴를 닫는다.
 */
export const NavMenu = memo(function NavMenu({ current }: Props) {
  const { open, setOpen, rootRef, buttonRef, menuId, onMenuKeyDown } = useMenu();
  const panelRef = useRef<HTMLDivElement>(null);
  useMorphDuration(panelRef, open, { triggerRef: buttonRef });
  const dockable = useDockable();
  const covered = useCovered();
  const docking = dockable && !covered;
  const docked = useSidePanel("nav");

  // 창이 넓어지거나 재생 화면을 접어 버튼의 일이 바뀌면, 펼쳐 둔 메뉴는 닫는다.
  const [wasDocking, setWasDocking] = useState(docking);
  if (docking !== wasDocking) {
    setWasDocking(docking);
    setOpen(false);
  }

  const onKeyDown = (event: KeyboardEvent<HTMLElement>) => {
    // 메뉴 항목은 스페이스로도 고른다. 버튼과 달리 링크는 Enter만 받으므로 여기서 눌러 준다.
    if (event.key === " " && event.target instanceof HTMLAnchorElement) {
      event.preventDefault();
      event.target.click();
      return;
    }
    onMenuKeyDown(event);
  };

  return (
    <div ref={rootRef} className={styles.menuAnchor}>
      <button
        ref={buttonRef}
        type="button"
        className={`${button.icon} ${button.filled} ${button.muted} ${styles.menuButton}`}
        aria-label="메뉴"
        data-tooltip=""
        aria-haspopup={docking ? undefined : "menu"}
        aria-expanded={docking ? undefined : open}
        aria-controls={docking ? undefined : menuId}
        aria-pressed={docking ? docked : undefined}
        onClick={() => (docking ? toggleSidePanel("nav") : setOpen((value) => !value))}
      >
        <MenuIcon />
      </button>
      {/* 닫힐 때도 사라지는 애니메이션을 보이도록 늘 그려 두고 hidden으로 숨긴다. */}
      <div
        ref={panelRef}
        id={menuId}
        role="menu"
        aria-label="메뉴"
        className={`${styles.morph} ${styles.menu} ${styles.navMenu}`}
        hidden={!open}
        onKeyDown={onKeyDown}
      >
        <p className={`${styles.menuTitle} ${styles.reveal}`} style={revealOrder(0)} aria-hidden="true">
          메뉴
        </p>
        {NAV_PAGES.map(({ page, href, label, Icon }, index) => (
          <Link
            key={page}
            href={href}
            role="menuitem"
            tabIndex={-1}
            aria-current={current === page ? "page" : undefined}
            className={`${styles.item} ${styles.reveal}`}
            style={revealOrder(index + 1)}
            onClick={() => setOpen(false)}
          >
            <Icon className={styles.itemIcon} />
            <span className={styles.itemLabel}>{label}</span>
          </Link>
        ))}
      </div>
    </div>
  );
});

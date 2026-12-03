import { Link } from "@/router";
import { memo, useCallback, useRef, useState, type KeyboardEvent } from "react";
import button from "@/components/Button.module.css";
import { ChevronRightIcon, MenuIcon, MiniPlayerIcon, SettingsIcon } from "@/components/icons";
import scrollFade from "@/components/ScrollFade.module.css";
import { useCovered } from "@/components/player/nowPlayingContext";
import { setMiniMode } from "@/lib/miniMode";
import { toggleSidePanel, useSidePanel } from "@/lib/settings";
import { useDockable } from "@/lib/sidePanels";
import { loadAppInfo, useUpdaterState } from "@/lib/updater";
import { useMorphDuration } from "./morphDuration";
import { NAV_PAGES, type NavPage } from "./navPages";
import { revealOrder } from "./reveal";
import type { SettingsSub } from "./SettingsMenuViews";
import { getCachedSettingsViews, loadSettingsViews, type SettingsViewsModule } from "./settingsViewsLoader";
import { useDrilldown } from "./useDrilldown";
import { useMenu } from "./useMenu";
import styles from "./TopBar.module.css";

type Props = {
  /** 지금 보고 있는 화면. 메뉴에서 그 항목을 밝혀 둔다. 보관함은 그 안의 플레이리스트 화면도 포함한다. */
  current: NavPage | null;
  /** 창이 좁아 상단 바가 간소화된 상태. 이때 미니 플레이어와 설정(드릴다운)이 이 메뉴 안으로 통합된다. */
  compact?: boolean;
};

function SettingsNoticeEnd() {
  const { status } = useUpdaterState();
  const hasNotice =
    status === "available" || status === "downloading" || status === "verifying" || status === "installing";
  if (!hasNotice) {
    return <ChevronRightIcon className={styles.itemEnd} />;
  }
  return (
    <span className={`${styles.itemEnd} ${styles.itemEndGroup}`}>
      <span className={styles.aboutDot} aria-hidden="true" />
      <ChevronRightIcon className={styles.itemChevron} />
    </span>
  );
}

/**
 * 위쪽 막대 왼쪽의 메뉴 버튼.
 * - 창이 넓으면 왼쪽 고정 패널(NavPanel)을 여닫는다.
 * - 창이 좁거나 펼친 재생 화면이 패널을 덮고 있으면 버튼에서 오른쪽 아래로 펼쳐진다.
 * - 상단 바 간소화 구간(compact, ≤ 640px)에서는 미니 플레이어 진입과 설정 드릴다운 전체까지 이 메뉴 안에서 제공한다.
 */
export const NavMenu = memo(function NavMenu({ current, compact = false }: Props) {
  const { open, setOpen, rootRef, buttonRef, menuId, onMenuKeyDown } = useMenu();
  const [sub, setSub] = useState<SettingsSub>("playback");
  const [views, setViews] = useState<SettingsViewsModule | null>(() => getCachedSettingsViews());
  const panelRef = useRef<HTMLDivElement>(null);
  const dockable = useDockable();
  const covered = useCovered();
  const docking = dockable && !covered;
  const docked = useSidePanel("nav");
  const embedded = compact && !docking;

  const { viewportRef, onKeyDown: onDrillKeyDown, drill } = useDrilldown(open && embedded, onMenuKeyDown);
  useMorphDuration(panelRef, open, { triggerRef: buttonRef });

  // 창 폭이 바뀌어 버튼 역할이나 통합 여부가 달라지면 펼쳐 둔 메뉴를 닫는다.
  const [wasMode, setWasMode] = useState(`${docking}:${embedded}`);
  const modeKey = `${docking}:${embedded}`;
  if (modeKey !== wasMode) {
    setWasMode(modeKey);
    setOpen(false);
  }

  const close = useCallback(() => setOpen(false), [setOpen]);
  const prefetchSettings = useCallback(() => {
    if (!embedded) return;
    void loadSettingsViews().catch(() => {});
    void loadAppInfo();
  }, [embedded]);

  const toggle = useCallback(() => {
    if (docking) {
      toggleSidePanel("nav");
      return;
    }
    if (open) {
      setOpen(false);
      return;
    }
    if (!embedded) {
      setOpen(true);
      return;
    }
    void loadAppInfo();
    const loaded = getCachedSettingsViews();
    if (loaded) {
      setViews((currentViews) => currentViews ?? loaded);
      setOpen(true);
      return;
    }
    void loadSettingsViews()
      .then((mod) => {
        setViews(mod);
        setOpen(true);
      })
      .catch(() => setOpen(true));
  }, [docking, embedded, open, setOpen]);

  const onKeyDown = (event: KeyboardEvent<HTMLElement>) => {
    // 메뉴 항목은 스페이스로도 고른다. 버튼과 달리 링크는 Enter만 받으므로 여기서 눌러 준다.
    if (event.key === " " && event.target instanceof HTMLAnchorElement) {
      event.preventDefault();
      event.target.click();
      return;
    }
    if (embedded) onDrillKeyDown(event);
    else onMenuKeyDown(event);
  };

  const enterSettings = drill.enterProps(1);
  const SettingsDrilldown = views?.Drilldown;

  const rootItems = (
    <>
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
          onClick={close}
        >
          <Icon className={styles.itemIcon} />
          <span className={styles.itemLabel}>{label}</span>
        </Link>
      ))}
      {embedded ? (
        <>
          <div className={styles.menuDivider} role="separator" />
          <button
            type="button"
            role="menuitem"
            tabIndex={-1}
            className={`${styles.item} ${styles.reveal}`}
            style={revealOrder(NAV_PAGES.length + 1)}
            onClick={() => {
              close();
              setMiniMode(true);
            }}
          >
            <MiniPlayerIcon className={styles.itemIcon} />
            <span className={styles.itemText}>
              <span className={styles.itemLabel}>미니 플레이어</span>
            </span>
            <kbd className={`${styles.enterHint} ${styles.itemEnd}`}>Alt+M</kbd>
          </button>
          <button
            {...enterSettings}
            type="button"
            role="menuitem"
            aria-haspopup="menu"
            tabIndex={-1}
            className={`${styles.item} ${styles.reveal}`}
            style={revealOrder(NAV_PAGES.length + 2)}
          >
            <SettingsIcon className={styles.itemIcon} />
            <span className={styles.itemText}>
              <span className={styles.itemLabel}>설정</span>
            </span>
            <SettingsNoticeEnd />
          </button>
        </>
      ) : null}
    </>
  );

  return (
    <div ref={rootRef} className={styles.menuAnchor}>
      <button
        ref={buttonRef}
        type="button"
        className={`${button.icon} ${button.filled} ${button.muted} ${styles.menuButton} ${styles.navButton}`}
        aria-label="메뉴"
        data-tooltip=""
        aria-haspopup={docking ? undefined : "menu"}
        aria-expanded={docking ? undefined : open}
        aria-controls={docking ? undefined : menuId}
        aria-pressed={docking ? docked : undefined}
        onPointerEnter={prefetchSettings}
        onFocus={prefetchSettings}
        onClick={toggle}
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
        data-compact={embedded || undefined}
        hidden={!open}
        onKeyDown={onKeyDown}
      >
        {embedded ? (
          <div ref={viewportRef} className={styles.menuViewport}>
            <div className={`${styles.menuView} ${scrollFade.fade}`} {...drill.view(0)}>
              {rootItems}
            </div>
            {SettingsDrilldown ? (
              <SettingsDrilldown drill={drill} sub={sub} setSub={setSub} onClose={close} baseDepth={1} />
            ) : null}
          </div>
        ) : (
          rootItems
        )}
      </div>
    </div>
  );
});

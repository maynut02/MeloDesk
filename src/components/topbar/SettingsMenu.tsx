import { memo, useCallback, useRef, useState } from "react";
import button from "@/components/Button.module.css";
import { SettingsIcon } from "@/components/icons";
import { loadAppInfo } from "@/lib/updater";
import { useMorphDuration } from "./morphDuration";
import type { SettingsSub } from "./SettingsMenuViews";
import { getCachedSettingsViews, loadSettingsViews, type SettingsViewsModule } from "./settingsViewsLoader";
import { useDrilldown } from "./useDrilldown";
import { useMenu } from "./useMenu";
import { useMenuClamp } from "./useMenuClamp";
import styles from "./TopBar.module.css";

/**
 * 설정 드롭다운 메뉴. 버튼에 마우스를 올리거나 초점이 오면 하위 화면 청크를 미리 불러오고,
 * 열릴 때는 준비된 뷰를 같은 커밋에 마운트해 드릴다운·모핑 첫 프레임 측정과 정확히 맞춘다.
 */
export const SettingsMenu = memo(function SettingsMenu() {
  const [sub, setSub] = useState<SettingsSub>("playback");
  const { open, setOpen, rootRef, buttonRef, menuId, onMenuKeyDown } = useMenu();
  const { viewportRef, onKeyDown, drill } = useDrilldown(open, onMenuKeyDown);
  const panelRef = useRef<HTMLDivElement>(null);
  useMenuClamp(panelRef, buttonRef, open);
  useMorphDuration(panelRef, open, { triggerRef: buttonRef });
  const [views, setViews] = useState<SettingsViewsModule | null>(() => getCachedSettingsViews());

  const close = useCallback(() => setOpen(false), [setOpen]);
  const prefetch = useCallback(() => {
    void loadSettingsViews().catch(() => {});
    void loadAppInfo();
  }, []);

  const toggle = useCallback(() => {
    if (open) {
      setOpen(false);
      return;
    }
    void loadAppInfo();
    const loaded = getCachedSettingsViews();
    if (loaded) {
      setViews((current) => current ?? loaded);
      setOpen(true);
      return;
    }
    void loadSettingsViews()
      .then((mod) => {
        setViews(mod);
        setOpen(true);
      })
      .catch(() => {});
  }, [open, setOpen]);

  const Views = views?.Menu;

  return (
    <div ref={rootRef} className={styles.menuAnchor}>
      <button
        ref={buttonRef}
        type="button"
        className={`${button.icon} ${button.filled} ${button.muted} ${styles.menuButton}`}
        aria-label="설정"
        data-tooltip=""
        aria-haspopup="menu"
        aria-expanded={open}
        aria-controls={menuId}
        onPointerEnter={prefetch}
        onFocus={prefetch}
        onClick={toggle}
      >
        <SettingsIcon />
      </button>
      {/* 닫힐 때도 사라지는 애니메이션을 보이도록 늘 그려 두고 hidden으로 숨긴다. */}
      <div
        ref={panelRef}
        id={menuId}
        role="menu"
        aria-label="설정"
        className={`${styles.morph} ${styles.menu}`}
        hidden={!open}
        onKeyDown={onKeyDown}
      >
        {Views ? (
          <Views viewportRef={viewportRef} drill={drill} sub={sub} setSub={setSub} onClose={close} />
        ) : null}
      </div>
    </div>
  );
});

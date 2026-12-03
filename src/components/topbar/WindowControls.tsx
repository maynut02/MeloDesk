import { memo, useEffect, useState } from "react";
import button from "@/components/Button.module.css";
import { CloseIcon, MaximizeIcon, MinimizeIcon, MiniPlayerIcon, RestoreIcon } from "@/components/icons";
import { IconSwap } from "@/components/IconSwap";
import { api } from "@/lib/api";
import { setMiniMode } from "@/lib/miniMode";
import { UpdateMenu } from "./UpdateMenu";
import styles from "./TopBar.module.css";

/** 창이 화면에 꽉 차 있는지. Rust 백엔드가 알려 주는 대로 바뀐다(막대를 두 번 누르거나 화면 가장자리로 끌어도 바뀐다). */
function useWindowMaximized(): boolean {
  const [maximized, setMaximized] = useState(false);
  useEffect(() => {
    // 처음 물어본 답보다 바뀌었다는 알림이 먼저 오면 알림이 더 새것이다.
    let notified = false;
    const stop = api.onWindowMaximize((next) => {
      notified = true;
      setMaximized(next);
    });
    api.windowMaximized().then(
      (first) => {
        if (!notified) setMaximized(first);
      },
      // 모르면 꽉 차지 않은 것으로 둔다. 상태가 바뀌면 알림으로 맞춰진다.
      () => {},
    );
    return stop;
  }, []);
  return maximized;
}

/** 창 버튼이 시킨 일이 실패해도 화면에 알릴 것은 없다(창이 그대로 있는 것이 곧 결과다). */
function run(action: () => Promise<unknown>): () => void {
  return () => void action().catch(() => {});
}

const onEnterMiniPlayer = () => setMiniMode(true);
const onMinimize = run(api.minimizeWindow);
const onToggleMaximize = run(api.toggleMaximizeWindow);
const onCloseWindow = run(api.closeWindow);
const RESTORE_ICON = <RestoreIcon />;
const MAXIMIZE_ICON = <MaximizeIcon />;

/**
 * 창 오른쪽 위의 미니 플레이어·최소화·최대화·닫기 버튼. 기본 제목 표시줄을 없앴으므로 앱이 직접 그린다.
 * 상단 바가 간소화된 좁은 창(compact)에서는 미니 플레이어 버튼을 메뉴(NavMenu)로 옮기고 창 기본 제어 3개만 남긴다.
 */
export const WindowControls = memo(function WindowControls({ compact = false }: { compact?: boolean }) {
  const maximized = useWindowMaximized();
  return (
    <div className={styles.windowControls}>
      <UpdateMenu />
      {!compact ? (
        <button
          type="button"
          className={`${button.icon} ${button.filled} ${button.muted} ${styles.menuButton}`}
          aria-label="미니 플레이어"
          data-tooltip=""
          data-shortcut="Alt+M"
          onClick={onEnterMiniPlayer}
        >
          <MiniPlayerIcon />
        </button>
      ) : null}
      <button type="button" className={`${button.icon} ${button.filled} ${button.muted} ${styles.menuButton}`} aria-label="최소화" data-tooltip="" onClick={onMinimize}>
        <MinimizeIcon />
      </button>
      <button
        type="button"
        className={`${button.icon} ${button.filled} ${button.muted} ${styles.menuButton}`}
        aria-label={maximized ? "이전 크기로 복원" : "최대화"}
        data-tooltip=""
        onClick={onToggleMaximize}
      >
        <IconSwap active={maximized} on={RESTORE_ICON} off={MAXIMIZE_ICON} />
      </button>
      <button
        type="button"
        className={`${button.icon} ${button.filled} ${button.muted} ${styles.menuButton} ${styles.windowClose}`}
        aria-label="닫기"
        data-tooltip=""
        onClick={onCloseWindow}
      >
        <CloseIcon />
      </button>
    </div>
  );
});

import { memo, type JSX, type ReactNode } from "react";
import styles from "./IconSwap.module.css";

/**
 * 두 상태 아이콘을 같은 격자 칸(1 / 1)에 겹쳐 두고, 전환 시 scale·blur·opacity로 부드럽게 교차한다.
 * reduced-motion 환경에서는 움직임과 흐림 없이 투명도만 바꾼다.
 */
export const IconSwap = memo(function IconSwap({
  active,
  on,
  off,
}: {
  active: boolean;
  on: ReactNode;
  off: ReactNode;
}): JSX.Element {
  return (
    <span className={styles.swap} data-icon-swap="">
      <span className={styles.layer} data-visible={active || undefined} aria-hidden={!active || undefined}>
        {on}
      </span>
      <span className={styles.layer} data-visible={!active || undefined} aria-hidden={active || undefined}>
        {off}
      </span>
    </span>
  );
});

/**
 * 셋 이상의 상태(예: 음량 3단계, 반복 3단계) 아이콘을 같은 격자 칸에 겹쳐 두고 현재 키의 아이콘만 드러낸다.
 */
export function IconSwapGroup<K extends string>({ current, items }: { current: K; items: Record<K, ReactNode> }): JSX.Element {
  const keys = Object.keys(items) as K[];
  return (
    <span className={styles.swap} data-icon-swap="">
      {keys.map((key) => {
        const visible = key === current;
        return (
          <span key={key} className={styles.layer} data-visible={visible || undefined} aria-hidden={!visible || undefined}>
            {items[key]}
          </span>
        );
      })}
    </span>
  );
}

import { useLayoutEffect, useRef } from "react";
import skeleton from "@/components/Skeleton.module.css";
import { prefersReducedMotion } from "@/lib/motion";
import styles from "./SkeletonRows.module.css";

const CONTENT_FADE_MS = 220;
const CONTENT_FADE_EASE = "cubic-bezier(0.23, 1, 0.32, 1)";

const TITLE_WIDTHS = ["44%", "58%", "36%", "52%", "48%", "62%"] as const;
const SUBTITLE_WIDTHS = ["26%", "34%", "22%", "30%", "24%", "32%"] as const;

/**
 * 스켈레톤(loading)에서 실제 콘텐츠(ready)로 처음 바뀔 때만 220ms 투명도 페이드인을 한 번 실행한다.
 * React `<Activity>`로 숨겼다가 되돌아올 때는 loading을 거치지 않으므로 라우트 전환은 즉시 정적으로 유지된다.
 */
export function useContentFade(loading: boolean, ready: boolean) {
  const ref = useRef<HTMLDivElement>(null);
  const sawLoadingRef = useRef(loading);

  useLayoutEffect(() => {
    if (loading) {
      sawLoadingRef.current = true;
      return;
    }
    if (!ready || !sawLoadingRef.current) return;
    sawLoadingRef.current = false;
    const element = ref.current;
    if (!element || typeof element.animate !== "function") return;
    if (prefersReducedMotion()) return;
    const animation = element.animate([{ opacity: 0 }, { opacity: 1 }], {
      duration: CONTENT_FADE_MS,
      easing: CONTENT_FADE_EASE,
    });
    return () => animation.cancel();
  }, [loading, ready]);

  return ref;
}

/** 곡 목록을 불러오는 동안 실제 줄과 같은 높이로 채워 두는 자리 표시. */
export function SkeletonRows({ count }: { count: number }) {
  return Array.from({ length: count }, (_, index) => (
    <div key={index} className={styles.row} aria-hidden="true">
      <span className={`${skeleton.block} ${styles.thumb}`} />
      <span className={styles.text}>
        <span className={`${skeleton.block} ${styles.title}`} style={{ width: TITLE_WIDTHS[index % TITLE_WIDTHS.length] }} />
        <span
          className={`${skeleton.block} ${skeleton.subtle} ${styles.subtitle}`}
          style={{ width: SUBTITLE_WIDTHS[index % SUBTITLE_WIDTHS.length] }}
        />
      </span>
      <span className={`${skeleton.block} ${skeleton.subtle} ${styles.tail}`} />
    </div>
  ));
}

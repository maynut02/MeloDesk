import { memo, useEffect, useMemo, useRef, useState, type CSSProperties } from "react";
import type { BackdropColors } from "@/lib/palette";
import styles from "./Backdrop.module.css";

export { useAlbumColors } from "./useAlbumColors";

/**
 * 활성 배경이 재생 중 실제로 움직인 누적 시간(ms).
 * 마운트된 동안에는 `--backdrop-phase`를 덮어쓰지 않고 `animation-play-state`만 전환해
 * 일시정지→재개 시 블롭이 순간이동하지 않도록 유지하며, 언마운트 후 재마운트 시에만 누적 위상을 이어 쓴다.
 */
let accumulatedPhaseMs = 0;

/**
 * 흐린 배경. 바닥색 위에 색 네 가지로 번진 원을 깐다.
 * `animated`가 켜진 활성 재생 화면(펼친 NowPlayingSheet)에서는 GPU 합성기 연속 애니메이션(120fps·144fps+)으로
 * 천천히 떠다니고, 유휴 탐색 화면·일시정지·숨김(최소화·트레이)·덮임(inert/hidden)·움직임 줄이기 설정에서는
 * 정지 상태를 유지해 backdrop-filter 재합성으로 인한 GPU 과부하를 막는다.
 * colors가 없으면 기본 색(globals.css의 --c0~--c4 초깃값)으로 깐다.
 */
export const Backdrop = memo(function Backdrop({ colors, animated = false }: { colors?: BackdropColors | null; animated?: boolean }) {
  const [initialPhase] = useState(() => (accumulatedPhaseMs > 0 ? `-${(accumulatedPhaseMs / 1000).toFixed(3)}s` : "0s"));
  const startedAtRef = useRef<number | null>(null);

  useEffect(() => {
    if (!animated) return;
    const flush = () => {
      if (startedAtRef.current === null) return;
      accumulatedPhaseMs += Math.max(0, performance.now() - startedAtRef.current);
      startedAtRef.current = null;
    };
    const sync = () => {
      if (document.hidden) flush();
      else if (startedAtRef.current === null) startedAtRef.current = performance.now();
    };
    sync();
    document.addEventListener("visibilitychange", sync);
    return () => {
      document.removeEventListener("visibilitychange", sync);
      flush();
    };
  }, [animated]);

  const style = useMemo<CSSProperties | undefined>(
    () =>
      colors || initialPhase !== "0s"
        ? ({
            ...(initialPhase !== "0s" ? { "--backdrop-phase": initialPhase } : null),
            ...(colors
              ? {
                  "--c0": colors.base,
                  "--c1": colors.blobs[0],
                  "--c2": colors.blobs[1] ?? colors.blobs[0],
                  "--c3": colors.blobs[2] ?? colors.blobs[0],
                  "--c4": colors.blobs[3] ?? colors.blobs[0],
                }
              : null),
          } as CSSProperties)
        : undefined,
    [colors, initialPhase],
  );

  return (
    <div className={styles.backdrop} data-animated={animated || undefined} style={style} aria-hidden="true">
      <div className={styles.blob} data-blob="1" />
      <div className={styles.blob} data-blob="2" />
      <div className={styles.blob} data-blob="3" />
      <div className={styles.blob} data-blob="4" />
      <div className={styles.scrim} />
      <div className={styles.grain} />
    </div>
  );
});

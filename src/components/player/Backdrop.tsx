import { memo, useLayoutEffect, useMemo, useRef, type CSSProperties } from "react";
import type { BackdropColors } from "@/lib/palette";
import styles from "./Backdrop.module.css";

export { useAlbumColors } from "./useAlbumColors";

/**
 * 흐린 배경. 바닥색 위에 색 네 가지로 번진 원을 깐다.
 * `animated`가 켜진 활성 재생 화면(펼친 NowPlayingSheet)에서는 GPU 합성기 연속 애니메이션(120fps·144fps+)으로
 * 천천히 떠다니고, 유휴 탐색 화면·일시정지·숨김(최소화·트레이)·덮임(inert/hidden)·움직임 줄이기 설정에서는
 * 정지 상태를 유지해 backdrop-filter 재합성으로 인한 GPU 과부하를 막는다.
 * colors가 없으면 기본 색(globals.css의 --c0~--c4 초깃값)으로 깐다.
 */
export const Backdrop = memo(function Backdrop({ colors, animated = false }: { colors?: BackdropColors | null; animated?: boolean }) {
  const ref = useRef<HTMLDivElement>(null);

  // 모든 활성 배경이 같은 시계(performance.now)를 따라 이어서 움직인다.
  useLayoutEffect(() => {
    if (!animated) return;
    ref.current?.style.setProperty("--backdrop-phase", `-${(performance.now() / 1000).toFixed(3)}s`);
  }, [animated]);

  const style = useMemo<CSSProperties | undefined>(
    () =>
      colors
        ? ({
            "--c0": colors.base,
            "--c1": colors.blobs[0],
            "--c2": colors.blobs[1] ?? colors.blobs[0],
            "--c3": colors.blobs[2] ?? colors.blobs[0],
            "--c4": colors.blobs[3] ?? colors.blobs[0],
          } as CSSProperties)
        : undefined,
    [colors],
  );

  return (
    <div ref={ref} className={styles.backdrop} data-animated={animated || undefined} style={style} aria-hidden="true">
      <div className={styles.blob} data-blob="1" />
      <div className={styles.blob} data-blob="2" />
      <div className={styles.blob} data-blob="3" />
      <div className={styles.blob} data-blob="4" />
      <div className={styles.scrim} />
      <div className={styles.grain} />
    </div>
  );
});

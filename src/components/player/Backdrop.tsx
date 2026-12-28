import { memo, useMemo, type CSSProperties } from "react";
import type { BackdropColors } from "@/lib/palette";
import styles from "./Backdrop.module.css";

/** 페이지와 재생 화면이 같은 배경을 쓴다. 앨범 색이 없으면 globals.css의 기본색을 쓴다. */
export const Backdrop = memo(function Backdrop({ colors, animated = false }: { colors?: BackdropColors | null; animated?: boolean }) {
  const style = useMemo<CSSProperties | undefined>(() => {
    if (!colors) return undefined;
    const [first, second = first, third = first, fourth = first] = colors.blobs;
    return {
      "--c0": colors.base,
      "--c1": first,
      "--c2": second,
      "--c3": third,
      "--c4": fourth,
    } as CSSProperties;
  }, [colors]);

  return <div className={styles.backdrop} data-animated={animated || undefined} style={style} aria-hidden="true" />;
});

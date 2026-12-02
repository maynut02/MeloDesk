import type { CSSProperties } from "react";

const CACHE: CSSProperties[] = [];

/** 펼침 패널이 열릴 때 위에서부터 차례로 나타나도록 줄마다 순번(--i)을 준다. TopBar.module.css의 .reveal과 함께 쓴다. */
export function revealOrder(index: number): CSSProperties {
  return (CACHE[index] ??= { "--i": index } as CSSProperties);
}

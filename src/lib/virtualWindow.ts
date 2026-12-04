/** 이 줄 수를 넘으면 스크롤 칸 기준으로 보이는 구간(±OVERSCAN_ROWS)만 DOM에 올린다. */
export const VIRTUAL_THRESHOLD = 80;
export const OVERSCAN_ROWS = 10;
export const INITIAL_VISIBLE_ROWS = 24;

export type VirtualWindow = { start: number; end: number };

export function initialWindowFor(count: number, activeIndex: number): VirtualWindow {
  const safeCount = Number.isFinite(count) && count > 0 ? Math.floor(count) : 0;
  if (safeCount === 0) return { start: 0, end: 0 };
  if (Number.isInteger(activeIndex) && activeIndex >= 0 && activeIndex < safeCount) {
    const start = Math.max(0, activeIndex - 1 - OVERSCAN_ROWS);
    const end = Math.min(safeCount, activeIndex + INITIAL_VISIBLE_ROWS + OVERSCAN_ROWS);
    return { start, end };
  }
  return { start: 0, end: Math.min(safeCount, INITIAL_VISIBLE_ROWS + OVERSCAN_ROWS) };
}

/** 순수 기하 수치만으로 가상화 창 `[start, end)`를 계산한다. 잘못된 stride/높이/카운트는 null을 돌려준다. */
export function computeVirtualWindowFromMetrics(
  count: number,
  stride: number,
  viewTop: number,
  viewportHeight: number,
  overscanRows = OVERSCAN_ROWS,
): VirtualWindow | null {
  if (!Number.isFinite(stride) || stride <= 0) return null;
  if (!Number.isFinite(viewportHeight) || viewportHeight <= 0) return null;
  const safeCount = Number.isFinite(count) && count > 0 ? Math.floor(count) : 0;
  if (safeCount === 0) return { start: 0, end: 0 };
  const safeTop = Number.isFinite(viewTop) ? viewTop : 0;
  const safeOverscan = Number.isFinite(overscanRows) && overscanRows >= 0 ? Math.floor(overscanRows) : OVERSCAN_ROWS;
  const viewBottom = safeTop + viewportHeight;
  const rawStart = Math.floor(safeTop / stride) - safeOverscan;
  const rawEnd = Math.ceil(viewBottom / stride) + safeOverscan;
  const start = Math.max(0, Math.min(safeCount, rawStart));
  const end = Math.max(start, Math.min(safeCount, rawEnd));
  return { start, end };
}

import button from "./Button.module.css";
import styles from "./LyricsRestoreDialog.module.css";

// 복원 대상이나 한 곡의 비교 결과가 커도 현재 페이지의 행만 그린다.
export const LYRICS_PAGE_SIZE = 100;

export function LyricsPager({ page, count, onChange }: {
  page: number;
  count: number;
  onChange: (page: number) => void;
}) {
  const pages = Math.ceil(count / LYRICS_PAGE_SIZE);
  if (pages <= 1) return null;
  return (
    <div className={styles.pager} role="group" aria-label="페이지 이동">
      <button type="button" className={button.pill} disabled={page === 0} onClick={() => onChange(page - 1)}>이전</button>
      <span role="status">{page + 1} / {pages}</span>
      <button type="button" className={button.pill} disabled={page + 1 === pages} onClick={() => onChange(page + 1)}>다음</button>
    </div>
  );
}

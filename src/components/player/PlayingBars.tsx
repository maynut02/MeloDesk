import { memo } from "react";
import styles from "./PlayingBars.module.css";

/**
 * 목록에서 지금 곡의 썸네일 위에 덮는 표시. 썸네일을 어둡게 하고 막대 셋을 올린다.
 * 재생을 시작하면 짧게 파동을 그리고, 움직임이 끝난 뒤에도 일시정지와 다른 높이로 선다.
 * 썸네일을 감싼 요소(position: relative)를 가득 채운다.
 * 보조 기기에는 줄의 aria-current로 알리므로 이 표시는 숨긴다.
 */
export const PlayingBars = memo(function PlayingBars({ playing }: { playing: boolean }) {
  return (
    <span className={styles.bars} data-playing={playing || undefined} aria-hidden="true">
      <span className={styles.bar} />
      <span className={styles.bar} />
      <span className={styles.bar} />
    </span>
  );
});

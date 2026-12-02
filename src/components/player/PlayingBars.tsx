import { memo } from "react";
import styles from "./PlayingBars.module.css";

/**
 * 목록에서 지금 곡의 썸네일 위에 덮는 표시. 썸네일을 어둡게 하고 막대 셋을 올린다.
 * 재생 중이면 막대가 순수 GPU 합성기(translateY) 120fps·144fps+ 연속 파동으로 오르내리며,
 * 어느 높이에서도 양 끝 반원 곡률(2px)이 유지되어 가장 짧을 때 정원 점(4×4px)이 된다.
 * 일시정지·숨김·덮임(inert/hidden)·움직임 줄이기 설정에서는 정지 높이로 멈춰 CPU·GPU를 쓰지 않는다.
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

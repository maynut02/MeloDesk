import { memo } from "react";
import { LyricsIcon } from "./icons";
import styles from "./LyricsMark.module.css";

const ICON = <LyricsIcon />;

/**
 * 목록에서 가사가 저장된 곡의 둘째 줄("아티스트 · 길이") 끝에 붙는 표시. 곡 메뉴의 "가사 변경"과 같은 그림이다.
 * 뜻은 마우스를 올리면 말풍선으로, 보조 기기에는 이름으로 알린다.
 */
export const LyricsMark = memo(function LyricsMark() {
  return (
    <span className={styles.mark} role="img" aria-label="가사 있음" data-tooltip="">
      {ICON}
    </span>
  );
});

import styles from "./SkeletonRows.module.css";

/** 곡 목록을 불러오는 동안 실제 줄과 같은 높이로 채워 두는 자리 표시. */
export function SkeletonRows({ count }: { count: number }) {
  return Array.from({ length: count }, (_, index) => (
    <div key={index} className={styles.row} aria-hidden="true">
      <span className={`${styles.skeleton} ${styles.thumb}`} />
      <span className={styles.text}>
        <span className={styles.skeleton} style={{ width: "45%" }} />
        <span className={styles.skeleton} style={{ width: "25%" }} />
      </span>
    </div>
  ));
}

import type { CSSProperties } from "react";
import { ChevronRightIcon } from "@/components/icons";
import scrollFade from "@/components/ScrollFade.module.css";
import type { UpdateCheckResult } from "@/lib/bridge";
import {
  formatBytesMb,
  formatPublishedDate,
  formatReleaseNotes,
  type TransferDisplay,
  useUpdaterState,
} from "@/lib/updater";
import { revealOrder } from "./reveal";
import styles from "./TopBar.module.css";

/** 업데이트 가능·진행 중일 때 설정/정보 메뉴 행 끝에 점 표시 + 화살표를 함께 그린다. */
export function UpdateNoticeEnd() {
  const { status } = useUpdaterState();
  const hasNotice =
    status === "available" || status === "downloading" || status === "verifying" || status === "installing";
  if (!hasNotice) {
    return <ChevronRightIcon className={styles.itemEnd} />;
  }
  return (
    <span className={`${styles.itemEnd} ${styles.itemEndGroup}`}>
      <span className={styles.aboutDot} aria-hidden="true" />
      <ChevronRightIcon className={styles.itemChevron} />
    </span>
  );
}

/** 업데이트 버전 비교 헤더(v현재 → v최신 + 날짜·용량)와 릴리즈 노트 미리보기. UpdateMenu와 AboutSubView가 공유한다. */
export function UpdateReleaseOverview({
  currentVersion,
  updateInfo,
  reveal = false,
  stopMenuArrowKeys = false,
}: {
  currentVersion: string;
  updateInfo: UpdateCheckResult;
  reveal?: boolean;
  /** 메뉴(useMenu) 안에서 화살표·PageUp/Down 스크롤이 메뉴 포커스 이동으로 새지 않게 막는다. */
  stopMenuArrowKeys?: boolean;
}) {
  const releaseDate = formatPublishedDate(updateInfo.publishedAt);
  const releaseSize =
    updateInfo.assetSize && updateInfo.assetSize > 0 ? `${formatBytesMb(updateInfo.assetSize)} MB` : null;
  const metaParts = [releaseDate, releaseSize].filter((part): part is string => part !== null);
  const releaseNotes = formatReleaseNotes(updateInfo.releaseNotes);

  return (
    <>
      <div
        className={reveal ? `${styles.aboutReleaseHead} ${styles.reveal}` : styles.aboutReleaseHead}
        style={reveal ? revealOrder(1) : undefined}
      >
        <span className={styles.aboutReleaseVersions}>
          <span className={styles.aboutVersionCurrent}>v{currentVersion}</span>
          <span className={styles.aboutVersionArrow} aria-hidden="true">
            →
          </span>
          <span className={styles.aboutVersionPill}>v{updateInfo.latestVersion}</span>
        </span>
        {metaParts.length > 0 ? <span className={styles.aboutReleaseMeta}>{metaParts.join("\u2002")}</span> : null}
      </div>
      {releaseNotes ? (
        <div
          className={
            reveal ? `${styles.aboutNotes} ${scrollFade.fade} ${styles.reveal}` : `${styles.aboutNotes} ${scrollFade.fade}`
          }
          style={reveal ? revealOrder(2) : undefined}
          tabIndex={0}
          aria-label="릴리즈 노트 미리보기"
          onKeyDown={
            stopMenuArrowKeys
              ? (event) => {
                  if (
                    event.key === "ArrowDown" ||
                    event.key === "ArrowUp" ||
                    event.key === "PageDown" ||
                    event.key === "PageUp"
                  ) {
                    event.stopPropagation();
                  }
                }
              : undefined
          }
        >
          <p className={styles.aboutNotesText}>{releaseNotes}</p>
        </div>
      ) : null}
    </>
  );
}

/** 업데이트 다운로드·검증·설치 진행률 막대. */
export function UpdateProgressBlock({
  transfer,
  reveal = false,
}: {
  transfer: TransferDisplay;
  reveal?: boolean;
}) {
  return (
    <div
      className={reveal ? `${styles.aboutProgressBlock} ${styles.reveal}` : styles.aboutProgressBlock}
      style={reveal ? revealOrder(3) : undefined}
      aria-live="polite"
    >
      <div className={styles.aboutProgressHead}>
        <span className={styles.aboutStatusText}>{transfer.label}</span>
        {transfer.counter ? <span className={styles.aboutProgressMetric}>{transfer.counter}</span> : null}
      </div>
      <div
        className={styles.aboutProgressTrack}
        role="progressbar"
        aria-label={transfer.label}
        aria-valuemin={0}
        aria-valuemax={100}
        aria-valuenow={transfer.rawPercent !== null ? Math.round(transfer.rawPercent) : undefined}
      >
        <span
          className={styles.aboutProgressFill}
          data-indeterminate={transfer.rawPercent === null ? "" : undefined}
          style={{ "--about-progress": transfer.progressRatio } as CSSProperties}
        />
      </div>
    </div>
  );
}

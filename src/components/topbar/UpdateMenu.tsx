import { memo, useEffect, useRef, type CSSProperties } from "react";
import button from "@/components/Button.module.css";
import { DownloadIcon, ExternalLinkIcon } from "@/components/icons";
import scrollFade from "@/components/ScrollFade.module.css";
import {
  formatBytesMb,
  formatPublishedDate,
  formatReleaseNotes,
  getTransferDisplay,
  installAvailableUpdate,
  openExternalUrl,
  scheduleStartupUpdateCheck,
  useUpdaterState,
} from "@/lib/updater";
import { useMorphDuration } from "./morphDuration";
import { revealOrder } from "./reveal";
import { useMenu } from "./useMenu";
import { useMenuClamp } from "./useMenuClamp";
import styles from "./TopBar.module.css";

/**
 * 상단 창 버튼 묶음의 미니 플레이어 버튼 왼쪽에 뜨는 업데이트 알림 버튼 및 펼침 패널.
 * 앱 시작 시 백그라운드로 새 버전을 조용히 감지하며, 업데이트가 존재하거나 설치가 진행 중일 때만 나타난다.
 * 누르면 설정 메뉴와 같은 스프링 모핑 패널(.morph.menu)이 펼쳐져 버전·릴리즈 노트와 함께 업데이트 진행 여부를 묻는다.
 */
export const UpdateMenu = memo(function UpdateMenu() {
  const { appInfo, status, updateInfo, progress, error } = useUpdaterState();
  const { open, setOpen, rootRef, buttonRef, menuId } = useMenu('[role="dialog"] button:not(:disabled)');
  const panelRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    scheduleStartupUpdateCheck();
  }, []);

  const transfer = getTransferDisplay(status, progress);
  const visible =
    Boolean(updateInfo?.hasUpdate) &&
    (status === "available" || transfer.isTransferring || status === "error");

  useMenuClamp(panelRef, buttonRef, open && visible);
  useMorphDuration(panelRef, open && visible, { triggerRef: buttonRef });

  if (!visible || !updateInfo) return null;

  const currentVersion = appInfo?.version ?? updateInfo.currentVersion;
  const releaseDate = formatPublishedDate(updateInfo.publishedAt);
  const releaseSize = updateInfo.assetSize && updateInfo.assetSize > 0 ? `${formatBytesMb(updateInfo.assetSize)} MB` : null;
  const metaParts = [releaseDate, releaseSize].filter((part): part is string => part !== null);
  const releaseNotes = formatReleaseNotes(updateInfo.releaseNotes);
  const triggerLabel = transfer.isTransferring
    ? `업데이트 ${transfer.label}`
    : `v${updateInfo.latestVersion} 업데이트 가능`;

  return (
    <div ref={rootRef} className={`${styles.menuAnchor} ${styles.updateAnchor}`} data-update-control="">
      <button
        ref={buttonRef}
        type="button"
        className={`${button.icon} ${button.filled} ${styles.menuButton} ${styles.updateButton}`}
        aria-label={triggerLabel}
        data-tooltip=""
        aria-haspopup="dialog"
        aria-expanded={open}
        aria-controls={menuId}
        onClick={() => setOpen((value) => !value)}
      >
        <DownloadIcon />
        <span
          className={styles.updateButtonDot}
          data-busy={transfer.isTransferring ? "" : undefined}
          aria-hidden="true"
        />
      </button>

      {/* 닫힐 때도 사라지는 모핑 애니메이션을 보이도록 늘 그려 두고 hidden으로 숨긴다. */}
      <div
        ref={panelRef}
        id={menuId}
        role="dialog"
        aria-label="업데이트"
        className={`${styles.morph} ${styles.menu} ${styles.updateMenu}`}
        hidden={!open}
      >
        <p className={`${styles.menuTitle} ${styles.reveal}`} style={revealOrder(0)} aria-hidden="true">
          업데이트
        </p>

        <div className={styles.updateBody}>
          <div className={`${styles.aboutReleaseHead} ${styles.reveal}`} style={revealOrder(1)}>
            <span className={styles.aboutReleaseVersions}>
              <span className={styles.aboutVersionCurrent}>v{currentVersion}</span>
              <span className={styles.aboutVersionArrow} aria-hidden="true">
                →
              </span>
              <span className={styles.aboutVersionPill}>v{updateInfo.latestVersion}</span>
            </span>
            {metaParts.length > 0 ? <span className={styles.aboutReleaseMeta}>{metaParts.join(" · ")}</span> : null}
          </div>

          {releaseNotes ? (
            <div
              className={`${styles.aboutNotes} ${scrollFade.fade} ${styles.reveal}`}
              style={revealOrder(2)}
              tabIndex={0}
              aria-label="릴리즈 노트 미리보기"
            >
              <p className={styles.aboutNotesText}>{releaseNotes}</p>
            </div>
          ) : null}

          {transfer.isTransferring ? (
            <div className={`${styles.aboutProgressBlock} ${styles.reveal}`} style={revealOrder(3)} aria-live="polite">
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
          ) : (
            <div className={`${styles.aboutActions} ${styles.reveal}`} style={revealOrder(3)}>
              {status === "error" ? (
                <p role="alert" className={styles.aboutError}>
                  {error ?? "업데이트를 설치하지 못했습니다."}
                </p>
              ) : !updateInfo.canInstall ? (
                <p className={styles.aboutHint}>자동 설치 파일이 없어 GitHub에서 직접 내려받을 수 있습니다.</p>
              ) : null}

              {updateInfo.canInstall ? (
                <button
                  type="button"
                  className={`${button.pill} ${button.primary} ${styles.aboutAction}`}
                  onClick={() => void installAvailableUpdate()}
                >
                  <DownloadIcon />
                  <span>{status === "error" ? "다시 시도" : "지금 업데이트"}</span>
                </button>
              ) : null}

              <div className={styles.aboutActionRow}>
                <button
                  type="button"
                  className={`${button.pill} ${updateInfo.canInstall ? button.quiet : button.primary} ${styles.aboutActionCompact}`}
                  onClick={() => void openExternalUrl(updateInfo.releaseUrl, "릴리즈 페이지를 열지 못했습니다")}
                >
                  <ExternalLinkIcon />
                  <span>GitHub에서 보기</span>
                </button>
                <button
                  type="button"
                  className={`${button.pill} ${button.quiet} ${styles.aboutActionCompact}`}
                  onClick={() => setOpen(false)}
                >
                  <span>나중에</span>
                </button>
              </div>
            </div>
          )}
        </div>
      </div>
    </div>
  );
});

import { useSyncExternalStore } from "react";
import { api, apiErrorMessage } from "./api";
import type { AppInfo, UpdateCheckResult, UpdateProgress } from "./bridge";
import { showToast } from "./toast";

export type {
  AppInfo,
  UpdateCheckResult,
  UpdateProgress,
  UpdateProgressStage,
} from "./bridge";

export type UpdaterStatus =
  | "idle"
  | "checking"
  | "up-to-date"
  | "available"
  | "downloading"
  | "verifying"
  | "installing"
  | "error";

export type UpdaterSnapshot = {
  appInfo: AppInfo | null;
  status: UpdaterStatus;
  updateInfo: UpdateCheckResult | null;
  progress: UpdateProgress | null;
  error: string | null;
};

export const FALLBACK_REPOSITORY_URL = "https://github.com/maynut02/MeloDesk";
export const FALLBACK_RELEASES_URL = "https://github.com/maynut02/MeloDesk/releases";

let snapshot: UpdaterSnapshot = {
  appInfo: null,
  status: "idle",
  updateInfo: null,
  progress: null,
  error: null,
};

const listeners = new Set<() => void>();
let appInfoInFlight: Promise<AppInfo | null> | null = null;
let checkInFlight: Promise<UpdateCheckResult | null> | null = null;
let installInFlight: Promise<boolean> | null = null;
let progressUnlisten: (() => void) | null = null;
let startupCheckScheduled = false;

/** 콜드 스타트·홈 피드 로딩을 방해하지 않도록 앱 시작 후 여유를 두고 백그라운드 확인한다. */
const STARTUP_CHECK_DELAY_MS = 2500;

function setSnapshot(patch: Partial<UpdaterSnapshot>): void {
  const next: UpdaterSnapshot = { ...snapshot, ...patch };
  if (
    next.appInfo === snapshot.appInfo &&
    next.status === snapshot.status &&
    next.updateInfo === snapshot.updateInfo &&
    next.progress === snapshot.progress &&
    next.error === snapshot.error
  ) {
    return;
  }
  snapshot = next;
  for (const listener of listeners) listener();
}

function stopProgressListener(): void {
  if (!progressUnlisten) return;
  const unlisten = progressUnlisten;
  progressUnlisten = null;
  unlisten();
}

function isBusyTransfer(status: UpdaterStatus): boolean {
  return status === "downloading" || status === "verifying" || status === "installing";
}

/** 앱 버전·저장소 링크를 백엔드에서 한 번만 지연 조회한다(네트워크 요청 없음). */
export function loadAppInfo(): Promise<AppInfo | null> {
  if (snapshot.appInfo) return Promise.resolve(snapshot.appInfo);
  if (appInfoInFlight) return appInfoInFlight;
  if (typeof window === "undefined" || !window.bridge) return Promise.resolve(null);

  const request = api
    .appInfo()
    .then(
      (info) => {
        setSnapshot({ appInfo: info });
        return info;
      },
      () => null,
    )
    .finally(() => {
      if (appInfoInFlight === request) appInfoInFlight = null;
    });
  appInfoInFlight = request;
  return request;
}

/**
 * GitHub Releases에서 최신 버전을 확인한다.
 * `silent: true`는 앱 시작 시 자동 확인용으로, 진행 표시·실패 오류 없이 새 버전이 있을 때만 상태를 갱신한다.
 */
export function checkForUpdates(options?: { silent?: boolean }): Promise<UpdateCheckResult | null> {
  const silent = options?.silent === true;
  if (isBusyTransfer(snapshot.status)) return Promise.resolve(snapshot.updateInfo);
  if (silent && (snapshot.status !== "idle" || checkInFlight)) {
    return Promise.resolve(snapshot.updateInfo);
  }
  if (checkInFlight) return checkInFlight;

  void loadAppInfo();
  if (!silent) {
    setSnapshot({ status: "checking", error: null, progress: null });
  }

  const request = api
    .checkUpdate()
    .then(
      (result) => {
        if (isBusyTransfer(snapshot.status)) return result;
        setSnapshot({
          status: result.hasUpdate ? "available" : "up-to-date",
          updateInfo: result,
          progress: null,
          error: null,
        });
        return result;
      },
      (error: unknown) => {
        if (silent) return null;
        const message = apiErrorMessage(error, "업데이트를 확인하지 못했습니다. 네트워크 연결을 확인해 주세요.");
        setSnapshot({
          status: "error",
          progress: null,
          error: message,
        });
        return null;
      },
    )
    .finally(() => {
      if (checkInFlight === request) checkInFlight = null;
    });

  checkInFlight = request;
  return request;
}

/** 앱 실행 직후 1회만 백그라운드로 새 버전을 조용히 감지한다. */
export function scheduleStartupUpdateCheck(): void {
  if (startupCheckScheduled || typeof window === "undefined" || !window.bridge) return;
  startupCheckScheduled = true;
  window.setTimeout(() => {
    void checkForUpdates({ silent: true });
  }, STARTUP_CHECK_DELAY_MS);
}

/** 확인된 최신 업데이트를 내려받아 SHA-256 무결성 검증 후 설치를 시작한다. */
export function installAvailableUpdate(): Promise<boolean> {
  if (installInFlight) return installInFlight;
  if (snapshot.status === "checking" || isBusyTransfer(snapshot.status)) {
    return Promise.resolve(false);
  }
  const candidate = snapshot.updateInfo;
  if (!candidate || !candidate.hasUpdate || !candidate.canInstall) {
    return Promise.resolve(false);
  }

  stopProgressListener();
  if (typeof window !== "undefined" && typeof window.bridge?.onUpdateProgress === "function") {
    progressUnlisten = api.onUpdateProgress((progress) => {
      if (progress.stage === "error") {
        setSnapshot({
          status: "error",
          progress,
          error: progress.message || "업데이트를 설치하지 못했습니다.",
        });
        return;
      }
      setSnapshot({
        status: progress.stage,
        progress,
        error: null,
      });
    });
  }

  setSnapshot({
    status: "downloading",
    progress: {
      stage: "downloading",
      downloadedBytes: 0,
      totalBytes: candidate.assetSize,
      percent: 0,
    },
    error: null,
  });

  const request = api
    .installUpdate()
    .then(
      (started) => {
        if (!started) {
          const message = "업데이트를 시작하지 못했습니다.";
          setSnapshot({ status: "error", progress: null, error: message });
          showToast(message);
          return false;
        }
        setSnapshot({ status: "installing", error: null });
        return true;
      },
      (error: unknown) => {
        const message = apiErrorMessage(error, "업데이트를 설치하지 못했습니다.");
        setSnapshot({
          status: "error",
          progress: null,
          error: message,
        });
        showToast(message);
        return false;
      },
    )
    .finally(() => {
      stopProgressListener();
      if (installInFlight === request) installInFlight = null;
    });

  installInFlight = request;
  return request;
}

/** 허용된 외부 링크를 기본 브라우저로 연다. */
export function openExternalUrl(url: string, fallbackError = "링크를 열지 못했습니다"): Promise<boolean> {
  return api.openExternal(url).then(
    (opened) => {
      if (!opened) showToast(fallbackError);
      return opened;
    },
    (error: unknown) => {
      showToast(apiErrorMessage(error, fallbackError));
      return false;
    },
  );
}

/** 바이트 수를 소수점 첫째 자리 MB 문자열로 바꾼다. */
export function formatBytesMb(bytes: number): string {
  return (Math.max(0, bytes) / (1024 * 1024)).toFixed(1);
}

/** ISO-8601 배포 시각을 간결한 날짜 문자열(`YYYY. MM. DD.`)로 바꾼다. */
export function formatPublishedDate(iso: string | null): string | null {
  if (!iso) return null;
  const parsed = new Date(iso);
  if (Number.isNaN(parsed.getTime())) return null;
  const y = parsed.getFullYear();
  const m = String(parsed.getMonth() + 1).padStart(2, "0");
  const d = String(parsed.getDate()).padStart(2, "0");
  return `${y}. ${m}. ${d}.`;
}

/** GitHub 릴리즈 본문의 배너 이미지·HTML·마크다운 기호를 앱 내 미리보기용 일반 텍스트로 정리한다. */
export function formatReleaseNotes(raw: string | null | undefined): string {
  if (!raw) return "";
  return raw
    .replace(/\r\n/g, "\n")
    .split("\n")
    .map((line) => {
      const stripped = line
        .replace(/!\[[^\]]*\]\([^)]+\)/g, "")
        .replace(/<[^>]+>/g, "")
        .trim();
      if (
        !stripped ||
        /^[-*]$/.test(stripped) ||
        /^[-*_]{3,}$/.test(stripped) ||
        /^(?:\*\*)?(?:전체 변경 내역|전체 커밋|Full Changelog)(?:\*\*)?:\s*https?:\/\//i.test(stripped)
      ) {
        return "";
      }
      return stripped
        .replace(/^#{1,6}\s+/, "")
        .replace(/^[-*]\s+/, "• ")
        .replace(/\[([^\]]+)\]\([^)]+\)/g, "$1")
        .replace(/\*\*([^*]+)\*\*/g, "$1")
        .replace(/__([^_]+)__/g, "$1")
        .replace(/`([^`]+)`/g, "$1")
        .trimEnd();
    })
    .join("\n")
    .replace(/\n{3,}/g, "\n\n")
    .trim();
}

export type TransferDisplay = {
  isTransferring: boolean;
  label: string;
  rawPercent: number | null;
  progressRatio: number;
  counter: string;
};

/** 다운로드·무결성 검증·설치 진행률 표시 값을 한 곳에서 계산한다. */
export function getTransferDisplay(status: UpdaterStatus, progress: UpdateProgress | null): TransferDisplay {
  const isTransferring = isBusyTransfer(status);
  const label =
    status === "verifying"
      ? "무결성 확인 중…"
      : status === "installing"
        ? "업데이트 적용 중…"
        : "다운로드 중…";

  const rawPercent =
    status === "verifying" || status === "installing"
      ? 100
      : progress?.percent !== null && progress?.percent !== undefined
        ? Math.max(0, Math.min(100, progress.percent))
        : progress?.totalBytes && progress.totalBytes > 0
          ? Math.max(0, Math.min(100, (progress.downloadedBytes / progress.totalBytes) * 100))
          : null;

  const progressRatio = rawPercent !== null ? rawPercent / 100 : 0.16;
  const counter =
    progress?.totalBytes && progress.totalBytes > 0
      ? `${formatBytesMb(progress.downloadedBytes)} / ${formatBytesMb(progress.totalBytes)} MB · ${Math.round(rawPercent ?? 0)}%`
      : rawPercent !== null
        ? `${Math.round(rawPercent)}%`
        : progress && progress.downloadedBytes > 0
          ? `${formatBytesMb(progress.downloadedBytes)} MB`
          : "";

  return { isTransferring, label, rawPercent, progressRatio, counter };
}

function subscribe(listener: () => void): () => void {
  if (snapshot.appInfo === null) void loadAppInfo();
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

function getSnapshot(): UpdaterSnapshot {
  return snapshot;
}

/** 앱 정보 및 인앱 업데이트 상태를 구독한다. */
export function useUpdaterState(): UpdaterSnapshot {
  return useSyncExternalStore(subscribe, getSnapshot);
}

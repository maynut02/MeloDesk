import { useSyncExternalStore } from "react";
import { api, apiErrorMessage } from "./api";
import type { AppInfo, UpdateCheckResult, UpdateProgress } from "./bridge";
import { showToast } from "./toast";

export type {
  AppInfo,
  AppInstallKind,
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

/** 앱 버전·설치 형태·저장소 링크를 백엔드에서 한 번만 지연 조회한다(네트워크 요청 없음). */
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

/** GitHub Releases에서 최신 버전을 확인한다. 사용자가 명시적으로 요청할 때만 호출한다. */
export function checkForUpdates(): Promise<UpdateCheckResult | null> {
  if (isBusyTransfer(snapshot.status)) return Promise.resolve(snapshot.updateInfo);
  if (checkInFlight) return checkInFlight;

  void loadAppInfo();
  setSnapshot({ status: "checking", error: null, progress: null });

  const request = api
    .checkUpdate()
    .then(
      (result) => {
        setSnapshot({
          status: result.hasUpdate ? "available" : "up-to-date",
          updateInfo: result,
          progress: null,
          error: null,
        });
        return result;
      },
      (error: unknown) => {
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

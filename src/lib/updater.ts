import { useSyncExternalStore } from "react";
import { api, apiErrorMessage } from "./api";
import type { AppInfo, UpdateCheckResult, UpdateProgress } from "./bridge";
import { showToast } from "./toast";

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

type ActiveCheck = {
  promise: Promise<UpdateCheckResult | null>;
  silent: boolean;
};

const listeners = new Set<() => void>();
let appInfoInFlight: Promise<AppInfo | null> | null = null;
let activeCheck: ActiveCheck | null = null;
let installInFlight: Promise<boolean> | null = null;
let progressUnlisten: (() => void) | null = null;
let startupCheckScheduled = false;
let lastInteractiveCheckAt = 0;

/** 콜드 스타트·홈 피드 로딩을 방해하지 않도록 앱 시작 후 여유를 두고 백그라운드 확인한다. */
const STARTUP_CHECK_DELAY_MS = 2500;
/** 정보 화면을 짧은 시간 안에 반복 출입할 때 GitHub API 재호출을 막는 쿨다운(ms). */
const ABOUT_AUTO_CHECK_COOLDOWN_MS = 10_000;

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
  if (silent && (snapshot.status !== "idle" || activeCheck)) {
    return Promise.resolve(snapshot.updateInfo);
  }
  if (activeCheck) {
    // 백그라운드 조용한 확인이 진행 중일 때 사용자가 직접 확인(또는 정보 진입)하면 중복 요청 없이 대화형 상태로 승격한다.
    if (!silent && activeCheck.silent) {
      activeCheck.silent = false;
      lastInteractiveCheckAt = Date.now();
      setSnapshot({ status: "checking", error: null, progress: null });
    }
    return activeCheck.promise;
  }

  void loadAppInfo();
  if (!silent) {
    lastInteractiveCheckAt = Date.now();
    setSnapshot({ status: "checking", error: null, progress: null });
  }

  const entry: ActiveCheck = { silent, promise: Promise.resolve(null) };
  entry.promise = api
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
        if (entry.silent) return null;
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
      if (activeCheck === entry) activeCheck = null;
    });

  activeCheck = entry;
  return entry.promise;
}

/** 앱 실행 직후 1회만 백그라운드로 새 버전을 조용히 감지한다. */
export function scheduleStartupUpdateCheck(): void {
  if (startupCheckScheduled || typeof window === "undefined" || !window.bridge) return;
  startupCheckScheduled = true;
  window.setTimeout(() => {
    void checkForUpdates({ silent: true });
  }, STARTUP_CHECK_DELAY_MS);
}

/**
 * 설정 → 정보 화면에 진입할 때 자동으로 최신 버전을 확인한다.
 * - 이미 새 버전이 감지됐거나(`available`) 확인·다운로드·검증·설치 중이면 화면을 방해하지 않고 유지한다.
 * - 직전 확인으로부터 10초 이내에 `up-to-date`로 다시 들어온 경우 중복 호출을 건너뛴다.
 */
export function checkForUpdatesOnAboutOpen(): Promise<UpdateCheckResult | null> {
  if (
    isBusyTransfer(snapshot.status) ||
    snapshot.status === "checking" ||
    snapshot.status === "available"
  ) {
    return Promise.resolve(snapshot.updateInfo);
  }
  if (
    snapshot.status === "up-to-date" &&
    lastInteractiveCheckAt > 0 &&
    Date.now() - lastInteractiveCheckAt < ABOUT_AUTO_CHECK_COOLDOWN_MS
  ) {
    return Promise.resolve(snapshot.updateInfo);
  }
  return checkForUpdates();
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
  const safe = Number.isFinite(bytes) && bytes > 0 ? bytes : 0;
  return (safe / (1024 * 1024)).toFixed(1);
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
    .replace(/\r\n?/g, "\n")
    .split("\n")
    .map((line) => {
      let stripped = line;
      for (;;) {
        const next = stripped.replace(/<[^>]+>/g, "").replace(/!\[[^\]]*\]\([^)]+\)/g, "");
        if (next === stripped) break;
        stripped = next;
      }
      stripped = stripped.trim();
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

  const hasTotal =
    progress !== null &&
    typeof progress.totalBytes === "number" &&
    Number.isFinite(progress.totalBytes) &&
    progress.totalBytes > 0;
  const downloaded =
    progress !== null && Number.isFinite(progress.downloadedBytes) && progress.downloadedBytes > 0
      ? progress.downloadedBytes
      : 0;

  const rawPercent =
    status === "verifying" || status === "installing"
      ? 100
      : progress !== null && typeof progress.percent === "number" && Number.isFinite(progress.percent)
        ? Math.max(0, Math.min(100, progress.percent)) + 0
        : hasTotal
          ? Math.max(0, Math.min(100, (downloaded / progress.totalBytes!) * 100)) + 0
          : null;

  const progressRatio = rawPercent !== null ? rawPercent / 100 : 0.16;
  const counter = hasTotal
    ? `${formatBytesMb(downloaded)} / ${formatBytesMb(progress.totalBytes!)} MB · ${Math.round(rawPercent ?? 0)}%`
    : rawPercent !== null
      ? `${Math.round(rawPercent)}%`
      : downloaded > 0
        ? `${formatBytesMb(downloaded)} MB`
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

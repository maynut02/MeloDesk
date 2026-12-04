import { api } from "./api";
import { prefersReducedMotion } from "./motion";

/**
 * 메인 창에서 항상-위 투명 알약 데스크톱 미니 플레이어 창으로 전환하는 제어 모듈.
 * WindowControls에서 불러올 때 `Alt+M` 단축키를 한 번 등록한다.
 */
let miniMode = false;
let initialized = false;

function ensureInitialized(): void {
  if (initialized || typeof window === "undefined") return;
  initialized = true;

  let notified = false;
  api.onWindowMiniMode((next) => {
    notified = true;
    miniMode = next;
  });
  api.windowMiniMode().then(
    (initial) => {
      if (!notified) miniMode = initial;
    },
    () => {},
  );

  // Alt+M 단축키로 미니 플레이어 창 열기/닫기 (입력칸·모달 대화상자 안에서는 무시)
  window.addEventListener("keydown", (event) => {
    if (event.defaultPrevented || event.isComposing) return;
    if (event.altKey && !event.ctrlKey && !event.shiftKey && !event.metaKey && event.code === "KeyM") {
      if (event.target instanceof Element && event.target.closest("input, textarea, select, [contenteditable]")) return;
      if (document.querySelector("dialog[open]")) return;
      event.preventDefault();
      setMiniMode(!miniMode);
    }
  });
}

export function setMiniMode(enabled: boolean): void {
  ensureInitialized();
  miniMode = enabled;
  api.setWindowMiniMode(enabled, prefersReducedMotion()).then(
    (confirmed) => {
      miniMode = confirmed;
    },
    () => {
      miniMode = !enabled;
    },
  );
}

ensureInitialized();

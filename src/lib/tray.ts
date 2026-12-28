import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type { Track } from "./song";

/**
 * 알림 영역 아이콘의 메뉴 창(tray.html, src/tray)과 Rust 백엔드(src-tauri/src/tray.rs)가 주고받는 약속.
 * 메뉴 창은 앱 화면과 다른 창이라 window.bridge를 받지 않고, 여기 적힌 것만 할 수 있다.
 * 메인 창이 재생목록을 관리할 때는 저장소에서 읽고, 창이 해제된 동안에는 Rust가 현재 곡을 알린다.
 */

/** 메뉴에서 시키는 일: 앱 창 열기, 재생·일시정지, 다음 곡, 이전 곡, 앱 끝내기 */
export type TrayAction = "open" | "toggle" | "next" | "previous" | "quit";

const TRAY_ACTIONS: Record<TrayAction, true> = { open: true, toggle: true, next: true, previous: true, quit: true };

/** 메뉴 둘레에 그림자를 그리려고 비워 두는 창 가장자리(px). 화면은 이만큼 안쪽에 메뉴를 그리고, 백엔드는 이만큼 안쪽을 메뉴로 보고 자리를 잡는다. */
export const TRAY_MENU_MARGIN = 16;

/** 재생 중인지가 바뀌면 백엔드가 메뉴 창에 알리는 이벤트(boolean) */
const TRAY_PLAYING_CHANGED = "tray:playingChanged";
/** 재사용 메뉴 창을 다시 열 때 백엔드가 보내는 동기화 이벤트(seq, playing) */
const TRAY_OPEN = "tray:open";
/** 메뉴 창이 숨겨질 때 백엔드가 보내는 이벤트 */
const TRAY_HIDE = "tray:hide";

type TrayStatus = { playing: boolean; track: Track | null };
export type TrayOpenPayload = TrayStatus & { seq: number };

/** 메뉴 창의 브리지(window.tray) */
export type TrayBridge = {
  status(): Promise<TrayStatus>;
  onTrack(handler: (track: Track) => void): () => void;
  /** 재생 중인지가 바뀔 때마다 부른다. 돌려주는 함수로 그만 듣는다. */
  onPlaying(handler: (playing: boolean) => void): () => void;
  /** 재사용 메뉴 창을 열기 직전 백엔드가 현재 재생 상태와 시퀀스를 알린다. */
  onOpen(handler: (payload: TrayOpenPayload) => void): () => void;
  /** 메뉴 창이 숨겨질 때 호출된다. */
  onHide(handler: () => void): () => void;
  /** 그림자 여백까지 넣은 메뉴의 크기(px). 처음 부르면 창이 보이고, 크기가 바뀌어 다시 부르면 창이 따라 바뀐다. */
  show(width: number, height: number, seq?: number): void;
  /** 앱을 열거나 끝내면 메뉴가 닫힌다. 재생 조작은 메뉴를 둔 채로 한다. */
  run(action: TrayAction): void;
  close(): void;
};

declare global {
  interface Window {
    /** 알림 영역 메뉴 창에만 있다. */
    tray: TrayBridge;
  }
}

function subscribeTrayEvent<T>(eventName: string, handler: (payload: T) => void): () => void {
  let active = true;
  let stop: (() => void) | null = null;
  void listen<T>(eventName, (event) => {
    if (active) handler(event.payload);
  }).then((unlisten) => {
    if (active) stop = unlisten;
    else unlisten();
  });
  return () => {
    active = false;
    stop?.();
  };
}

function createTauriTrayBridge(): TrayBridge {
  return {
    status: () => invoke<TrayStatus>("tray_status").catch(() => ({ playing: false, track: null })),
    onTrack: (handler) => subscribeTrayEvent<Track>("tray:track", handler),
    onPlaying: (handler) => subscribeTrayEvent<boolean>(TRAY_PLAYING_CHANGED, handler),
    onOpen: (handler) => subscribeTrayEvent<TrayOpenPayload>(TRAY_OPEN, handler),
    onHide: (handler) => subscribeTrayEvent<void>(TRAY_HIDE, () => handler()),
    show(width, height, seq) {
      void invoke("tray_show", { width, height, seq: seq ?? null }).catch(() => {});
    },
    run(action) {
      if (!Object.hasOwn(TRAY_ACTIONS, action)) return;
      void invoke("tray_run", { action }).catch(() => {});
    },
    close() {
      void invoke("tray_close").catch(() => {});
    },
  };
}

if (typeof window !== "undefined" && !window.tray) {
  window.tray = createTauriTrayBridge();
}

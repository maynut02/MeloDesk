import { api } from "@/lib/api";
import { playbackMessages, type PlayerState } from "@/lib/player";

const CHANNEL = "melodesk:mini-login";
const TIMEOUT_MS = 5000;

type LoginRequest = { id: string; videoId: string; expires: number };
type LoginResult = { id: string; opened: boolean };

/** mini-queue에는 계정 권한이 없다. mini-player가 같은 곡의 계정 오류인지 다시 확인한 뒤 로그인 창을 연다. */
export function listenForQueueLogin(player: () => PlayerState): () => void {
  const channel = new BroadcastChannel(CHANNEL);
  let active = true;
  channel.onmessage = async ({ data }: MessageEvent<LoginRequest>) => {
    if (!data || typeof data.id !== "string" || typeof data.videoId !== "string" || !(data.expires > Date.now())) return;
    const state = player();
    const opened = state.error === "account" && state.videoId === data.videoId &&
      await api.connectForPlayback().then(() => true, () => false);
    if (active) channel.postMessage({ id: data.id, opened } satisfies LoginResult);
  };
  return () => {
    active = false;
    channel.close();
  };
}

/** 인증 정보는 전송하지 않는다. 창이 닫히거나 절전 중이라 응답이 없을 때도 큐에서 실패를 안내한다. */
export async function requestQueueLogin(videoId: string): Promise<void> {
  const channel = new BroadcastChannel(CHANNEL);
  const { promise, resolve, reject } = Promise.withResolvers<void>();
  const fail = () => reject(new Error(playbackMessages.loginFailed));
  const timeout = window.setTimeout(fail, TIMEOUT_MS);
  try {
    const id = crypto.randomUUID();
    channel.onmessage = ({ data }: MessageEvent<LoginResult>) => {
      if (data?.id !== id) return;
      if (data.opened) resolve();
      else fail();
    };
    channel.postMessage({ id, videoId, expires: Date.now() + TIMEOUT_MS } satisfies LoginRequest);
    await promise;
  } finally {
    window.clearTimeout(timeout);
    channel.close();
  }
}

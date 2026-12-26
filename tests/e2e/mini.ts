import { api, apiErrorMessage } from "@/lib/api";
import { control, report, until, visible } from "./window";

// Each WebView drives its own controls. The main WebView can be suspended during the test.
async function checkWindow(step: string) {
  if (location.pathname === "/mini-queue.html") {
    const denied = await window.bridge.invoke("player:connect");
    if (denied.ok || !denied.error.includes("허용되지 않은 요청")) throw new Error("미니 큐가 로그인 권한을 가짐");
    await until("미니 큐 로그인 오류", async () => (await api.playerState()).error === "account");
    window.dispatchEvent(new KeyboardEvent("keydown", { key: " ", code: "Space", cancelable: true }));
    await until("미니 큐 로그인 실패 안내", () => document.body.textContent?.includes("로그인 창 열기 실패"));
    if (!localStorage.getItem("e2e:login-request")) throw new Error("인증 요청이 미니 플레이어에 전달되지 않음");
    localStorage.setItem("e2e:mini", "done");
    await api.setWindowMiniMode(false, true);
    return;
  }
  const lyric = step === "first" ? "파란 시간" : "수정한 미니 가사";
  await until(`미니 가사 ${lyric}`, () => visible('[data-shown] [aria-label="미니 플레이어"]')?.textContent?.includes(lyric));
  if (step === "first") {
    localStorage.setItem("e2e:mini", "read");
    (await control("전체 창으로 돌아가기")).click();
    return;
  }
  const connect = api.connectForPlayback;
  api.connectForPlayback = async () => {
    try {
      return await connect();
    } catch (error) {
      if (apiErrorMessage(error, "") === "테스트 로그인 취소") localStorage.setItem("e2e:login-request", "received");
      throw error;
    }
  };
  await api.jumpToTrack("MDE00000002", 2);
  await until("미니 계정 오류", () => visible("[data-recovery]")?.textContent === "계정 연결");
  (await control("현재 재생목록")).click();
}

let lastStep: string | null = null;
function enter() {
  const step = localStorage.getItem("e2e:mini");
  if ((step !== "first" && step !== "updated") || step === lastStep) return;
  if (!visible(location.pathname === "/mini-queue.html" ? "section[data-open]" : "[data-shown]")) return;
  lastStep = step;
  void checkWindow(step).catch((error) => report(`FAIL ${String(error)}`));
}
new MutationObserver(enter).observe(document.body, {
  subtree: true, childList: true, attributes: true, attributeFilter: ["data-shown", "data-open"],
});
enter();

import { invoke, isTauri } from "@tauri-apps/api/core";

const QUIET_MS = 3000;

/** Let WebView2 reclaim cold pages while listening. Visible playback, clocks and
 * compositor animations stay live. One timer per burst, no IPC on pointer moves. */
export function watchWebviewIdle(): void {
  if (!isTauri()) return;
  let lastInput = 0;
  let timer: number | undefined;
  let low = false;
  const target = (idle: boolean) => {
    if (low === idle) return;
    low = idle;
    void invoke("window_set_idle", { idle }).catch(() => {});
  };
  const settle = () => {
    const remaining = QUIET_MS - (performance.now() - lastInput);
    if (remaining > 0) {
      timer = window.setTimeout(settle, remaining);
      return;
    }
    timer = undefined;
    if (!document.hidden) target(true);
  };
  const active = () => {
    if (document.hidden) return;
    target(false);
    lastInput = performance.now();
    timer ??= window.setTimeout(settle, QUIET_MS);
  };
  for (const event of ["pointerdown", "pointermove", "pointerup", "wheel", "keydown", "resize"]) {
    window.addEventListener(event, active, { capture: true, passive: true });
  }
  document.addEventListener("visibilitychange", () => {
    // Native hide/resume owns the target for hidden controllers.
    if (document.hidden) {
      window.clearTimeout(timer);
      timer = undefined;
      low = false;
    } else active();
  });
  active();
}

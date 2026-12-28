import { invoke } from "@tauri-apps/api/core";
import type { PlayerState } from "./player";
import { savePlaybackPosition, soundStore, type SoundPref } from "./playerStores";
import { storeQueue, type Queue, type RepeatMode } from "./queue";
import { playHref, playVideoId } from "./routes";
import { captureNavigation, restoreNavigation, type SavedNavigation } from "@/router";

type Plan = { queue: Queue; repeat: RepeatMode; upNext: boolean };
type Restore = { plan: Plan; player: PlayerState; navigation?: SavedNavigation; sound: SoundPref | null };

declare global {
  interface Window {
    __MELODESK_RESTORE__?: boolean;
    __MELODESK_CHECKPOINT__?: () => { plan: Plan; navigation: SavedNavigation } | null;
  }
}

let live: Restore | null = null;

/** Only the first mount of the newly attached document joins the existing deck. */
export function livePlayback(): Restore | null {
  return live;
}

export function checkpoint(queue: Queue, repeat: RepeatMode, upNext: boolean) {
  const { tracks, index, suggested } = queue;
  if (!tracks[index] || document.querySelector('dialog[open], [role="dialog"], [contenteditable="true"], [data-render-recovery]')) return null;
  const navigation = captureNavigation();
  if (!navigation) return null;
  const page = new URL(history.state?.page ?? location.href, location.origin);
  for (const field of document.querySelectorAll<HTMLInputElement | HTMLTextAreaElement>('input:not([type]), input[type="text"], input[type="search"], textarea')) {
    // An Activity can hide a page without discarding the user's draft.
    if (field.value && !(field.closest('[role="search"]') && field.value === page.searchParams.get("q"))) return null;
  }
  return { plan: { queue: { tracks, index, suggested }, repeat, upNext }, navigation };
}

/** A normal launch after quitting in the tray restores only saved data, not
 * the old route or playing status. No queue content is evaluated as script. */
export async function preparePlayback(): Promise<void> {
  const data = await invoke<Restore | null>("background_restore");
  if (!data) return;
  const { plan, player, sound, navigation } = data;
  const current = plan.queue.tracks[plan.queue.index];
  storeQueue(plan.queue);
  if (sound) soundStore.write(sound);
  if (current.videoId === player.videoId) savePlaybackPosition(player.videoId, player.positionMs, player.durationMs);
  if (!navigation) return;
  live = data;
  const { index, urls } = navigation;
  if (playVideoId(urls[index])) urls[index] = playHref(current.videoId);
  await restoreNavigation(navigation);
}

/** The bridge waits for pending listeners before invoking. Only hand back
 * ownership after the media-key, crossfade and player subscriptions are live. */
export function finishPlaybackRestore(): void {
  if (!window.__MELODESK_RESTORE__) return;
  delete window.__MELODESK_RESTORE__;
  void window.bridge.invoke("player:state").then(() => invoke("background_ready")).then(() => {
    live = null;
  });
}

export function publishMiniQueue(queue: Queue | null): void {
  const view = queue && queue.index >= 0 ? { tracks: queue.tracks, index: queue.index, suggested: queue.suggested } : null;
  void invoke("mini_publish", { queue: view });
}

export function takeMiniSound(): void {
  void invoke<SoundPref | null>("mini_sound").then((sound) => {
    if (sound) soundStore.write(sound);
  });
}

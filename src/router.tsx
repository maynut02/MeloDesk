import {
  Activity,
  memo,
  useLayoutEffect,
  useRef,
  useState,
  useSyncExternalStore,
  type ComponentProps,
  type MouseEvent,
  type ReactNode,
} from "react";
import { api } from "@/lib/api";
import { playVideoId } from "@/lib/routes";
import { RenderBoundary } from "@/components/RenderBoundary";

/**
 * 화면 주소와 페이지 전환. 문서를 새로 불러오지 않고 기록(History API)만 고쳐 주소를 바꾼다.
 *
 * 기록 항목마다 그 항목이 보여 줄 페이지(page), 키(pageKey), 기록 위치(idx)를 적어 둔다(history.state).
 * - 페이지를 옮기면(push, replace, 링크) 새 키를 준다. 같은 주소를 다시 열어도 새 페이지다.
 * - 주소만 바꾸면(setAddress. 재생 패널을 펼칠 때 /play/영상ID) 페이지와 키를 그대로 물려준다.
 *   그래서 주소는 재생 화면이어도 아래에는 보던 페이지가 그대로 깔려 있고, 뒤로 가도 그 페이지다.
 *
 * 최근에 본 페이지 몇 장은 숨긴 채 남겨 둔다(React의 Activity). 뒤로 가면 보던 상태(이어 불러온 목록, 스크롤 자리) 그대로 돌아온다.
 */

/** 기록 항목에 적어 두는 것 */
type Entry = { page: string; pageKey: string; idx: number };
/** PageOutlet이 구독하는 페이지 식별자(idx 변화만으로 다시 그리지 않는다). */
type PageEntry = { readonly page: string; readonly pageKey: string };

/** 숨긴 채 남겨 두는 것까지 한 번에 들고 있는 페이지 수 */
const MAX_PAGES = 5;

/** 탭 세션 동안 기록 스택의 최대 위치(maxIdx)를 저장해 새로고침 후에도 앞으로 가기(canForward)를 유지한다. */
const MAX_IDX_STORAGE_KEY = "melodesk:router:maxIdx";

function hasControlChar(value: string): boolean {
  for (let i = 0; i < value.length; i += 1) {
    const code = value.charCodeAt(i);
    if (code <= 0x1f || code === 0x7f) return true;
  }
  return false;
}

/** 앱 내부 상대 경로("/..."이며 제어 문자·프로토콜 상대 경로 "//..."·"/\\..."·타 출처가 아닌 것)인지 확인한다. */
export function isAppPath(value: unknown): value is string {
  if (typeof value !== "string" || !value.startsWith("/") || value.startsWith("//") || value.startsWith("/\\")) {
    return false;
  }
  if (hasControlChar(value)) return false;
  const origin =
    typeof window !== "undefined" && window.location?.origin && window.location.origin !== "null"
      ? window.location.origin
      : "http://app.local";
  try {
    return new URL(value, origin).origin === origin;
  } catch {
    return false;
  }
}

function readStoredMaxIdx(): number {
  try {
    const raw = window.sessionStorage?.getItem(MAX_IDX_STORAGE_KEY);
    if (raw === null || raw === undefined) return 0;
    const parsed = Number(raw);
    return Number.isInteger(parsed) && parsed >= 0 ? parsed : 0;
  } catch {
    return 0;
  }
}

function writeStoredMaxIdx(value: number): void {
  try {
    window.sessionStorage?.setItem(MAX_IDX_STORAGE_KEY, String(value));
  } catch {
    // sessionStorage를 쓸 수 없는 환경에서는 메모리 값만 유지한다.
  }
}

function currentAddress(): string {
  const raw = window.location.pathname + window.location.search;
  return isAppPath(raw) ? raw : "/";
}

/** 지금 기록 항목에 적힌 것. 아직 적지 않은 항목(앱을 처음 연 항목이나 해시 이동)이면 적절한 idx와 함께 적어 둔다. */
function readEntry(previous?: Entry): { entry: Entry; synthesized: boolean } {
  const state: unknown = window.history.state;
  if (typeof state === "object" && state !== null && "page" in state && "pageKey" in state) {
    const rec = state as Record<string, unknown>;
    const { page, pageKey } = rec;
    const idx = typeof rec.idx === "number" && Number.isInteger(rec.idx) && rec.idx >= 0 ? rec.idx : 0;
    if (isAppPath(page) && typeof pageKey === "string") {
      // 달라지지 않았으면 같은 객체를 돌려준다(useSyncExternalStore는 값이 같으면 같은 객체를 받아야 한다).
      const resolved =
        previous && previous.page === page && previous.pageKey === pageKey && previous.idx === idx
          ? previous
          : { page, pageKey, idx };
      return { entry: resolved, synthesized: false };
    }
  }
  const address = currentAddress();
  const samePage = previous !== undefined && previous.page === address;
  const nextEntry: Entry = {
    page: samePage ? previous.page : address,
    pageKey: samePage ? previous.pageKey : crypto.randomUUID(),
    idx: previous ? previous.idx + 1 : 0,
  };
  window.history.replaceState(nextEntry, "");
  return { entry: nextEntry, synthesized: true };
}

const initialRead = readEntry();
let entry = initialRead.entry;
let pageEntry: PageEntry = { page: entry.page, pageKey: entry.pageKey };
let maxIdx = initialRead.synthesized ? entry.idx : Math.max(entry.idx, readStoredMaxIdx());
writeStoredMaxIdx(maxIdx);
let navSnapshot = { canBack: entry.idx > 0, canForward: entry.idx < maxIdx };
const listeners = new Set<() => void>();

function syncSnapshots(): void {
  if (pageEntry.page !== entry.page || pageEntry.pageKey !== entry.pageKey) {
    pageEntry = { page: entry.page, pageKey: entry.pageKey };
  }
  const canBack = entry.idx > 0;
  const canForward = entry.idx < maxIdx;
  if (navSnapshot.canBack !== canBack || navSnapshot.canForward !== canForward) {
    navSnapshot = { canBack, canForward };
  }
}

function emit(): void {
  const next = readEntry(entry);
  entry = next.entry;
  if (next.synthesized) {
    // 해시 이동 등으로 상태 없는 새 기록이 쌓이면 앞으로 가기 스택이 잘리므로 maxIdx를 현재 idx로 맞춘다.
    maxIdx = entry.idx;
    writeStoredMaxIdx(maxIdx);
  } else if (entry.idx > maxIdx) {
    maxIdx = entry.idx;
    writeStoredMaxIdx(maxIdx);
  }
  syncSnapshots();
  for (const listener of listeners) listener();
}

window.addEventListener("popstate", emit);

function subscribe(listener: () => void): () => void {
  listeners.add(listener);
  return () => listeners.delete(listener);
}

function write(mode: "push" | "replace", state: Record<string, unknown>, href: string): void {
  if (!isAppPath(href)) return;
  const safePage = isAppPath(state.page) ? state.page : currentAddress();
  const nextState = { ...state, page: safePage };
  if (mode === "push") {
    const nextIdx = entry.idx + 1;
    window.history.pushState({ ...nextState, idx: nextIdx }, "", href);
    maxIdx = nextIdx;
    writeStoredMaxIdx(maxIdx);
  } else {
    window.history.replaceState({ ...nextState, idx: entry.idx }, "", href);
  }
  emit();
}

let refreshRevision = 0;
const refreshListeners = new Set<() => void>();

function subscribeRefresh(listener: () => void): () => void {
  refreshListeners.add(listener);
  return () => {
    refreshListeners.delete(listener);
  };
}

/** 백엔드 음악 캐시를 비우고 현재 화면 데이터를 다시 불러온다(F5 / 새로고침 버튼). */
export async function refreshCurrentPage(): Promise<void> {
  try {
    await api.refreshMusic();
  } catch {
    // 캐시 비우기에 실패해도 화면 재요청은 시도한다.
  }
  refreshRevision += 1;
  for (const listener of refreshListeners) listener();
}

function getRefreshRevision(): number {
  return refreshRevision;
}

function getNavSnapshot(): { canBack: boolean; canForward: boolean } {
  return navSnapshot;
}

function getPage(): string {
  return entry.page;
}

function getPathname(): string {
  return window.location.pathname;
}

function getPageEntry(): PageEntry {
  return pageEntry;
}

export function useRefreshRevision(): number {
  return useSyncExternalStore(subscribeRefresh, getRefreshRevision);
}

const router = {
  /** 그 주소의 페이지로 간다(기록에 항목을 더한다). */
  push: (href: string) => write("push", { page: href, pageKey: crypto.randomUUID() }, href),
  /** 지금 기록 항목을 그 주소의 페이지로 바꾼다. 뒤로 가도 지금 페이지로는 돌아오지 않는다. */
  replace: (href: string) => write("replace", { page: href, pageKey: crypto.randomUUID() }, href),
  back: () => window.history.back(),
  forward: () => window.history.forward(),
};

export type SavedNavigation = { urls: string[]; index: number; scroll: number };

/** Preserve the back/forward stack only for this running instance. Never persist
 * search terms, drafts or history to the playback file. */
export function captureNavigation(): SavedNavigation | null {
  const nav = window.navigation;
  if (!nav?.currentEntry) return null;
  const urls: string[] = [];
  for (const item of nav.entries()) {
    if (!item.url) return null;
    const url = new URL(item.url);
    const path = url.pathname + url.search;
    if (url.origin !== location.origin || !isAppPath(path)) return null;
    urls.push(path);
  }
  const index = nav.currentEntry.index;
  if (urls[index] !== currentAddress()) return null;
  const page = [...document.querySelectorAll<HTMLElement>("[data-page-scroll]")].find((el) => el.getClientRects().length);
  return { urls, index, scroll: page?.scrollTop ?? 0 };
}

export async function restoreNavigation({ urls, index, scroll }: SavedNavigation): Promise<void> {
  if (!urls[index] || !urls.every(isAppPath)) return;
  router.replace(urls[0]);
  for (let i = 1; i < urls.length; i++) {
    if (playVideoId(urls[i])) setAddress("push", urls[i], { nowPlayingPanel: true });
    else router.push(urls[i]);
  }
  const nav = window.navigation;
  if (nav && index < urls.length - 1) {
    const key = nav.entries()[index]?.key;
    if (key) await nav.traverseTo(key).finished;
  }
  if (!scroll) return;
  // Lazy pages may have only a backdrop on the first commit. Stop once the
  // saved position is available or the user takes control.
  const abort = new AbortController();
  const stop = () => {
    observer.disconnect();
    window.clearTimeout(timeout);
    abort.abort();
  };
  const observer = new MutationObserver(() => {
    const page = document.querySelector<HTMLElement>("[data-page-scroll]");
    if (!page || page.scrollHeight - page.clientHeight < scroll) return;
    page.scrollTop = scroll;
    stop();
  });
  const timeout = window.setTimeout(stop, 5000);
  for (const event of ["pointerdown", "wheel", "keydown", "popstate"]) {
    window.addEventListener(event, stop, { capture: true, passive: true, signal: abort.signal });
  }
  observer.observe(document.getElementById("root")!, { subtree: true, childList: true });
}

export function useRouter(): typeof router {
  return router;
}

export function useHistoryNav(): { canBack: boolean; canForward: boolean } {
  return useSyncExternalStore(subscribe, getNavSnapshot);
}

/**
 * 페이지는 그대로 두고 주소만 바꾼다. `state`는 그 기록 항목에 함께 적어 둘 표시다(나중에 history.state로 읽는다).
 * 재생 패널이 쓴다: 펼치면 /play/영상ID 항목을 더하고(push), 펼친 채 곡이 바뀌면 그 항목의 주소만 고친다(replace).
 */
export function setAddress(mode: "push" | "replace", href: string, state?: Record<string, unknown>): void {
  write(mode, { ...state, page: entry.page, pageKey: entry.pageKey }, href);
}

/**
 * 지금 그려진 페이지의 주소(경로+검색어). 주소만 바꾼 기록 항목(재생 패널을 펼친 /play/영상ID)에서는 지금 주소가 아니라
 * 그 아래에 깔린 페이지의 주소다. 기록 항목에 적혀 있어 화면을 다시 불러와도 남는다.
 */
export function usePage(): string {
  return useSyncExternalStore(subscribe, getPage);
}

/** 지금 주소의 경로("/search") */
export function usePathname(): string {
  return useSyncExternalStore(subscribe, getPathname);
}

/**
 * 마운트된 시점의 경로와 달라지면(뒤로 가기·화면 이동 등) `onClose`를 부른다.
 * 열려 있는 팝오버·메뉴에서만 마운트해 닫혀 있을 때 불필요한 경로 구독 재렌더를 피한다.
 */
export function CloseOnPathnameChange({ onClose }: { onClose: () => void }) {
  const pathname = usePathname();
  const initialPathRef = useRef(pathname);
  useLayoutEffect(() => {
    if (pathname !== initialPathRef.current) onClose();
  }, [pathname, onClose]);
  return null;
}

/**
 * 앱 안의 페이지로 가는 링크. 그냥 누르면 문서를 새로 불러오지 않고 페이지만 옮긴다.
 * onClick이 기본 동작을 막았으면(곡 줄처럼 누르면 재생만 하는 링크) 옮기지 않는다.
 * Ctrl·Shift·Alt와 함께 누른 것은 아무 일도 하지 않는다. 브라우저라면 새 탭·새 창·내려받기지만 이 앱에는 창이 하나뿐이고,
 * 그대로 두면 Alt+클릭이 화면 주소를 파일로 내려받으려 한다.
 */
export function Link({ href, onClick, ...rest }: Omit<ComponentProps<"a">, "href"> & { href: string }) {
  const safeHref = isAppPath(href) ? href : "/";
  const navigate = (event: MouseEvent<HTMLAnchorElement>) => {
    onClick?.(event);
    if (event.defaultPrevented) return;
    event.preventDefault();
    if (event.button === 0 && !event.metaKey && !event.ctrlKey && !event.shiftKey && !event.altKey) router.push(safeHref);
  };
  return <a href={safeHref} onClick={navigate} {...rest} />;
}

const PageView = memo(function PageView({ page, render }: { page: string; render: (url: URL) => ReactNode }) {
  return render(new URL(page, window.location.origin));
});

/**
 * 지금 기록 항목의 페이지를 그린다. `render`는 주소를 받아 그 페이지를 돌려준다(늘 같은 함수여야 한다).
 * 최근에 본 페이지는 숨긴 채 남겨 두어(숨긴 동안 effect는 정리된다) 돌아오면 보던 상태 그대로다.
 */
export function PageOutlet({ render }: { render: (url: URL) => ReactNode }) {
  const current = useSyncExternalStore(subscribe, getPageEntry);
  const [kept, setKept] = useState<PageEntry[]>([current]);
  let pages = kept;
  if (kept.at(-1) !== current) {
    // 지금 페이지를 맨 뒤로 옮기고, 가장 오래전에 본 것부터 버린다.
    pages = [...kept.filter((page) => page.pageKey !== current.pageKey), current].slice(-MAX_PAGES);
    setKept(pages);
  }
  return pages.map((page) => (
    <Activity key={page.pageKey} mode={page === current ? "visible" : "hidden"}>
      <RenderBoundary scope="page" key={page.page}>
        <PageView page={page.page} render={render} />
      </RenderBoundary>
    </Activity>
  ));
}

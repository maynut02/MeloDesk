import path from "node:path";
import process from "node:process";
import { pathToFileURL } from "node:url";
import type {
  AccountStatus,
  AirPlayState,
  Bridge,
  Channel,
  Requests,
  Result,
  UpdateProgress,
} from "@/lib/bridge";
import type { PlayerKey, PlayerState } from "@/lib/player";
import type * as FreshRouterModule from "./freshRouter";
import type * as FreshStoresModule from "./freshStores";

type EventListenerFn = (event: unknown) => void;

export class MockStorage implements Storage {
  private map = new Map<string, string>();
  public throwOnGet = false;
  public throwOnSet = false;

  get length(): number {
    return this.map.size;
  }

  clear(): void {
    this.map.clear();
  }

  getItem(key: string): string | null {
    if (this.throwOnGet) throw new Error("MockStorage getItem failure");
    return this.map.has(key) ? (this.map.get(key) ?? null) : null;
  }

  key(index: number): string | null {
    return Array.from(this.map.keys())[index] ?? null;
  }

  removeItem(key: string): void {
    this.map.delete(key);
  }

  setItem(key: string, value: string): void {
    if (this.throwOnSet) throw new Error("MockStorage setItem failure");
    this.map.set(String(key), String(value));
  }
}

export type HistoryEntryRecord = {
  url: string;
  state: unknown;
};

type PendingTraversal = {
  delta: number;
};

export class MockLocation {
  private url: URL;

  constructor(initialHref: string) {
    this.url = new URL(initialHref);
  }

  setHref(href: string): void {
    this.url = new URL(href, this.url.origin);
  }

  get origin(): string {
    return this.url.origin;
  }

  get href(): string {
    return this.url.href;
  }

  get pathname(): string {
    return this.url.pathname;
  }

  get search(): string {
    return this.url.search;
  }

  get hash(): string {
    return this.url.hash;
  }
}

/**
 * Faithful browser History API mock with ASYNC `back()` / `forward()` / `go()`
 * dispatching `popstate` on a later task (matching Chromium/WebView2 behavior for B01).
 */
export class MockHistory {
  public stack: HistoryEntryRecord[];
  public pos: number;
  public throwOnPush: Error | null = null;
  public throwOnReplace: Error | null = null;
  private pendingTraversals: PendingTraversal[] = [];
  private scheduled = false;
  private location: MockLocation;
  private dispatchPopstate: () => void;

  constructor(location: MockLocation, dispatchPopstate: () => void, initialState: unknown = null) {
    this.location = location;
    this.dispatchPopstate = dispatchPopstate;
    this.stack = [{ url: location.href, state: initialState }];
    this.pos = 0;
  }

  get length(): number {
    return this.stack.length;
  }

  get state(): unknown {
    return this.stack[this.pos]?.state ?? null;
  }

  private resolveSameOrigin(url?: string | URL | null): string {
    if (url === undefined || url === null || url === "") return this.location.href;
    const resolved = new URL(String(url), this.location.href);
    if (resolved.origin !== this.location.origin) {
      throw new DOMException(
        `Blocked cross-origin history update to '${resolved.href}' from '${this.location.origin}'`,
        "SecurityError",
      );
    }
    return resolved.href;
  }

  pushState(state: unknown, _unused: string, url?: string | URL | null): void {
    if (this.throwOnPush) {
      const err = this.throwOnPush;
      this.throwOnPush = null;
      throw err;
    }
    const nextHref = this.resolveSameOrigin(url);
    this.stack = this.stack.slice(0, this.pos + 1);
    this.stack.push({ url: nextHref, state: structuredClone(state) });
    this.pos = this.stack.length - 1;
    this.location.setHref(nextHref);
  }

  replaceState(state: unknown, _unused: string, url?: string | URL | null): void {
    if (this.throwOnReplace) {
      const err = this.throwOnReplace;
      this.throwOnReplace = null;
      throw err;
    }
    const nextHref = this.resolveSameOrigin(url);
    this.stack[this.pos] = { url: nextHref, state: structuredClone(state) };
    this.location.setHref(nextHref);
  }

  private enqueueTraversal(delta: number): void {
    this.pendingTraversals.push({ delta });
    if (!this.scheduled) {
      this.scheduled = true;
      setImmediate(() => {
        this.drainPendingTraversals();
      });
    }
  }

  drainPendingTraversals(): void {
    this.scheduled = false;
    while (this.pendingTraversals.length > 0) {
      const next = this.pendingTraversals.shift()!;
      const targetPos = this.pos + next.delta;
      if (targetPos < 0 || targetPos >= this.stack.length) continue;
      this.pos = targetPos;
      this.location.setHref(this.stack[this.pos].url);
      this.dispatchPopstate();
    }
  }

  back(): void {
    this.enqueueTraversal(-1);
  }

  forward(): void {
    this.enqueueTraversal(1);
  }

  go(delta = 0): void {
    if (delta !== 0) this.enqueueTraversal(delta);
  }

  /** Simulates browser hash navigation (`#section`), pushing a null-state history entry and firing `popstate`. */
  navigateHash(hash: string): void {
    const normalized = hash.startsWith("#") ? hash : `#${hash}`;
    const nextUrl = new URL(this.location.href);
    nextUrl.hash = normalized;
    this.stack = this.stack.slice(0, this.pos + 1);
    this.stack.push({ url: nextUrl.href, state: null });
    this.pos = this.stack.length - 1;
    this.location.setHref(nextUrl.href);
    this.dispatchPopstate();
  }
}

export type BridgeCall = { channel: Channel; args: unknown[] };

export class MockBridge {
  public calls: BridgeCall[] = [];
  private handlers = new Map<string, (...args: unknown[]) => unknown>();
  private accountListeners = new Set<(status: AccountStatus) => void>();
  private airplayListeners = new Set<(state: AirPlayState) => void>();
  private updateProgressListeners = new Set<(progress: UpdateProgress) => void>();
  private playerStateListeners = new Set<(state: PlayerState) => void>();
  private playerKeyListeners = new Set<(key: PlayerKey) => void>();
  private playerJumpToListeners = new Set<(videoId: string) => void>();
  private playerCrossfadedListeners = new Set<(videoId: string) => void>();
  private windowMaxListeners = new Set<(max: boolean) => void>();
  private windowMiniListeners = new Set<(mini: boolean) => void>();

  onInvoke<K extends Channel>(
    channel: K,
    handler: (...args: Parameters<Requests[K]>) => Promise<Result<ReturnType<Requests[K]>>> | Result<ReturnType<Requests[K]>>,
  ): void {
    this.handlers.set(channel, handler as (...args: unknown[]) => unknown);
  }

  emitAccountChange(status: AccountStatus): void {
    for (const listener of [...this.accountListeners]) listener(status);
  }

  emitAirPlayState(state: AirPlayState): void {
    for (const listener of [...this.airplayListeners]) listener(state);
  }

  emitUpdateProgress(progress: UpdateProgress): void {
    for (const listener of [...this.updateProgressListeners]) listener(progress);
  }

  emitPlayerState(state: PlayerState): void {
    for (const listener of [...this.playerStateListeners]) listener(state);
  }

  get accountListenerCount(): number {
    return this.accountListeners.size;
  }

  get airplayListenerCount(): number {
    return this.airplayListeners.size;
  }

  get updateProgressListenerCount(): number {
    return this.updateProgressListeners.size;
  }

  asBridge(): Bridge {
    const add = <T>(set: Set<(v: T) => void>, fn: (v: T) => void): (() => void) => {
      set.add(fn);
      return () => {
        set.delete(fn);
      };
    };

    return {
      invoke: async <K extends Channel>(
        channel: K,
        ...args: Parameters<Requests[K]>
      ): Promise<Result<ReturnType<Requests[K]>>> => {
        this.calls.push({ channel, args });
        const handler = this.handlers.get(channel);
        if (!handler) {
          return { ok: false, error: `Unhandled mock IPC channel: ${channel}` };
        }
        return (await handler(...args)) as Result<ReturnType<Requests[K]>>;
      },
      onAccountChange: (handler) => add(this.accountListeners, handler),
      onWindowMaximize: (handler) => add(this.windowMaxListeners, handler),
      onWindowMiniMode: (handler) => add(this.windowMiniListeners, handler),
      onPlayerState: (handler) => add(this.playerStateListeners, handler),
      onPlayerKey: (handler) => add(this.playerKeyListeners, handler),
      onPlayerJumpTo: (handler) => add(this.playerJumpToListeners, handler),
      onPlayerCrossfaded: (handler) => add(this.playerCrossfadedListeners, handler),
      onAirPlayState: (handler) => add(this.airplayListeners, handler),
      onUpdateProgress: (handler) => add(this.updateProgressListeners, handler),
    };
  }
}

export class MockHTMLElement {
  public rect: { left: number; right: number; top: number; bottom: number; width: number; height: number };
  public offsetWidth: number;
  public offsetHeight: number;

  constructor(rect: { left: number; top: number; width: number; height: number }) {
    this.rect = {
      left: rect.left,
      top: rect.top,
      width: rect.width,
      height: rect.height,
      right: rect.left + rect.width,
      bottom: rect.top + rect.height,
    };
    this.offsetWidth = rect.width;
    this.offsetHeight = rect.height;
  }

  getBoundingClientRect(): DOMRect {
    return {
      ...this.rect,
      x: this.rect.left,
      y: this.rect.top,
      toJSON: () => this.rect,
    } as DOMRect;
  }
}

export class MockHTMLButtonElement extends MockHTMLElement {}

export type MockImageBehavior = (src: string) => {
  ok: boolean;
  width?: number;
  height?: number;
  rgba?: Uint8ClampedArray;
  delayMs?: number;
};

export type MockEnv = {
  location: MockLocation;
  history: MockHistory;
  localStorage: MockStorage;
  sessionStorage: MockStorage;
  bridge: MockBridge;
  innerWidth: number;
  innerHeight: number;
  rootFontSizePx: number;
  setImageBehavior: (fn: MockImageBehavior) => void;
  setViewport: (width: number, height: number, fontSizePx?: number) => void;
  flushHistory: () => Promise<void>;
  simulateReload: () => void;
  dispatchWindowEvent: (type: string) => void;
  dispatchDocumentEvent: (type: string) => void;
  restore: () => void;
};

type SavedGlobals = {
  window: unknown;
  document: unknown;
  localStorage: unknown;
  sessionStorage: unknown;
  getComputedStyle: unknown;
  innerWidth: unknown;
  innerHeight: unknown;
  HTMLElement: unknown;
  HTMLButtonElement: unknown;
  Image: unknown;
};

export function installMockEnv(options?: {
  href?: string;
  innerWidth?: number;
  innerHeight?: number;
  rootFontSizePx?: number;
}): MockEnv {
  const g = globalThis as Record<string, unknown>;
  const saved: SavedGlobals = {
    window: g.window,
    document: g.document,
    localStorage: g.localStorage,
    sessionStorage: g.sessionStorage,
    getComputedStyle: g.getComputedStyle,
    innerWidth: g.innerWidth,
    innerHeight: g.innerHeight,
    HTMLElement: g.HTMLElement,
    HTMLButtonElement: g.HTMLButtonElement,
    Image: g.Image,
  };

  const windowListeners = new Map<string, Set<EventListenerFn>>();
  const docListeners = new Map<string, Set<EventListenerFn>>();
  const localStorage = new MockStorage();
  const sessionStorage = new MockStorage();
  const location = new MockLocation(options?.href ?? "http://localhost:1420/");
  const bridge = new MockBridge();

  const dispatchTo = (map: Map<string, Set<EventListenerFn>>, type: string, event: unknown = { type }) => {
    const set = map.get(type);
    if (!set) return;
    for (const fn of [...set]) fn(event);
  };

  const history = new MockHistory(location, () => dispatchTo(windowListeners, "popstate"));

  let innerWidth = options?.innerWidth ?? 1280;
  let innerHeight = options?.innerHeight ?? 800;
  let rootFontSizePx = options?.rootFontSizePx ?? 16;
  let imageBehavior: MockImageBehavior = () => ({ ok: false });
  let lastImageRgba: Uint8ClampedArray = new Uint8ClampedArray(48 * 48 * 4);

  class MockImage {
    public crossOrigin = "";
    public decoding = "";
    public naturalWidth = 48;
    public naturalHeight = 48;
    public onload: (() => void) | null = null;
    public onerror: (() => void) | null = null;
    public _rgba: Uint8ClampedArray | null = null;

    set src(value: string) {
      const outcome = imageBehavior(value);
      const fire = () => {
        if (outcome.ok) {
          this.naturalWidth = outcome.width ?? 48;
          this.naturalHeight = outcome.height ?? 48;
          this._rgba = outcome.rgba ?? new Uint8ClampedArray(48 * 48 * 4).fill(128);
          this.onload?.();
        } else {
          this.onerror?.();
        }
      };
      if (outcome.delayMs && outcome.delayMs > 0) {
        setTimeout(fire, outcome.delayMs);
      } else {
        queueMicrotask(fire);
      }
    }
  }

  const mockCanvasContext = {
    clearRect() {},
    drawImage(img: MockImage) {
      if (img._rgba) lastImageRgba = img._rgba;
    },
    getImageData(_x: number, _y: number, w: number, h: number) {
      const expected = w * h * 4;
      if (lastImageRgba.length === expected) return { data: lastImageRgba };
      const resized = new Uint8ClampedArray(expected);
      resized.set(lastImageRgba.subarray(0, Math.min(expected, lastImageRgba.length)));
      return { data: resized };
    },
  };

  const mockDocument = {
    documentElement: { tagName: "HTML" },
    visibilityState: "visible" as DocumentVisibilityState,
    hidden: false,
    addEventListener(type: string, fn: EventListenerFn) {
      let set = docListeners.get(type);
      if (!set) {
        set = new Set();
        docListeners.set(type, set);
      }
      set.add(fn);
    },
    removeEventListener(type: string, fn: EventListenerFn) {
      docListeners.get(type)?.delete(fn);
    },
    createElement(tag: string) {
      if (tag === "canvas") {
        return {
          width: 0,
          height: 0,
          getContext: () => mockCanvasContext,
        };
      }
      return new MockHTMLElement({ left: 0, top: 0, width: 0, height: 0 });
    },
    querySelector: () => null,
    querySelectorAll: () => [],
  };

  const mockGetComputedStyle = () => ({
    fontSize: `${rootFontSizePx}px`,
    paddingTop: "0px",
    paddingBottom: "0px",
    paddingRight: "0px",
    getPropertyValue: () => "",
  });

  const mockWindow = {
    location,
    history,
    localStorage,
    sessionStorage,
    bridge: bridge.asBridge(),
    devicePixelRatio: 1,
    get innerWidth() {
      return innerWidth;
    },
    get innerHeight() {
      return innerHeight;
    },
    addEventListener(type: string, fn: EventListenerFn) {
      let set = windowListeners.get(type);
      if (!set) {
        set = new Set();
        windowListeners.set(type, set);
      }
      set.add(fn);
    },
    removeEventListener(type: string, fn: EventListenerFn) {
      windowListeners.get(type)?.delete(fn);
    },
    setTimeout: globalThis.setTimeout.bind(globalThis),
    clearTimeout: globalThis.clearTimeout.bind(globalThis),
    requestAnimationFrame: (cb: FrameRequestCallback) => Number(globalThis.setTimeout(() => cb(performance.now()), 0)),
    cancelAnimationFrame: (id: number) => globalThis.clearTimeout(id),
    getComputedStyle: mockGetComputedStyle,
  };

  g.window = mockWindow;
  g.document = mockDocument;
  g.localStorage = localStorage;
  g.sessionStorage = sessionStorage;
  g.getComputedStyle = mockGetComputedStyle;
  g.innerWidth = innerWidth;
  g.innerHeight = innerHeight;
  g.HTMLElement = MockHTMLElement;
  g.HTMLButtonElement = MockHTMLButtonElement;
  g.Image = MockImage;

  return {
    location,
    history,
    localStorage,
    sessionStorage,
    bridge,
    get innerWidth() {
      return innerWidth;
    },
    get innerHeight() {
      return innerHeight;
    },
    get rootFontSizePx() {
      return rootFontSizePx;
    },
    setImageBehavior(fn) {
      imageBehavior = fn;
    },
    setViewport(width, height, fontSizePx = 16) {
      innerWidth = width;
      innerHeight = height;
      rootFontSizePx = fontSizePx;
      g.innerWidth = width;
      g.innerHeight = height;
    },
    async flushHistory() {
      await new Promise<void>((resolve) => setImmediate(resolve));
      history.drainPendingTraversals();
      await Promise.resolve();
    },
    simulateReload() {
      windowListeners.clear();
      docListeners.clear();
    },
    dispatchWindowEvent(type) {
      dispatchTo(windowListeners, type);
    },
    dispatchDocumentEvent(type) {
      dispatchTo(docListeners, type);
    },
    restore() {
      const keys = Object.keys(saved) as (keyof SavedGlobals)[];
      for (const k of keys) {
        if (saved[k] === undefined) delete g[k];
        else g[k] = saved[k];
      }
    },
  };
}

type TestHooks = {
  useCallback?: <T extends (...args: never[]) => unknown>(fn: T) => T;
  useState?: <T>(initial: T | (() => T)) => [T, (next: T | ((prev: T) => T)) => void];
  useSyncExternalStore?: <T>(subscribe: (onStoreChange: () => void) => () => void, getSnapshot: () => T) => T;
};

type GlobalWithHooks = typeof globalThis & { __MELODESK_TEST_HOOKS__?: TestHooks };

export type ExternalStoreHandle<T> = {
  read: () => T;
  readonly notifications: number;
  resetCount: () => void;
  unmount: () => void;
};

/**
 * Mounts any production hook built on `useSyncExternalStore` (and optional `useCallback`),
 * capturing its real `subscribe` and `getSnapshot` callbacks with exact per-subscriber notification counting.
 */
export function mountExternalStore<T>(invokeHook: () => T): ExternalStoreHandle<T> {
  let capturedSubscribe: ((onChange: () => void) => () => void) | null = null;
  let capturedGetSnapshot: (() => T) | null = null;
  const g = globalThis as GlobalWithHooks;
  const prev = g.__MELODESK_TEST_HOOKS__;
  g.__MELODESK_TEST_HOOKS__ = {
    useCallback: (fn) => fn,
    useSyncExternalStore: <S>(subscribe: (onChange: () => void) => () => void, getSnapshot: () => S) => {
      capturedSubscribe = subscribe;
      capturedGetSnapshot = getSnapshot as unknown as () => T;
      return getSnapshot();
    },
  };
  try {
    invokeHook();
  } finally {
    g.__MELODESK_TEST_HOOKS__ = prev;
  }
  if (!capturedSubscribe || !capturedGetSnapshot) {
    throw new Error("mountExternalStore: hook did not invoke useSyncExternalStore");
  }
  let count = 0;
  const subscribeFn = capturedSubscribe as (onChange: () => void) => () => void;
  const snapshotFn = capturedGetSnapshot as () => T;
  const unsubscribe = subscribeFn(() => {
    count += 1;
  });
  return {
    read: () => snapshotFn(),
    get notifications() {
      return count;
    },
    resetCount() {
      count = 0;
    },
    unmount() {
      unsubscribe();
    },
  };
}

/**
 * Minimal stateful renderer for pure React components using `useSyncExternalStore` + `useState`
 * (used to test real `PageOutlet` LRU behavior in `src/router.tsx`).
 */
export function createHookRenderer<R>(renderFn: () => R): () => R {
  const states: unknown[] = [];
  return () => {
    let cursor = 0;
    const g = globalThis as GlobalWithHooks;
    const prev = g.__MELODESK_TEST_HOOKS__;
    g.__MELODESK_TEST_HOOKS__ = {
      useCallback: (fn) => fn,
      useSyncExternalStore: (_sub, getSnapshot) => getSnapshot(),
      useState: <T>(initial: T | (() => T)) => {
        const slot = cursor++;
        if (!(slot in states)) {
          states[slot] = typeof initial === "function" ? (initial as () => T)() : initial;
        }
        const setState = (next: T | ((p: T) => T)) => {
          states[slot] = typeof next === "function" ? (next as (p: T) => T)(states[slot] as T) : next;
        };
        return [states[slot] as T, setState];
      },
    };
    try {
      return renderFn();
    } finally {
      g.__MELODESK_TEST_HOOKS__ = prev;
    }
  };
}

let freshImportCounter = 0;

function freshModuleUrl(name: string): string {
  const dir = process.env.MELODESK_TEST_FRESH_DIR;
  if (!dir) {
    throw new Error("MELODESK_TEST_FRESH_DIR not set; run tests via `npm test` (`scripts/run-ts-tests.mjs`).");
  }
  freshImportCounter += 1;
  return `${pathToFileURL(path.join(dir, `${name}.mjs`)).href}?v=${freshImportCounter}`;
}

export async function loadFreshRouter(): Promise<typeof FreshRouterModule> {
  return (await import(freshModuleUrl("freshRouter"))) as typeof FreshRouterModule;
}

export async function loadFreshStores(): Promise<typeof FreshStoresModule> {
  return (await import(freshModuleUrl("freshStores"))) as typeof FreshStoresModule;
}

export async function flushMicrotasks(ticks = 6): Promise<void> {
  for (let i = 0; i < ticks; i += 1) {
    await Promise.resolve();
  }
}

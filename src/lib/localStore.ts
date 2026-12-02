/** 이 기기(localStorage)에만 저장하는 값 하나. 음량·음소거(usePlayer)가 쓴다. */
export type LocalStore<T> = {
  /** 지금 값. 처음 부를 때 저장소에서 읽는다. */
  read: () => T;
  /** 값을 바꿔 저장하고, 보고 있는 화면에 알린다. */
  write: (next: T) => void;
  subscribe: (listener: () => void) => () => void;
};

/**
 * 저장소의 한 칸(key)을 읽고 쓰는 창구를 만든다. `parse`는 저장된 글(없으면 null)을 값으로 바꾸고, 깨진 값도 받아 내야 한다.
 * 앱의 메인 창은 하나뿐이라(단일 인스턴스 락이 두 번째 실행을 막는다) 이 칸을 고치는 곳은 여기뿐이다. 한 번 읽은 뒤로는 읽어 둔 값이 곧 저장된 값이다.
 */
export function createLocalStore<T>(key: string, parse: (raw: string | null) => T): LocalStore<T> {
  const listeners = new Set<() => void>();
  let current: { value: T } | null = null;
  let lastRaw: string | null = null;

  return {
    read: () => {
      if (current === null) {
        let raw: string | null = null;
        try {
          raw = localStorage.getItem(key);
        } catch {
          // 저장소를 못 읽으면 빈 값으로 시작한다.
        }
        lastRaw = raw;
        current = { value: parse(raw) };
      }
      return current.value;
    },
    write: (next) => {
      if (current !== null && Object.is(current.value, next)) return;
      const serialized = JSON.stringify(next);
      if (current !== null && serialized === lastRaw) return;
      current = { value: next };
      lastRaw = serialized;
      try {
        localStorage.setItem(key, serialized);
      } catch {
        // 저장소에 못 쓰면(용량 초과 등) 앱을 끌 때까지만 유지된다.
      }
      for (const listener of listeners) listener();
    },
    subscribe: (listener) => {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
  };
}

/** 저장된 글을 JSON으로 읽는다. 없거나 깨졌으면 null이다. */
export function readJson(raw: string | null): unknown {
  try {
    return raw ? JSON.parse(raw) : null;
  } catch {
    return null;
  }
}

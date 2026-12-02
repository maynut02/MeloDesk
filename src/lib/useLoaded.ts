import { useCallback, useEffect, useState } from "react";
import { useRefreshRevision } from "@/router";

export type Loaded<T> = { state: "loading" } | { state: "ready"; value: T } | { state: "failed"; retry: () => void };

const LOADING = { state: "loading" } as const;

/**
 * 페이지가 그릴 값을 백엔드에서 받는다. `load`는 늘 같은 함수여야 하고(모듈에 둔 함수), `key`가 바뀌면 새로 받는다.
 * 페이지가 숨겨졌다 다시 보이거나(뒤로 가기), `revision`이 바뀌거나, 수동 새로고침(F5/새로고침 버튼)이 일어나면
 * 조용히 한 번 더 받아 새 값으로 바꾼다. 실패하면 `retry()`로 다시 시도할 수 있다.
 */
export function useLoaded<T>(load: (key: string) => Promise<T>, key: string, revision = 0): Loaded<T> {
  const manualRefresh = useRefreshRevision();
  const [attempt, setAttempt] = useState(0);
  const [result, setResult] = useState<{ key: string; loaded: Loaded<T> }>({ key, loaded: LOADING });

  const retry = useCallback(() => {
    setResult((previous) => (previous.key === key ? { key, loaded: LOADING } : previous));
    setAttempt((count) => count + 1);
  }, [key]);

  useEffect(() => {
    let stale = false;
    load(key).then(
      (value) => {
        if (stale) return;
        setResult((previous) =>
          previous.key === key && previous.loaded.state === "ready" && Object.is(previous.loaded.value, value)
            ? previous
            : { key, loaded: { state: "ready", value } },
        );
      },
      (error: unknown) => {
        console.warn("데이터를 불러오지 못했습니다.", error);
        if (stale) return;
        setResult((previous) =>
          previous.key === key && previous.loaded.state === "ready" ? previous : { key, loaded: { state: "failed", retry } },
        );
      },
    );
    return () => {
      stale = true;
    };
  }, [load, key, revision, manualRefresh, attempt, retry]);

  return result.key === key ? result.loaded : LOADING;
}

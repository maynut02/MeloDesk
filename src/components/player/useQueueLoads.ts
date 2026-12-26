import { useCallback, useLayoutEffect, useRef, useState, type RefObject } from "react";
import { api, apiErrorMessage } from "@/lib/api";
import type { MusicCollection } from "@/lib/music";
import { getLibraryRevision } from "@/lib/library";
import { mergePlaylist, storeQueue, type Queue, type QueueContinuation, type QueueSource } from "@/lib/queue";
import { showToast } from "@/lib/toast";

export type QueueLoad = "loading" | "failed" | null;
export type OnLoad = (request: Promise<MusicCollection> | null) => void;
type Job = QueueContinuation & {
  startIndex?: number;
  request: Promise<MusicCollection> | null;
};

function pausedJobs(pending?: readonly QueueContinuation[]) {
  const map = new Map<string, Job>();
  for (const { source, initial } of pending ?? []) {
    map.set(`${source.kind}:${source.id}`, { source, initial, request: null });
  }
  return map;
}

/** 상세 화면을 닫아도 이어받기는 큐에 남는다. 같은 목록의 재시도는 양쪽에서 같은 요청을 관찰한다. */
export function useQueueLoads(
  currentQueue: Queue,
  queue: RefObject<Queue>,
  commitQueue: (next: Queue) => void,
  restored?: readonly QueueContinuation[],
) {
  const [initialJobs] = useState(() => pausedJobs(restored));
  const jobs = useRef(initialJobs);
  const listeners = useRef(new Map<string, Set<OnLoad>>());
  const [progress, setProgress] = useState<{ status: QueueLoad }>(() => ({ status: restored?.length ? "failed" : null }));

  useLayoutEffect(() => {
    if (currentQueue.index !== -1) storeQueue(currentQueue, jobs.current.size ? jobs.current.values() : undefined);
  }, [currentQueue, progress]);

  const publish = useCallback(() => {
    let status: QueueLoad = null;
    for (const job of jobs.current.values()) {
      status = job.request ? "loading" : "failed";
      if (status === "failed") break;
    }
    setProgress({ status });
  }, []);

  const run = useCallback(function run(job: Job, first = false) {
    const { kind, id, shuffle } = job.source;
    const key = `${kind}:${id}`;
    const request = (async () => {
      if (kind === "album") return api.album(id);
      // 이전 편집 시점의 응답을 새로 고친 상세 화면과 재생목록에 되돌려 쓰지 않는다.
      let revision: number;
      let page: MusicCollection;
      do {
        revision = getLibraryRevision();
        page = await api.playlistPage(id, first ? "first" : "all");
      } while (revision !== getLibraryRevision() && jobs.current.get(key) === job);
      return page;
    })();
    job.request = request;
    jobs.current.set(key, job);
    publish();
    for (const notify of listeners.current.get(key) ?? []) notify(request);

    const settle = (collection: MusicCollection | null, error?: unknown) => {
      if (jobs.current.get(key) !== job) return;
      if (collection) {
        const current = queue.current;
        const next = mergePlaylist(current, job.initial, collection.tracks, collection.playlistProgress ? undefined : job.startIndex, shuffle);
        commitQueue(next);
        if (collection.playlistProgress && next.tracks.length > current.tracks.length) {
          // 재시도 대기 중에 지운 줄도 이미 받은 것으로 센다.
          job.initial = [...job.initial, ...next.tracks.slice(current.tracks.length)];
        }
      }
      if (first && collection?.playlistProgress) {
        run(job);
        return;
      }
      if (queue.current.index === -1) {
        jobs.current.delete(key);
        showToast(apiErrorMessage(error, collection && !collection.playlistProgress
          ? "재생할 수 있는 곡이 없습니다." : "목록을 불러오지 못했습니다. 다시 시도해 주세요."), "error");
      } else if (!collection || collection.playlistProgress) {
        job.request = null;
        showToast(apiErrorMessage(error, "일부 곡을 불러오지 못했습니다. 현재 재생목록에서 다시 시도하세요."), "error");
      } else {
        jobs.current.delete(key);
      }
      publish();
    };
    void request.then((collection) => settle(collection), (error: unknown) => settle(null, error));
  }, [commitQueue, publish, queue]);

  const loadQueue = useCallback((source: QueueSource, startIndex?: number, first = false) => {
    const existing = jobs.current.get(`${source.kind}:${source.id}`);
    if (!existing?.request) run(existing ?? { source, initial: queue.current.tracks, startIndex, request: null }, first && !existing);
  }, [queue, run]);

  const retryQueue = useCallback((playlistId?: string) => {
    let handled = false;
    for (const job of jobs.current.values()) {
      if (playlistId !== undefined && (job.source.kind !== "playlist" || job.source.id !== playlistId)) continue;
      handled = true;
      if (!job.request) run(job);
    }
    return handled;
  }, [run]);

  const watchPlaylist = useCallback((id: string, onLoad: OnLoad) => {
    const key = `playlist:${id}`;
    const observers = listeners.current.get(key) ?? new Set<OnLoad>();
    listeners.current.set(key, observers);
    observers.add(onLoad);
    const job = jobs.current.get(key);
    if (job) onLoad(job.request);
    return () => {
      observers.delete(onLoad);
      if (!observers.size) listeners.current.delete(key);
    };
  }, []);

  const pendingLoads = useCallback(() => jobs.current.size
    ? Array.from(jobs.current.values(), ({ source, initial }) => ({ source, initial }))
    : undefined, []);
  const cancelLoads = useCallback((pending?: readonly QueueContinuation[]) => {
    if (!jobs.current.size && !pending?.length) return;
    jobs.current = pausedJobs(pending);
    publish();
  }, [publish]);
  const hasLoads = useCallback(() => jobs.current.size > 0, []);
  return { queueLoad: progress.status, loadQueue, retryQueue, watchPlaylist, pendingLoads, cancelLoads, hasLoads };
}

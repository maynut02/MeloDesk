import type { PlayerState } from "@/lib/player";

import { control, delay, report, until, visible } from "./window";
const action = (text: string) => until(text, () =>
  [...document.querySelectorAll("main button")].find((b): b is HTMLButtonElement =>
    b instanceof HTMLButtonElement && b.textContent?.trim() === text && !b.disabled && !!b.getClientRects().length));
const menuItem = (label: string) => until(label, () =>
  [...document.querySelectorAll<HTMLButtonElement>('button[role="menuitem"]')].find(
    (el) => el.textContent?.includes(label) && !el.closest("[inert]") && el.getClientRects().length));
const rowMenu = async (area: string, index: number) =>
  (await until(`곡 메뉴 ${index}`, () =>
    visible<HTMLButtonElement>(`${area} li[data-index="${index}"] button[aria-haspopup="menu"]`))).click();

async function run() {
  history.replaceState(null, "", "/playlist/PLMeloDeskE2E");
  // These modules read the initial route or install the Tauri bridge on import.
  await import("@/main");
  const { api } = await import("@/lib/api");
  const { parseManualLyrics } = await import("@/lib/lyrics");
  const id = (index: number) => "MDE" + String(index).padStart(8, "0");
  const save = async (videoId: string, text: string) => api.saveLyrics(videoId, {
    source: "manual", text, preview: parseManualLyrics(text),
  }, (await api.lyricsSnapshot(videoId)).lyricsVersion);
  const dialogButton = (label: string) => until(label, () =>
    [...document.querySelectorAll<HTMLButtonElement>("dialog[open] button")].find(
      (b) => b.closest("dialog")?.matches(":modal") && b.textContent?.trim() === label && b.getClientRects().length));
  const prepareLyrics = async () => {
    await save(id(0), "처음 쓴 가사");
    for (let i = 7; i >= 0; --i) {
      const text = i === 1 ? "달빛 아래\n\n나란히 걷는 길" : i === 6 ? "First line\nSecond line" :
        "[00:01.20]파란 시간\n[00:01.20]Blue hour\n[00:04.50]창가에 머물러";
      await save(id(i), text);
    }
    document.documentElement.setAttribute("data-e2e-fail-lyrics", "");
    document.addEventListener("click", (event) => {
      if (event.target instanceof Element && event.target.closest('[data-render-recovery="page"] button')) {
        document.documentElement.removeAttribute("data-e2e-fail-lyrics");
      }
    }, true);
  };
  const { readStoredQueue } = await import("@/lib/queue");
  const verifyPage = async (count: number, retry = false) => {
    const label = count.toLocaleString("ko-KR") + "곡";
    await until(label, () => [...document.querySelectorAll("main header p")].some((el) => el.textContent?.startsWith(label)));
    const page = await api.playlistPage("PLMeloDeskE2E");
    if (page.tracks.length !== count || !page.tracks.every((t, i) => t.videoId === id(i === 65 ? 4 : i) && t.setVideoId === `row${i}`)
      || Boolean(page.playlistProgress) !== (count < 2123) || Boolean(page.playlistProgress?.retry) !== retry)
      throw new Error(`잘못된 곡 순서 또는 개수 ${count}`);
    if (visible("main")?.textContent?.includes("더 불러오기")) throw new Error("수동 로딩 버튼");
    await report(`✓ ${count}곡 순서 및 ${retry ? "재시도" : "로딩"} 상태`);
  };
  await verifyPage(64);
  if (import.meta.env.E2E_PREVIEW) return prepareLyrics();
  const scroll = await until("목록 스크롤", () => visible("[data-page-scroll]"));
  scroll.scrollTop = scroll.scrollHeight;
  const retry = await action("다시 시도");
  await verifyPage(64, true);
  retry.click();
  await verifyPage(128);
  scroll.scrollTop = scroll.scrollHeight;
  await verifyPage(192);
  const { refreshCurrentPage } = await import("@/router");
  const playlistPage = api.playlistPage;
  let depth = 0;
  scroll.scrollTop = Math.round(scroll.scrollHeight * 0.65);
  await until("새로고침 전 목록 중간", () => visible("main li[data-index='126']"));
  const previousTop = scroll.scrollTop;
  api.playlistPage = async (...args) => {
    const value = await playlistPage(...args);
    depth = value.tracks.length;
    return value;
  };
  try {
    await refreshCurrentPage();
    await until("갱신한 목록", () => depth);
    await verifyPage(192);
    if (Math.abs(scroll.scrollTop - previousTop) > 2) {
      throw new Error(`갱신 시 탐색 위치 변경: ${previousTop} → ${scroll.scrollTop} / ${scroll.scrollHeight}`);
    }
    await report("✓ 캐시를 비운 뒤에도 192곡과 탐색 위치 유지");
  } finally {
    api.playlistPage = playlistPage;
  }

  let last: PlayerState | undefined;
  const state = async (index: number, status: PlayerState["status"], min = 0) => {
    try {
      return await until(`${index + 1}번 곡 ${status}`, async () => {
        last = await api.playerState();
        return last.videoId === id(index) && last.status === status && last.positionMs >= min ? last : null;
      });
    } catch (err) {
      throw new Error(`${err} / ${JSON.stringify(last)}`);
    }
  };
  const clickRow = async (index: number) => {
    // The virtual list starts below a variable-height header. Measure a real row
    // rather than treating the whole page's scroll height as the list height.
    const sample = await until(`목록 ${index + 1}번 곡 위치 측정`, () => visible<HTMLLIElement>("main li[data-index]"));
    const view = sample.closest<HTMLElement>("[data-page-scroll]")!;
    const list = sample.closest("ol")!;
    const height = sample.getBoundingClientRect().height;
    const listTop = list.getBoundingClientRect().top - view.getBoundingClientRect().top + view.scrollTop;
    const target = listTop + (index + 0.5) * height - view.clientHeight / 2;
    view.scrollTo({ top: target, behavior: "instant" });
    const row = await until(`목록 ${index + 1}번 곡 선택`, () => {
      const button = visible<HTMLButtonElement>(`main li[data-index="${index}"] [data-row-main]`);
      if (!button) return null;
      const bounds = view.getBoundingClientRect();
      const { top, bottom } = button.getBoundingClientRect();
      return top >= bounds.top && bottom <= bounds.bottom ? button : null;
    }).catch((error) => {
      const rows = list.querySelectorAll<HTMLElement>("li[data-index]");
      const actual = list.querySelector(`[data-index="${index}"]`)?.getBoundingClientRect();
      throw new Error(`${error}: ${JSON.stringify({
        selected: readStoredQueue()?.index, target, height, listTop, scrollTop: view.scrollTop,
        first: rows[0]?.dataset.index, last: rows[rows.length - 1]?.dataset.index,
        top: actual?.top, bottom: actual?.bottom, viewport: view.clientHeight,
        focus: document.activeElement?.closest("li")?.dataset.index,
      })}`);
    });
    row.click();
  };
  // Hold one real IPC response until the user has cleared the partially loaded queue.
  const invoke = window.bridge.invoke;
  const { resolve: release, promise: gate } = Promise.withResolvers<void>();
  let received = false;
  window.bridge.invoke = async (channel, ...args) => {
    const response = await invoke(channel, ...args);
    if (channel === "music:playlistPage" && args[1] === "all") {
      received = true;
      await gate;
    }
    return response;
  };
  try {
    await clickRow(65);
    await state(4, "playing", 100);
    if (readStoredQueue()?.index !== 65) throw new Error("이어받기 중 중복 곡 위치 오류");
    await until("이어받기 요청", () => received && readStoredQueue()?.tracks.length === 192);
    const blocked = await until("이어받기 중 저장 제한", () =>
      visible<HTMLButtonElement>('[data-queue-dock] button[aria-label^="플레이리스트로 저장"][aria-disabled="true"]'));
    blocked.click();
    if (visible('[data-queue-dock] form')) throw new Error("일부 대기열 저장 허용");
    (await control("현재 재생목록 비우기")).click();
    await until("현재 곡만 남기기", () => readStoredQueue()?.tracks.length === 1);
  } finally {
    window.bridge.invoke = invoke;
    release();
  }
  await verifyPage(2123);
  if (readStoredQueue()?.tracks.length !== 1 || readStoredQueue()?.tracks[0].videoId !== id(4))
    throw new Error("이어받기가 비운 목록을 되살림");
  await report("✓ 대기 중인 전체 목록이 도착해도 비운 재생목록 유지");
  await clickRow(65);
  await state(4, "playing", 100);
  await until("중복 곡 재생 위치", () => {
    const queue = readStoredQueue();
    return queue?.index === 65 && queue.tracks.length === 2123 && queue.tracks[4].videoId === queue.tracks[65].videoId;
  });
  await until("선택한 줄 표시", () => visible('main li[data-index="65"][aria-current="true"]'));
  const saveQueue = await until("대용량 재생목록 저장 한도 안내", () =>
    visible<HTMLButtonElement>('[data-queue-dock] button[aria-label*="저장"][aria-label*="500곡"]'));
  if (saveQueue.getAttribute("aria-disabled") !== "true") throw new Error("저장 한도 초과 허용");
  saveQueue.click();
  if (visible('[data-queue-dock] input[aria-label="플레이리스트 이름"]')) throw new Error("대용량 목록 저장 양식 노출");
  scroll.scrollTop = 0;
  await until("첫 번째 중복 항목", () => visible('main li[data-index="4"]'));
  if (visible('main li[data-index="4"][aria-current="true"]')) throw new Error("중복 곡 동시 강조");
  await rowMenu("main", 4);
  (await menuItem("다음에 재생")).click();
  await until("재생 중인 곡과 같은 영상의 다른 항목 이동", () => {
    const queue = readStoredQueue();
    return queue?.index === 64 && queue.tracks[64].setVideoId === "row65" && queue.tracks[65].setVideoId === "row4";
  });
  // Closing the menu returns focus to its trigger, which can scroll back to row 4.
  await until("곡 메뉴 초점 복귀", () => document.activeElement?.matches('main li[data-index="4"] button[aria-haspopup="menu"]'));
  await report("✓ 같은 영상의 다른 항목만 다음 곡으로 이동");
  await api.seek(4000);
  await state(4, "playing", 3900);
  (await control("재생 화면 열기: 먼 바다")).click();
  (await control("반복")).click();
  (await control("전체 반복")).click();
  await control("한 곡 반복");
  (await control("다음 곡")).click();
  await until("같은 영상의 다음 항목", () => {
    const queue = readStoredQueue();
    return queue?.tracks[queue.index]?.setVideoId === "row4";
  });
  await control("반복");
  await until("중복 항목 처음부터 재생", async () => {
    const current = await api.playerState();
    return current.videoId === id(4) && current.status === "playing" && current.positionMs < 1500;
  });
  (await control("재생 화면 접기")).click();
  await control("재생 화면 열기: 먼 바다");
  await report("✓ 같은 영상의 다른 항목에서 처음부터 재생하고 한 곡 반복 해제");
  await clickRow(65);
  await until("원래 재생목록 복구", () => readStoredQueue()?.index === 65);
  (await control("다음 곡")).click();
  await state(66, "playing");
  await report("✓ 중복 항목 선택, 500곡 저장 제한 및 다음 곡");
  if (document.querySelectorAll("main li[data-index]").length > 100) throw new Error("목록 가상화 해제");
  await clickRow(2122);
  await state(2122, "playing", 100);
  await until("패널에서 2,123번째 곡 표시", () => {
    const row = visible('[data-queue-dock] li[data-index="2122"][aria-current="true"]');
    const panel = row?.closest("[data-queue-dock]");
    if (!row || !panel) return false;
    const bounds = panel.getBoundingClientRect();
    const rect = row.getBoundingClientRect();
    return rect.top >= bounds.top && rect.bottom <= bounds.bottom;
  });
  await report("✓ 2,123번째 곡 선택 및 재생");
  await clickRow(0);
  await state(0, "playing", 150);
  // The seek command publishes its target before the decoder lands on an AAC frame.
  // Take the recovery baseline after playback has advanced past that frame and paused.
  await api.seek(4100);
  await state(0, "playing", 4250);
  (await control("일시정지")).click();
  await state(0, "paused");
  // The engine publishes Paused immediately and once more after the output fade (up to 60 ms).
  await delay(150);
  const paused = await state(0, "paused");
  await delay(300);
  if ((await state(0, "paused")).positionMs !== paused.positionMs) throw new Error("일시정지 중 위치 변경");
  const failPlayer = async (close: boolean) => {
    document.documentElement.setAttribute("data-e2e-fail-player", "");
    (await control("재생 화면 열기: 파란 시간")).click();
    const recovery = await until("재생 화면 오류 격리", () =>
      visible<HTMLButtonElement>(`[data-render-recovery="player"] button:${close ? "last-child" : "first-child"}`));
    document.documentElement.removeAttribute("data-e2e-fail-player");
    recovery.click();
    if (!close) (await control("재생 화면 접기")).click();
    await control("재생 화면 열기: 파란 시간");
  };
  await api.setVolume(37);
  await api.setMuted(true);
  const held = await state(0, "paused", 4000);
  await failPlayer(false);
  const recovered = await state(0, "paused");
  if (held.positionMs !== recovered.positionMs || recovered.volume !== 37 || !recovered.muted ||
      readStoredQueue()?.index !== 0) {
    throw new Error(`오류 복구가 일시정지 상태를 변경함: ${JSON.stringify({ held, recovered, index: readStoredQueue()?.index })}`);
  }
  (await control("재생")).click();
  const playing = await state(0, "playing", held.positionMs + 150);
  await failPlayer(true);
  const continued = await state(0, "playing");
  if (continued.positionMs < playing.positionMs || continued.volume !== 37 || !continued.muted)
    throw new Error("재생 화면 닫기가 재생을 초기화함");
  await api.setMuted(false);
  await report("✓ 실제 오디오 출력, 일시정지·재개, 재생 화면 오류 후 위치·음량·음소거 유지");

  (await control("재생 화면 열기: 파란 시간")).click();
  const seek = await until("재생 위치", () => visible<HTMLInputElement>('input[aria-label="재생 위치"]'));
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(seek, "10500");
  seek.dispatchEvent(new Event("input", { bubbles: true }));
  await state(0, "playing", 9500);
  await state(1, "playing", 80);
  await report("✓ 구간 이동 및 곡 종료 후 자동 전환");
  (await control("이전 곡")).click();
  await state(0, "playing");
  (await control("다음 곡")).click();
  await state(1, "playing");
  (await control("다음 곡")).click();
  if ((await state(2, "error")).error !== "account") throw new Error("로그인 오류 누락");
  await until("계정 연결", () => visible("[data-recovery]")?.textContent === "계정 연결");
  (await control("다음 곡")).click();
  await state(3, "playing", 100);
  (await control("일시정지")).click();
  await state(3, "paused");
  await report("✓ 이전·다음 곡, 계정 오류 및 다음 곡 복구");
  await prepareLyrics();
  await api.jumpToTrack(id(1), 1);
  await state(1, "playing", 100);
  await api.pause();
  await state(1, "paused");
  (await control("더보기")).click();
  (await menuItem("싱크 맞추기")).click();
  (await dialogButton("가사 수정")).click();
  const manual = await until("일반 가사 원문", () => visible<HTMLTextAreaElement>('dialog[open] textarea[aria-label="가사 직접 입력"]'));
  if (manual.value.trim() !== "달빛 아래\n\n나란히 걷는 길") throw new Error("연 구분 소실");
  (await dialogButton("싱크 맞추기")).click();
  (await dialogButton("다음 줄 시작")).click();
  (await dialogButton("가사 수정")).click();
  (await dialogButton("이어서 맞추기")).click();
  await until("싱크 초안 복원", () => visible("dialog[open]")?.textContent?.includes("1/2줄"));
  (await until("가사 편집 닫기", () => visible<HTMLButtonElement>('dialog[open] [aria-label="닫기"]'))).click();
  (await dialogButton("저장하지 않고 닫기")).click();
  await until("가사 편집 종료", () => !visible("dialog[open]"));
  await report("✓ 연 구분 및 부분 싱크 초안 유지");

  const { aiConfig, translateLyricsWithAi, cancelAiTranslation, saveTranslations } = api;
  // Load the actual AI store only after the playback bridge has booted.
  const { refreshAiConfig, DEFAULT_AI_TRANSLATION_OPTIONS } = await import("@/lib/aiTranslate");
  const generation = Promise.withResolvers<void>();
  const saving = Promise.withResolvers<void>();
  let generated = 0;
  let cancelled = 0;
  let saves = 0;
  api.aiConfig = async () => ({
    providers: [{ provider: "custom", configured: true, customModel: "fixture", hasApiKey: false,
      keyHint: null, baseUrl: null, fetchedModels: [] }],
    selectedProvider: "custom", selectedModel: "fixture", options: DEFAULT_AI_TRANSLATION_OPTIONS,
  });
  api.translateLyricsWithAi = async ({ provider, model }) => {
    if (++generated === 1) await generation.promise;
    return { provider, model, translations: ["첫 줄", "둘째 줄"] };
  };
  api.cancelAiTranslation = async () => { cancelled++; return true; };
  api.saveTranslations = async (...args) => {
    saves++;
    await saving.promise;
    return saveTranslations(...args);
  };
  try {
    await refreshAiConfig();
    await api.jumpToTrack(id(6), 6);
    await state(6, "playing", 100);
    await api.pause();
    (await control("AI 번역")).click();
    await until("번역 생성 시작", () => generated === 1);
    (await control("AI 번역 취소")).click();
    generation.resolve();
    await until("생성 중 취소", () => cancelled === 1);
    (await control("AI 번역")).click();
    const busy = await control("AI 번역 저장 중");
    if (!busy.disabled || saves !== 1) throw new Error("생성 취소 후 저장되거나 저장 단계 취소 가능");
    busy.click();
    saving.resolve();
    await until("번역 커밋", async () => (await api.storedLyrics(id(6)))?.lines[0].translation === "첫 줄");
    if (cancelled !== 1) throw new Error("저장 중 취소됨");
    await report("✓ AI 번역 생성 취소, 늦은 응답 무시, 저장 단계 취소 차단 및 실제 DB 반영");
  } finally {
    generation.resolve();
    saving.resolve();
    Object.assign(api, { aiConfig, translateLyricsWithAi, cancelAiTranslation, saveTranslations });
    await refreshAiConfig();
  }
  await api.jumpToTrack(id(3), 3);
  await state(3, "playing", 100);
  await api.pause();
  await state(3, "paused");
  const { lyricsFileText } = await import("@/lib/lyricsExport");
  const timed = await api.storedLyrics(id(0));
  const plain = await api.storedLyrics(id(1));
  if (!timed?.synced || !lyricsFileText(timed).startsWith("[00:01.20] 파란 시간\r\n[00:01.20] Blue hour"))
    throw new Error("LRC 시각 또는 번역 누락");
  if (!plain || plain.synced || lyricsFileText(plain) !== "달빛 아래\r\n\r\n나란히 걷는 길\r\n")
    throw new Error("TXT 연 구분 누락");
  const marked = lyricsFileText({ synced: false, lines: [
    { startMs: 0, text: "[00:01]Literal", translation: "번역" },
    { startMs: 0, text: "↳ 원문", stanza: true },
  ] });
  const preview = parseManualLyrics(marked);
  const stale = (await api.lyricsSnapshot(id(7))).lyricsVersion;
  await api.saveLyrics(id(7), { source: "manual", text: marked, preview }, stale);
  const { lyrics: stored, lyricsVersion } = await api.lyricsSnapshot(id(7));
  if (!stored || stored.synced || stored.lines.length !== 2 || stored.lines[0].translation !== "번역"
    || stored.lines[1].text !== "↳ 원문" || !stored.lines[1].stanza) throw new Error("TXT 재입력 손실");
  if (await api.saveLyrics(id(7), { source: "manual", text: marked, preview: plain }, lyricsVersion).then(() => true, () => false))
    throw new Error("다른 미리보기 저장 허용");
  for (const request of [
    () => api.saveLyrics(id(7), { source: "manual", text: marked, preview }, stale),
    () => api.deleteLyrics(id(7), stale),
    () => api.shiftLyrics(id(7), 500, stale),
    () => api.saveTranslations(id(7), ["stale", "stale"], stale),
  ]) {
    if (await request().then(() => true, () => false)) throw new Error("이전 버전으로 가사 변경 허용");
  }
  await api.saveTranslations(id(7), ["new", ""], lyricsVersion);
  if ((await api.storedLyrics(id(7)))?.lines[0].translation !== "new") throw new Error("최신 번역 저장 실패");
  const missing = "ZZZ00000000";
  await save(missing, marked);
  const first = await api.songsWithLyrics(4);
  const rest = await api.songsWithLyrics(5, 4);
  const tracks = [...first.tracks, ...rest.tracks];
  if (first.total !== 9 || rest.total !== 9 || new Set(tracks.map((t) => t.videoId)).size !== 9
    || !tracks.some((t) => t.videoId === missing && t.title === missing)) throw new Error("가사 목록 누락");
  await report("✓ TXT 번역 재입력, 미리보기·번역 충돌 거부, 가사 목록 페이지 및 제목 대체");
  (await control("재생 화면 접기")).click();
  const before = await state(3, "paused");
  (await until("가사 목록 이동", () => visible<HTMLAnchorElement>('nav a[href="/lyrics"]'))).click();
  const recover = await until("화면 오류 격리", () => visible<HTMLButtonElement>('[data-render-recovery="page"] button'));
  if (!visible("nav") || !visible("[data-queue-dock]")) throw new Error("화면 오류가 다른 영역에 전파됨");
  recover.click();
  const { readLyricsFile } = await import("@/lib/lyricsFile");
  for (const [name, source] of [["test.LRC", timed], ["test.txt", plain]] as const) {
    const exported = lyricsFileText(source);
    const opened = await readLyricsFile(new File(["\ufeff", exported], name));
    if (opened !== exported.replaceAll("\r\n", "\n")) throw new Error("파일 읽기 오류");
  }
  for (const file of [new File(["bad"], "test.json"), new File([], "empty.txt"), new File(["\0"], "bad.lrc")]) {
    if (await readLyricsFile(file).then(() => true, () => false)) throw new Error("잘못된 파일 허용");
  }
  await control("파란 시간 더보기");
  if (visible("main")?.textContent?.includes("전체 백업")) throw new Error("백업 버튼 중복");
  (await control("설정")).click();
  (await menuItem("백업 및 복원")).click();
  await menuItem("전체 백업");
  await menuItem("백업 복원");
  const sizes = [...document.querySelectorAll<HTMLButtonElement>('[aria-label="글자 크기"] [role="menuitemradio"]')];
  if (sizes.length !== 3 || sizes[1] !== document.activeElement || sizes[1].getAttribute("aria-checked") !== "true") {
    throw new Error("기본 가사 크기 선택 및 초점");
  }
  for (const index of [0, 2, 1]) {
    sizes[index].click();
    await until("가사 크기 변경", () => sizes[index].getAttribute("aria-checked") === "true");
  }
  await report("✓ 가사 글자 크기 선택");
  (await control("설정")).click();
  await report("✓ LRC·TXT 열기, 잘못된 파일 거부, 설정의 가사 백업·복원 메뉴");
  (await control("파란 시간 더보기")).click();
  await until("가사 내보내기 메뉴", () => [...document.querySelectorAll('[role="menuitem"]')].some(
    (item) => item.textContent?.includes("가사 내보내기") && item.getClientRects().length));
  const after = await state(3, "paused");
  if (before.positionMs !== after.positionMs || readStoredQueue()?.index !== 3) throw new Error("복구 시 재생 위치 변경");
  await report("✓ LRC 번역, TXT 연 구분, 페이지 오류 격리 및 재생 위치 유지");
  // Fill two conflict pages and keep one previously unknown song in the backup.
  for (let i = 8; i <= 100; i++) {
    await save(id(i), marked);
  }
  const { openLyricsBackup } = await import("@/components/LyricsRestoreDialog");
  await openLyricsBackup();
  const nextPage = () => until("다음 페이지", () =>
    [...document.querySelectorAll<HTMLButtonElement>('dialog[open] [aria-label="페이지 이동"] button')]
      .findLast((b) => b.textContent === "다음" && !b.disabled && b.getClientRects().length));
  (await nextPage()).click();
  await until("두 번째 복원 페이지", () => document.querySelectorAll('dialog[open] input[type="checkbox"]').length === 1);
  (await dialogButton("비교")).click();
  await until("워커의 비교 결과", () => visible("dialog[open] tbody"));
  for (let page = 1; page <= 6; ++page) {
    (await nextPage()).click();
    await until(`비교 ${page + 1}페이지`, () => visible("dialog[open] tbody")?.textContent?.includes(`복원 100-${page * 100}`));
  }
  (await dialogButton("백업 선택")).click();
  (await dialogButton("2곡 복원")).click();
  await until("선택 복원 완료", () => !document.querySelector("dialog[open]"));
  if ((await api.storedLyrics(id(100)))?.lines[600]?.text !== "복원 100-600" ||
      (await api.storedLyrics(id(101)))?.lines[0]?.text !== "복원 101-0" ||
      (await api.storedLyrics(id(0)))?.lines[0]?.translation !== "Blue hour" ||
      !(await api.lyricsHistory(id(100))).length) throw new Error("선택 복원 또는 버전 보존 실패");
  // The router keeps earlier pages mounted and hidden. Count only the current page.
  const shownSongs = (n: number) => visible('main [role="status"]')?.textContent === `전체 103곡 중 ${n}곡 표시`;
  await until("복원 후 가사 첫 페이지", () => shownSongs(50));
  (await action("더 불러오기")).click();
  await until("가사 다음 페이지", () => shownSongs(100));
  (await action("더 불러오기")).click();
  await until("가사 마지막 페이지", () => shownSongs(103));
  if (visible("main")?.textContent?.includes("더 불러오기")) throw new Error("가사 목록 끝에서 더 불러오기 노출");
  const lyricsScroll = await until("가사 목록 스크롤", () => visible("[data-page-scroll]"));
  lyricsScroll.scrollTop = lyricsScroll.scrollHeight;
  await until("가사 목록 끝", () => visible("main li[data-index='102']"));
  const bottom = lyricsScroll.scrollTop;
  const loadSongs = api.songsWithLyrics;
  let refreshed = false;
  api.songsWithLyrics = async (...args) => {
    const result = await loadSongs(...args);
    if ((args[1] ?? 0) + result.tracks.length >= 103) refreshed = true;
    return result;
  };
  try {
    await refreshCurrentPage();
    await until("새로고침 후 깊이 복원", () => refreshed && shownSongs(103));
    const frame = Promise.withResolvers<number>();
    requestAnimationFrame(frame.resolve);
    await frame.promise;
    if (Math.abs(lyricsScroll.scrollTop - bottom) > 2 || !visible("main li[data-index='102']")) {
      throw new Error("새로고침 후 가사 목록 위치 변경");
    }
  } finally {
    api.songsWithLyrics = loadSongs;
  }
  await report("✓ 대용량 복원·비교 페이지, 선택 교체와 새 곡 추가, 기존 가사·버전 보존");

  // Supply only the browse cards; the playlists still go through real IPC and the Rust parser.
  const browse = api.browse;
  const ids = ["PLMeloDeskE2E", "PLMeloDeskResume", "PLMeloDeskLimit", "PLMeloDeskEmptyFirst"];
  api.browse = async () => ({ title: "", shelves: [{
    title: "목록", more: null, grid: false,
    cards: ids.map((id) => ({ kind: "playlist", id, title: id, subtitle: "", thumbnail: null })),
  }] });
  try {
    (await until("둘러보기 이동", () => visible<HTMLAnchorElement>('nav a[href="/explore"]'))).click();
    const card = await until("테스트 목록 카드", () => visible<HTMLAnchorElement>(`main a[href="/playlist/${ids[0]}"]`));
    const remove = async (at: number) => {
      const removed = readStoredQueue()!.tracks[at].videoId;
      await rowMenu("[data-queue-dock]", at);
      (await menuItem("현재 재생목록에서 삭제")).click();
      await until("기존 곡 삭제", () => !readStoredQueue()?.tracks.some((t) => t.videoId === removed));
      return removed;
    };
    const missing = await remove(5);
    for (const label of ["현재 재생목록에 추가", "재생", "셔플 재생"]) {
      const { resolve: resume, promise: pending } = Promise.withResolvers<void>();
      let receivedAction = false;
      api.playlistPage = async (...args) => {
        const value = await playlistPage(...args);
        receivedAction = true;
        await pending;
        return value;
      };
      try {
        const rect = card.getBoundingClientRect();
        card.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, clientX: rect.left + 10, clientY: rect.top + 10 }));
        const item = await until(label, () =>
          [...document.querySelectorAll<HTMLButtonElement>('main button[role="menuitem"]')].find(
            (button) => button.textContent?.trim() === label && button.getClientRects().length));
        const info = await api.collectionInfo("playlist", ids[0]);
        if (receivedAction || "tracks" in info || !Array.isArray(info.artistRuns)) throw new Error("메뉴에서 전체 곡 요청");
        item.click();
        await until("목록 응답 대기", () => receivedAction);
        if (label === "현재 재생목록에 추가") {
          const removed = await remove(5);
          resume();
          await until("누락된 곡 추가", () => readStoredQueue()?.tracks.at(-1)?.videoId === missing);
          if (readStoredQueue()?.tracks.some((t) => t.videoId === removed)) throw new Error("삭제된 기존 곡이 다시 추가됨");
        } else if (label === "재생") {
          (await until("대기 중 직접 곡 선택", () => visible<HTMLButtonElement>(
            '[data-queue-dock] li[data-index="1"] [data-row-main]'))).click();
          await state(1, "playing", 100);
          resume();
          await state(1, "playing");
          if (readStoredQueue()?.index !== 1) throw new Error("이전 목록 응답이 직접 고른 곡을 바꿈");
        } else {
          (await control("현재 재생목록 비우기")).click();
          await until("셔플 대기 중 목록 비우기", () => readStoredQueue()?.tracks.length === 1);
          resume();
          await state(1, "playing");
          if (readStoredQueue()?.tracks.length !== 1) throw new Error("이전 셔플 응답이 목록을 변경함");
        }
      } finally {
        resume();
        api.playlistPage = playlistPage;
      }
    }
    await report("✓ 목록 추가·재생·셔플을 기다리는 동안 삭제·직접 선택·비우기 유지");
    (await control(`${ids[3]} 바로 재생`)).click();
    await state(64, "playing", 100);
    if (readStoredQueue()?.tracks.length !== 1) throw new Error("빈 첫 페이지 다음 곡 누락");
    await report("✓ 첫 페이지에 재생 가능한 곡이 없어도 다음 페이지부터 재생");
    const finishQuick = Promise.withResolvers<void>();
    api.playlistPage = async (...args) => {
      const value = await playlistPage(...args);
      if (args[1] === "all") await finishQuick.promise;
      return value;
    };
    try {
      (await control(`${ids[2]} 바로 재생`)).click();
      await state(0, "playing", 100);
      if (readStoredQueue()?.tracks.length !== 64) throw new Error("바로 재생 첫 페이지 누락");
      await api.pause();
      await state(0, "paused");
      finishQuick.resolve();
      await until("500곡 이어받기", () => readStoredQueue()?.tracks.length === 500);
      const save = await control("플레이리스트로 저장");
      if (save.matches('[aria-disabled="true"],:disabled') || (await api.playerState()).status !== "paused")
        throw new Error("500곡 저장 제한 또는 일시정지 무시");
      await report("✓ 바로 재생은 64곡부터 시작, 일시정지 유지 및 정확히 500곡 저장 가능");
    } finally {
      finishQuick.resolve();
      api.playlistPage = playlistPage;
    }

    (await until("두 번째 목록 열기", () => visible<HTMLAnchorElement>(`main a[href="/playlist/${ids[1]}"]`))).click();
    await until("새 목록 첫 페이지", () => visible("main header p[aria-live]")?.textContent?.startsWith("64곡"));
    await clickRow(3);
    await state(3, "playing", 100);
    await control("나머지 곡 다시 시도");
    const partial = readStoredQueue();
    if (partial?.tracks.length !== 128 || partial.pending?.[0].source.id !== ids[1])
      throw new Error("실패 전까지 받은 곡 또는 이어받기 정보 누락");
    const deleted = await remove(5);
    (await action("다시 시도")).click();
    await control("나머지 곡 다시 시도");
    await api.jumpToTrack(id(127), 126);
    await state(127, "playing", 100);
    await api.seek(11000);
    await state(127, "ended");
    if (readStoredQueue()?.index !== 126) throw new Error("이어받기 전에 다른 곡으로 이동");
    (await control("나머지 곡 다시 시도")).click();
    await state(128, "playing", 100);
    const queue = readStoredQueue();
    if (queue?.pending || queue?.tracks.length !== 2122 || queue.index !== 127 || queue.tracks.some((t) => t.videoId === deleted) ||
        queue.tracks[64].setVideoId !== "row65") throw new Error("이어받기 중 삭제·중복 항목 또는 재생 위치 변경");
    await until("재시도한 상세 화면 전체 목록", () => visible("main header p[aria-live]")?.textContent?.startsWith("2,123곡"));
    await report("✓ 두 차례 연결 실패 후 상세 화면·큐 재시도, 삭제 유지, 마지막 곡 종료 후 자동 전환");
  } finally {
    api.browse = browse;
  }
  // The mini-player is a separate, suspendable WebView. Exercise the cached same-song path.
  const { markLyricsSaved } = await import("@/lib/lyricsPresence");
  await api.jumpToTrack(id(3), 3);
  await state(3, "playing", 100);
  await api.pause();
  await state(3, "paused");
  await api.seek(2200);
  await state(3, "paused", 2000);
  for (const step of ["first", "updated"]) {
    if (step === "updated") {
      await save(id(3), "[00:00.005]수정한 미니 가사");
      markLyricsSaved(id(3), true);
    }
    localStorage.setItem("e2e:mini", step);
    (await control("미니 플레이어")).click();
    await until(`미니 창 확인 ${step}`, async () =>
      localStorage.getItem("e2e:mini") === (step === "first" ? "read" : "done") && !await api.windowMiniMode() && !document.hidden);
  }
  await report("✓ 미니 창 재진입 시 같은 곡의 가사 동기화 및 분리형 큐의 로그인 요청·실패 안내");
  await report("PASS");
}

void run().catch((error) => report(`FAIL ${String(error)}`));

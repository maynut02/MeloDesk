import assert from "node:assert/strict";
import { test } from "node:test";
import { api } from "@/lib/api";
import { installMockEnv } from "./mockEnv";

test("번역 저장 중 시작한 조회가 늦게 끝나도 저장 후에는 새 버전과 번역을 받는다", async () => {
  const env = installMockEnv();
  try {
    const id = "MDE00000001";
    const commit = Promise.withResolvers<void>();
    const deliverOld = Promise.withResolvers<void>();
    let translation: string | undefined;
    env.bridge.onInvoke("lyrics:translate", async (_, texts) => {
      await commit.promise;
      translation = texts[0];
      return { ok: true, value: { translatedCount: 1 } };
    });
    env.bridge.onInvoke("lyrics:stored", async () => {
      const line = { startMs: 0, text: "Hello", translation };
      const lyricsVersion = translation ? 2 : 1;
      if (!translation) await deliverOld.promise;
      return { ok: true, value: { lyricsVersion, lyrics: { source: "manual", synced: false, lines: [line] } } };
    });

    const saving = api.saveTranslations(id, ["안녕"], 1);
    const stale = api.lyricsSnapshot(id);
    commit.resolve();
    await saving;
    const reloaded = api.lyricsSnapshot(id);
    deliverOld.resolve();
    assert.equal((await stale).lyricsVersion, 1);
    const current = await reloaded;
    assert.equal(current.lyricsVersion, 2);
    assert.equal(current.lyrics?.lines[0].translation, "안녕");
  } finally {
    env.restore();
  }
});

test("아직 읽지 않은 곡 미리보기로 저장하지 않고, 삭제 후 빈 가사의 버전은 유지한다", async () => {
  const env = installMockEnv();
  try {
    const id = "MDE00000002";
    let text = "";
    env.bridge.onInvoke("lyrics:stored", () => ({ ok: true, value: { lyricsVersion: 12, lyrics: null } }));
    env.bridge.onInvoke("lyrics:save", (_, request, version) => {
      if (version !== 12 || request.source !== "manual") return { ok: false, error: "가사가 변경되었습니다." };
      text = request.text;
      return { ok: true, value: { lineCount: 1, carried: 0 } };
    });
    const request = { source: "manual" as const, text: "새 가사" };
    await assert.rejects(async () => api.saveLyrics(id, request, null), /불러온 뒤/);
    assert.equal(text, "");
    const snapshot = await api.lyricsSnapshot(id);
    assert.equal(snapshot.lyrics, null);
    await api.saveLyrics(id, request, snapshot.lyricsVersion);
    assert.equal(text, "새 가사");
  } finally {
    env.restore();
  }
});

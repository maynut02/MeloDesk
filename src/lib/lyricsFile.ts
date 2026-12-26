import { MAX_MANUAL_CHARACTERS, parseManualLyrics, plainFileInput } from "./lyrics";

/** 파일을 읽는 동안에는 입력과 초안을 모두 잠근다. 풀어 쓴 LRC가 입력 한도를 넘더라도
 * 초안에서 돌아온 그대로라면 다시 파싱하지 않고 작업을 이어갈 수 있다. */
export function manualLyricsMode(busy: boolean, text: string, draftText: string | null, parsed: boolean) {
  if (busy) return "busy";
  if (parsed) return "sync";
  return text === draftText ? "resume" : "replace";
}

export async function readLyricsFile(file: File): Promise<string> {
  if (!/\.(lrc|txt)$/i.test(file.name)) throw new Error("LRC 또는 TXT 파일을 선택해 주세요.");
  // UTF-8 한 글자는 최대 4바이트, BOM은 최대 3바이트다. 디코딩 전에 거른다.
  if (file.size > MAX_MANUAL_CHARACTERS * 4 + 3) throw new Error("가사는 20만 자까지 입력할 수 있습니다.");
  let text: string;
  try {
    const bytes = new Uint8Array(await file.arrayBuffer());
    const encoding = bytes[0] === 0xff && bytes[1] === 0xfe ? "utf-16le"
      : bytes[0] === 0xfe && bytes[1] === 0xff ? "utf-16be" : "utf-8";
    text = new TextDecoder(encoding, { fatal: true }).decode(bytes).replace(/\r\n?/g, "\n");
  } catch {
    throw new Error("파일을 읽을 수 없습니다. UTF-8로 저장해 주세요.");
  }
  if (/\.txt$/i.test(file.name)) text = plainFileInput(text);
  parseManualLyrics(text);
  return text;
}

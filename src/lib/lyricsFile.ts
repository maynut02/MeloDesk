import { parseManualLyrics, plainFileInput } from "./lyrics";

// Reject oversized input before allocating the decoded text.
const MAX_CHARACTERS = 200_000;

export async function readLyricsFile(file: File): Promise<string> {
  if (!/\.(lrc|txt)$/i.test(file.name)) throw new Error("LRC 또는 TXT 파일을 선택해 주세요.");
  if (file.size > MAX_CHARACTERS * 4 + 3) throw new Error("가사가 너무 깁니다.");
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

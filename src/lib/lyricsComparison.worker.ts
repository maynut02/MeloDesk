import { indexLyrics, type LyricsPair } from "./lyricsComparison";

self.onmessage = ({ data }: MessageEvent<LyricsPair>) => {
  const index = indexLyrics(data.current, data.backup, (percent) => self.postMessage(percent));
  self.postMessage(index, { transfer: [index.current.buffer] });
};

self.onmessageerror = () => { throw new Error("가사 비교 데이터를 읽지 못했습니다."); };

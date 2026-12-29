import { readFile, writeFile } from "node:fs/promises";
import { resolve } from "node:path";
import { URL } from "node:url";
import { build } from "vite";

// 앱의 엔트리·청크·dist 설정을 적용하지 않고 file://에서 실행할 한 파일만 만든다.
const dir = import.meta.dirname;
const root = resolve(dir, "../..");
const { output } = await build({
  root,
  configFile: false,
  publicDir: false,
  resolve: { alias: { "@": resolve(root, "src") } },
  build: {
    write: false,
    target: "chrome120",
    assetsInlineLimit: () => true,
    cssCodeSplit: false,
    // 토큰 표에서 원본의 단위와 표기(100ms, 0.75rem)를 그대로 보여 준다.
    cssMinify: false,
    modulePreload: false,
    rollupOptions: {
      input: resolve(dir, "main.tsx"),
      output: { format: "iife", inlineDynamicImports: true },
    },
  },
});

const script = output.find((file) => file.type === "chunk" && file.isEntry);
const css = output.find((file) => file.type === "asset" && file.fileName.endsWith(".css"));
if (!script || !css || output.length !== 2) {
  throw new Error(`독립 HTML에 필요한 JS와 CSS 외의 빌드 결과: ${output.map((file) => file.fileName).join(", ")}`);
}

const mit = await readFile(resolve(root, "LICENSE"), "utf8");
const ofl = await readFile(new URL(import.meta.resolve("pretendard/dist/LICENSE.txt")), "utf8");
const jpOfl = await readFile(new URL(import.meta.resolve("pretendard-jp/dist/LICENSE.txt")), "utf8");
const html = `<!doctype html>
<html lang="ko">
  <head>
    <meta charset="UTF-8" />
    <meta name="viewport" content="width=device-width, initial-scale=1.0" />
    <title>디자인 시스템 · MeloDesk</title>
    <!-- npm run design으로 생성합니다. 편집은 DESIGN.md와 main.tsx에서 합니다. -->
    <style>
/*
React, React DOM, Scheduler: Copyright (c) Meta Platforms, Inc. and affiliates.
IconMCP: Copyright (c) 2026 UI8
MeloDesk, React, React DOM, Scheduler, IconMCP:
${mit}
Pretendard:
${ofl}
Pretendard JP:
${jpOfl}
*/
${css.source.replace(/<\/style/gi, "<\\/style")}
    </style>
  </head>
  <body>
    <div id="root"></div>
    <script>${script.code.replace(/<\/script/gi, "<\\/script")}</script>
  </body>
</html>
`;
await writeFile(resolve(dir, "index.html"), html);

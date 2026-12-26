import { execFileSync, spawn } from "node:child_process";
import { once } from "node:events";
import { mkdir, mkdtemp, realpath, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { basename, dirname, join, resolve } from "node:path";
import process from "node:process";
import { clearTimeout, setTimeout } from "node:timers";
import { createServer } from "vite";

// Run the actual Windows WebView, IPC, decoder and audio output with an isolated profile.
const preview = process.argv.includes("--preview");
if (process.platform !== "win32") throw new Error("Windows에서 실행하세요.");
if (execFileSync("tasklist", ["/FI", "IMAGENAME eq melodesk.exe", "/NH"], { encoding: "utf8" }).includes("melodesk.exe")) {
  throw new Error("실행 중인 MeloDesk를 종료한 뒤 다시 실행하세요.");
}
execFileSync("cargo", ["build", "--locked", "--manifest-path", "src-tauri/Cargo.toml", "--features", "e2e"], { stdio: "inherit" });
const root = await realpath(tmpdir());
const profile = await mkdtemp(join(root, "MeloDesk-E2E-"));
const roaming = join(profile, "roaming");
let server, app, timer;
try {
  await mkdir(roaming);
  if (!preview) {
    const date = "2025-01-01T00:00:00.000Z";
    const lyrics = Array.from({ length: 102 }, (_, i) => ({
      videoId: "MDE" + String(i).padStart(8, "0"), source: "manual", synced: false,
      createdAt: date, updatedAt: date,
      lines: Array.from({ length: i === 100 ? 601 : 1 }, (_, n) => ({ startMs: 0, text: `복원 ${i}-${n}` })),
    }));
    await writeFile(join(roaming, "sample.json"), JSON.stringify({ format: "MeloDesk.lyrics", version: 1, lyrics }));
  }
  execFileSync("ffmpeg", ["-v", "error", "-f", "lavfi", "-i", "anullsrc=r=48000:cl=stereo",
    "-t", "12", "-c:a", "aac", join(roaming, "silent.m4a")], { stdio: "inherit" });

  let finish;
  const result = new Promise((resolve) => { finish = resolve; });
  server = await createServer({
    cacheDir: "node_modules/.vite-e2e",
    server: { host: "127.0.0.1", port: 15173, strictPort: false, hmr: false },
    define: { "import.meta.env.E2E_PREVIEW": JSON.stringify(preview) },
    plugins: [{
      name: "melodesk-playback-test",
      enforce: "pre",
      transformIndexHtml: {
        order: "pre",
        handler(html) {
          if (!preview && html.includes('src="/src/mini/')) {
            return html.replace("</body>", '<script type="module" src="/tests/e2e/mini.ts"></script></body>');
          }
          return html.replace("/src/main.tsx", "/tests/e2e/playback.ts");
        },
      },
      // The synthetic video IDs have no public artwork.
      transform(code, id) {
        if (id.endsWith("/src/components/player/NowPlayingSheet.tsx")) {
          return code.replace(/function SheetView\(.*?\) \{/, `$&
            if (expanded && document.documentElement.hasAttribute("data-e2e-fail-player")) throw new Error("Test player failure");
          `);
        }
        if (id.endsWith("/src/pages/lyrics/LyricsPage.tsx")) {
          return code.replace("export function LyricsPage() {", `export function LyricsPage() {
            if (document.documentElement.hasAttribute("data-e2e-fail-lyrics")) throw new Error("Test render failure");
          `);
        }
        if (id.endsWith("/src/lib/youtube.ts")) return code.replaceAll("https://i.ytimg.com/vi/", "/assets/icon.svg?");
      },
      configureServer(vite) {
        vite.middlewares.use("/__playback_result", (req, res) => {
          if (req.method !== "POST") return res.writeHead(405).end();
          let message = "";
          req.setEncoding("utf8");
          req.on("data", (chunk) => { message = (message + chunk).slice(0, 2048); });
          req.on("end", () => {
            res.end("ok");
            process.stdout.write(message + "\n");
            if (message === "PASS" || message.startsWith("FAIL")) finish(message);
          });
        });
      },
    }],
  });
  await server.listen();
  const address = server.httpServer.address();
  if (!address || typeof address === "string") throw new Error("테스트 서버 주소를 확인할 수 없습니다.");
  const exe = resolve(process.env.CARGO_TARGET_DIR ?? "src-tauri/target", "debug/melodesk.exe");
  app = spawn(exe, [], { stdio: "inherit", env: {
    ...process.env, MELODESK_E2E: "1", MELODESK_E2E_BACKUP: preview ? "0" : "1",
    MELODESK_E2E_PORT: String(address.port),
    APPDATA: roaming, LOCALAPPDATA: join(profile, "local"),
    WEBVIEW2_USER_DATA_FOLDER: join(profile, "webview"),
  } });
  const exited = once(app, "exit");
  if (!preview) {
    timer = setTimeout(() => finish("FAIL WebView 테스트 시간 초과"), 120_000);
    const outcome = await Promise.race([result, exited.then(() => "FAIL 앱이 먼저 종료되었습니다.")]);
    if (outcome !== "PASS") throw new Error(outcome);
  } else {
    process.stdout.write("미리보기를 마치려면 앱을 닫으세요.\n");
    await exited;
  }
} finally {
  clearTimeout(timer);
  if (app?.pid && app.exitCode === null && !app.signalCode) {
    const closed = once(app, "exit");
    app.kill();
    await closed;
  }
  await server?.close();
  if (dirname(profile) === root && basename(profile).startsWith("MeloDesk-E2E-") && await realpath(profile) === profile) {
    await rm(profile, { recursive: true, force: true, maxRetries: 8, retryDelay: 200 });
  }
}

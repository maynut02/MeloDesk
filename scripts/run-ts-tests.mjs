#!/usr/bin/env node
import { spawnSync } from "node:child_process";
import console from "node:console";
import fs from "node:fs";
import { createRequire } from "node:module";
import os from "node:os";
import path from "node:path";
import process from "node:process";
import { fileURLToPath, pathToFileURL } from "node:url";
import * as esbuild from "esbuild";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const ROOT = path.resolve(__dirname, "..");
const TEST_DIR = path.join(ROOT, "tests", "proptests");
const require = createRequire(import.meta.url);

function resolvePackageUrl(specifier) {
  return pathToFileURL(require.resolve(specifier)).href;
}

/**
 * esbuild plugin that:
 * 1. Stubs `*.module.css` with a Proxy returning class-name strings and `*.css` with `{}`.
 * 2. Wraps `react` with an optional test-only hook capture (`globalThis.__MELODESK_TEST_HOOKS__`)
 *    delegating to real React whenever no test capture is active.
 * 3. Rewrites external React subpaths to absolute `file://` URLs so compiled ESM files
 *    running out of `os.tmpdir()` always resolve packages inside this repo's `node_modules`.
 */
function createTestBundlePlugin() {
  const realReactUrl = JSON.stringify(resolvePackageUrl("react"));
  const reactRuntimeUrls = new Map([
    ["react/jsx-runtime", resolvePackageUrl("react/jsx-runtime")],
    ["react/jsx-dev-runtime", resolvePackageUrl("react/jsx-dev-runtime")],
  ]);

  return {
    name: "melodesk-ts-test-stubs",
    setup(build) {
      build.onResolve({ filter: /\.module\.css$/ }, (args) => ({
        path: args.path,
        namespace: "css-module-stub",
      }));
      build.onLoad({ filter: /.*/, namespace: "css-module-stub" }, () => ({
        contents:
          "export default new Proxy({}, { get: (_target, prop) => (typeof prop === 'string' ? prop : '') });",
        loader: "js",
      }));

      build.onResolve({ filter: /\.css$/ }, (args) => ({
        path: args.path,
        namespace: "css-stub",
      }));
      build.onLoad({ filter: /.*/, namespace: "css-stub" }, () => ({
        contents: "export default {};",
        loader: "js",
      }));

      build.onResolve({ filter: /^react$/ }, () => ({
        path: "react-test-bridge",
        namespace: "react-test-bridge",
      }));
      build.onLoad({ filter: /.*/, namespace: "react-test-bridge" }, () => ({
        contents: [
          `import * as RealReact from ${realReactUrl};`,
          `export * from ${realReactUrl};`,
          `export default RealReact;`,
          `export function useCallback(fn, deps) {`,
          `  const hooks = globalThis.__MELODESK_TEST_HOOKS__;`,
          `  return hooks?.useCallback ? hooks.useCallback(fn, deps) : RealReact.useCallback(fn, deps);`,
          `}`,
          `export function useState(initial) {`,
          `  const hooks = globalThis.__MELODESK_TEST_HOOKS__;`,
          `  return hooks?.useState ? hooks.useState(initial) : RealReact.useState(initial);`,
          `}`,
          `export function useSyncExternalStore(subscribe, getSnapshot, getServerSnapshot) {`,
          `  const hooks = globalThis.__MELODESK_TEST_HOOKS__;`,
          `  return hooks?.useSyncExternalStore`,
          `    ? hooks.useSyncExternalStore(subscribe, getSnapshot, getServerSnapshot)`,
          `    : RealReact.useSyncExternalStore(subscribe, getSnapshot, getServerSnapshot);`,
          `}`,
        ].join("\n"),
        loader: "js",
      }));

      build.onResolve({ filter: /^file:\/\// }, (args) => ({
        path: args.path,
        external: true,
      }));

      build.onResolve({ filter: /^@tauri-apps\/api\/(core|event)$/ }, (args) => {
        const sub = args.path.split("/").pop();
        return {
          path: pathToFileURL(path.join(ROOT, "node_modules", "@tauri-apps", "api", `${sub}.js`)).href,
          external: true,
        };
      });

      build.onResolve({ filter: /^react\/jsx-(?:dev-)?runtime$/ }, (args) => ({
        path: reactRuntimeUrls.get(args.path) ?? args.path,
        external: true,
      }));
    },
  };
}

function listTestEntries(filters) {
  if (!fs.existsSync(TEST_DIR)) return [];
  const all = fs
    .readdirSync(TEST_DIR)
    .filter((name) => name.endsWith(".test.ts"))
    .sort()
    .map((name) => path.join(TEST_DIR, name));
  if (filters.length === 0) return all;
  return all.filter((filePath) => {
    const base = path.basename(filePath).toLowerCase();
    return filters.some((pattern) => base.includes(pattern.toLowerCase()));
  });
}

function listFreshEntries() {
  if (!fs.existsSync(TEST_DIR)) return [];
  return fs
    .readdirSync(TEST_DIR)
    .filter((name) => /^fresh[A-Z].*\.ts$/.test(name))
    .sort()
    .map((name) => path.join(TEST_DIR, name));
}

async function main() {
  const filters = process.argv.slice(2).filter((arg) => !arg.startsWith("-"));
  const testEntries = listTestEntries(filters);
  if (testEntries.length === 0) {
    console.error("No TypeScript test files found in tests/proptests.");
    process.exit(1);
  }

  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "melodesk-ts-tests-"));
  let exitCode = 1;
  try {
    const plugin = createTestBundlePlugin();
    const commonBuild = {
      bundle: true,
      platform: "node",
      format: "esm",
      target: "node22",
      tsconfig: path.join(ROOT, "tsconfig.json"),
      outExtension: { ".js": ".mjs" },
      external: ["node:*"],
      plugins: [plugin],
      logLevel: "silent",
    };

    const freshEntries = listFreshEntries();
    const freshOutDir = path.join(tmpDir, "fresh");
    if (freshEntries.length > 0) {
      await esbuild.build({
        ...commonBuild,
        entryPoints: freshEntries,
        outdir: freshOutDir,
      });
    }

    const suitesOutDir = path.join(tmpDir, "suites");
    await esbuild.build({
      ...commonBuild,
      entryPoints: testEntries,
      outdir: suitesOutDir,
    });

    const compiledSuites = testEntries.map((entry) =>
      path.join(suitesOutDir, path.basename(entry).replace(/\.ts$/, ".mjs")),
    );

    const result = spawnSync(process.execPath, ["--test", ...compiledSuites], {
      cwd: ROOT,
      stdio: "inherit",
      env: {
        ...process.env,
        MELODESK_TEST_FRESH_DIR: freshOutDir,
        MELODESK_REPO_ROOT: ROOT,
      },
    });

    if (result.error) {
      console.error(result.error);
      exitCode = 1;
    } else {
      exitCode = result.status ?? 1;
    }
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
  process.exit(exitCode);
}

await main();

#!/usr/bin/env node
import console from "node:console";
import fs from "node:fs";
import path from "node:path";
import process from "node:process";
import { fileURLToPath } from "node:url";

const SEMVER_RE =
  /^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-(?:0|[1-9]\d*|\d*[a-zA-Z-][0-9a-zA-Z-]*)(?:\.(?:0|[1-9]\d*|\d*[a-zA-Z-][0-9a-zA-Z-]*))*)?$/;

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const ROOT = path.resolve(__dirname, "..");

const FILES = {
  packageJson: path.join(ROOT, "package.json"),
  packageLock: path.join(ROOT, "package-lock.json"),
  cargoToml: path.join(ROOT, "src-tauri", "Cargo.toml"),
  cargoLock: path.join(ROOT, "src-tauri", "Cargo.lock"),
  tauriConf: path.join(ROOT, "src-tauri", "tauri.conf.json"),
};

function printUsage(exitCode = 0) {
  const out = exitCode === 0 ? process.stdout : process.stderr;
  out.write(
    [
      "Usage:",
      "  node scripts/bump-version.mjs --check",
      "  node scripts/bump-version.mjs <X.Y.Z[-prerelease]>",
      "",
      "Examples:",
      "  npm run version:bump -- --check",
      "  npm run version:bump -- 0.2.0",
      "  npm run version:bump -- 0.2.0-beta.1",
      "",
    ].join("\n"),
  );
  process.exit(exitCode);
}

function readUtf8(filePath) {
  return fs.readFileSync(filePath, "utf8");
}

function relPath(filePath) {
  return path.relative(ROOT, filePath).replaceAll("\\", "/");
}

function readTopLevelJsonVersion(raw, label) {
  const parsed = JSON.parse(raw);
  if (typeof parsed.version !== "string" || !parsed.version) {
    throw new Error(`${label}: missing top-level "version" string`);
  }
  return parsed.version;
}

function updateTopLevelJsonVersion(raw, nextVersion, label) {
  const pattern = /^( {2}"version"\s*:\s*")([^"]+)(")/m;
  if (!pattern.test(raw)) {
    throw new Error(`${label}: could not locate top-level "version" field`);
  }
  const updated = raw.replace(pattern, `$1${nextVersion}$3`);
  const verified = JSON.parse(updated);
  if (verified.version !== nextVersion) {
    throw new Error(`${label}: post-update JSON verification failed`);
  }
  return updated;
}

function readPackageLockVersions(raw, label) {
  const parsed = JSON.parse(raw);
  const top = parsed.version;
  const rootPkg = parsed.packages?.[""]?.version;
  if (typeof top !== "string" || !top) {
    throw new Error(`${label}: missing top-level "version" string`);
  }
  if (typeof rootPkg !== "string" || !rootPkg) {
    throw new Error(`${label}: missing packages[""].version string`);
  }
  return { top, rootPkg };
}

function updatePackageLockVersions(raw, nextVersion, label) {
  const topPattern = /^( {2}"version"\s*:\s*")([^"]+)(")/m;
  if (!topPattern.test(raw)) {
    throw new Error(`${label}: could not locate top-level "version" field`);
  }
  let updated = raw.replace(topPattern, `$1${nextVersion}$3`);

  const rootPkgPattern = /(^ {4}"": \{\r?\n(?: {6}"[^"]+": [^\r\n]*\r?\n)*? {6}"version"\s*:\s*")([^"]+)(")/m;
  if (!rootPkgPattern.test(updated)) {
    throw new Error(`${label}: could not locate packages[""].version field`);
  }
  updated = updated.replace(rootPkgPattern, `$1${nextVersion}$3`);

  const verified = JSON.parse(updated);
  if (verified.version !== nextVersion || verified.packages?.[""]?.version !== nextVersion) {
    throw new Error(`${label}: post-update JSON verification failed`);
  }
  return updated;
}

function findCargoPackageSectionRange(raw, label) {
  const pkgHeader = /^\[package\]\s*(?:#.*)?$/m.exec(raw);
  if (!pkgHeader) {
    throw new Error(`${label}: missing [package] section`);
  }
  const start = pkgHeader.index;
  const afterHeader = start + pkgHeader[0].length;
  const rest = raw.slice(afterHeader);
  const nextTable = /^\s*\[/m.exec(rest);
  const end = nextTable ? afterHeader + nextTable.index : raw.length;
  return { start, end };
}

function readCargoTomlVersion(raw, label) {
  const { start, end } = findCargoPackageSectionRange(raw, label);
  const section = raw.slice(start, end);
  const match = /^version\s*=\s*"([^"]+)"/m.exec(section);
  if (!match) {
    throw new Error(`${label}: missing version in [package] section`);
  }
  return match[1];
}

function updateCargoTomlVersion(raw, nextVersion, label) {
  const { start, end } = findCargoPackageSectionRange(raw, label);
  const section = raw.slice(start, end);
  const pattern = /^(version\s*=\s*")([^"]+)(")/m;
  if (!pattern.test(section)) {
    throw new Error(`${label}: missing version in [package] section`);
  }
  const updatedSection = section.replace(pattern, `$1${nextVersion}$3`);
  const updated = raw.slice(0, start) + updatedSection + raw.slice(end);
  if (readCargoTomlVersion(updated, label) !== nextVersion) {
    throw new Error(`${label}: post-update verification failed`);
  }
  return updated;
}

function findCargoLockMelodeskBlock(raw, label) {
  const headerRe = /^\[\[package\]\]\s*$/gm;
  const starts = [];
  let m;
  while ((m = headerRe.exec(raw)) !== null) {
    starts.push(m.index);
  }
  const matches = [];
  for (let i = 0; i < starts.length; i += 1) {
    const start = starts[i];
    const end = i + 1 < starts.length ? starts[i + 1] : raw.length;
    const block = raw.slice(start, end);
    if (/^name\s*=\s*"melodesk"\s*$/m.test(block)) {
      matches.push({ start, end, block });
    }
  }
  if (matches.length !== 1) {
    throw new Error(
      `${label}: expected exactly 1 [[package]] entry for name = "melodesk", found ${matches.length}`,
    );
  }
  return matches[0];
}

function readCargoLockVersion(raw, label) {
  const { block } = findCargoLockMelodeskBlock(raw, label);
  const match = /^version\s*=\s*"([^"]+)"/m.exec(block);
  if (!match) {
    throw new Error(`${label}: missing version in melodesk [[package]] entry`);
  }
  return match[1];
}

function updateCargoLockVersion(raw, nextVersion, label) {
  const { start, end, block } = findCargoLockMelodeskBlock(raw, label);
  const pattern = /^(version\s*=\s*")([^"]+)(")/m;
  if (!pattern.test(block)) {
    throw new Error(`${label}: missing version in melodesk [[package]] entry`);
  }
  const updatedBlock = block.replace(pattern, `$1${nextVersion}$3`);
  const updated = raw.slice(0, start) + updatedBlock + raw.slice(end);
  if (readCargoLockVersion(updated, label) !== nextVersion) {
    throw new Error(`${label}: post-update verification failed`);
  }
  return updated;
}

function collectVersions() {
  const pkgRaw = readUtf8(FILES.packageJson);
  const lockRaw = readUtf8(FILES.packageLock);
  const cargoTomlRaw = readUtf8(FILES.cargoToml);
  const cargoLockRaw = readUtf8(FILES.cargoLock);
  const tauriConfRaw = readUtf8(FILES.tauriConf);

  const lockVersions = readPackageLockVersions(lockRaw, relPath(FILES.packageLock));

  return {
    raw: { pkgRaw, lockRaw, cargoTomlRaw, cargoLockRaw, tauriConfRaw },
    entries: [
      { label: `${relPath(FILES.packageJson)} (version)`, version: readTopLevelJsonVersion(pkgRaw, relPath(FILES.packageJson)) },
      { label: `${relPath(FILES.packageLock)} (version)`, version: lockVersions.top },
      { label: `${relPath(FILES.packageLock)} (packages[""].version)`, version: lockVersions.rootPkg },
      { label: `${relPath(FILES.cargoToml)} ([package].version)`, version: readCargoTomlVersion(cargoTomlRaw, relPath(FILES.cargoToml)) },
      { label: `${relPath(FILES.cargoLock)} (melodesk)`, version: readCargoLockVersion(cargoLockRaw, relPath(FILES.cargoLock)) },
      { label: `${relPath(FILES.tauriConf)} (version)`, version: readTopLevelJsonVersion(tauriConfRaw, relPath(FILES.tauriConf)) },
    ],
  };
}

function runCheck() {
  const { entries } = collectVersions();
  const unique = new Set(entries.map((e) => e.version));
  const invalid = entries.filter((e) => !SEMVER_RE.test(e.version));

  for (const entry of entries) {
    console.log(`  ${entry.label}: ${entry.version}`);
  }

  if (invalid.length > 0) {
    console.error(
      `\nError: invalid SemVer found in ${invalid.map((e) => `${e.label} (${e.version})`).join(", ")}`,
    );
    process.exit(1);
  }

  if (unique.size !== 1) {
    console.error("\nError: version mismatch detected across manifest/lock files.");
    process.exit(1);
  }

  const [version] = unique;
  console.log(`\nOK: all 5 files match version ${version}.`);
}

function runBump(nextVersion) {
  if (!SEMVER_RE.test(nextVersion)) {
    console.error(
      `Error: invalid SemVer "${nextVersion}". Expected X.Y.Z or X.Y.Z-prerelease (without a leading "v").`,
    );
    process.exit(1);
  }

  const { raw, entries } = collectVersions();
  const previousVersions = [...new Set(entries.map((e) => e.version))];

  const updates = [
    {
      file: FILES.packageJson,
      content: updateTopLevelJsonVersion(raw.pkgRaw, nextVersion, relPath(FILES.packageJson)),
    },
    {
      file: FILES.packageLock,
      content: updatePackageLockVersions(raw.lockRaw, nextVersion, relPath(FILES.packageLock)),
    },
    {
      file: FILES.cargoToml,
      content: updateCargoTomlVersion(raw.cargoTomlRaw, nextVersion, relPath(FILES.cargoToml)),
    },
    {
      file: FILES.cargoLock,
      content: updateCargoLockVersion(raw.cargoLockRaw, nextVersion, relPath(FILES.cargoLock)),
    },
    {
      file: FILES.tauriConf,
      content: updateTopLevelJsonVersion(raw.tauriConfRaw, nextVersion, relPath(FILES.tauriConf)),
    },
  ];

  for (const { file, content } of updates) {
    fs.writeFileSync(file, content, "utf8");
  }

  const verified = collectVersions();
  const mismatched = verified.entries.filter((e) => e.version !== nextVersion);
  if (mismatched.length > 0) {
    console.error("Error: post-write verification failed:", mismatched);
    process.exit(1);
  }

  console.log(`Updated version (${previousVersions.join(", ")}) -> ${nextVersion}:`);
  for (const { file } of updates) {
    console.log(`  - ${relPath(file)}`);
  }

  console.log("");
  console.log("Next steps:");
  console.log("  git diff");
  console.log(
    "  git add package.json package-lock.json src-tauri/Cargo.toml src-tauri/Cargo.lock src-tauri/tauri.conf.json",
  );
  console.log(`  git commit -m "chore(release): bump version to v${nextVersion}"`);
  console.log(`  git tag v${nextVersion}`);
  console.log("  git push origin main --tags");
}

function main() {
  const args = process.argv.slice(2);
  if (args.length === 0 || args.includes("-h") || args.includes("--help")) {
    printUsage(args.length === 0 ? 1 : 0);
  }
  if (args.length === 1 && args[0] === "--check") {
    runCheck();
    return;
  }
  if (args.length === 1 && !args[0].startsWith("-")) {
    runBump(args[0]);
    return;
  }
  console.error(`Error: unrecognized arguments: ${args.join(" ")}`);
  printUsage(1);
}

main();

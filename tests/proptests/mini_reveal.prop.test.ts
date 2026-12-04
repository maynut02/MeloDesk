import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { describe, test } from "node:test";
import {
  canCommitMiniBackdrop,
  nextMiniPhaseAfterPrewarm,
  type MiniRevealPhase,
} from "@/mini/MiniApp";

describe("MiniApp cloaked prewarm & zero-bare-blur reveal state machine", () => {
  test("nextMiniPhaseAfterPrewarm primes opacity:0 for animated fade and keeps shown for reduced motion", () => {
    assert.equal(nextMiniPhaseAfterPrewarm(false), "primed");
    assert.equal(nextMiniPhaseAfterPrewarm(true), "shown");
  });

  test("canCommitMiniBackdrop permits WinRT blur commit strictly when phase === 'shown' and not exiting", () => {
    const phases: readonly MiniRevealPhase[] = ["prewarm", "primed", "shown", "exiting"];
    for (const phase of phases) {
      for (const exiting of [false, true]) {
        assert.equal(
          canCommitMiniBackdrop(phase, exiting),
          phase === "shown" && !exiting,
          `unexpected commit allowance for phase=${phase}, exiting=${exiting}`,
        );
      }
    }
  });

  test("MiniPill.module.css defines cloaked prewarm/primed states and pure-opacity enter/exit fades", () => {
    const repoRoot = process.env.MELODESK_REPO_ROOT ?? process.cwd();
    const css = fs.readFileSync(path.join(repoRoot, "src", "mini", "MiniPill.module.css"), "utf8");
    assert.match(css, /\.stage\[data-phase="prewarm"\]\s+\.shell\s*\{[^}]*opacity:\s*1;[^}]*transition:\s*none;/s);
    assert.match(css, /\.stage\[data-phase="primed"\]\s+\.shell\s*\{[^}]*opacity:\s*0;[^}]*transition:\s*none;/s);
    assert.match(css, /\.stage\[data-phase="shown"\]\s+\.shell\s*\{[^}]*opacity:\s*1;[^}]*transition:\s*opacity\s+220ms/s);
    assert.match(css, /\.stage\[data-phase="exiting"\]\s+\.shell\s*\{[^}]*opacity:\s*0;[^}]*transition:\s*opacity\s+180ms/s);
    assert.match(css, /\.stage\[data-reduced-motion\]\s+\.shell\s*\{[^}]*transition:\s*none;/s);
  });
});

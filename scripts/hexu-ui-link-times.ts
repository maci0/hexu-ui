#!/usr/bin/env bun
// A unique LLD trace path forces the bin target to relink, even on a warm tree.
import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

export function linkerMs(trace: { traceEvents: { name: string; dur?: number }[] }): number {
  // Total ExecuteLinker and nested phases overlap ExecuteLinker.
  const events = trace.traceEvents.filter(event => event.name === "ExecuteLinker");
  const us = events[0]?.dur;
  if (events.length !== 1 || !us || !Number.isFinite(us) || us < 0) throw Error("Expected one LLD ExecuteLinker span");
  return us / 1_000;
}

export function warmBinary(output: string): boolean {
  const built = output.trim().split("\n").map(line => JSON.parse(line))
    .filter(event => event.reason === "compiler-artifact" && !event.fresh);
  return built.length === 1 && built[0].target.name === "hexu-ui" && built[0].target.kind.includes("bin");
}

if (import.meta.main) {
  const command = process.argv.slice(2);
  const split = command.indexOf("--");
  if (process.platform !== "linux" || split < 0) throw Error("Run make link-times on Linux with LLD");
  command.splice(split, 0, "--message-format=json-render-diagnostics");
  const dir = mkdtempSync(join(tmpdir(), "hexu-link-"));
  try {
    for (const attempt of [1, 2]) {
      const trace = join(dir, attempt + ".json");
      const start = performance.now();
      const run = Bun.spawnSync([...command, "-C", "link-arg=-Wl,--time-trace=" + trace], { stderr: "inherit" });
      const elapsed = performance.now() - start;
      if (run.exitCode !== 0) throw Error("Build failed. A Linux target using LLD is required.");
      if (warmBinary(run.stdout.toString())) {
        console.log(JSON.stringify({
          profile: command.includes("--release") ? "release" : "quick",
          warmBinaryBuildMs: Math.round(elapsed),
          nativeLinkMs: linkerMs(JSON.parse(readFileSync(trace, "utf8"))),
        }));
        break;
      }
      if (attempt === 2) throw Error("Other targets changed again. Run on a quiet worktree.");
      console.error("Excluding the cold build and repeating with warm dependencies.");
    }
  } finally {
    rmSync(dir, { recursive: true });
  }
}

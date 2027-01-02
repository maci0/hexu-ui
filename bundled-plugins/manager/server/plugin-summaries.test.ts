import { afterEach, describe, expect, test } from "bun:test";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import type { PluginServerContext } from "@getpaseo/plugin/server";
import { z } from "zod";
import contribute from "../index.server";
import { MANAGER_SUMMARY_RPC_NAME, pluginSummaries, pluginSummariesInputSchema } from "../shared/plugin-summary";
import { UiBridge } from "./actions";
import { buildManagerAgentTools } from "./agent-tools";
import type { PaseoApi } from "./context";
import {
  BUILTIN_PLUGIN_SUMMARIES,
  redactUntrustedText,
  resolvePaseoHome,
  runPluginSummariesAction,
  sanitizeUntrustedValue,
  type PluginRpcCaller,
} from "./plugin-summaries";
import { ManagerStore } from "./store";

const tempDirs: string[] = [];

function makeTempDir(prefix = "manager-summaries-test-"): string {
  const dir = mkdtempSync(path.join(tmpdir(), prefix));
  tempDirs.push(dir);
  return dir;
}

afterEach(() => {
  while (tempDirs.length > 0) {
    rmSync(tempDirs.pop()!, { recursive: true, force: true });
  }
});

function writeJson(filePath: string, value: unknown) {
  mkdirSync(path.dirname(filePath), { recursive: true });
  writeFileSync(filePath, JSON.stringify(value, null, 2));
}

function makeFakePaseo(overrides: {
  pluginsEnabled?: boolean;
  plugins?: Record<string, Record<string, unknown>>;
  agents?: Array<Record<string, unknown>>;
  invokePluginRpc?: (pluginId: string, method: string, input: unknown) => Promise<unknown>;
} = {}): PaseoApi {
  const api: Record<string, unknown> = {
    config: {
      get: async () => ({
        config: {
          pluginsEnabled: overrides.pluginsEnabled ?? true,
          plugins: overrides.plugins ?? {},
        },
      }),
    },
    agents: {
      list: async () => ({
        entries: (overrides.agents ?? []).map((agent) => ({ agent, project: null })),
      }),
    },
  };
  if (overrides.invokePluginRpc) {
    api.invokePluginRpc = overrides.invokePluginRpc;
  }
  return api as unknown as PaseoApi;
}

const FIXED_NOW = () => new Date("2026-12-30T12:00:00.000Z");

describe("plugin summary contract discovery and listing", () => {
  test("lists built-in plugins and manifest-declared custom plugins", async () => {
    const home = makeTempDir();
    const customDir = path.join(home, "custom-plugin");
    const badDir = path.join(home, "bad-plugin");
    writeJson(path.join(customDir, "paseo-plugin.json"), {
      id: "acme-metrics",
      name: "Acme Metrics",
      description: "Internal metrics",
      managerSummary: {
        id: "acme-metrics",
        description: "Counts of Acme jobs and alerts.",
      },
    });
    writeJson(path.join(badDir, "paseo-plugin.json"), {
      id: "bad-plugin",
      managerSummary: { id: "", description: 42 },
    });

    const paseo = makeFakePaseo({
      plugins: {
        yolo: { enabled: true },
        cleanup: { enabled: false },
        "acme-metrics": { enabled: true, path: customDir },
        "bad-plugin": { enabled: true, path: badDir },
      },
    });

    const result = await runPluginSummariesAction(
      { action: "list" },
      { paseo, paseoHome: home, now: FIXED_NOW },
    );

    expect(result.ok).toBe(true);
    expect(result.action).toBe("list");
    expect(result.untrusted).toBe(true);
    expect(result.collectedAt).toBe("2026-12-30T12:00:00.000Z");
    const ids = (result.declarations ?? []).map((d) => d.id);
    expect(ids).toEqual([
      "acme-metrics",
      "alias",
      "cleanup",
      "cua-driver",
      "daybreak",
      "subscriptions",
      "yolo",
    ]);
    const custom = result.declarations!.find((d) => d.id === "acme-metrics")!;
    expect(custom).toMatchObject({
      id: "acme-metrics",
      name: "Acme Metrics",
      description: "Counts of Acme jobs and alerts.",
      enabled: true,
      installed: true,
      source: "manifest",
      hasAdapter: false,
      rpcMethod: MANAGER_SUMMARY_RPC_NAME,
    });
    expect(result.declarations!.find((d) => d.id === "cleanup")!.enabled).toBe(false);
    expect(result.declarations!.find((d) => d.id === "yolo")!.enabled).toBe(true);
    expect(ids).not.toContain("sortie");
  });

  test("standalone Sortie is discovered through its manifest and read via RPC", async () => {
    const home = makeTempDir();
    const dir = path.join(home, "shop", "sortie");
    writeJson(path.join(dir, "paseo-plugin.json"), {
      id: "sortie", name: "Sortie", managerSummary: { id: "sortie", description: "Session counts" },
    });
    const options = {
      paseoHome: home,
      paseo: makeFakePaseo({ plugins: { sortie: { enabled: true, path: dir } } }),
      rpcCaller: async (id: string, method: string) => {
        expect([id, method]).toEqual(["sortie", "manager.summary"]);
        return { version: 1, id, description: "Session counts", status: "ok",
          dataAt: FIXED_NOW().toISOString(), summary: { sessionCount: 2 } };
      },
    };
    const list = await runPluginSummariesAction({ action: "list" }, options);
    expect(list.declarations!.find((d) => d.id === "sortie")).toMatchObject({
      source: "manifest", installed: true, hasAdapter: false,
    });
    const read = await runPluginSummariesAction({ action: "read", pluginId: "sortie" }, options);
    expect(read.summaries![0]).toMatchObject({ source: "plugin_rpc", summary: { sessionCount: 2 } });
  });

  test("derives paseoHome from plugin dataDir when paseoHome is omitted", () => {
    const prev = process.env.PASEO_HOME;
    delete process.env.PASEO_HOME;
    try {
      expect(resolvePaseoHome({ dataDir: "/opt/paseo/plugin-data/manager" })).toBe(
        "/opt/paseo",
      );
      expect(resolvePaseoHome({ paseoHome: "/custom/home", dataDir: "/opt/paseo/plugin-data/manager" })).toBe(
        "/custom/home",
      );
    } finally {
      if (prev === undefined) delete process.env.PASEO_HOME;
      else process.env.PASEO_HOME = prev;
    }
  });
});

describe("standard manager.summary RPC precedence and isolation", () => {
  test("prefers standard manager.summary RPC over built-in adapter and respects plugin unavailable", async () => {
    const home = makeTempDir();
    const calls: string[] = [];
    const rpcCaller: PluginRpcCaller = async (pluginId, method) => {
      calls.push(`${pluginId}:${method}`);
      if (pluginId === "yolo" && method === "manager.summary") {
        return {
          version: 1,
          id: "yolo",
          description: "Live YOLO summary",
          status: "ok",
          dataAt: "2026-12-30T11:59:00.000Z",
          summary: { enabled: true, approvedCount: 7 },
        };
      }
      if (pluginId === "cleanup" && method === "manager.summary") {
        return {
          version: 1,
          id: "cleanup",
          description: "Cleanup summary",
          status: "unavailable",
          dataAt: null,
          reason: "Transcript store locked.",
        };
      }
      throw new Error("unexpected");
    };

    const res = await runPluginSummariesAction(
      { action: "read" },
      { paseo: makeFakePaseo(), paseoHome: home, rpcCaller, now: FIXED_NOW },
    );
    const yolo = res.summaries!.find((s) => s.id === "yolo")!;
    expect(yolo).toMatchObject({
      status: "ok",
      source: "plugin_rpc",
      untrusted: true,
      dataAt: "2026-12-30T11:59:00.000Z",
      summary: { enabled: true, approvedCount: 7 },
    });
    expect(calls).toContain("yolo:manager.summary");
    expect(calls).not.toContain("yolo:yolo.status");

    const cleanup = res.summaries!.find((s) => s.id === "cleanup")!;
    expect(cleanup).toMatchObject({
      status: "unavailable",
      source: "plugin_rpc",
      untrusted: true,
      reason: "Transcript store locked.",
    });
    expect(cleanup.summary).toBeUndefined();
    expect(calls).not.toContain("cleanup:stuck.list");
  });

  test("isolates failing, timing-out, oversized, malformed, and id-mismatched plugins", async () => {
    const home = makeTempDir();
    const dirs = {
      slow: path.join(home, "slow"),
      broken: path.join(home, "broken"),
      malformed: path.join(home, "malformed"),
      mismatch: path.join(home, "mismatch"),
      huge: path.join(home, "huge"),
      healthy: path.join(home, "healthy"),
    };
    for (const [id, dir] of Object.entries(dirs)) {
      writeJson(path.join(dir, "paseo-plugin.json"), {
        id: `p-${id}`,
        managerSummary: { id: `p-${id}`, description: `Summary for ${id}` },
      });
    }

    const paseo = makeFakePaseo({
      plugins: Object.fromEntries(
        Object.entries(dirs).map(([id, dir]) => [`p-${id}`, { enabled: true, path: dir }]),
      ),
    });

    const rpcCaller: PluginRpcCaller = async (pluginId, _method, _input, signal) => {
      switch (pluginId) {
        case "p-slow":
          return new Promise((_resolve, reject) => {
            const t = setTimeout(() => reject(new Error("late")), 5000);
            signal.addEventListener("abort", () => {
              clearTimeout(t);
              reject(new Error("aborted"));
            }, { once: true });
          });
        case "p-broken":
          throw new Error("boom token=secret-value-123");
        case "p-malformed":
          return { not: "a valid summary" };
        case "p-mismatch":
          return {
            id: "other-plugin",
            description: "Wrong id",
            status: "ok",
            dataAt: null,
            summary: { value: 1 },
          };
        case "p-huge":
          return {
            id: "p-huge",
            description: "Oversized plugin summary",
            status: "ok",
            dataAt: "2026-12-30T11:55:00.000Z",
            summary: {
              items: Array.from({ length: 25 }, (_, i) => ({
                label: `entry-${i}-${"é".repeat(120)}`,
                note: "x".repeat(200),
              })),
              extraA: "a".repeat(200),
              extraB: "b".repeat(200),
              extraC: "c".repeat(200),
              extraD: "d".repeat(200),
            },
          };
        case "p-healthy":
          return {
            id: "p-healthy",
            description: "Healthy plugin",
            status: "ok",
            dataAt: "2026-12-30T11:59:59.000Z",
            summary: { count: 3 },
          };
        default:
          throw new Error("unavailable");
      }
    };

    const started = Date.now();
    const res = await runPluginSummariesAction(
      { action: "read", timeoutMs: 250 },
      { paseo, paseoHome: home, rpcCaller, maxBytes: 700, now: FIXED_NOW },
    );
    const elapsed = Date.now() - started;
    expect(elapsed).toBeLessThan(1500);

    const byId = new Map(res.summaries!.map((s) => [s.id, s]));
    expect(byId.get("p-healthy")).toMatchObject({ status: "ok", summary: { count: 3 }, untrusted: true });
    expect(byId.get("p-slow")).toMatchObject({ status: "unavailable", untrusted: true });
    expect(byId.get("p-slow")!.reason).toMatch(/Timed out/i);
    expect(byId.get("p-broken")!.status).toBe("unavailable");
    expect(byId.get("p-broken")!.reason).not.toContain("secret-value-123");
    expect(byId.get("p-malformed")!.status).toBe("unavailable");
    expect(byId.get("p-malformed")!.reason).toMatch(/Malformed/);
    expect(byId.get("p-mismatch")!.status).toBe("unavailable");
    expect(byId.get("p-mismatch")!.reason).toMatch(/mismatch/);

    const huge = byId.get("p-huge")!;
    expect(huge.status).toBe("ok");
    expect(huge.truncated).toBe(true);
    expect(huge.byteLength).toBeLessThanOrEqual(700);
    expect(Buffer.byteLength(JSON.stringify(huge), "utf8")).toBe(huge.byteLength);
  });

  test("returns unavailable rather than 0 when plugins are disabled or state is missing", async () => {
    const home = makeTempDir();
    const disabledAll = await runPluginSummariesAction(
      { action: "read" },
      { paseo: makeFakePaseo({ pluginsEnabled: false }), paseoHome: home, now: FIXED_NOW },
    );
    expect(disabledAll.availableCount).toBe(0);
    expect(disabledAll.unavailableCount).toBe(BUILTIN_PLUGIN_SUMMARIES.length);
    for (const s of disabledAll.summaries!) {
      expect(s.status).toBe("unavailable");
      expect(s.summary).toBeUndefined();
      expect(s.reason).toContain("disabled");
    }

    const missing = await runPluginSummariesAction(
      { action: "read", pluginId: "yolo" },
      { paseo: makeFakePaseo(), paseoHome: home, now: FIXED_NOW },
    );
    expect(missing.summaries).toHaveLength(1);
    expect(missing.summaries![0]).toMatchObject({
      id: "yolo",
      status: "unavailable",
      untrusted: true,
    });
    expect(missing.summaries![0]!.summary).toBeUndefined();
  });

  test("rejects invalid pluginId and detects runtime paseo.invokePluginRpc", async () => {
    const bad = await runPluginSummariesAction(
      { action: "read", pluginId: "../evil" },
      { paseo: makeFakePaseo(), now: FIXED_NOW },
    );
    expect(bad.ok).toBe(false);
    expect(bad.summaries).toEqual([]);

    const paseo = makeFakePaseo({
      invokePluginRpc: async (pluginId, method) => {
        if (pluginId === "alias" && method === "manager.summary") {
          return {
            id: "alias",
            description: "Alias via runtime invokePluginRpc",
            status: "ok",
            dataAt: "2026-12-30T11:50:00.000Z",
            summary: { aliasCount: 2 },
          };
        }
        throw new Error("no handler");
      },
    });
    const ok = await runPluginSummariesAction(
      { action: "read", pluginId: "alias" },
      { paseo, now: FIXED_NOW },
    );
    expect(ok.summaries![0]).toMatchObject({
      status: "ok",
      source: "plugin_rpc",
      summary: { aliasCount: 2 },
    });
  });
});

describe("secret redaction and untrusted sanitization", () => {
  test("strips sensitive keys, prompt texts, credentials, emails, control chars, and prototype keys", () => {
    const dirty = JSON.parse(
      '{"ok":true,"__proto__":{"polluted":true},"password":"pw","apiKey":"sk-FIXTURE29920","token":"t","prompt":"do secret stuff","systemPrompt":"hidden","email":"alice@example.com","proxy":"http://u:p@proxy:8080","command":"curl https://x","nested":{"client_secret":"s","cookie":"c","note":"hello \\u001b[31mBearer abc.def.ghi\\u001b[0m bob@example.org https://user:pass@host.test/path sk-ant-1234567890 ghp_FIXTUREBA5 AKIAFIXTURE1A5D4 password=mysecret eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.sig"}}',
    );
    const cleaned = sanitizeUntrustedValue(dirty) as Record<string, unknown>;
    expect(cleaned.ok).toBe(true);
    expect(({} as Record<string, unknown>).polluted).toBeUndefined();
    for (const forbidden of [
      "password",
      "apiKey",
      "token",
      "prompt",
      "systemPrompt",
      "email",
      "proxy",
      "command",
    ]) {
      expect(cleaned).not.toHaveProperty(forbidden);
    }
    const serialized = JSON.stringify(cleaned);
    for (const secret of [
      "pw",
      "sk-FIXTURE29920",
      "do secret stuff",
      "hidden",
      "alice@example.com",
      "bob@example.org",
      "user:pass@",
      "abc.def.ghi",
      "sk-ant-1234567890",
      "ghp_FIXTUREBA5",
      "AKIAFIXTURE1A5D4",
      "mysecret",
      "eyJhbGciOiJIUzI1NiJ9",
      "\u001b[31m",
      "client_secret",
      "cookie",
    ]) {
      expect(serialized).not.toContain(secret);
    }
    expect(redactUntrustedText("-----BEGIN RSA PRIVATE KEY-----\nabc\n-----END RSA PRIVATE KEY-----")).toBe(
      "[redacted]",
    );
  });
});

describe("built-in read-only adapters", () => {
  test("YOLO uses yolo.status RPC with sanitized history and falls back to state.json without fabricating approvedCount", async () => {
    const home = makeTempDir();
    const rpcCaller: PluginRpcCaller = async (pluginId, method) => {
      if (method === "manager.summary") throw new Error("unsupported");
      if (pluginId === "yolo" && method === "yolo.status") {
        return {
          enabled: true,
          armedAt: 1767090000000,
          expiresAt: 1767093600000,
          pendingCount: 1,
          questionCount: 2,
          approvedCount: 5,
          recent: [
            {
              id: "ev-1",
              agentId: "ag-1",
              agentLabel: "Builder",
              kind: "tool",
              name: "Bash",
              summary: "rm -rf /secret token=abc123",
              approvedAt: 1767090001000,
            },
          ],
        };
      }
      throw new Error("unexpected");
    };
    const fromRpc = await runPluginSummariesAction(
      { action: "read", pluginId: "yolo" },
      { paseo: makeFakePaseo(), paseoHome: home, rpcCaller, now: FIXED_NOW },
    );
    expect(fromRpc.summaries![0]).toMatchObject({
      status: "ok",
      source: "adapter_rpc",
      summary: {
        enabled: true,
        pendingCount: 1,
        questionCount: 2,
        approvedCount: 5,
        historyAvailable: true,
        recent: [{ id: "ev-1", agentId: "ag-1", agentLabel: "Builder", kind: "tool", name: "Bash" }],
      },
    });
    expect(JSON.stringify(fromRpc)).not.toContain("abc123");

    writeJson(path.join(home, "plugin-data", "paseo-yolo", "state.json"), {
      enabled: true,
      armedAt: 1767090000000,
      expiresAt: 1767093600000,
    });
    const fromFile = await runPluginSummariesAction(
      { action: "read", pluginId: "yolo" },
      { paseo: makeFakePaseo(), paseoHome: home, now: FIXED_NOW },
    );
    expect(fromFile.summaries![0]).toMatchObject({
      status: "ok",
      source: "read_only_state",
      summary: { enabled: true, historyAvailable: false },
    });
    expect(fromFile.summaries![0]!.summary).not.toHaveProperty("approvedCount");
  });

  test("Cleanup calls stuck.list RPC, counts all subagents, omits descriptions, and returns unavailable without RPC", async () => {
    const home = makeTempDir();
    const noRpc = await runPluginSummariesAction(
      { action: "read", pluginId: "cleanup" },
      { paseo: makeFakePaseo(), paseoHome: home, now: FIXED_NOW },
    );
    expect(noRpc.summaries![0]!.status).toBe("unavailable");

    const paseo = makeFakePaseo({
      agents: [
        { id: "a1", sessionId: "sess-1", title: "Parent", cwd: "/repo", status: "idle" },
        { id: "a2", title: "No session", status: "running" },
      ],
    });
    const rpcCaller: PluginRpcCaller = async (_pluginId, method, input) => {
      if (method === "manager.summary") throw new Error("unsupported");
      expect(method).toBe("stuck.list");
      expect((input.agents as unknown[]).length).toBe(1);
      return {
        unresolved: 1,
        agents: Array.from({ length: 12 }, (_, i) => ({
          agentId: `ag-${i}`,
          sessionId: `s-${i}`,
          title: `Agent ${i}`,
          running: false,
          subagents: [
            {
              taskId: `task-${i}`,
              title: `Sub ${i}`,
              description: "prompt secret body",
              idleMs: 7_200_000,
            },
          ],
        })),
      };
    };
    const res = await runPluginSummariesAction(
      { action: "read", pluginId: "cleanup" },
      { paseo, paseoHome: home, rpcCaller, now: FIXED_NOW },
    );
    expect(res.summaries![0]).toMatchObject({
      status: "ok",
      source: "adapter_rpc",
      summary: {
        scannedAgentCount: 1,
        stuckAgentCount: 12,
        stuckSubagentCount: 12,
        unresolvedCount: 1,
      },
    });
    expect(JSON.stringify(res)).not.toContain("prompt secret body");
  });

  test("Alias reads plugin-settings/paseo-alias/aliases.json and omits expansion prompt texts", async () => {
    const home = makeTempDir();
    writeJson(path.join(home, "plugin-settings", "paseo-alias", "aliases.json"), {
      version: 1,
      values: {
        aliases: {
          review: "Review this PR thoroughly with secret prompt instructions {args}",
          ship: "/review and push",
        },
      },
    });
    const res = await runPluginSummariesAction(
      { action: "read", pluginId: "alias" },
      { paseo: makeFakePaseo(), paseoHome: home, now: FIXED_NOW },
    );
    expect(res.summaries![0]).toMatchObject({
      status: "ok",
      source: "read_only_state",
      summary: {
        version: 1,
        aliasCount: 2,
        withArgsPlaceholderCount: 1,
        chainedAliasCount: 1,
        names: ["review", "ship"],
      },
    });
    expect(JSON.stringify(res)).not.toContain("secret prompt instructions");
  });

  test("Daybreak summarizes Codex agent metadata without needing hexu or exposing raw errors", async () => {
    const paseo = makeFakePaseo({
      agents: [
        {
          id: "c1",
          provider: "codex",
          metadata: {
            "paseo-daybreak.enabled": true,
            "paseo-daybreak.eligible": true,
            "paseo-daybreak.unsupportedModels": ["gpt-old"],
          },
        },
        {
          id: "c2",
          provider: "codex",
          metadata: {
            "paseo-daybreak.enabled": false,
            "paseo-daybreak.eligible": false,
            "paseo-daybreak.pending": true,
            "paseo-daybreak.error": "hardware key denied token=xyz",
          },
        },
        { id: "cl1", provider: "claude", metadata: {} },
      ],
    });
    const res = await runPluginSummariesAction(
      { action: "read", pluginId: "daybreak" },
      { paseo, now: FIXED_NOW },
    );
    expect(res.summaries![0]).toMatchObject({
      status: "ok",
      source: "read_only_state",
      summary: {
        codexAgentCount: 2,
        enabledCount: 1,
        disabledCount: 1,
        eligibleCount: 1,
        ineligibleCount: 1,
        unknownEligibilityCount: 0,
        pendingCount: 1,
        errorCount: 1,
        unsupportedModels: ["gpt-old"],
        errorAgents: [{ agentId: "c2", hasError: true }],
      },
    });
    expect(JSON.stringify(res)).not.toContain("token=xyz");
  });

  test("CUA reads cua-state.json read-only without exposing custom filesystem paths", async () => {
    const home = makeTempDir();
    writeJson(path.join(home, "plugin-data", "cua-driver", "cua-state.json"), {
      version: 1,
      config: {
        defaultTarget: "private-desktop",
        localControlEnabled: false,
        permissionMode: "bounded",
        privateDesktopIsolation: "per-agent",
        privateDesktopShareWorkspace: "ro",
        privateDesktopRuntime: "podman",
        customBinaryPath: "/private/bin/cua-driver",
        customSocketPath: "/private/run/cua.sock",
      },
      workspaceTargets: { w1: "private-desktop" },
      agentTargets: { a1: "off", a2: "auto" },
      takeover: { paused: true, pausedAt: "2026-12-30T11:30:00.000Z", pausedBy: "Owner" },
    });
    const res = await runPluginSummariesAction(
      { action: "read", pluginId: "cua-driver" },
      { paseo: makeFakePaseo(), paseoHome: home, now: FIXED_NOW },
    );
    expect(res.summaries![0]).toMatchObject({
      status: "ok",
      source: "read_only_state",
      summary: {
        liveDriverChecked: false,
        defaultTarget: "private-desktop",
        localControlEnabled: false,
        usingCustomBinary: true,
        usingCustomSocket: true,
        workspaceOverrideCount: 1,
        agentOverrideCount: 2,
        takeoverPaused: true,
        takeoverPausedBy: "Owner",
      },
    });
    expect(JSON.stringify(res)).not.toContain("/private/bin/cua-driver");
    expect(JSON.stringify(res)).not.toContain("/private/run/cua.sock");
  });

  test("Subscriptions summarizes via subscriptions.state RPC and state.json fallback with zero secrets or emails", async () => {
    const home = makeTempDir();
    const rpcCaller: PluginRpcCaller = async (_pluginId, method) => {
      if (method === "manager.summary") throw new Error("unsupported");
      return {
        autoSwitch: true,
        strategy: "balanced",
        token: "secret-rpc-token",
        accounts: [
          {
            id: "acc-1",
            family: "claude",
            label: "alice@example.com",
            autoLabel: true,
            plan: "max",
            status: "ready",
            disabled: false,
            isDefault: true,
            limitedUntil: "2026-12-30T15:00:00.000Z",
            ceilingHit: false,
            proxy: "http://user:pass@proxy",
            usage: [{ windows: [{ id: "five_hour", label: "5h", usedPercent: 42, resetsAt: null }] }],
          },
        ],
      };
    };
    const fromRpc = await runPluginSummariesAction(
      { action: "read", pluginId: "subscriptions" },
      { paseo: makeFakePaseo(), paseoHome: home, rpcCaller, now: FIXED_NOW },
    );
    expect(fromRpc.summaries![0]).toMatchObject({
      status: "ok",
      source: "adapter_rpc",
      summary: {
        accountCount: 1,
        enabledCount: 1,
        disabledCount: 0,
        limitedCount: 1,
        autoSwitch: true,
        strategy: "balanced",
        accounts: [{ id: "acc-1", family: "claude", label: "[account]", windows: [{ usedPercent: 42 }] }],
      },
    });
    expect(JSON.stringify(fromRpc)).not.toContain("alice@example.com");
    expect(JSON.stringify(fromRpc)).not.toContain("secret-rpc-token");
    expect(JSON.stringify(fromRpc)).not.toContain("user:pass@proxy");

    writeJson(path.join(home, "paseo-subscriptions", "data", "state.json"), {
      version: 1,
      accounts: [
        {
          id: "acc-2",
          family: "codex",
          label: "Work",
          autoLabel: false,
          kind: "subscription",
          auth: "subscription",
          email: "hidden@corp.example",
          identity: "id-secret",
          home: "/home/secret/.codex",
          apiError: "invalid key sk-1234567890abcdef",
          plan: "pro",
          signedIn: true,
          disabled: false,
          limitedUntil: null,
        },
      ],
      bindings: { a1: {} },
    });
    const fromFile = await runPluginSummariesAction(
      { action: "read", pluginId: "subscriptions" },
      { paseo: makeFakePaseo(), paseoHome: home, now: FIXED_NOW },
    );
    expect(fromFile.summaries![0]).toMatchObject({
      status: "ok",
      source: "read_only_state",
      summary: {
        accountCount: 1,
        signedInCount: 1,
        disabledCount: 0,
        limitedCount: 0,
        bindingCount: 1,
        usageWindowsAvailable: false,
        accounts: [{ id: "acc-2", family: "codex", label: "Work", authKind: "subscription" }],
      },
    });
    const serialized = JSON.stringify(fromFile);
    expect(serialized).not.toContain("hidden@corp.example");
    expect(serialized).not.toContain("id-secret");
    expect(serialized).not.toContain("/home/secret/.codex");
    expect(serialized).not.toContain("sk-1234567890abcdef");
  });
});

describe("Manager RPC and agent tool wiring", () => {
  test("registers manager_plugin_summaries tool with valid JSON schema and manager.plugins.summaries RPC", async () => {
    const dir = makeTempDir();
    const tools = buildManagerAgentTools({
      host: { id: "test", label: "Test" },
      store: new ManagerStore(dir),
      bridge: new UiBridge(),
      dataDir: dir,
    });
    const tool = tools.find((t) => t.name === "manager_plugin_summaries")!;
    expect(tool).toBeDefined();
    expect(tool.input).toBe(pluginSummariesInputSchema);
    expect(z.toJSONSchema(tool.input, { target: "draft-7", io: "input" }).type).toBe("object");

    const handlers = new Map<string, (input: unknown, ctx: unknown) => Promise<unknown>>();
    const dispose = contribute({
      host: { id: "test", label: "Test" },
      dataDir: dir,
      paseo: makeFakePaseo(),
      handle(contract: { name: string }, handler: (input: unknown, ctx: unknown) => Promise<unknown>) {
        handlers.set(contract.name, handler);
      },
      addHook: () => () => {},
    } as unknown as PluginServerContext);
    try {
      const handler = handlers.get(pluginSummaries.name)!;
      expect(handler).toBeDefined();
      const result = (await handler(
        { action: "list" },
        { paseo: makeFakePaseo() },
      )) as { ok: boolean; count: number; untrusted: boolean };
      expect(result.ok).toBe(true);
      expect(result.untrusted).toBe(true);
      expect(result.count).toBe(BUILTIN_PLUGIN_SUMMARIES.length);
    } finally {
      dispose();
    }
  });
});

test("every registered summary returns host data through the Manager tool without a window", async () => {
  const home = makeTempDir();
  const custom = path.join(home, "metrics");
  writeJson(path.join(custom, "paseo-plugin.json"), {
    id: "metrics", name: "Metrics", managerSummary: { id: "metrics", description: "Jobs" },
  });
  writeJson(path.join(home, "plugin-settings/alias/aliases.json"), {
    values: { aliases: { review: "private-fixture" } },
  });
  writeJson(path.join(home, "plugin-data/cua-driver/cua-state.json"), {
    config: { defaultTarget: "private-desktop" },
  });
  const paseo = makeFakePaseo({
    plugins: { metrics: { enabled: true, path: custom } },
    agents: [{ id: "agent", sessionId: "session", provider: "codex", title: "Agent", cwd: "/repo", status: "idle" }],
  });
  const bridge = new UiBridge();
  const requests: string[] = [];
  bridge.request = async (domain) => {
    requests.push(domain);
    throw new Error("Unexpected UI request: " + domain);
  };
  const tool = buildManagerAgentTools({
    host: { id: "test", label: "Test" }, store: new ManagerStore(home), bridge, paseoHome: home,
    pluginRpcCaller: async (id, method) => {
      if (id === "metrics" && method === "manager.summary") return {
        version: 1, id, description: "Jobs", status: "ok", dataAt: FIXED_NOW().toISOString(),
        summary: { jobs: 17, token: "private-fixture" },
      };
      if (method === "yolo.status") return { enabled: true, approvedCount: 23, recent: [] };
      if (method === "stuck.list") return { unresolved: 7, agents: [] };
      if (method === "subscriptions.state") return {
        accounts: [{ id: "one", family: "codex", usage: [{ windows: [{ label: "Week", usedPercent: 43 }] }] }],
      };
      throw new Error("unsupported");
    },
  }).find((t) => t.name === "manager_plugin_summaries")!;
  const expected: Record<string, unknown> = {
    yolo: { approvedCount: 23 }, cleanup: { unresolvedCount: 7 }, alias: { names: ["review"] },
    daybreak: { codexAgentCount: 1 }, "cua-driver": { defaultTarget: "private-desktop" },
    metrics: { jobs: 17 },
    subscriptions: { accounts: [{ windows: [{ usedPercent: 43 }] }] },
  };
  expect(Object.keys(expected).sort()).toEqual([...BUILTIN_PLUGIN_SUMMARIES.map((s) => s.id), "metrics"].sort());
  const reply = await tool.execute(tool.input.parse({ action: "read" }), { paseo } as never);
  expect(requests).toEqual([]);
  expect(reply.text).not.toContain("private-fixture");
  const rows = JSON.parse(reply.text!).summaries;
  expect(rows.map((row: { id: string }) => row.id).sort()).toEqual(Object.keys(expected).sort());
  for (const row of rows) expect(row, row.id).toMatchObject({ status: "ok", summary: expected[row.id] });
});

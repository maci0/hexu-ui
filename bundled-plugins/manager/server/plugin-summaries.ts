import { z } from "zod";
import { readFile } from "node:fs/promises";
import { homedir } from "node:os";
import path from "node:path";
import type { PaseoApi } from "./context";
import {
  MANAGER_SUMMARY_RPC_NAME,
  PLUGIN_SUMMARY_DEFAULT_TIMEOUT_MS,
  PLUGIN_SUMMARY_MAX_ARRAY_LEN,
  PLUGIN_SUMMARY_MAX_BYTES,
  PLUGIN_SUMMARY_MAX_DEPTH,
  PLUGIN_SUMMARY_MAX_DESCRIPTION_LEN,
  PLUGIN_SUMMARY_MAX_OBJECT_KEYS,
  PLUGIN_SUMMARY_MAX_STRING_LEN,
  PLUGIN_SUMMARY_MAX_TIMEOUT_MS,
  PLUGIN_SUMMARY_MIN_TIMEOUT_MS,
  pluginSummaryManifestSchema,
  pluginSummaryResponseSchema,
  type PluginSummariesInput,
  type PluginSummariesOutput,
  type PluginSummaryDeclaration,
  type PluginSummaryResult,
  type PluginSummarySource,
} from "../shared/plugin-summary";

export type PluginRpcCaller = (
  pluginId: string,
  method: string,
  input: Record<string, unknown>,
  signal: AbortSignal,
) => Promise<unknown>;

export interface PluginSummaryOptions {
  paseo?: PaseoApi;
  dataDir?: string;
  paseoHome?: string;
  rpcCaller?: PluginRpcCaller;
  timeoutMs?: number;
  maxBytes?: number;
  signal?: AbortSignal;
  now?: () => Date;
}

interface BuiltinSummarySpec {
  id: string;
  legacyId?: string;
  name: string;
  description: string;
  adapter: (ctx: AdapterContext) => Promise<AdapterResult>;
}

interface AdapterContext {
  paseo?: PaseoApi;
  paseoHome: string;
  rpcCaller: PluginRpcCaller | null;
  rpcPluginId: string;
  signal: AbortSignal;
  now: Date;
}

const LEGACY_TO_CANONICAL_PLUGIN_ID: Readonly<Record<string, string>> = {
  "paseo-alias": "alias",
  "paseo-cleanup": "cleanup",
  "paseo-daybreak": "daybreak",
  "paseo-manager": "manager",
  "paseo-parquet": "parquet",
  "paseo-subscriptions": "subscriptions",
  "paseo-visual-ask": "visual-ask",
  "paseo-yolo": "yolo",
};

function canonicalPluginId(id: string): string {
  return LEGACY_TO_CANONICAL_PLUGIN_ID[id] ?? id;
}

type AdapterResult =
  | {
      status: "ok";
      source: Exclude<PluginSummarySource, "unavailable">;
      dataAt: string | null;
      summary: Record<string, unknown>;
      warnings?: string[];
    }
  | {
      status: "unavailable";
      reason: string;
    };

const SENSITIVE_KEY_RE =
  /^(?:password|passwd|secret|client[_-]?secret|api[_-]?key|access[_-]?key|secret[_-]?access[_-]?key|private[_-]?key|token|access[_-]?token|refresh[_-]?token|id[_-]?token|session[_-]?token|auth|authorization|cookie|set[_-]?cookie|credential|credentials|bearer|proxy|email|identity|prompt|prompts|system[_-]?prompt|initial[_-]?prompt|message|messages|transcript|content|body|command|cmd|daemon[_-]?url|home|credentials[_-]?path|api[_-]?error|__proto__|constructor|prototype)$/i;

const SENSITIVE_KEY_SUFFIX_RE =
  /(?:password|passwd|secret|api[_-]?key|access[_-]?key|private[_-]?key|token|authorization|cookie|credential|credentials|proxy|email|prompt|transcript|daemonUrl)$/i;

const INLINE_CONTROL_RE = /[\x00-\x1f\x7f]+/g;
const ANSI_OSC_RE = /(?:\x1b[\]PX^_]|[\x90\x98\x9d-\x9f])[^\x07\x1b\x9c\n]*(?:\x07|\x1b\\|\x9c)?/g;
const ANSI_CSI_RE = /(?:\x1b\[|\x9b)[0-?]*[ -/]*[@-~]/g;
const ANSI_ESC_RE = /\x1b[ -/]*[0-~]/g;

const MAX_READ_FILE_BYTES = 1024 * 1024;
const SESSION_ID_RE = /^[A-Za-z0-9_.:-]{1,200}$/;
const DAYBREAK_KEY = "paseo-daybreak.enabled";
const DAYBREAK_ELIGIBLE_KEY = "paseo-daybreak.eligible";
const DAYBREAK_PENDING_KEY = "paseo-daybreak.pending";
const DAYBREAK_ERROR_KEY = "paseo-daybreak.error";
const DAYBREAK_UNSUPPORTED_KEY = "paseo-daybreak.unsupportedModels";

export function redactUntrustedText(raw: string, maxLen = PLUGIN_SUMMARY_MAX_STRING_LEN): string {
  const cleaned = raw
    .replace(ANSI_OSC_RE, "")
    .replace(ANSI_CSI_RE, "")
    .replace(ANSI_ESC_RE, "")
    .replace(INLINE_CONTROL_RE, " ")
    .replace(/\s+/g, " ")
    .trim();
  const redacted = cleaned
    .replace(/([a-z][a-z0-9+.-]*:\/\/)[^/\s@]+@/gi, "$1")
    .replace(/-----BEGIN [^-]*PRIVATE KEY-----[\s\S]*?(?:-----END [^-]*PRIVATE KEY-----|$)/gi, "[redacted]")
    .replace(/\bBearer\s+[A-Za-z0-9._~+/=-]+/gi, "Bearer [redacted]")
    .replace(/\b(?:sk-ant-[A-Za-z0-9_-]{8,}|sk-[A-Za-z0-9_-]{16,}|gh[pousr]_[A-Za-z0-9_]{16,}|github_pat_[A-Za-z0-9_]{16,}|xox[baprs]-[A-Za-z0-9-]{10,}|AKIA[0-9A-Z]{16})\b/g, "[redacted]")
    .replace(/\beyJ[A-Za-z0-9_-]{8,}\.eyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]*/g, "[redacted]")
    .replace(
      /\b([\w.-]*(?:password|passwd|token|secret|api[_-]?key|access[_-]?key|private[_-]?key|authorization|cookie|credentials?|prompt))["']?\s*[:=]\s*(?:"(?:[^"\\]|\\.)*"|'[^']*'|[^&\s,;]+)/gi,
      "$1=[redacted]",
    )
    .replace(/\b[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}\b/g, "[email redacted]");
  return redacted.length > maxLen ? `${redacted.slice(0, Math.max(0, maxLen - 3))}...` : redacted;
}

export function isSensitiveKey(key: string): boolean {
  return SENSITIVE_KEY_RE.test(key) || SENSITIVE_KEY_SUFFIX_RE.test(key);
}

export function sanitizeUntrustedValue(
  value: unknown,
  opts: {
    depth?: number;
    maxDepth?: number;
    maxStringLen?: number;
    maxArrayLen?: number;
    maxObjectKeys?: number;
  } = {},
): unknown {
  const depth = opts.depth ?? 0;
  const maxDepth = opts.maxDepth ?? PLUGIN_SUMMARY_MAX_DEPTH;
  const maxStringLen = opts.maxStringLen ?? PLUGIN_SUMMARY_MAX_STRING_LEN;
  const maxArrayLen = opts.maxArrayLen ?? PLUGIN_SUMMARY_MAX_ARRAY_LEN;
  const maxObjectKeys = opts.maxObjectKeys ?? PLUGIN_SUMMARY_MAX_OBJECT_KEYS;

  if (value === null || value === undefined) return null;
  if (typeof value === "boolean") return value;
  if (typeof value === "number") return Number.isFinite(value) ? value : null;
  if (typeof value === "string") return redactUntrustedText(value, maxStringLen);
  if (depth >= maxDepth) return "[truncated]";

  if (Array.isArray(value)) {
    return value.slice(0, maxArrayLen).map((item) =>
      sanitizeUntrustedValue(item, {
        depth: depth + 1,
        maxDepth,
        maxStringLen,
        maxArrayLen,
        maxObjectKeys,
      }),
    );
  }

  if (typeof value === "object") {
    const out: Record<string, unknown> = {};
    let count = 0;
    for (const [key, entry] of Object.entries(value as Record<string, unknown>)) {
      if (count >= maxObjectKeys) break;
      if (isSensitiveKey(key)) continue;
      if (entry === undefined) continue;
      const safeKey = redactUntrustedText(key, 64);
      if (!safeKey || isSensitiveKey(safeKey)) continue;
      out[safeKey] = sanitizeUntrustedValue(entry, {
        depth: depth + 1,
        maxDepth,
        maxStringLen,
        maxArrayLen,
        maxObjectKeys,
      });
      count += 1;
    }
    return out;
  }

  return null;
}

function sanitizeSummaryObject(
  value: unknown,
  opts: { maxStringLen?: number; maxArrayLen?: number; maxObjectKeys?: number } = {},
): Record<string, unknown> {
  if (!value || typeof value !== "object" || Array.isArray(value)) return {};
  const cleaned = sanitizeUntrustedValue(value, opts);
  return cleaned && typeof cleaned === "object" && !Array.isArray(cleaned)
    ? (cleaned as Record<string, unknown>)
    : {};
}

function normalizeIsoTimestamp(value: unknown): string | null {
  if (typeof value === "string") {
    const trimmed = value.trim();
    if (!trimmed) return null;
    const ms = Date.parse(trimmed);
    if (!Number.isFinite(ms)) return null;
    return new Date(ms).toISOString();
  }
  if (typeof value === "number" && Number.isFinite(value) && value >= 0) {
    return new Date(Math.floor(value)).toISOString();
  }
  return null;
}

function jsonBytes(value: unknown): number {
  return Buffer.byteLength(JSON.stringify(value), "utf8");
}

function finalizeResult(
  base: {
    id: string;
    description: string;
    status: "ok" | "unavailable";
    dataAt: string | null;
    source: PluginSummarySource;
    summary?: Record<string, unknown>;
    warnings?: string[];
    reason?: string;
  },
  maxBytes: number,
): PluginSummaryResult {
  const safeId = redactUntrustedText(base.id, 120) || "unknown";
  const safeDescription = redactUntrustedText(base.description, PLUGIN_SUMMARY_MAX_DESCRIPTION_LEN);
  const safeWarnings = base.warnings
    ?.map((w) => redactUntrustedText(w, PLUGIN_SUMMARY_MAX_STRING_LEN))
    .filter(Boolean)
    .slice(0, 5);
  const safeReason = base.reason ? redactUntrustedText(base.reason, PLUGIN_SUMMARY_MAX_DESCRIPTION_LEN) : undefined;

  const build = (
    summary: Record<string, unknown> | undefined,
    truncated: boolean,
    warnings?: string[],
  ): PluginSummaryResult => {
    const entry: PluginSummaryResult = {
      id: safeId,
      description: safeDescription,
      status: base.status,
      dataAt: base.dataAt,
      untrusted: true,
      source: base.source,
      ...(summary !== undefined ? { summary } : {}),
      ...(warnings && warnings.length > 0 ? { warnings } : {}),
      ...(truncated ? { truncated: true } : {}),
      ...(safeReason !== undefined ? { reason: safeReason } : {}),
      byteLength: 0,
    };
    for (let i = 0; i < 4; i += 1) {
      const size = jsonBytes(entry);
      if (entry.byteLength === size) break;
      entry.byteLength = size;
    }
    return entry;
  };

  if (base.status === "unavailable") {
    const entry = build(undefined, false, safeWarnings);
    if (entry.byteLength <= maxBytes) return entry;
    const trimmed = build(undefined, true, undefined);
    if (trimmed.byteLength <= maxBytes) return trimmed;
    const minimal: PluginSummaryResult = {
      id: safeId.slice(0, 40),
      description: "",
      status: "unavailable",
      dataAt: null,
      untrusted: true,
      source: "unavailable",
      truncated: true,
      reason: safeReason?.slice(0, 60),
      byteLength: 0,
    };
    for (let i = 0; i < 4; i += 1) {
      const size = jsonBytes(minimal);
      if (minimal.byteLength === size) break;
      minimal.byteLength = size;
    }
    return minimal;
  }

  const sanitizedSummary = sanitizeSummaryObject(base.summary);
  const initial = build(sanitizedSummary, false, safeWarnings);
  if (initial.byteLength <= maxBytes) return initial;

  const capNote = `Summary exceeded ${maxBytes} byte cap and was truncated.`;
  const truncatedWarnings = [capNote, ...(safeWarnings ?? [])].slice(0, 3);

  const shrinks: Array<{ maxArrayLen: number; maxStringLen: number; maxObjectKeys: number }> = [
    { maxArrayLen: 10, maxStringLen: 120, maxObjectKeys: 30 },
    { maxArrayLen: 5, maxStringLen: 80, maxObjectKeys: 20 },
    { maxArrayLen: 2, maxStringLen: 60, maxObjectKeys: 12 },
    { maxArrayLen: 0, maxStringLen: 40, maxObjectKeys: 8 },
  ];
  for (const shrink of shrinks) {
    const candidate = build(sanitizeSummaryObject(sanitizedSummary, shrink), true, truncatedWarnings);
    if (candidate.byteLength <= maxBytes) return candidate;
  }

  const keys = Object.keys(sanitizedSummary);
  while (keys.length > 0) {
    keys.pop();
    const partial: Record<string, unknown> = {};
    for (const k of keys) {
      partial[k] = sanitizeUntrustedValue(sanitizedSummary[k], {
        maxArrayLen: 0,
        maxStringLen: 40,
        maxObjectKeys: 8,
      });
    }
    const candidate = build(partial, true, truncatedWarnings);
    if (candidate.byteLength <= maxBytes) return candidate;
  }

  const empty = build({}, true, [capNote]);
  if (empty.byteLength <= maxBytes) return empty;
  return build({}, true, undefined);
}

function unavailableResult(
  id: string,
  description: string,
  reason: string,
  maxBytes: number,
): PluginSummaryResult {
  return finalizeResult(
    {
      id,
      description,
      status: "unavailable",
      dataAt: null,
      source: "unavailable",
      reason,
    },
    maxBytes,
  );
}

export function resolvePaseoHome(options: Pick<PluginSummaryOptions, "paseoHome" | "dataDir">): string {
  if (options.paseoHome?.trim()) return path.resolve(options.paseoHome.trim());
  if (process.env.PASEO_HOME?.trim()) return path.resolve(process.env.PASEO_HOME.trim());
  if (options.dataDir?.trim()) {
    const resolved = path.resolve(options.dataDir.trim());
    const parent = path.dirname(resolved);
    if (path.basename(parent) === "plugin-data") {
      return path.dirname(parent);
    }
  }
  return path.join(homedir(), ".paseo");
}

function clampTimeoutMs(value: number | undefined): number {
  if (typeof value !== "number" || !Number.isFinite(value)) return PLUGIN_SUMMARY_DEFAULT_TIMEOUT_MS;
  return Math.max(PLUGIN_SUMMARY_MIN_TIMEOUT_MS, Math.min(PLUGIN_SUMMARY_MAX_TIMEOUT_MS, Math.floor(value)));
}

function resolveRpcCaller(options: PluginSummaryOptions): PluginRpcCaller | null {
  if (options.rpcCaller) return options.rpcCaller;
  const candidate = (options.paseo as { invokePluginRpc?: unknown } | undefined)?.invokePluginRpc;
  if (typeof candidate === "function") {
    return (pluginId, method, input) =>
      (candidate as (pluginId: string, method: string, input: unknown) => Promise<unknown>).call(
        options.paseo,
        pluginId,
        method,
        input,
      );
  }
  return null;
}

class SummaryTimeoutError extends Error {
  constructor(timeoutMs: number) {
    super(`Timed out after ${timeoutMs}ms.`);
    this.name = "SummaryTimeoutError";
  }
}

async function withTimeout<T>(
  timeoutMs: number,
  parentSignal: AbortSignal | undefined,
  run: (signal: AbortSignal) => Promise<T>,
): Promise<T> {
  const controller = new AbortController();
  let timer: ReturnType<typeof setTimeout> | undefined;
  const onParentAbort = () => controller.abort(parentSignal?.reason);
  if (parentSignal) {
    if (parentSignal.aborted) {
      throw new Error("Summary collection cancelled.");
    }
    parentSignal.addEventListener("abort", onParentAbort, { once: true });
  }
  try {
    return await new Promise<T>((resolve, reject) => {
      let settled = false;
      const done = (fn: () => void) => {
        if (settled) return;
        settled = true;
        if (timer) clearTimeout(timer);
        fn();
      };
      timer = setTimeout(() => {
        controller.abort(new SummaryTimeoutError(timeoutMs));
        done(() => reject(new SummaryTimeoutError(timeoutMs)));
      }, timeoutMs);
      Promise.resolve()
        .then(() => run(controller.signal))
        .then(
          (val) => done(() => resolve(val)),
          (err) => done(() => reject(err)),
        );
    });
  } finally {
    if (timer) clearTimeout(timer);
    if (parentSignal) parentSignal.removeEventListener("abort", onParentAbort);
  }
}

async function readBoundedJson(filePath: string): Promise<unknown | null> {
  let raw: string;
  try {
    raw = await readFile(filePath, "utf8");
  } catch (error) {
    const code = (error as NodeJS.ErrnoException)?.code;
    if (code === "ENOENT") return null;
    throw error;
  }
  if (Buffer.byteLength(raw, "utf8") > MAX_READ_FILE_BYTES) {
    throw new Error("State file exceeded 1 MiB read limit.");
  }
  return JSON.parse(raw) as unknown;
}

function asRecord(value: unknown): Record<string, unknown> | null {
  return value && typeof value === "object" && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : null;
}

function countBy(items: readonly string[]): Record<string, number> {
  const counts: Record<string, number> = {};
  for (const item of items) {
    const key = redactUntrustedText(item, 40) || "unknown";
    counts[key] = (counts[key] ?? 0) + 1;
  }
  return Object.fromEntries(
    Object.entries(counts)
      .sort((a, b) => b[1] - a[1] || a[0].localeCompare(b[0]))
      .slice(0, 12),
  );
}

async function listAgentRecords(paseo: PaseoApi | undefined): Promise<Array<Record<string, unknown>>> {
  if (!paseo?.agents?.list) return [];
  const res = await paseo.agents.list({ page: { limit: 200 } });
  const entries = (res as { entries?: unknown[] })?.entries ?? [];
  return entries.map((entry) => {
    const rec = asRecord(entry);
    const nested = asRecord(rec?.agent);
    return nested ?? rec ?? {};
  });
}

function isFutureIso(value: unknown, nowMs: number): boolean {
  if (typeof value !== "string") return false;
  const ms = Date.parse(value);
  return Number.isFinite(ms) && ms > nowMs;
}

// --- Built-in read-only adapters ---

async function readYoloAdapter(ctx: AdapterContext): Promise<AdapterResult> {
  if (ctx.rpcCaller) {
    const raw = await ctx.rpcCaller(ctx.rpcPluginId, "yolo.status", {}, ctx.signal);
    const rec = asRecord(raw);
    if (!rec || typeof rec.enabled !== "boolean") {
      return { status: "unavailable", reason: "Malformed yolo.status response." };
    }
    const recentRaw = Array.isArray(rec.recent) ? rec.recent : [];
    const recent = recentRaw.slice(0, 10).map((item) => {
      const entry = asRecord(item);
      return {
        id: typeof entry?.id === "string" ? redactUntrustedText(entry.id, 64) : "",
        agentId: typeof entry?.agentId === "string" ? redactUntrustedText(entry.agentId, 64) : "",
        agentLabel: typeof entry?.agentLabel === "string" ? redactUntrustedText(entry.agentLabel, 60) : "",
        kind: typeof entry?.kind === "string" ? redactUntrustedText(entry.kind, 24) : "other",
        name: typeof entry?.name === "string" ? redactUntrustedText(entry.name, 60) : "",
        approvedAt: normalizeIsoTimestamp(entry?.approvedAt),
      };
    });
    return {
      status: "ok",
      source: "adapter_rpc",
      dataAt: ctx.now.toISOString(),
      summary: {
        enabled: rec.enabled,
        armedAt: normalizeIsoTimestamp(rec.armedAt),
        expiresAt: normalizeIsoTimestamp(rec.expiresAt),
        pendingCount: typeof rec.pendingCount === "number" ? rec.pendingCount : 0,
        questionCount: typeof rec.questionCount === "number" ? rec.questionCount : 0,
        approvedCount: typeof rec.approvedCount === "number" ? rec.approvedCount : 0,
        historyAvailable: true,
        recent,
      },
    };
  }

  const raw =
    (await readBoundedJson(path.join(ctx.paseoHome, "plugin-data", "yolo", "state.json"))) ??
    (await readBoundedJson(path.join(ctx.paseoHome, "plugin-data", "paseo-yolo", "state.json")));
  const rec = asRecord(raw);
  if (!rec) {
    return {
      status: "unavailable",
      reason: "YOLO plugin RPC unavailable and no persisted state.json found.",
    };
  }
  const enabled = rec.enabled === true;
  return {
    status: "ok",
    source: "read_only_state",
    dataAt: normalizeIsoTimestamp(rec.armedAt),
    summary: {
      enabled,
      armedAt: enabled ? normalizeIsoTimestamp(rec.armedAt) : null,
      expiresAt: enabled ? normalizeIsoTimestamp(rec.expiresAt) : null,
      historyAvailable: false,
    },
    warnings: ["Live auto-approval history requires an active yolo.status plugin RPC connection."],
  };
}

async function readCleanupAdapter(ctx: AdapterContext): Promise<AdapterResult> {
  if (!ctx.rpcCaller) {
    return {
      status: "unavailable",
      reason: "Cleanup plugin RPC unavailable to run stuck.list.",
    };
  }
  const agents = await listAgentRecords(ctx.paseo);
  const scanAgents = agents
    .filter((a) => typeof a.id === "string" && typeof a.sessionId === "string" && a.sessionId.length > 0)
    .map((a) => ({
      agentId: String(a.id),
      sessionId: String(a.sessionId),
      title: typeof a.title === "string" ? a.title : null,
      cwd: typeof a.cwd === "string" ? a.cwd : null,
      running: a.status === "running",
    }));
  const raw = await ctx.rpcCaller(ctx.rpcPluginId, "stuck.list", { agents: scanAgents }, ctx.signal);
  const rec = asRecord(raw);
  if (!rec || !Array.isArray(rec.agents) || typeof rec.unresolved !== "number") {
    return { status: "unavailable", reason: "Malformed stuck.list response." };
  }
  let stuckSubagentCount = 0;
  const stuckAgents = rec.agents.slice(0, 10).map((item) => {
    const agent = asRecord(item);
    const subagents = Array.isArray(agent?.subagents) ? agent.subagents : [];
    stuckSubagentCount += subagents.length;
    return {
      agentId: typeof agent?.agentId === "string" ? redactUntrustedText(agent.agentId, 64) : "",
      title: typeof agent?.title === "string" ? redactUntrustedText(agent.title, 80) : null,
      running: agent?.running === true,
      subagentCount: subagents.length,
      subagents: subagents.slice(0, 5).map((sub) => {
        const s = asRecord(sub);
        return {
          taskId: typeof s?.taskId === "string" ? redactUntrustedText(s.taskId, 64) : "",
          title: typeof s?.title === "string" ? redactUntrustedText(s.title, 60) : "",
          idleMs: typeof s?.idleMs === "number" && Number.isFinite(s.idleMs) ? Math.max(0, Math.floor(s.idleMs)) : null,
        };
      }),
    };
  });
  // Count subagents beyond the preview slice accurately.
  if (rec.agents.length > 10) {
    for (const item of rec.agents.slice(10)) {
      const agent = asRecord(item);
      if (Array.isArray(agent?.subagents)) stuckSubagentCount += agent.subagents.length;
    }
  }
  return {
    status: "ok",
    source: "adapter_rpc",
    dataAt: ctx.now.toISOString(),
    summary: {
      scannedAgentCount: scanAgents.length,
      stuckAgentCount: rec.agents.length,
      stuckSubagentCount,
      unresolvedCount: rec.unresolved,
      stuckAgents,
    },
  };
}

async function readAliasAdapter(ctx: AdapterContext): Promise<AdapterResult> {
  const raw =
    (await readBoundedJson(path.join(ctx.paseoHome, "plugin-settings", "alias", "aliases.json"))) ??
    (await readBoundedJson(path.join(ctx.paseoHome, "plugin-settings", "paseo-alias", "aliases.json")));
  if (raw === null) {
    return {
      status: "unavailable",
      reason: "Alias settings file not found.",
    };
  }
  const envelope = asRecord(raw);
  const values = asRecord(envelope?.values);
  const aliases = asRecord(values?.aliases);
  if (!aliases) {
    return { status: "unavailable", reason: "Malformed alias settings file." };
  }
  const names = Object.keys(aliases).filter((k) => typeof aliases[k] === "string").sort();
  let withArgsPlaceholderCount = 0;
  let chainedAliasCount = 0;
  for (const name of names) {
    const template = aliases[name] as string;
    if (template.includes("{args}")) withArgsPlaceholderCount += 1;
    if (template.trimStart().startsWith("/")) chainedAliasCount += 1;
  }
  // Return names and counts only; omit alias expansion bodies because they hold prompt text.
  return {
    status: "ok",
    source: "read_only_state",
    dataAt: ctx.now.toISOString(),
    summary: {
      version: typeof envelope?.version === "number" ? envelope.version : null,
      aliasCount: names.length,
      withArgsPlaceholderCount,
      chainedAliasCount,
      names: names.slice(0, 25).map((name) => redactUntrustedText(name, 48)),
    },
  };
}

async function readDaybreakAdapter(ctx: AdapterContext): Promise<AdapterResult> {
  if (!ctx.paseo?.agents?.list) {
    return { status: "unavailable", reason: "Daemon agent list API unavailable for Daybreak summary." };
  }
  const agents = await listAgentRecords(ctx.paseo);
  const codexAgents = agents.filter((a) => a.provider === "codex");
  let enabledCount = 0;
  let disabledCount = 0;
  let eligibleCount = 0;
  let ineligibleCount = 0;
  let unknownEligibilityCount = 0;
  let pendingCount = 0;
  let errorCount = 0;
  const unsupportedModels = new Set<string>();
  const sampleErrors: Array<{ agentId: string; hasError: boolean }> = [];

  for (const agent of codexAgents) {
    const meta = asRecord(agent.metadata) ?? {};
    const enabled = typeof meta[DAYBREAK_KEY] === "boolean" ? meta[DAYBREAK_KEY] : true;
    if (enabled) enabledCount += 1;
    else disabledCount += 1;

    if (meta[DAYBREAK_ELIGIBLE_KEY] === true) eligibleCount += 1;
    else if (meta[DAYBREAK_ELIGIBLE_KEY] === false) ineligibleCount += 1;
    else unknownEligibilityCount += 1;

    if (meta[DAYBREAK_PENDING_KEY] === true) pendingCount += 1;
    if (typeof meta[DAYBREAK_ERROR_KEY] === "string" && meta[DAYBREAK_ERROR_KEY].trim()) {
      errorCount += 1;
      if (sampleErrors.length < 10 && typeof agent.id === "string") {
        sampleErrors.push({ agentId: redactUntrustedText(agent.id, 64), hasError: true });
      }
    }
    if (Array.isArray(meta[DAYBREAK_UNSUPPORTED_KEY])) {
      for (const m of meta[DAYBREAK_UNSUPPORTED_KEY]) {
        if (typeof m === "string" && unsupportedModels.size < 10) {
          unsupportedModels.add(redactUntrustedText(m, 80));
        }
      }
    }
  }

  return {
    status: "ok",
    source: "read_only_state",
    dataAt: ctx.now.toISOString(),
    summary: {
      codexAgentCount: codexAgents.length,
      enabledCount,
      disabledCount,
      eligibleCount,
      ineligibleCount,
      unknownEligibilityCount,
      pendingCount,
      errorCount,
      unsupportedModels: [...unsupportedModels],
      errorAgents: sampleErrors,
    },
  };
}

async function readCuaAdapter(ctx: AdapterContext): Promise<AdapterResult> {
  const statePath = path.join(ctx.paseoHome, "plugin-data", "cua-driver", "cua-state.json");
  const raw = await readBoundedJson(statePath);
  const rec = asRecord(raw);
  if (!rec) {
    return {
      status: "unavailable",
      reason: "Computer Use RPC unavailable and no cua-state.json found.",
    };
  }
  const config = asRecord(rec.config) ?? {};
  const takeover = asRecord(rec.takeover) ?? {};
  const workspaceTargets = asRecord(rec.workspaceTargets) ?? {};
  const agentTargets = asRecord(rec.agentTargets) ?? {};
  return {
    status: "ok",
    source: "read_only_state",
    dataAt: normalizeIsoTimestamp(takeover.pausedAt) ?? ctx.now.toISOString(),
    summary: {
      liveDriverChecked: false,
      defaultTarget: typeof config.defaultTarget === "string" ? config.defaultTarget : "off",
      localControlEnabled: config.localControlEnabled === true,
      permissionMode: typeof config.permissionMode === "string" ? config.permissionMode : "standard",
      privateDesktopIsolation:
        typeof config.privateDesktopIsolation === "string" ? config.privateDesktopIsolation : "shared",
      privateDesktopShareWorkspace:
        typeof config.privateDesktopShareWorkspace === "string" ? config.privateDesktopShareWorkspace : "off",
      privateDesktopRuntime:
        typeof config.privateDesktopRuntime === "string" ? config.privateDesktopRuntime : "auto",
      usingCustomBinary: typeof config.customBinaryPath === "string" && config.customBinaryPath.trim().length > 0,
      usingCustomSocket: typeof config.customSocketPath === "string" && config.customSocketPath.trim().length > 0,
      workspaceOverrideCount: Object.keys(workspaceTargets).length,
      agentOverrideCount: Object.keys(agentTargets).length,
      takeoverPaused: takeover.paused === true,
      takeoverPausedAt: normalizeIsoTimestamp(takeover.pausedAt),
      takeoverPausedBy:
        typeof takeover.pausedBy === "string" ? redactUntrustedText(takeover.pausedBy, 60) : null,
    },
    warnings: ["Live driver and container health require the cua-driver manager.summary RPC."],
  };
}

function sanitizeAccountLabel(label: unknown, autoLabel: unknown): string {
  if (typeof label !== "string") return "";
  if (autoLabel === true && label.includes("@")) return "[account]";
  return redactUntrustedText(label, 48);
}

const usageText = z.string().transform((v) => redactUntrustedText(v, 100));
const timestamp = z.string().transform(normalizeIsoTimestamp).nullish();
const optionalNumber = z.number().nullish();
const point = z.tuple([z.number(), z.number()]);

function pace(history: [number, number][], reset?: string | null) {
  const last = history.at(-1);
  if (!last) return {};
  const hour = 3_600_000;
  const cutoff = last[0] - 3 * hour;
  const i = history.findIndex(([time]) => time >= cutoff);
  const first = history[i];
  if (!first) return {};
  const span = last[0] - (history[i - 1]?.[1] === first[1] ? cutoff : first[0]);
  if (span < hour / 4) return {};
  const rate = (last[1] - first[1]) * hour / span;
  if (!Number.isFinite(rate) || rate < 0) return {};
  const out = last[0] + (100 - last[1]) * hour / rate;
  return {
    burnPerHour: Math.round(rate * 10) / 10,
    runsOutAt: out > last[0] && out < (reset ? Date.parse(reset) : 8.64e15)
      ? new Date(out).toISOString() : null,
  };
}

const quotaWindow = z.object({
  id: usageText.optional(), label: usageText, usedPercent: z.number(), resetsAt: timestamp,
  minutes: optionalNumber, burnPerHour: optionalNumber, runsOutAt: timestamp,
  history: z.array(point).catch([]),
}).transform(({ history, ...window }) => ({ ...pace(history, window.resetsAt), ...window }));

const quotaReading = z.object({
  fetchedAt: timestamp,
  windows: z.array(quotaWindow.nullable().catch(null)).transform((ws) => ws.filter((w) => w !== null)),
  cached: z.boolean().optional(),
  resets: z.object({
    available: z.number(), usableNow: z.boolean(), blockedReason: usageText.nullish(),
    expiresAt: timestamp, refills: z.array(usageText).optional(),
  }).nullish().catch(null),
  credits: z.object({ balance: optionalNumber, unlimited: z.boolean().optional() }).nullish().catch(null),
  extraUsage: z.object({
    enabled: z.boolean(), spend: optionalNumber, limit: optionalNumber, currency: usageText.nullish(),
  }).nullish().catch(null),
  agyCredits: optionalNumber, agyCreditsCached: z.boolean().optional(),
  fableResets: optionalNumber, checkResetsInClaude: z.boolean().optional(),
});

export async function readHostUsage(home: string, accountId?: string) {
  for (const root of ["subscriptions", "paseo-subscriptions"]) {
    const dir = path.join(home, root, "data");
    const state = asRecord(await readBoundedJson(path.join(dir, "state.json")));
    if (!state) continue;
    const usage = asRecord(await readBoundedJson(path.join(dir, "usage.json")));
    if (!usage || !Array.isArray(state.accounts)) return null;
    const accounts = state.accounts.flatMap((item) => {
      const a = asRecord(item);
      if (!a || typeof a.id !== "string" || (accountId && a.id !== accountId)) return [];
      const reading = asRecord(usage[a.id]);
      const parsed = quotaReading.safeParse(reading);
      return [{
        id: redactUntrustedText(a.id, 80),
        family: typeof a.family === "string" ? redactUntrustedText(a.family, 32) : "unknown",
        disabled: a.disabled === true,
        refreshFailed: Boolean(reading?.error),
        ...(parsed.success ? parsed.data : { windows: [], fetchedAt: null }),
      }];
    });
    return accounts.some((a) => a.windows.length) ? accounts : null;
  }
  return null;
}

async function readSubscriptionsAdapter(ctx: AdapterContext): Promise<AdapterResult> {
  if (ctx.rpcCaller) {
    const raw = await ctx.rpcCaller(
      ctx.rpcPluginId,
      "subscriptions.state",
      { refreshUsage: false },
      ctx.signal,
    );
    const rec = asRecord(raw);
    if (!rec || !Array.isArray(rec.accounts)) {
      return { status: "unavailable", reason: "Malformed subscriptions.state response." };
    }
    const nowMs = ctx.now.getTime();
    let enabledCount = 0;
    let disabledCount = 0;
    let limitedCount = 0;
    let ceilingHitCount = 0;
    const families: string[] = [];
    const accounts = rec.accounts.slice(0, 15).map((item) => {
      const a = asRecord(item) ?? {};
      const disabled = a.disabled === true;
      const family = typeof a.family === "string" ? a.family : "unknown";
      families.push(family);
      if (disabled) disabledCount += 1;
      else enabledCount += 1;
      if (isFutureIso(a.limitedUntil, nowMs)) limitedCount += 1;
      const usageList = Array.isArray(a.usage) ? a.usage : [];
      const windows = usageList.flatMap((u) => {
        const urec = asRecord(u);
        return Array.isArray(urec?.windows) ? urec.windows : [];
      });
      const ceilingHit = a.ceilingHit === true;
      if (ceilingHit) ceilingHitCount += 1;
      return {
        id: typeof a.id === "string" ? redactUntrustedText(a.id, 64) : "",
        family: redactUntrustedText(family, 24),
        label: sanitizeAccountLabel(a.label, a.autoLabel),
        plan: typeof a.plan === "string" ? redactUntrustedText(a.plan, 32) : null,
        status: typeof a.status === "string" ? redactUntrustedText(a.status, 32) : "unknown",
        disabled,
        isDefault: a.isDefault === true,
        limitedUntil: normalizeIsoTimestamp(a.limitedUntil),
        ceilingHit,
        windows: windows.slice(0, 4).map((w) => {
          const wrec = asRecord(w);
          return {
            id: typeof wrec?.id === "string" ? redactUntrustedText(wrec.id, 32) : "",
            label: typeof wrec?.label === "string" ? redactUntrustedText(wrec.label, 32) : "",
            usedPercent:
              typeof wrec?.usedPercent === "number" && Number.isFinite(wrec.usedPercent)
                ? wrec.usedPercent
                : null,
            resetsAt: normalizeIsoTimestamp(wrec?.resetsAt),
          };
        }),
      };
    });
    if (rec.accounts.length > 15) {
      for (const item of rec.accounts.slice(15)) {
        const a = asRecord(item) ?? {};
        families.push(typeof a.family === "string" ? a.family : "unknown");
        if (a.disabled === true) disabledCount += 1;
        else enabledCount += 1;
        if (isFutureIso(a.limitedUntil, nowMs)) limitedCount += 1;
        if (a.ceilingHit === true) ceilingHitCount += 1;
      }
    }
    return {
      status: "ok",
      source: "adapter_rpc",
      dataAt: ctx.now.toISOString(),
      summary: {
        accountCount: rec.accounts.length,
        enabledCount,
        disabledCount,
        limitedCount,
        ceilingHitCount,
        byFamily: countBy(families),
        autoSwitch: typeof rec.autoSwitch === "boolean" ? rec.autoSwitch : null,
        strategy: typeof rec.strategy === "string" ? redactUntrustedText(rec.strategy, 32) : null,
        accounts,
      },
    };
  }

  const raw =
    (await readBoundedJson(path.join(ctx.paseoHome, "subscriptions", "data", "state.json"))) ??
    (await readBoundedJson(path.join(ctx.paseoHome, "paseo-subscriptions", "data", "state.json")));
  const rec = asRecord(raw);
  if (!rec || !Array.isArray(rec.accounts)) {
    return {
      status: "unavailable",
      reason: "Subscriptions RPC unavailable and no state.json registry found.",
    };
  }
  const nowMs = ctx.now.getTime();
  let signedInCount = 0;
  let disabledCount = 0;
  let limitedCount = 0;
  const families: string[] = [];
  const accounts = rec.accounts.slice(0, 15).map((item) => {
    const a = asRecord(item) ?? {};
    const family = typeof a.family === "string" ? a.family : "unknown";
    families.push(family);
    const signedIn = a.signedIn !== false;
    const disabled = a.disabled === true;
    if (signedIn) signedInCount += 1;
    if (disabled) disabledCount += 1;
    if (isFutureIso(a.limitedUntil, nowMs)) limitedCount += 1;
    return {
      id: typeof a.id === "string" ? redactUntrustedText(a.id, 64) : "",
      family: redactUntrustedText(family, 24),
      label: sanitizeAccountLabel(a.label, a.autoLabel),
      kind: typeof a.kind === "string" ? redactUntrustedText(a.kind, 24) : "unknown",
      authKind: typeof a.auth === "string" ? redactUntrustedText(a.auth, 24) : "subscription",
      plan: typeof a.plan === "string" ? redactUntrustedText(a.plan, 32) : null,
      signedIn,
      disabled,
      limitedUntil: normalizeIsoTimestamp(a.limitedUntil),
    };
  });
  if (rec.accounts.length > 15) {
    for (const item of rec.accounts.slice(15)) {
      const a = asRecord(item) ?? {};
      families.push(typeof a.family === "string" ? a.family : "unknown");
      if (a.signedIn !== false) signedInCount += 1;
      if (a.disabled === true) disabledCount += 1;
      if (isFutureIso(a.limitedUntil, nowMs)) limitedCount += 1;
    }
  }
  const bindings = asRecord(rec.bindings);
  return {
    status: "ok",
    source: "read_only_state",
    dataAt: ctx.now.toISOString(),
    summary: {
      accountCount: rec.accounts.length,
      signedInCount,
      disabledCount,
      limitedCount,
      bindingCount: bindings ? Object.keys(bindings).length : 0,
      byFamily: countBy(families),
      usageWindowsAvailable: false,
      accounts,
    },
    warnings: ["Live usage windows require an active subscriptions.state plugin RPC connection."],
  };
}

export const BUILTIN_PLUGIN_SUMMARIES: readonly BuiltinSummarySpec[] = [
  {
    id: "yolo",
    legacyId: "paseo-yolo",
    name: "YOLO mode",
    description: "YOLO mode status and recent auto-approval history.",
    adapter: readYoloAdapter,
  },
  {
    id: "cleanup",
    legacyId: "paseo-cleanup",
    name: "Cleanup",
    description: "Stuck subagents detected across active agents.",
    adapter: readCleanupAdapter,
  },
  {
    id: "alias",
    legacyId: "paseo-alias",
    name: "Alias",
    description: "Configured slash command alias counts and names.",
    adapter: readAliasAdapter,
  },
  {
    id: "daybreak",
    legacyId: "paseo-daybreak",
    name: "Codex Daybreak",
    description: "Codex Daybreak eligibility and enabled chat counts.",
    adapter: readDaybreakAdapter,
  },
  {
    id: "cua-driver",
    name: "Computer Use",
    description: "Computer Use target, driver, private desktop, and takeover status.",
    adapter: readCuaAdapter,
  },
  {
    id: "subscriptions",
    legacyId: "paseo-subscriptions",
    name: "Subscriptions",
    description: "Subscription account counts, routing mode, and usage windows.",
    adapter: readSubscriptionsAdapter,
  },
];

const BUILTIN_BY_ID = new Map(BUILTIN_PLUGIN_SUMMARIES.map((spec) => [spec.id, spec]));

function configuredEntryFor(
  config: PluginConfigMap,
  canonicalId: string,
): { activeId: string; entry?: { enabled?: boolean; path?: string } } {
  if (config.plugins[canonicalId]) {
    return { activeId: canonicalId, entry: config.plugins[canonicalId] };
  }
  const legacyId = BUILTIN_BY_ID.get(canonicalId)?.legacyId;
  if (legacyId && config.plugins[legacyId]) {
    return { activeId: legacyId, entry: config.plugins[legacyId] };
  }
  return { activeId: canonicalId, entry: undefined };
}

interface PluginConfigMap {
  pluginsEnabled: boolean;
  plugins: Record<string, { enabled?: boolean; path?: string }>;
}

async function loadPluginConfig(paseo: PaseoApi | undefined): Promise<PluginConfigMap> {
  if (!paseo?.config?.get) return { pluginsEnabled: true, plugins: {} };
  try {
    const res = await paseo.config.get();
    const config = (res as { config?: Record<string, unknown> })?.config ?? {};
    const rawPlugins = asRecord(config.plugins) ?? {};
    const plugins: Record<string, { enabled?: boolean; path?: string }> = {};
    for (const [id, entry] of Object.entries(rawPlugins)) {
      const rec = asRecord(entry);
      if (!rec) continue;
      plugins[id] = {
        enabled: typeof rec.enabled === "boolean" ? rec.enabled : undefined,
        path: typeof rec.path === "string" ? rec.path : undefined,
      };
    }
    return {
      pluginsEnabled: config.pluginsEnabled !== false,
      plugins,
    };
  } catch {
    return { pluginsEnabled: true, plugins: {} };
  }
}

async function readManifestSummary(pluginPath: string): Promise<{ id: string; name?: string; description: string } | null> {
  try {
    const raw = await readBoundedJson(path.join(pluginPath, "paseo-plugin.json"));
    const rec = asRecord(raw);
    if (!rec?.managerSummary) return null;
    const parsed = pluginSummaryManifestSchema.safeParse(rec.managerSummary);
    if (!parsed.success) return null;
    return {
      id: parsed.data.id,
      name: typeof rec.name === "string" ? redactUntrustedText(rec.name, 80) : undefined,
      description: parsed.data.description,
    };
  } catch {
    return null;
  }
}

export async function listPluginSummaryDeclarations(
  options: PluginSummaryOptions = {},
): Promise<PluginSummaryDeclaration[]> {
  const config = await loadPluginConfig(options.paseo);
  const byId = new Map<string, PluginSummaryDeclaration>();

  for (const spec of BUILTIN_PLUGIN_SUMMARIES) {
    const { entry: configured } = configuredEntryFor(config, spec.id);
    const enabled =
      !config.pluginsEnabled ? false : configured?.enabled === undefined ? null : configured.enabled;
    byId.set(spec.id, {
      id: spec.id,
      name: spec.name,
      description: spec.description,
      enabled,
      installed: Boolean(configured),
      source: "builtin",
      hasAdapter: true,
      rpcMethod: MANAGER_SUMMARY_RPC_NAME,
    });
  }

  for (const [rawPluginId, entry] of Object.entries(config.plugins)) {
    if (!entry.path) continue;
    const manifest = await readManifestSummary(entry.path);
    if (!manifest) continue;
    const pluginId = canonicalPluginId(rawPluginId);
    const existing = byId.get(pluginId);
    const enabled = !config.pluginsEnabled ? false : entry.enabled !== false;
    byId.set(pluginId, {
      id: pluginId,
      name: manifest.name ?? existing?.name ?? pluginId,
      description: redactUntrustedText(manifest.description, PLUGIN_SUMMARY_MAX_DESCRIPTION_LEN),
      enabled,
      installed: true,
      source: existing ? existing.source : "manifest",
      hasAdapter: existing?.hasAdapter ?? false,
      rpcMethod: MANAGER_SUMMARY_RPC_NAME,
    });
  }

  return [...byId.values()].sort((a, b) => a.id.localeCompare(b.id));
}

async function tryStandardSummaryRpc(
  declaration: PluginSummaryDeclaration,
  rpcPluginId: string,
  rpcCaller: PluginRpcCaller,
  signal: AbortSignal,
  maxBytes: number,
): Promise<{ result?: PluginSummaryResult; error?: string }> {
  try {
    const raw = await rpcCaller(rpcPluginId, MANAGER_SUMMARY_RPC_NAME, {}, signal);
    const parsed = pluginSummaryResponseSchema.safeParse(raw);
    if (!parsed.success) {
      return { error: "Malformed manager.summary response." };
    }
    const payload = parsed.data;
    if (canonicalPluginId(payload.id) !== declaration.id) {
      return { error: "manager.summary id mismatch." };
    }
    if (payload.status === "unavailable") {
      return {
        result: finalizeResult(
          {
            id: declaration.id,
            description: payload.description || declaration.description,
            status: "unavailable",
            dataAt: normalizeIsoTimestamp(payload.dataAt),
            source: "plugin_rpc",
            reason: payload.reason || "Plugin reported summary unavailable.",
            warnings: payload.warnings,
          },
          maxBytes,
        ),
      };
    }
    return {
      result: finalizeResult(
        {
          id: declaration.id,
          description: payload.description || declaration.description,
          status: "ok",
          dataAt: normalizeIsoTimestamp(payload.dataAt),
          source: "plugin_rpc",
          summary: payload.summary ?? {},
          warnings: payload.warnings,
        },
        maxBytes,
      ),
    };
  } catch (error) {
    if (error instanceof SummaryTimeoutError) throw error;
    const message = error instanceof Error ? error.message : String(error ?? "RPC error");
    return { error: redactUntrustedText(message, PLUGIN_SUMMARY_MAX_DESCRIPTION_LEN) };
  }
}

async function readSinglePluginSummary(
  declaration: PluginSummaryDeclaration,
  config: PluginConfigMap,
  options: {
    paseo?: PaseoApi;
    paseoHome: string;
    rpcCaller: PluginRpcCaller | null;
    timeoutMs: number;
    maxBytes: number;
    signal?: AbortSignal;
    now: Date;
  },
): Promise<PluginSummaryResult> {
  if (!config.pluginsEnabled) {
    return unavailableResult(declaration.id, declaration.description, "Plugins are disabled on this host.", options.maxBytes);
  }
  const { activeId, entry: configured } = configuredEntryFor(config, declaration.id);
  if (configured?.enabled === false) {
    return unavailableResult(declaration.id, declaration.description, "Plugin is disabled.", options.maxBytes);
  }

  const builtin = BUILTIN_BY_ID.get(declaration.id);
  try {
    return await withTimeout(options.timeoutMs, options.signal, async (signal) => {
      let rpcError: string | undefined;
      if (options.rpcCaller) {
        const standard = await tryStandardSummaryRpc(declaration, activeId, options.rpcCaller, signal, options.maxBytes);
        if (standard.result) return standard.result;
        rpcError = standard.error;
      }

      if (builtin) {
        const adapted = await builtin.adapter({
          paseo: options.paseo,
          paseoHome: options.paseoHome,
          rpcCaller: options.rpcCaller,
          rpcPluginId: activeId,
          signal,
          now: options.now,
        });
        if (adapted.status === "unavailable") {
          return unavailableResult(
            declaration.id,
            declaration.description,
            adapted.reason || rpcError || "Plugin summary unavailable.",
            options.maxBytes,
          );
        }
        return finalizeResult(
          {
            id: declaration.id,
            description: declaration.description,
            status: "ok",
            dataAt: adapted.dataAt,
            source: adapted.source,
            summary: adapted.summary,
            warnings: adapted.warnings,
          },
          options.maxBytes,
        );
      }

      if (!options.rpcCaller) {
        return unavailableResult(
          declaration.id,
          declaration.description,
          "No plugin RPC connection is available to call manager.summary.",
          options.maxBytes,
        );
      }

      return unavailableResult(
        declaration.id,
        declaration.description,
        rpcError || "Plugin did not return a valid manager.summary response.",
        options.maxBytes,
      );
    });
  } catch (error) {
    const reason =
      error instanceof Error ? error.message : String(error ?? "Plugin summary failed.");
    return unavailableResult(declaration.id, declaration.description, reason, options.maxBytes);
  }
}

export async function runPluginSummariesAction(
  input: PluginSummariesInput,
  options: PluginSummaryOptions = {},
): Promise<PluginSummariesOutput> {
  const now = options.now?.() ?? new Date();
  const collectedAt = now.toISOString();
  const config = await loadPluginConfig(options.paseo);
  const declarations = await listPluginSummaryDeclarations(options);

  if (input.action === "list") {
    return {
      ok: true,
      action: "list",
      untrusted: true,
      collectedAt,
      count: declarations.length,
      declarations,
    };
  }

  const timeoutMs = clampTimeoutMs(input.timeoutMs ?? options.timeoutMs);
  const maxBytes = options.maxBytes ?? PLUGIN_SUMMARY_MAX_BYTES;
  const paseoHome = resolvePaseoHome(options);
  const rpcCaller = resolveRpcCaller(options);

  let targets = declarations;
  if (input.pluginId) {
    const wanted = canonicalPluginId(input.pluginId.trim());
    if (!SESSION_ID_RE.test(wanted)) {
      return {
        ok: false,
        action: "read",
        untrusted: true,
        collectedAt,
        count: 0,
        availableCount: 0,
        unavailableCount: 0,
        summaries: [],
        message: "Invalid pluginId.",
      };
    }
    const existing = declarations.find((d) => d.id === wanted);
    const { entry: configured } = configuredEntryFor(config, wanted);
    targets = existing
      ? [existing]
      : [
          {
            id: wanted,
            name: wanted,
            description: "Plugin summary",
            enabled: configured?.enabled ?? null,
            installed: Boolean(configured),
            source: configured ? "configured" : "manifest",
            hasAdapter: false,
            rpcMethod: MANAGER_SUMMARY_RPC_NAME,
          },
        ];
  }

  const summaries = await Promise.all(
    targets.map((declaration) =>
      readSinglePluginSummary(declaration, config, {
        paseo: options.paseo,
        paseoHome,
        rpcCaller,
        timeoutMs,
        maxBytes,
        signal: options.signal,
        now,
      }),
    ),
  );

  const availableCount = summaries.filter((s) => s.status === "ok").length;
  const unavailableCount = summaries.length - availableCount;

  return {
    ok: true,
    action: "read",
    untrusted: true,
    collectedAt,
    count: summaries.length,
    availableCount,
    unavailableCount,
    summaries,
  };
}

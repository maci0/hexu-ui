import { listRawAgents } from "./agent-ops";
import { UiRequests } from "./ui-request";
import { randomUUID } from "node:crypto";
import { chmod, mkdir } from "node:fs/promises";
import type { PaseoApi } from "./context";
import {
  agentSelectionSchema,
  MANAGER_PLUGIN_ID,
  uiStateSnapshotSchema,
  type AgentSearchMatch,
  type ManagerStatus,
  type UiAction,
  type UiActionKind,
  type UiStateSnapshot,
} from "../shared/contracts";
import { normalizeManagerName, type ManagerStore, type MemoryBackend } from "./store";

export const MAX_ACTION_QUEUE = 64;

export type UiBridgeEvent =
  | { type: "status"; status: ManagerStatus }
  | { type: "action"; action: UiAction };

export interface UiSubscriber {
  replies?: boolean;
  sessionId?: string;
  transport?: string;
  push: (event: UiBridgeEvent) => Promise<void>;
  signal: AbortSignal;
}

export class UiBridge {
  readonly requests = new UiRequests();

  request(domain: string, payload: Record<string, unknown>) {
    // Resolve exactly one live recipient. Never broadcast or retry a layout mutation.
    if (domain === "layout") {
      const { windowTarget, ...command } = payload;
      const live = [...this.subscribers].filter(s => s.replies && !s.signal.aborted);
      if (windowTarget || live.length > 1) {
        const matches = windowTarget
          ? live.filter(s => s.transport === windowTarget)
          : live.filter(s => s.sessionId && command.workspaceId && this.workspaces.get(s.sessionId) === command.workspaceId);
        if (matches.length !== 1) {
          const options = live.map(s => s.transport ?? "unknown").join(", ");
          return Promise.resolve({ ok: false, message:
            `Layout matched ${matches.length} windows. Specify windowTarget for one connected window (${options || "none"}).` });
        }
        return this.requests.request(new Set(matches), domain, command);
      }
    }
    return this.requests.request(this.subscribers, domain, payload);
  }
  listSettings(input: { query?: string; scope?: "hexu-ui" | "daemon" }) {
    return this.request("settings", { ...input, action: "list" });
  }

  setSetting(input: { key: string; value?: unknown; unset?: true; scope?: "hexu-ui" | "daemon"; confirm?: boolean; dryRun?: boolean }) {
    return this.request("settings", { ...input, action: "set" });
  }

  private uiState: UiStateSnapshot | null = null;
  private uiStateUpdatedAt: string | null = null;
  private readonly actions: UiAction[] = [];
  private readonly workspaces = new Map<string, string>();
  private readonly subscribers = new Set<UiSubscriber>();

  getUiState(includeHive = true): UiStateSnapshot | null {
    return this.uiState
      ? {
          ...this.uiState,
          openTabs: [...this.uiState.openTabs],
          hive: includeHive && this.uiState.hive ? structuredClone(this.uiState.hive) : null,
        }
      : null;
  }

  getUiStateUpdatedAt(): string | null {
    return this.uiStateUpdatedAt;
  }

  pendingCount(): number {
    return this.actions.length;
  }

  updateUiState(
    input: UiStateSnapshot,
    now: () => string = () => new Date().toISOString(),
    sessionId?: string,
  ): { ok: boolean; updatedAt: string } {
    const parsed = uiStateSnapshotSchema.parse(input);
    // State can arrive before watch registration. Bound entries for callers without a watch.
    if (sessionId) {
      this.workspaces.delete(sessionId);
      if (parsed.selectedWorkspaceId) {
        if (this.workspaces.size >= 256) this.workspaces.delete(this.workspaces.keys().next().value!);
        this.workspaces.set(sessionId, parsed.selectedWorkspaceId);
      }
    }
    const updatedAt = parsed.updatedAt || now();
    this.uiState = { ...parsed, openTabs: [...parsed.openTabs].slice(0, 64), updatedAt };
    this.uiStateUpdatedAt = updatedAt;
    return { ok: true, updatedAt };
  }

  subscribe(subscriber: UiSubscriber): () => void {
    this.subscribers.add(subscriber);
    return () => {
      this.subscribers.delete(subscriber);
      this.requests.disconnect(subscriber);
      if (subscriber.sessionId && ![...this.subscribers].some(s => s.sessionId === subscriber.sessionId))
        this.workspaces.delete(subscriber.sessionId);
    };
  }

  async notifyStatus(status: ManagerStatus): Promise<void> {
    const active = [...this.subscribers].filter((sub) => !sub.signal.aborted);
    await Promise.allSettled(
      active.map(async (sub) => {
        if (!sub.signal.aborted) {
          await sub.push({ type: "status", status });
        }
      }),
    );
  }

  async enqueueAction(
    kind: UiActionKind,
    payload: Record<string, unknown> = {},
    now: () => string = () => new Date().toISOString(),
  ): Promise<{ queued: boolean; deliveredToSubscribers: number; action: UiAction }> {
    const action: UiAction = {
      id: randomUUID(),
      kind,
      payload: { ...payload },
      createdAt: now(),
    };
    this.actions.push(action);
    while (this.actions.length > MAX_ACTION_QUEUE) {
      this.actions.shift();
    }

    const active = [...this.subscribers].filter((sub) => !sub.signal.aborted);
    let delivered = 0;
    if (active.length > 0) {
      const results = await Promise.allSettled(
        active.map(async (sub) => {
          if (!sub.signal.aborted) {
            await sub.push({ type: "action", action });
            return true;
          }
          return false;
        }),
      );
      for (const res of results) {
        if (res.status === "fulfilled" && res.value) delivered += 1;
      }
    }

    return {
      queued: true,
      deliveredToSubscribers: delivered,
      action,
    };
  }

  pollActions(options: { afterId?: string; ackIds?: readonly string[] } = {}): UiAction[] {
    if (options.ackIds && options.ackIds.length > 0) {
      const acked = new Set(options.ackIds);
      for (let i = this.actions.length - 1; i >= 0; i -= 1) {
        if (acked.has(this.actions[i].id)) {
          this.actions.splice(i, 1);
        }
      }
    }

    if (options.afterId) {
      const idx = this.actions.findIndex((a) => a.id === options.afterId);
      if (idx >= 0) {
        return this.actions.slice(idx + 1).map((a) => ({ ...a, payload: { ...a.payload } }));
      }
    }

    return this.actions.map((a) => ({ ...a, payload: { ...a.payload } }));
  }

  clear(): void {
    this.requests.clear();
    this.subscribers.clear();
    this.workspaces.clear();
  }
}

export async function buildManagerStatus(
  store: ManagerStore,
  bridge: UiBridge,
  memory: MemoryBackend = store.memory,
): Promise<ManagerStatus> {
  const [state, memoryCount] = await Promise.all([store.loadState(), memory.count()]);
  return {
    name: normalizeManagerName(state.name),
    agentId: state.agentId,
    workspaceId: state.workspaceId,
    pinned: state.pinned,
    provider: state.provider,
    model: state.model,
    memoryCount,
    memoryRevision: memory.getRevision(),
    memoryBackend: memory.id,
    uiStateUpdatedAt: bridge.getUiStateUpdatedAt(),
    pendingActionsCount: bridge.pendingCount(),
  };
}

export async function setManagerNameAction(
  paseo: PaseoApi,
  store: ManagerStore,
  bridge: UiBridge,
  rawName: string,
): Promise<{ name: string; agentId: string | null; status: ManagerStatus }> {
  const name = normalizeManagerName(rawName);
  const updated = await store.updateState((draft) => {
    draft.name = name;
  });

  if (updated.agentId) {
    try {
      const ref = paseo.agents.ref(updated.agentId) as unknown as {
        update?: (patch: { title?: string }) => Promise<unknown>;
        setTitle?: (title: string) => Promise<unknown>;
        rename?: (title: string) => Promise<unknown>;
      };
      if (typeof ref.update === "function") {
        await ref.update({ title: name });
      } else if (typeof ref.setTitle === "function") {
        await ref.setTitle(name);
      } else if (typeof ref.rename === "function") {
        await ref.rename(name);
      }
    } catch {
      // hexu-ui also syncs the display name locally and updates agent metadata on receipt.
    }
  }

  const status = await buildManagerStatus(store, bridge);
  await bridge.notifyStatus(status);
  await bridge.enqueueAction("set_manager_name", { name });

  return {
    name,
    agentId: updated.agentId,
    status,
  };
}

const PREFERRED_PROVIDERS = ["claude", "codex", "antigravity", "opencode"];

async function pickProvider(
  paseo: PaseoApi,
  requested?: string,
  fallback?: string | null,
): Promise<string> {
  if (requested && requested.trim()) return requested.trim();
  try {
    const avail = await paseo.providers.listAvailable();
    const ready = (avail?.providers ?? [])
      .filter((entry) => entry && entry.available)
      .map((entry) => String(entry.provider));
    if (fallback && ready.includes(fallback)) return fallback;
    for (const pref of PREFERRED_PROVIDERS) {
      if (ready.includes(pref)) return pref;
    }
    if (ready.length > 0) return ready[0];
  } catch {
    // Fall through to fallback or error.
  }
  if (fallback) return fallback;
  throw new Error(
    "No available AI provider was found on the daemon. Configure a provider in Settings -> Agents first.",
  );
}

type ManagerAgentInput = { provider?: string; model?: string; forceNew?: boolean };

const pendingManagerAgents = new WeakMap<ManagerStore, ReturnType<typeof ensureManagerAgentInner>>();

export function ensureManagerAgent(
  paseo: PaseoApi,
  store: ManagerStore,
  bridge: UiBridge,
  input: ManagerAgentInput = {},
): ReturnType<typeof ensureManagerAgentInner> {
  const pending = pendingManagerAgents.get(store);
  if (pending && !input.forceNew) return pending;
  const run = () => ensureManagerAgentInner(paseo, store, bridge, input);
  const next = pending ? pending.then(run, run) : run();
  pendingManagerAgents.set(store, next);
  const clear = () => {
    if (pendingManagerAgents.get(store) === next) pendingManagerAgents.delete(store);
  };
  void next.then(clear, clear);
  return next;
}

async function ensureManagerAgentInner(
  paseo: PaseoApi,
  store: ManagerStore,
  bridge: UiBridge,
  input: ManagerAgentInput,
): Promise<{
  name: string;
  agentId: string;
  workspaceId: string | null;
  created: boolean;
  provider: string;
  model: string | null;
  pinned: boolean;
}> {
  const state = await store.loadState();
  const displayName = normalizeManagerName(state.name);

  if (!input.forceNew) {
    let existing = state.agentId
      ? (await paseo.agents.ref(state.agentId).refresh())?.agent
      : undefined;
    if (!existing || existing.status === "closed" || existing.archivedAt) {
      const candidates = await listRawAgents(paseo);
      const candidate = candidates.find((agent) => {
        const role = (agent.labels as Record<string, unknown> | undefined)?.role;
        return (
          agent.cwd === store.agentDirectory &&
          agent.status !== "closed" &&
          !agent.archivedAt &&
          (role === MANAGER_PLUGIN_ID || role === "paseo-manager")
        );
      });
      existing = typeof candidate?.id === "string"
        ? (await paseo.agents.ref(candidate.id).refresh())?.agent
        : undefined;
    }
    if (existing && existing.status !== "closed" && !existing.archivedAt) {
      const updated = await store.updateState((draft) => {
        draft.agentId = existing.id;
        draft.workspaceId = existing.workspaceId ?? draft.workspaceId;
        draft.provider = existing.provider ?? draft.provider;
        draft.model = existing.model ?? draft.model;
      });
      return {
        name: normalizeManagerName(updated.name),
        agentId: existing.id,
        workspaceId: updated.workspaceId,
        created: false,
        provider: updated.provider || existing.provider || "claude",
        model: updated.model,
        pinned: updated.pinned,
      };
    }
  }

  const rawProvider = await pickProvider(paseo, input.provider, state.provider);
  const slashIdx = rawProvider.indexOf("/");
  const provider = slashIdx > 0 ? rawProvider.slice(0, slashIdx) : rawProvider;
  let model =
    input.model?.trim() ||
    (slashIdx > 0 ? rawProvider.slice(slashIdx + 1).trim() : "") ||
    state.model ||
    null;
  if (!model && typeof paseo.providers?.listModels === "function") {
    try {
      const listed = await paseo.providers.listModels(provider as never);
      const models = Array.isArray(listed?.models) ? listed.models : [];
      const chosen =
        models.find((m) => m && typeof m === "object" && (m as { isDefault?: boolean }).isDefault) ??
        models[0];
      const id = chosen && typeof chosen === "object" ? (chosen as { id?: string }).id : null;
      if (typeof id === "string" && id.trim()) {
        model = id.trim();
      }
    } catch {
      // Fall back below if the provider cannot enumerate models.
    }
  }
  const providerSpec = model ? `${provider}/${model}` : provider;

  const cwd = store.agentDirectory;
  await mkdir(cwd, { recursive: true, mode: 0o700 });
  if (process.platform !== "win32") await chmod(cwd, 0o700);

  const createOptions = {
    config: {
      provider: providerSpec as never,
    },
    cwd,
    title: displayName,
    labels: {
      role: MANAGER_PLUGIN_ID,
    },
    metadata: {
      [MANAGER_PLUGIN_ID]: {
        role: "manager",
        version: 1,
      },
    },
  };

  const handle = await paseo.agents.create(createOptions);

  const snapshot = (await handle.refresh().catch(() => null))?.agent;
  const resolvedWorkspaceId = snapshot?.workspaceId ?? null;
  const resolvedProvider = snapshot?.provider ?? provider;
  const resolvedModel = snapshot?.model ?? model;

  const saved = await store.updateState((draft) => {
    draft.agentId = handle.id;
    draft.workspaceId = resolvedWorkspaceId;
    draft.provider = resolvedProvider;
    draft.model = resolvedModel;
  });

  const status = await buildManagerStatus(store, bridge);
  await bridge.notifyStatus(status);

  return {
    name: normalizeManagerName(saved.name),
    agentId: handle.id,
    workspaceId: saved.workspaceId,
    created: true,
    provider: resolvedProvider,
    model: resolvedModel,
    pinned: saved.pinned,
  };
}

export async function setPluginEnabledAction(
  paseo: PaseoApi,
  bridge: UiBridge,
  input: { pluginId: string; enabled: boolean; confirm?: boolean; dryRun?: boolean; navigateAndPing?: boolean },
): Promise<{
  ok: boolean;
  pluginId: string;
  enabled: boolean;
  previousEnabled: boolean | null;
  requiresConfirmation: boolean;
  message: string;
}> {
  const pluginId = input.pluginId.trim();
  if (!/^[a-z][a-z0-9-]*$/.test(pluginId)) {
    return {
      ok: false,
      pluginId,
      enabled: input.enabled,
      previousEnabled: null,
      requiresConfirmation: false,
      message: `Invalid plugin id "${pluginId}".`,
    };
  }

  const { config } = await paseo.config.get();
  const plugins = { ...(config.plugins ?? {}) };
  const existing = plugins[pluginId] as
    | ({ enabled?: boolean; required?: boolean } & Record<string, unknown>)
    | undefined;

  if (!existing) {
    return {
      ok: false,
      pluginId,
      enabled: input.enabled,
      previousEnabled: null,
      requiresConfirmation: false,
      message: `Plugin "${pluginId}" is not configured in daemon config.json.`,
    };
  }

  const previousEnabled = existing.enabled !== false;

  if (input.dryRun) {
    return {
      ok: true,
      pluginId,
      enabled: input.enabled,
      previousEnabled,
      requiresConfirmation: input.confirm !== true,
      message: "Would change plugin " + pluginId,
    };
  }
  if (input.confirm !== true) {
    const reason = input.enabled ? `Enabling ${pluginId} starts plugin code.` : `Disabling ${pluginId} may stop active work.`;
    return {
      ok: false,
      pluginId,
      enabled: input.enabled,
      previousEnabled,
      requiresConfirmation: true,
      message: `${reason} Re-run with confirm: true to proceed.`,
    };
  }

  plugins[pluginId] = {
    ...existing,
    enabled: input.enabled,
  } as never;

  const patch: Record<string, unknown> = { plugins };
  if (input.enabled && config.pluginsEnabled === false) {
    patch.pluginsEnabled = true;
  }

  await paseo.config.patch(patch as never);
  await bridge.enqueueAction("set_plugin_enabled", { pluginId, enabled: input.enabled, confirm: input.confirm });
  if (input.navigateAndPing) {
    await bridge.enqueueAction("open_settings", {
      section: "plugins",
      target: `settings.plugin.${pluginId}`,
      label: `${pluginId}: ${input.enabled ? "enabled" : "disabled"}`,
    });
  }

  return {
    ok: true,
    pluginId,
    enabled: input.enabled,
    previousEnabled,
    requiresConfirmation: false,
    message: `${input.enabled ? "Enabled" : "Disabled"} plugin "${pluginId}".`,
  };
}

export async function searchAgentsAction(
  paseo: PaseoApi,
  bridge: UiBridge,
  input: {
    query?: string;
    workspaceId?: string;
    provider?: string;
    daysAgo?: number;
    limit?: number;
    openTopMatch?: boolean;
    openBeside?: boolean;
  } = {},
  nowMs: () => number = () => Date.now(),
): Promise<{
  matches: AgentSearchMatch[];
  totalScanned: number;
  uiSelection: "live" | "cached" | "unavailable";
  openedAgentId: string | null;
}> {
  const [agents, workspacesRes] = await Promise.all([
    listRawAgents(paseo),
    paseo.workspaces.list({ page: { limit: 200 } }).catch(() => ({ entries: [] })),
  ]);

  const workspaceNames = new Map<string, string>();
  for (const rawWs of (workspacesRes as { entries?: unknown[] })?.entries ?? []) {
    const ws = rawWs as Record<string, unknown>;
    const id = typeof ws.id === "string" ? ws.id : "";
    if (!id) continue;
    const label = [ws.projectDisplayName, ws.name, ws.title, ws.branch]
      .filter((v): v is string => typeof v === "string" && v.trim().length > 0)
      .join(" / ");
    workspaceNames.set(id, label || id);
  }

  const rawQuery = (input.query ?? "").trim().toLowerCase();
  const tokens = rawQuery
    ? rawQuery
        .split(/[^a-z0-9_./-]+/)
        .map((t) => t.trim())
        .filter((t) => t.length > 0)
    : [];
  const providerFilter = input.provider?.trim().toLowerCase() || "";
  const wsFilter = input.workspaceId?.trim() || "";
  const cutoffMs =
    typeof input.daysAgo === "number" && input.daysAgo > 0
      ? nowMs() - input.daysAgo * 86_400_000
      : null;

  const scored: Omit<AgentSearchMatch, "selected" | "openInTab">[] = [];

  for (const agent of agents) {
    if (agent.archivedAt) continue;
    const id = typeof agent.id === "string" ? agent.id : "";
    if (!id) continue;
    const workspaceId = typeof agent.workspaceId === "string" ? agent.workspaceId : null;
    if (wsFilter && workspaceId !== wsFilter) continue;
    const provider = typeof agent.provider === "string" ? agent.provider : "";
    if (providerFilter && provider.toLowerCase() !== providerFilter) continue;

    const lastActivityAt =
      typeof agent.lastActivityAt === "string"
        ? agent.lastActivityAt
        : typeof agent.updatedAt === "string"
          ? agent.updatedAt
          : null;
    const activityMs = lastActivityAt ? Date.parse(lastActivityAt) : Number.NaN;
    if (cutoffMs !== null && Number.isFinite(activityMs) && activityMs < cutoffMs) {
      continue;
    }

    const title = typeof agent.title === "string" ? agent.title : null;
    const cwd = typeof agent.cwd === "string" ? agent.cwd : "";
    const workspaceName = workspaceId ? (workspaceNames.get(workspaceId) ?? null) : null;
    const titleLower = (title ?? "").toLowerCase();
    const wsLower = (workspaceName ?? "").toLowerCase();
    const cwdLower = cwd.toLowerCase();
    const idLower = id.toLowerCase();

    let score = 0;
    if (tokens.length === 0) {
      score = 10;
    } else {
      if (idLower === rawQuery || titleLower === rawQuery) score += 120;
      else if (titleLower.includes(rawQuery)) score += 65;
      if (wsLower.includes(rawQuery)) score += 35;
      if (cwdLower.includes(rawQuery)) score += 20;

      let hits = 0;
      for (const token of tokens) {
        let hit = false;
        if (titleLower.includes(token)) {
          score += 32;
          hit = true;
        }
        if (wsLower.includes(token)) {
          score += 20;
          hit = true;
        }
        if (cwdLower.includes(token)) {
          score += 12;
          hit = true;
        }
        if (idLower.startsWith(token)) {
          score += 25;
          hit = true;
        }
        if (hit) hits += 1;
      }
      if (hits === 0) continue;
      if (tokens.length > 1 && hits === tokens.length) score += 25;
    }

    // Small recency tie-breaker (up to +10 for chats active within the last 7 days).
    if (Number.isFinite(activityMs)) {
      const ageDays = Math.max(0, (nowMs() - activityMs) / 86_400_000);
      score += Math.max(0, Math.round((7 - Math.min(7, ageDays)) * 1.4));
    }

    scored.push({
      agentId: id,
      title,
      workspaceId,
      workspaceName,
      provider,
      model: typeof agent.model === "string" ? agent.model : null,
      status: typeof agent.status === "string" ? agent.status : "unknown",
      cwd,
      lastActivityAt,
      score,
    });
  }

  scored.sort((a, b) => {
    if (b.score !== a.score) return b.score - a.score;
    return (b.lastActivityAt ?? "").localeCompare(a.lastActivityAt ?? "");
  });

  const limit = Math.max(1, Math.min(30, input.limit ?? 10));
  const topMatches = scored.slice(0, limit);
  const live = topMatches.length > 0
    ? await bridge.request("ui", { action: "agent_selection", agentIds: topMatches.map((row) => row.agentId) })
    : null;
  const selection = live?.ok ? agentSelectionSchema.safeParse(live.data) : null;
  const cached = selection?.success ? null : bridge.getUiState(false);
  const selectedId = selection?.success ? selection.data.selectedAgentId
    : cached?.activeView === "conversation" ? cached.selectedAgentId : null;
  const openTabs = new Set(selection?.success ? selection.data.openTabs : cached?.openTabs);
  const matches = topMatches.map((row) => ({
    ...row, selected: row.agentId === selectedId, openInTab: openTabs.has(row.agentId),
  }));

  let openedAgentId: string | null = null;
  if ((input.openTopMatch || input.openBeside) && matches.length > 0) {
    const top = matches[0];
    openedAgentId = top.agentId;
    if (input.openBeside) {
      await bridge.enqueueAction("split_pane", {
        axis: "horizontal",
        agentId: top.agentId,
      });
    } else {
      await bridge.enqueueAction("select_agent", {
        agentId: top.agentId,
        ping: true,
        label: top.title ? `Opened "${top.title}"` : "Opened chat",
      });
    }
  }

  return {
    matches,
    totalScanned: agents.length,
    uiSelection: selection?.success ? "live" : cached ? "cached" : "unavailable",
    openedAgentId,
  };
}

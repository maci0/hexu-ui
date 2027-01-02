import { copyFileSync, existsSync, mkdirSync } from "node:fs";
import path from "node:path";
import { dispatchUi, forgetMemory } from "./server/guards";
import { compressAliasEntries } from "./server/aliases";
import { compressPrompt, scheduleActionHandler } from "./server/schedules";
import { terminals } from "./server/terminals";
import { layout, browser, views } from "./server/views";
import { microvm, system, subscriptions } from "./server/system";
import { resources } from "./server/resources";
import { builtin } from "./server/builtin";
import { runPluginActions } from "./server/plugin-actions";
import { queryStatistics } from "./server/statistics";
import type { PluginServerContext } from "@getpaseo/plugin/server";
import {
  terminalAction,
  layoutAction,
  browserAction,
  systemAction,
  microvmAction,
  resourceAction,
  subscriptionsAction,
  statisticsQuery,
  viewsAction,
  uiReply,
  agentManage,
  agentsBulkAction,
  agentsDetach,
  agentsSearch,
  compressAliases,
  compressSchedulePrompt,
  contextSnapshot,
  ensureAgent,
  getStatus,
  inboxAction,
  inboxList,
  memoryForget,
  memoryList,
  memoryRecall,
  memoryRemember,
  builtinAction,
  pluginActions,
  pluginSummaries,
  pollUiActions,
  queueUiAction,
  scheduleAction,
  setName,
  setPinned,
  setPluginEnabled,
  settingsGuide,
  sortieAction,
  sortieProfiles,
  sortieSessions,
  spydrAction,
  spydrList,
  updateUiState,
  watchUiActions,
  workspaceAction,
} from "./shared/contracts";
import {
  buildManagerStatus,
  ensureManagerAgent,
  searchAgentsAction,
  setManagerNameAction,
  setPluginEnabledAction,
  UiBridge,
} from "./server/actions";
import {
  bulkAgentAction,
  detachSubagentsAction,
  manageAgentAction,
  workspaceActionHandler,
} from "./server/agent-ops";
import { inboxActionHandler, listInboxAction } from "./server/inbox";
import { listSpydrAction, spydrActionHandler } from "./server/spydr";
import {
  buildManagerAgentTools,
  buildManagerSystemPrompt,
  isManagerAgent,
} from "./server/agent-tools";
import { buildContextSnapshot } from "./server/context";
import { runPluginSummariesAction } from "./server/plugin-summaries";
import { searchSettingsGuide } from "./server/settings-guide";
import {
  listSortieProfiles,
  listSortieSessions,
  runSortieAction,
} from "./server/sortie-bridge";
import {
  ManagerStore,
  resolveMemoryBackend,
  type MemoryBackend,
  type MemoryBackendRegistry,
} from "./server/store";
import type { PluginRpcCaller } from "./server/plugin-summaries";

export interface ManagerContributeOptions {
  memory?: MemoryBackend;
  memoryBackend?: string;
  memoryRegistry?: MemoryBackendRegistry;
  rpcCaller?: PluginRpcCaller;
}

function migrateLegacyManagerDataDir(dataDir: string): void {
  if (path.basename(dataDir) !== "manager") return;
  const legacyDir = path.join(path.dirname(dataDir), "paseo-manager");
  if (!existsSync(legacyDir)) return;
  try {
    mkdirSync(dataDir, { recursive: true, mode: 0o700 });
    for (const file of ["state.json", "memory.json"]) {
      const src = path.join(legacyDir, file);
      const dst = path.join(dataDir, file);
      if (existsSync(src) && !existsSync(dst)) {
        copyFileSync(src, dst);
      }
    }
  } catch {
    // Best-effort non-destructive migration; leave legacy files untouched.
  }
}

export default function contribute(
  server: PluginServerContext,
  options: ManagerContributeOptions = {},
) {
  migrateLegacyManagerDataDir(server.dataDir);
  const memory = resolveMemoryBackend({
    dataDir: server.dataDir,
    paseo: server.paseo,
    memory: options.memory,
    backend: options.memoryBackend,
    registry: options.memoryRegistry,
    rpcCaller: options.rpcCaller,
  });
  const store = new ManagerStore(server.dataDir, { memory });
  const bridge = new UiBridge();
  const stopping = new AbortController();

  server.handle(terminalAction, (input, { paseo }) => terminals(paseo, bridge, input));
  server.handle(layoutAction, (input, { paseo }) => layout(paseo, bridge, input));
  server.handle(browserAction, (input, { paseo }) => browser(paseo, bridge, input));
  server.handle(microvmAction, (input, { paseo }) => microvm(paseo, bridge, input));
  server.handle(resourceAction, (input, { paseo }) => resources(paseo, bridge, input));
  server.handle(builtinAction, (input, { paseo }) => builtin(paseo, bridge, input));
  server.handle(pluginActions, (input, { paseo }) => runPluginActions(paseo, bridge, input));
  server.handle(systemAction, (input, { paseo }) => system(paseo, bridge, input));
  server.handle(subscriptionsAction, (input, { paseo }) => subscriptions(paseo, bridge, input));
  server.handle(statisticsQuery, (input) => queryStatistics(input));
  server.handle(viewsAction, (input, { paseo }) => views(paseo, bridge, input));
  server.handle(uiReply, ({ id, result }) => ({ accepted: bridge.requests.reply(id, result) }));

  server.handle(getStatus, async () => {
    return buildManagerStatus(store, bridge);
  });

  server.handle(ensureAgent, async (input, { paseo }) => {
    return ensureManagerAgent(paseo, store, bridge, input);
  });

  server.handle(setPinned, async ({ pinned }) => {
    const updated = await store.updateState((draft) => {
      draft.pinned = pinned;
    });
    const status = await buildManagerStatus(store, bridge);
    await bridge.notifyStatus(status);
    return {
      pinned: updated.pinned,
      agentId: updated.agentId,
    };
  });

  server.handle(setName, async ({ name }, { paseo }) => {
    return setManagerNameAction(paseo, store, bridge, name);
  });

  server.handle(memoryRemember, async (input) => {
    const saved = await store.remember(input);
    const status = await buildManagerStatus(store, bridge);
    await bridge.notifyStatus(status);
    return saved;
  });

  server.handle(memoryRecall, async (input) => {
    return store.recall(input);
  });

  server.handle(memoryList, async (input) => {
    return store.listMemories(input);
  });

  server.handle(memoryForget, (input) => forgetMemory(store, bridge, input));

  server.handle(updateUiState, async (input, { origin }) => {
    return bridge.updateUiState(input, undefined, origin?.sessionId);
  });

  server.handle(queueUiAction, async (input) => {
    return dispatchUi(bridge, input);
  });

  server.handle(pollUiActions, async (input) => {
    const actions = bridge.pollActions(input);
    const status = await buildManagerStatus(store, bridge);
    return { actions, status };
  });

  server.handle(watchUiActions, async (input, { push, signal, origin }) => {
    const unsubscribe = bridge.subscribe({ push, signal, replies: input.replies, sessionId: origin?.sessionId, transport: origin?.transport });
    const initialStatus = await buildManagerStatus(store, bridge);
    if (!signal.aborted) {
      await push({ type: "status", status: initialStatus });
    }
    return () => {
      unsubscribe();
    };
  });

  server.handle(compressSchedulePrompt, ({ prompt }, { paseo, push, signal }) => {
    const compress = async () => {
      try {
        const { agentId } = await ensureManagerAgent(paseo, store, bridge, {});
        if (signal.aborted) return;
        const result = await compressPrompt(paseo.agents.ref(agentId), prompt);
        if (!signal.aborted) await push({ prompt: result });
      } catch (error) {
        if (!signal.aborted) {
          await push({ error: error instanceof Error ? error.message : String(error) });
        }
      }
    };
    void compress().catch(() => {});
  });

  server.handle(compressAliases, ({ aliases }, { paseo, push, signal }) => {
    const compress = async () => {
      try {
        const { agentId } = await ensureManagerAgent(paseo, store, bridge, {});
        if (signal.aborted) return;
        const result = await compressAliasEntries(paseo.agents.ref(agentId), aliases);
        if (!signal.aborted) await push({ aliases: result });
      } catch (error) {
        if (!signal.aborted) {
          await push({ error: error instanceof Error ? error.message : String(error) });
        }
      }
    };
    void compress().catch(() => {});
  });

  server.handle(contextSnapshot, async (input, { paseo }) => {
    return buildContextSnapshot(
      {
        paseo,
        host: server.host,
        store,
        bridge,
      },
      {
        ...input,
        signal: stopping.signal,
      },
    );
  });

  server.handle(settingsGuide, async (input) => {
    return searchSettingsGuide(input);
  });

  server.handle(setPluginEnabled, async (input, { paseo }) => {
    return setPluginEnabledAction(paseo, bridge, input);
  });

  server.handle(pluginSummaries, async (input, { paseo }) => {
    return runPluginSummariesAction(input, {
      paseo,
      dataDir: server.dataDir,
      signal: stopping.signal,
    });
  });

  server.handle(agentsSearch, async (input, { paseo }) => {
    return searchAgentsAction(paseo, bridge, input);
  });

  server.handle(agentsDetach, async (input, { paseo }) => {
    return detachSubagentsAction(paseo, store, bridge, input);
  });

  server.handle(agentsBulkAction, async (input, { paseo }) => {
    return bulkAgentAction(paseo, store, bridge, input);
  });

  server.handle(workspaceAction, async (input, { paseo }) => {
    return workspaceActionHandler(paseo, store, bridge, input);
  });

  server.handle(agentManage, async (input, { paseo }) => {
    return manageAgentAction(paseo, store, bridge, input);
  });

  server.handle(scheduleAction, async (input, { paseo }) => {
    return scheduleActionHandler(paseo, bridge, input);
  });

  server.handle(inboxList, async (input, { paseo }) => {
    return listInboxAction(paseo, store, input);
  });

  server.handle(inboxAction, async (input, { paseo }) => {
    return inboxActionHandler(paseo, store, bridge, input);
  });

  server.handle(spydrList, async (input, { paseo }) => {
    return listSpydrAction(paseo, bridge, input);
  });

  server.handle(spydrAction, async (input, { paseo }) => {
    return spydrActionHandler(paseo, bridge, input);
  });

  server.handle(sortieSessions, async (input, { paseo }) => {
    let workspace:
      | { workspaceDirectory: string; projectKind: string | null; branch?: string | null }
      | null = null;
    if (input.workspaceId) {
      const ws = await paseo.workspaces.ref(input.workspaceId).refresh();
      if (!ws) {
        return {
          available: true,
          sessions: [],
          warning: "",
          error: `Workspace "${input.workspaceId}" is unavailable.`,
          updatedAt: new Date().toISOString(),
        };
      }
      workspace = ws;
    }
    return listSortieSessions({
      signal: stopping.signal,
      workspace,
    });
  });

  server.handle(sortieProfiles, async () => {
    return listSortieProfiles({ signal: stopping.signal });
  });

  server.handle(sortieAction, async (input, { paseo }) => {
    const wsRef = paseo.workspaces.ref(input.workspaceId);
    const ws = await wsRef.refresh();
    if (!ws) {
      return {
        ok: false,
        title: "",
        command: "",
        requiresConfirmation: false,
        message: `Workspace "${input.workspaceId}" is unavailable.`,
      };
    }
    const known =
      input.action === "launch"
        ? []
        : (await listSortieSessions({ signal: stopping.signal })).sessions;
    return runSortieAction(input, {
      createTerminal: (opts) => wsRef.terminals.create(opts),
      knownSessions: known,
    });
  });

  const removeOpenHook = server.addHook("agent.open.before", async ({ request }) => {
    if (request.purpose !== "interactive") return;
    const state = await store.loadState();
    if (!isManagerAgent(request, state.agentId)) return;

    const memoryLines = await store.buildMemorySummary(12);
    const prompt = buildManagerSystemPrompt(memoryLines, state.name);
    const existingPrompts = Array.isArray(request.appendSystemPrompt)
      ? [...request.appendSystemPrompt]
      : [];
    if (request.capabilities.appendSystemPrompt) {
      existingPrompts.push(prompt);
    }

    let nextTools = request.tools;
    if (request.capabilities.tools) {
      const managerTools = buildManagerAgentTools({
        host: server.host,
        store,
        bridge,
        dataDir: server.dataDir,
      });
      const existingNames = new Set(request.tools.map((t) => t.name));
      nextTools = [
        ...request.tools,
        ...managerTools.filter((tool) => !existingNames.has(tool.name)),
      ];
    }

    return {
      ...request,
      appendSystemPrompt: existingPrompts,
      tools: nextTools,
    };
  });

  return () => {
    stopping.abort();
    removeOpenHook();
    bridge.clear();
    void store.dispose();
  };
}

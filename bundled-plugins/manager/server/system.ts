import { arch, freemem, loadavg, platform, totalmem, uptime } from "node:os";
import { execCommand } from "@getpaseo/plugin/server";
import type { PaseoApi } from "./context";
import { z } from "zod";
import subscriptionErrors from "../shared/subscription-errors.json";
import { microvmAction, type subscriptionsAction, type systemAction, type SurfaceResult } from "../shared/surface";
import { readHostUsage, resolvePaseoHome, sanitizeUntrustedValue } from "./plugin-summaries";
import type { UiBridge } from "./actions";
import { agentTarget, preview, workspaceTarget } from "./targets";

export async function microvm(
  paseo: PaseoApi,
  bridge: UiBridge,
  input: z.infer<typeof microvmAction.input>,
): Promise<SurfaceResult> {
  const parsed = microvmAction.input.safeParse(input);
  if (!parsed.success)
    return { ok: false, message: "Invalid MicroVM request.", data: { issues: parsed.error.issues } };
  const { action, workspace: query, workspaceId, ...fields } = parsed.data;
  const { settings, taskId, prompt, persistent, mount, network, confirm, dryRun } = fields;
  if (action === "configure" ? !settings || !Object.keys(settings).length : settings !== undefined)
    return { ok: false, message: "Supply settings only with configure." };
  const taskLookup = ["task_status", "task_output", "cancel_task"].includes(action);
  if (taskLookup !== (taskId !== undefined))
    return { ok: false, message: "Supply taskId with task_status, task_output or cancel_task." };
  const run = action === "run_task";
  if ((run && prompt === undefined) || (!run && [prompt, persistent, mount, network].some((v) => v !== undefined)))
    return { ok: false, message: "Use prompt, persistent, mount and network only with run_task. A prompt is required." };
  const needsWorkspace = ["create", "start", "suspend", "resume", "destroy", "run_task"].includes(action);
  if (!needsWorkspace && action !== "inspect" && (query !== undefined || workspaceId !== undefined))
    return { ok: false, message: "This MicroVM action does not take a workspace." };
  const guarded = action === "install" || action === "destroy"
    || run && (mount === "read-write" || network === "allow")
    || action === "configure" && (settings?.mount === "read-write" || settings?.network === "allow");
  if (!dryRun && guarded && !confirm)
    return { ok: false, requiresConfirmation: true, message: "Requires confirm: true. Use dryRun: true to preview." };
  let workspace: Awaited<ReturnType<typeof workspaceTarget>>;
  try {
    workspace = await workspaceTarget(paseo, { workspace: query, workspaceId });
  } catch (error) {
    return { ok: false, message: String(error) };
  }
  if (needsWorkspace && !workspace) return { ok: false, message: "Specify workspaceId or workspace." };
  const payload: Record<string, unknown> = { action };
  if (workspace) payload.workspaceId = workspace.id;
  for (const [key, value] of Object.entries(fields)) {
    if (value !== undefined) payload[key] = value;
  }
  const result = await bridge.request("microvm", payload);
  if (result.ok && dryRun && result.dryRun !== true)
    return { ok: false, message: "Update hexu for MicroVM previews." };
  if (result.ok && !dryRun && action === "task_output") {
    const output = result.data?.output;
    if (result.data?.untrusted !== true || typeof output !== "string"
        || new TextEncoder().encode(output).length > 8192 || /[\x00-\x09\x0b-\x1f\x7f-\x9f]/u.test(output)) {
      return { ok: false, message: "hexu did not return a bounded, untrusted MicroVM output tail." };
    }
  }
  return result;
}

export async function system(
  paseo: PaseoApi,
  bridge: UiBridge,
  input: z.infer<typeof systemAction.input>,
): Promise<SurfaceResult> {
  switch (input.action) {
    case "hexu_status": return hexuDiagnostic(["status"], input.dryRun);
    case "hexu_doctor": return hexuDiagnostic(["doctor"], input.dryRun);
    case "hexu_update_check": return hexuDiagnostic(["update", "--check"], input.dryRun);
    case "hexu_migrate_preview": return hexuDiagnostic(["migrate", "--dry-run"], input.dryRun);
  }
  if (input.action === "hosts") return bridge.request("system", input);
  if (input.action === "discover_plugins" || input.action.endsWith("_plugin"))
    return repositoryAction(bridge, input);
  if (input.action === "switch_host") {
    if (!input.hostId) return { ok: false, message: "Specify hostId from hosts." };
    return preview(input, true, "switch to saved host " + input.hostId)
      ?? bridge.request("system", input);
  }
  if (input.action === "skills") return bridge.request("system", input);
  if (input.action === "plugins") {
    const live = await bridge.request("system", input);
    if (live.ok && Array.isArray(live.data?.plugins)) return live;
    const { config } = await paseo.config.get();
    const entries = Object.entries(config.plugins ?? {}).filter(([id]) =>
      id.toLowerCase().includes(input.query?.toLowerCase() ?? ""),
    );
    return {
      ok: true,
      message: "Configured plugins",
      data: {
        enabled: config.pluginsEnabled,
        plugins: entries.map(([id, entry]) => ({
          id,
          enabled: entry.enabled !== false,
          source: entry.source,
          path: entry.path,
          required: entry.required === true,
        })),
      },
    };
  }
  const directory = await paseo.hosts.list();
  const ui = await bridge.request("system", input);
  const hosts = directory.hosts.map(({ serverId, label, status, version, connectedAt }) => ({
    serverId,
    label,
    status,
    version,
    connectedAt,
  }));
  return {
    ok: true,
    message: ui.ok ? "Host diagnostics" : ui.message,
    data: {
      local: {
        serverId: directory.self.serverId,
        label: directory.self.label,
        platform: platform(),
        arch: arch(),
        uptime: uptime(),
        load: loadavg(),
        totalMemory: totalmem(),
        freeMemory: freemem(),
      },
      hosts,
      connection: ui.data ?? null,
    },
  };
}

export async function repositoryAction(
  bridge: UiBridge,
  input: z.infer<typeof systemAction.input>,
  run = execCommand,
): Promise<SurfaceResult> {
  const { action, pluginId, source, path, fingerprint } = input;
  const discover = action === "discover_plugins";
  const install = action === "install_plugin" || action === "link_plugin";
  if (!discover && (!pluginId || !/^[a-z][a-z0-9-]*$/.test(pluginId)))
    return { ok: false, message: "Specify a valid pluginId." };
  if ((install || discover) && !source)
    return { ok: false, message: "Specify source." };
  const guard = preview(input, !discover, action + " " + (pluginId ?? "from source"));
  if (guard) return guard;
  if (!discover && !install) return bridge.request("system", { action, pluginId, confirm: true });
  const args = ["plugin", discover ? "discover" : "add", "--json"];
  if (path) args.push("--path=" + path);
  if (install) {
    const inventory = await bridge.request("system", { action: "plugins", query: pluginId });
    if (!inventory.ok) return inventory;
    if (Array.isArray(inventory.data?.plugins) && inventory.data.plugins.some((item) => item.id === pluginId))
      return { ok: false, message: "Plugin already installed." };
    args.push("--stage-only", "--plugin=" + pluginId);
    if (action === "link_plugin") args.push("--link");
    if (fingerprint) args.push("--expect=" + fingerprint);
  }
  args.push("--", source!);
  try {
    const { stdout } = await run("hexu", args, { timeout: 120_000, maxBuffer: 1024 * 1024 });
    const reply = JSON.parse(stdout);
    if (discover && Array.isArray(reply.plugins)) {
      const plugins = sanitizeUntrustedValue(reply.plugins, {
        maxDepth: 6, maxStringLen: 1000, maxArrayLen: 128, maxObjectKeys: 80,
      });
      if (new TextEncoder().encode(JSON.stringify(plugins)).length > 32000)
        return { ok: false, message: "Too many results. Narrow discovery with path." };
      return { ok: true, message: "Review untrusted plugin metadata before installing.",
        data: { untrusted: true, local: reply.local, plugins } };
    }
    if (install && reply.id === pluginId && typeof reply.path === "string" && reply.linked === (action === "link_plugin"))
      return bridge.request("system", { action, pluginId, path: reply.path, confirm: true });
    return { ok: false, message: "Unexpected hexu plugin response." };
  } catch {
    return { ok: false, message: "Check the daemon host's hexu CLI, repository access and plugin selection. Run discovery again before retrying." };
  }
}

async function hexuDiagnostic(args: string[], dryRun?: boolean): Promise<SurfaceResult> {
  const command = ["hexu", ...args, "--json"].join(" ");
  const check = preview({ dryRun }, false, command);
  if (check) return check;
  try {
    const { stdout } = await execCommand("hexu", [...args, "--json"], {
      timeout: 20_000, maxBuffer: 1024 * 1024,
    });
    const value = JSON.parse(stdout);
    const brief = (text: unknown) => typeof text === "string" ? text.slice(0, 240) : undefined;
    const data: Record<string, unknown> = {};
    switch (args[0]) {
      case "status":
        data.hexuVersion = brief(value.hexu_version);
        data.daemonVersion = brief(value.version);
        data.desktopRelease = brief(value.hexu_ui_tag);
        data.daemon = value.daemon ? {
          pid: value.daemon.worker_pid ?? value.daemon.pid,
          status: brief(value.daemon.status),
        } : null;
        break;
      case "doctor":
        data.issues = Array.isArray(value.issues) ? value.issues.slice(0, 12).map(brief) : [];
        break;
      case "update":
        data.hexu = value.hexu_update_available;
        data.daemon = value.paseo_update_available;
        data.desktop = value.hexu_ui_update_available;
        break;
      case "migrate":
        data.counts = value.counts;
        data.findings = Array.isArray(value.findings) ? value.findings.slice(0, 12).map(
          (finding: Record<string, unknown>) => ({ severity: brief(finding.severity), summary: brief(finding.summary) }),
        ) : [];
        break;
    }
    return { ok: true, message: command, data };
  } catch {
    return { ok: false, message: command + " failed on the daemon host." };
  }
}

// Keep the allowlist on the receiving side too, even if a newer window sends extra fields.
const accountSummary = z.object({
  id: z.string(),
  family: z.string(),
  label: z.string(),
  status: z.string(),
  plan: z.string().nullable(),
  disabled: z.boolean(),
  isDefault: z.boolean(),
  limitedUntil: z.string().nullable(),
  ceilingHit: z.boolean(),
  agentCount: z.number(),
  spent: z.number().nullable(),
  priority: z.number().nullable(),
  weight: z.number().nullable(),
  windows: z.array(
    z.object({ label: z.string(), usedPercent: z.number(), resetsAt: z.string().nullable() }),
  ),
});
const summary = z.object({
  accounts: z.array(accountSummary),
  autoSwitch: z.boolean(),
  strategy: z.string(),
  agents: z.array(
    z.object({
      agentId: z.string(),
      accountId: z.string(),
      pendingAccountId: z.string().nullable(),
      pinned: z.boolean(),
    }),
  ),
});

function subscriptionError(raw: string | undefined): string {
  const fallback = "Subscriptions unavailable or request refused.";
  // Older clients can send unsanitized errors. Use the same public messages as hexu-ui.
  const line = raw
    ?.split("\n")
    .map((line) => line.trim())
    .find(Boolean)
    ?.replace(/\x1b\[[0-?]*[ -/]*[@-~]/g, "")
    .replace(/^Error: /, "")
    .trim();
  if (!line) return fallback;
  if (subscriptionErrors.exact.includes(line)) return line;
  for (const [prefix, reason] of subscriptionErrors.prefixes) {
    if (line === reason || line.startsWith(prefix)) return reason;
  }
  for (const [suffix, reason] of subscriptionErrors.suffixes) {
    if (line === reason || line.endsWith(suffix)) return reason;
  }
  if (/^HTTP [45]\d{2}$|^Switch cooldown active; retry in \d{1,4}s\.$/.test(line)) return line;
  return fallback;
}

export async function subscriptions(
  paseo: PaseoApi,
  bridge: UiBridge,
  input: z.infer<typeof subscriptionsAction.input>,
  home = resolvePaseoHome({}),
): Promise<SurfaceResult> {
  const { action, accountId } = input;
  const mutation = !["list", "usage", "routing", "open"].includes(action);
  if (mutation && action !== "refresh_usage" && !accountId) throw new Error("Specify accountId.");
  const agentId = input.agentId || input.agent ? (await agentTarget(paseo, input)).id : undefined;
  const check = preview(
    input,
    mutation,
    action + " account " + (accountId ?? "") + (agentId ? " for " + agentId : ""),
  );
  if (check) return check;
  if (action === "usage" && !agentId) {
    const accounts = await readHostUsage(home, accountId).catch(() => null);
    if (accounts) return { ok: true, message: "Cached subscription usage. Check fetchedAt.", data: { accounts } };
  }
  const result = await bridge.request("subscriptions", {
    action,
    accountId,
    agentId,
    confirm: input.confirm,
  });
  if (!result.ok || mutation || action === "open")
    return {
      ok: result.ok,
      message: result.ok
        ? "Subscriptions request accepted."
        : subscriptionError(result.message),
    };
  const parsed = summary.safeParse(result.data);
  if (!parsed.success) return { ok: false, message: "Invalid subscriptions summary." };
  const { accounts, agents, autoSwitch, strategy } = parsed.data;
  return {
    ok: true,
    message: "Subscription " + action,
    data: {
      accounts: accounts.filter((a) => !accountId || a.id === accountId),
      autoSwitch,
      strategy,
      agents: agents.filter(
        (a) => (!agentId || a.agentId === agentId) && (!accountId || a.accountId === accountId),
      ),
    },
  };
}

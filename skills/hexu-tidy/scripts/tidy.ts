// Lists and changes the names and project icons of one hexu or Paseo host.
// It connects to the local daemon, which forwards to the host given by --server.
import { existsSync, readFileSync, realpathSync } from "node:fs";
import { homedir } from "node:os";
import path from "node:path";
import { pathToFileURL } from "node:url";

interface Icon {
  data?: string;
  mimeType?: string;
}

interface Page<T> {
  entries: T[];
  pageInfo: { nextCursor: string | null; hasMore: boolean };
}

interface Project {
  projectId: string;
  projectDisplayName?: string;
  projectCustomName?: string | null;
  projectRootPath?: string;
}

interface Workspace {
  id: string;
  title: string | null;
  name: string;
  projectId: string;
  status: string;
}

interface Agent {
  id: string;
  title: string | null;
  status: string;
  workspaceId?: string;
  updatedAt: string;
}

type PageRequest = { page: { limit: number; cursor?: string } };

interface Client {
  connect(): Promise<void>;
  close(): Promise<void>;
  listProjects(): Promise<{ projects: Project[] }>;
  fetchWorkspaces(request: PageRequest): Promise<Page<Workspace>>;
  fetchAgents(request: PageRequest): Promise<Page<{ agent: Agent }>>;
  getProjectIcon(projectId: string): Promise<{ icon?: Icon | null } | null>;
  setProjectIcon(projectId: string, icon: { type: "upload"; data: string }): Promise<unknown>;
  renameProject(projectId: string, name: string): Promise<unknown>;
  setWorkspaceTitle(workspaceId: string, title: string): Promise<unknown>;
  updateAgent(agentId: string, update: { name: string }): Promise<unknown>;
}

interface Manifest {
  serverId: string;
  icons: { projectId: string; file: string }[];
}

const USAGE = `Usage: bun tidy.ts <command> [--server SERVER_ID]
  list-projects
  list-workspaces
  list-agents
  rename-project PROJECT_ID NAME
  rename-workspace WORKSPACE_ID TITLE
  rename-agent AGENT_ID TITLE
  set-icon PROJECT_ID PNG_FILE
  apply-staged-icons MANIFEST_JSON   (the manifest names the server)

PASEO_HOME selects the local daemon (default ~/.hexu/paseo if present, else ~/.paseo).
PASEO_CLIENT_DIR is the folder of @getpaseo/client, if it is not found beside the paseo command.`;

const MAX_TITLE = 46;
const PAGE_LIMIT = 200;

/** Why a title needs a look, or null. It cannot tell a title that no longer fits the work. */
function titleProblem(title: string | null, generic: RegExp): string | null {
  const text = title?.trim();
  if (!text) return "missing";
  if (/^(\/goal|# objective|\[handoff\])/i.test(text)) return "prompt prefix";
  if (generic.test(text)) return "generic";
  if (text.length > MAX_TITLE) return "too long";
  if (/\p{Ll}/u.test(text) && !/\p{Lu}/u.test(text)) return "not title case";
  return null;
}

function daemonHome(): string {
  if (process.env.PASEO_HOME) {
    return process.env.PASEO_HOME;
  }
  const hexuHome = process.env.HEXU_HOME ?? path.join(homedir(), ".hexu");
  const hexuPaseo = path.join(hexuHome, "paseo");
  if (existsSync(path.join(hexuPaseo, "paseo.pid"))) {
    return hexuPaseo;
  }
  return path.join(homedir(), ".paseo");
}

function clientDir(): string {
  const candidates: string[] = [];
  const command = Bun.which("paseo");
  if (process.env.PASEO_CLIENT_DIR) {
    candidates.push(process.env.PASEO_CLIENT_DIR);
  } else if (command) {
    let dir = path.dirname(realpathSync(command));
    for (;;) {
      candidates.push(
        path.join(dir, "node_modules/@getpaseo/client"),
        path.join(dir, "packages/client"),
        path.join(dir, "lib/paseo-bun/packages/client"),
      );
      const parent = path.dirname(dir);
      if (parent === dir) break;
      dir = parent;
    }
  }
  const found = candidates.find((dir) => existsSync(path.join(dir, "dist/daemon-client.js")));
  if (!found) {
    throw new Error("Could not find @getpaseo/client. Set PASEO_CLIENT_DIR to its folder.");
  }
  return found;
}

async function withClient(
  serverId: string | undefined,
  run: (client: Client) => Promise<void>,
): Promise<void> {
  const dist = path.join(clientDir(), "dist");
  const load = (file: string) => import(pathToFileURL(path.join(dist, file)).href);
  const home = daemonHome();
  const daemon = JSON.parse(readFileSync(path.join(home, "paseo.pid"), "utf8"));
  const endpoint: string | undefined = daemon.ownerEndpoint ?? daemon.listen;
  if (!endpoint) throw new Error(`${home}/paseo.pid names no endpoint. Is the daemon running?`);

  const clientId = `hexu-tidy-${crypto.randomUUID()}`;
  const settings = { clientId, connectTimeoutMs: 15_000, reconnect: { enabled: false } };
  const { createLeanHostClient } = await load("node/lean.js");
  const local: Client = createLeanHostClient(endpoint, { ...settings, clientType: "cli" });
  await local.connect();
  try {
    if (!serverId || serverId === daemon.serverId) {
      await run(local);
      return;
    }
    const { DaemonClient } = await load("daemon-client.js");
    const { createHostChannelTransport } = await load("hosts/index.js");
    const remote: Client = new DaemonClient({
      ...settings,
      transportFactory: createHostChannelTransport(local, serverId, clientId, null),
    });
    try {
      await remote.connect();
      await run(remote);
    } finally {
      // The channel may already be gone, and the result is known by now.
      await remote.close().catch(() => undefined);
    }
  } finally {
    await local.close();
  }
}

async function allPages<T>(fetchPage: (request: PageRequest) => Promise<Page<T>>): Promise<T[]> {
  const entries: T[] = [];
  let cursor: string | undefined;
  do {
    const page = await fetchPage({ page: { limit: PAGE_LIMIT, cursor } });
    entries.push(...page.entries);
    cursor = page.pageInfo.hasMore ? (page.pageInfo.nextCursor ?? undefined) : undefined;
  } while (cursor);
  return entries;
}

/** One JSON object per line: first the counts, then the rows. */
function printRows(rows: { problem: string | null }[]): void {
  const problems = rows.filter((row) => row.problem).length;
  console.log(JSON.stringify({ total: rows.length, problems }));
  for (const row of rows) console.log(JSON.stringify(row));
}

async function hasIcon(client: Client, projectId: string): Promise<boolean> {
  return Boolean((await client.getProjectIcon(projectId))?.icon?.data);
}

async function uploadIcon(client: Client, projectId: string, file: string): Promise<void> {
  const data = readFileSync(file).toString("base64");
  await client.setProjectIcon(projectId, { type: "upload", data });
  if (!(await hasIcon(client, projectId))) {
    throw new Error(`The host kept no icon for ${projectId}`);
  }
}

async function listProjects(client: Client): Promise<void> {
  const rows = [];
  for (const project of (await client.listProjects()).projects) {
    const icon = await hasIcon(client, project.projectId);
    rows.push({
      projectId: project.projectId,
      name: project.projectDisplayName ?? "",
      customName: project.projectCustomName ?? null,
      rootPath: project.projectRootPath ?? null,
      problem: icon ? null : "no icon",
    });
  }
  printRows(rows);
}

async function listWorkspaces(client: Client): Promise<void> {
  const workspaces = await allPages((request) => client.fetchWorkspaces(request));
  printRows(
    workspaces
      .filter((workspace) => workspace.id !== process.env.PASEO_WORKSPACE_ID)
      .map(({ id, title, name, projectId, status }) => ({
        workspaceId: id,
        title,
        name,
        projectId,
        status,
        problem: titleProblem(title, /^(hi|hello|untitled|new workspace)$/i),
      })),
  );
}

async function listAgents(client: Client): Promise<void> {
  const entries = await allPages((request) => client.fetchAgents(request));
  printRows(
    entries
      .filter(({ agent }) => agent.id !== process.env.PASEO_AGENT_ID)
      .map(({ agent: { id, title, status, workspaceId, updatedAt } }) => ({
        agentId: id,
        title,
        status,
        workspaceId,
        updatedAt,
        problem: titleProblem(title, /^(hi|hello|untitled|new agent|main)$/i),
      })),
  );
}

async function applyStagedIcons(client: Client, file: string, manifest: Manifest): Promise<void> {
  const known = new Set((await client.listProjects()).projects.map((p) => p.projectId));
  const uploaded: string[] = [];
  const skipped: string[] = [];
  for (const icon of manifest.icons) {
    if (!known.has(icon.projectId)) {
      skipped.push(`${icon.projectId}: no such project`);
    } else if (await hasIcon(client, icon.projectId)) {
      skipped.push(`${icon.projectId}: has an icon`);
    } else {
      await uploadIcon(client, icon.projectId, path.join(path.dirname(file), icon.file));
      uploaded.push(icon.projectId);
    }
  }
  console.log(JSON.stringify({ serverId: manifest.serverId, uploaded, skipped }));
}

async function main(argv: string[]): Promise<void> {
  const args = [...argv];
  let serverId: string | undefined;
  const flag = args.indexOf("--server");
  if (flag !== -1) {
    serverId = args.splice(flag, 2)[1];
    if (!serverId) throw new Error("--server needs a server ID");
  }
  const [command, ...values] = args;
  const [first, second] = values;

  const lists = new Map<string, (client: Client) => Promise<void>>([
    ["list-projects", listProjects],
    ["list-workspaces", listWorkspaces],
    ["list-agents", listAgents],
  ]);
  const changes = new Map<string, (client: Client, id: string, value: string) => Promise<unknown>>([
    ["rename-project", (client, id, name) => client.renameProject(id, name)],
    ["rename-workspace", (client, id, title) => client.setWorkspaceTitle(id, title)],
    ["rename-agent", (client, id, name) => client.updateAgent(id, { name })],
    ["set-icon", uploadIcon],
  ]);
  const list = lists.get(command ?? "");
  const change = changes.get(command ?? "");

  if (list && values.length === 0) {
    await withClient(serverId, list);
  } else if (change && first && second && values.length === 2) {
    await withClient(serverId, async (client) => {
      await change(client, first, second);
      console.log(JSON.stringify({ ok: true, command, id: first, value: second }));
    });
  } else if (command === "apply-staged-icons" && first && values.length === 1) {
    const manifest: Manifest = JSON.parse(readFileSync(first, "utf8"));
    if (!manifest.serverId || !Array.isArray(manifest.icons)) {
      throw new Error(`${first} needs a serverId and a list of icons`);
    }
    if (serverId && serverId !== manifest.serverId) {
      throw new Error(`${first} is for ${manifest.serverId}`);
    }
    await withClient(manifest.serverId, (client) => applyStagedIcons(client, first, manifest));
  } else {
    console.error(USAGE);
    process.exitCode = 2;
  }
}

try {
  await main(process.argv.slice(2));
} catch (error) {
  console.error(`tidy.ts: ${error instanceof Error ? error.message : String(error)}`);
  process.exitCode = 1;
}

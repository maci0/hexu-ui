// Linux compatibility suite. See docs/testing.md for setup and coverage.
import { spawn, type ChildProcess } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { homedir, tmpdir } from "node:os";
import { dirname, isAbsolute, join, resolve } from "node:path";

const repo = resolve(import.meta.dir, "..");
const remote = "https://github.com/getpaseo/paseo.git";
const ref = process.env.UPSTREAM_PASEO_REF ?? "v0.23.2";
const cache = resolve(process.env.UPSTREAM_PASEO_CACHE ??
  join(process.env.XDG_CACHE_HOME ?? join(homedir(), ".cache"), "hexu-ui", "upstream-paseo"));
const sandbox = mkdtempSync(join(tmpdir(), "hexu-upstream-interop-"));
const interrupt = new AbortController();

type Process = {
  child: ChildProcess;
  exited: Promise<number>;
  stdout: string;
  stderr: string;
  code?: number;
};

const running = new Set<Process>();

function start(argv: string[], options: {
  cwd?: string;
  env?: NodeJS.ProcessEnv;
  capture?: boolean;
} = {}): Process {
  interrupt.signal.throwIfAborted();
  const { cwd = repo, env = process.env, capture = false } = options;
  const child = spawn(argv[0], argv.slice(1), {
    cwd, env, detached: true, stdio: ["ignore", capture ? "pipe" : "inherit", capture ? "pipe" : "inherit"],
  });
  const proc: Process = { child, stdout: "", stderr: "", exited: Promise.resolve(0) };
  child.stdout?.setEncoding("utf8").on("data", (data: string) => { proc.stdout += data; });
  child.stderr?.setEncoding("utf8").on("data", (data: string) => { proc.stderr += data; });
  proc.exited = new Promise((done) => {
    child.once("error", (error) => { proc.stderr += String(error); });
    child.once("close", (code) => {
      proc.code = code ?? 1;
      if (proc.code === 0) running.delete(proc);
      done(proc.code);
    });
  });
  running.add(proc);
  return proc;
}

function signalGroup(proc: Process, signal: NodeJS.Signals): void {
  if (!proc.child.pid) return;
  try {
    process.kill(-proc.child.pid, signal);
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code !== "ESRCH") throw error;
  }
}

async function until<T>(label: string, seconds: number, check: () => T | undefined): Promise<T> {
  const deadline = performance.now() + seconds * 1000;
  while (performance.now() < deadline) {
    interrupt.signal.throwIfAborted();
    const value = check();
    if (value !== undefined) return value;
    await Bun.sleep(50);
  }
  throw new Error(`${label} timed out after ${seconds}s`);
}

async function run(argv: string[], options: Parameters<typeof start>[1] = {}, seconds = 900): Promise<string> {
  const proc = start(argv, options);
  const code = await until(argv.slice(0, 3).join(" "), seconds, () => proc.code);
  if (code !== 0) {
    throw new Error(`${argv.join(" ")} exited ${code}\n${proc.stdout.slice(-5000)}${proc.stderr.slice(-8000)}`);
  }
  return proc.stdout;
}

async function prepareUpstream(): Promise<string> {
  let sha = ref;
  if (!/^[0-9a-f]{40}$/.test(ref)) {
    const tag = `refs/tags/${ref}`;
    const branch = `refs/heads/${ref}`;
    const listing = await run(["git", "ls-remote", remote, `${tag}^{}`, tag, branch],
      { capture: true }, 60);
    const refs = new Map(listing.trim().split("\n").map((line) => {
      const [sha, name] = line.split("\t");
      return [name, sha];
    }));
    sha = refs.get(`${tag}^{}`) ?? refs.get(tag) ?? refs.get(branch) ?? "";
  }
  if (!/^[0-9a-f]{40}$/.test(sha)) throw new Error(`No upstream tag, branch, or commit matched ${ref}`);
  const checkout = join(cache, sha);
  console.log(`Upstream Paseo ${ref} (${sha})`);
  mkdirSync(cache, { recursive: true });
  if (existsSync(checkout)) {
    const options = { cwd: checkout, capture: true };
    const head = (await run(["git", "rev-parse", "HEAD"], options, 10)).trim();
    const modified = (await run(["git", "status", "--porcelain", "--untracked-files=no"], options, 10)).trim();
    if (head !== sha || modified) throw new Error(`The cached upstream checkout has source changes: ${checkout}`);
    return checkout;
  }

  const staging = mkdtempSync(join(cache, "prepare-"));
  try {
    await run(["git", "init", "-q", staging]);
    await run(["git", "fetch", "--depth=1", remote, sha], { cwd: staging }, 180);
    await run(["git", "checkout", "--quiet", "--detach", "FETCH_HEAD"], { cwd: staging });
    await run([
      "npm", "ci", "--allow-remote=all", "--workspace=@getpaseo/server",
      "--include-workspace-root", "--no-audit", "--no-fund",
    ], {
      cwd: staging, env: { ...process.env, ELECTRON_SKIP_BINARY_DOWNLOAD: "1", LEFTHOOK: "0" },
    });
    await run(["npm", "run", "build:server-deps"], { cwd: staging });
    try {
      renameSync(staging, checkout);
    } catch (error) {
      if (!existsSync(checkout)) throw error;
    }
    return checkout;
  } finally {
    // Cancel an in-progress install before removing its checkout.
    if (existsSync(staging)) {
      await stopProcesses();
      rmSync(staging, { recursive: true, force: true });
    }
  }
}

function dir(name: string): string {
  const path = join(sandbox, name);
  mkdirSync(path, { recursive: true, mode: 0o700 });
  return path;
}

function writeJson(path: string, data: unknown): void {
  mkdirSync(dirname(path), { recursive: true });
  writeFileSync(path, JSON.stringify(data));
}

async function build(kind: "build" | "test", ghostty: string): Promise<string> {
  const flags = kind === "test"
    ? ["--lib", "--no-run"]
    : ["--bin", "hexu-ui", "--features", "bench"];
  const stdout = await run(["gust", "cargo", kind, "--locked", "-j", "64", ...flags, "--message-format=json-render-diagnostics"],
    // Cold compiles can wait behind another Cargo invocation for the same target.
    { capture: true, env: { ...process.env, HEXU_UI_GHOSTTY_PREFIX: ghostty } }, 2700);
  for (const line of stdout.split("\n").reverse()) {
    if (!line.startsWith("{")) continue;
    const message = JSON.parse(line);
    if (message.reason === "compiler-artifact" && message.target.name === (kind === "test" ? "hexu_ui" : "hexu-ui")
        && message.executable && isAbsolute(message.executable)) {
      return message.executable;
    }
  }
  throw new Error(`Cargo did not report an executable for ${kind}`);
}

async function stopProcesses(): Promise<void> {
  const remaining = [...running].reverse();
  for (const proc of remaining) proc.child.kill("SIGTERM");
  let watchdog: ReturnType<typeof setTimeout>;
  await Promise.race([
    Promise.all(remaining.map((proc) => proc.exited)),
    new Promise((done) => { watchdog = setTimeout(done, 20_000); }),
  ]);
  clearTimeout(watchdog!);
  for (const proc of remaining) signalGroup(proc, "SIGKILL");
  await Promise.all(remaining.map((proc) => proc.exited));
  running.clear();
}

async function main(): Promise<void> {
  if (process.platform !== "linux") throw new Error("The desktop smoke test requires Linux and Xvfb");
  for (const name of ["git", "node", "npm", "gust", "make", "Xvfb"]) {
    if (!Bun.which(name)) throw new Error(`Required command was not found: ${name}`);
  }
  if (cache === repo || cache.startsWith(repo + "/")) throw new Error("Place the upstream cache outside the hexu-ui checkout");
  const upstream = await prepareUpstream();
  const ghostty = resolve(process.env.HEXU_UI_GHOSTTY_PREFIX ?? join(repo, "builds/ghostty-vt"));
  if (!existsSync(join(ghostty, "lib/libghostty-vt.a"))) {
    if (process.env.HEXU_UI_GHOSTTY_PREFIX) throw new Error(`No libghostty-vt.a under ${ghostty}`);
    await run(["make", "ghostty"]);
  }
  console.log("Building desktop smoke and Rust client tests");
  const app = await build("build", ghostty);
  const tests = await build("test", ghostty);

  // Allowlist the environment of runtime processes. No inherited daemon addresses, credentials, or service homes.
  const env: NodeJS.ProcessEnv = {
    PATH: process.env.PATH,
    LANG: "C.UTF-8",
    TERM: "xterm-256color",
    SHELL: "/bin/sh",
    HOME: dir("home"),
    TMPDIR: dir("tmp"),
    PASEO_HOME: dir("paseo"),
    HEXU_HOME: dir("hexu"),
    XDG_CONFIG_HOME: dir("config"),
    XDG_STATE_HOME: dir("state"),
    XDG_CACHE_HOME: dir("cache"),
    XDG_DATA_HOME: dir("data"),
    XDG_RUNTIME_DIR: dir("run"),
    GIT_CONFIG_NOSYSTEM: "1",
    GIT_CONFIG_GLOBAL: "/dev/null",
    DBUS_SESSION_BUS_ADDRESS: "unix:path=/nonexistent",
    PULSE_SERVER: "none",
    PIPEWIRE_REMOTE: "none",
  };

  const project = dir("project");
  const git = (...args: string[]) => run(
    ["git", "-c", "user.name=Interop", "-c", "user.email=interop@example.invalid", ...args],
    { cwd: project, env }, 15,
  );
  await git("init", "-q", "--initial-branch=main");
  writeFileSync(join(project, "fixture.txt"), "original\n");
  await git("add", "fixture.txt");
  await git("commit", "-qm", "Interop fixture");
  writeFileSync(join(project, "fixture.txt"), "updated for interop\n");

  const daemon = start([
    "node", "--import", "tsx", "packages/server/scripts/supervisor-entrypoint.ts",
    "--no-relay", "--no-web-ui", "--no-mcp",
  ], {
    cwd: upstream, capture: true,
    env: {
      ...env, PASEO_LISTEN: "127.0.0.1:0", PASEO_NODE_ENV: "development", PASEO_NODE_INSPECT: "0",
      PASEO_LOG_FORMAT: "json", PASEO_DICTATION_ENABLED: "0", PASEO_VOICE_MODE_ENABLED: "0",
    },
  });
  try {
    // Upstream binds the socket before starting its plugins. The supervisor
    // publishes the bound address only after the worker accepts sessions.
    const pidRecord = join(env.PASEO_HOME!, "paseo.pid");
    const port = await until("upstream readiness", 90, () => {
      if (daemon.code !== undefined) throw new Error(`Upstream exited with code ${daemon.code}`);
      const raw = existsSync(pidRecord) ? readFileSync(pidRecord, "utf8") : "";
      let record: { pid?: number; listen?: string };
      try {
        record = JSON.parse(raw);
      } catch {
        return undefined;
      }
      if (record.pid === daemon.child.pid) return record.listen?.match(/^127\.0\.0\.1:(\d+)$/)?.[1];
    });
    if (Number(port) < 1024 || port === "6767") throw new Error(`Unexpected upstream test port ${port}`);
    const url = `ws://127.0.0.1:${port}/ws`;

    const selectionPath = join(sandbox, "selection.json");
    await run([tests, "--exact", "--ignored", "--nocapture", "client::upstream_interop::stock_upstream_paseo"], {
      cwd: project,
      env: {
        ...env, UPSTREAM_INTEROP_URL: url, UPSTREAM_INTEROP_PROJECT: project,
        UPSTREAM_INTEROP_SELECTION: selectionPath, RUST_LOG: "hexu_ui=info",
      },
    }, 120);
    const { workspace, agent } = JSON.parse(readFileSync(selectionPath, "utf8"));

    const display = start(["Xvfb", "-displayfd", "1", "-screen", "0", "1720x1100x24", "-nolisten", "tcp"],
      { env, capture: true });
    const displayNumber = await until("Xvfb display", 10, () => {
      if (display.code !== undefined) throw new Error(`Xvfb exited: ${display.stderr}`);
      return display.stdout.match(/^(\d+)\n/)?.[1];
    });
    writeJson(join(env.HEXU_HOME!, "ui/config.json"), {
      daemonUrl: url, theme: "paseoDark", downloadUpdates: false, restartOnUpdate: false, setupPending: false,
    });
    writeJson(join(env.HEXU_HOME!, "ui/session.json"), {
      daemonUrl: url, window: { size: [1640, 1000], zoom: 1 },
      view: "Conversation", tabs: [agent], selected: agent, selectedWorkspace: workspace,
      sidebar: { shown: true, width: 280, grouping: "ByProject" },
      explorer: { shown: true, width: 420, tab: "Files", cwd: project },
    });
    const phases = ["conversation", "overview", "terminal", "board", "manager", "sortie", "cua", "visual-ask", "subscriptions"];
    const shots = dir("screenshots");
    const window = start([app, "--url", url, "--renderer", "glow"], {
      cwd: env.HOME!, capture: true,
      env: {
        ...env, DISPLAY: `:${displayNumber}`, LIBGL_ALWAYS_SOFTWARE: "1",
        HEXU_UI_SCRIPT: phases.map((phase) =>
          `upstream.${phase}=${["conversation", "terminal"].includes(phase) ? 12 : 1}`).concat("upstream.idle=1").join(","),
        HEXU_UI_SCRIPT_PROGRESS: "1", HEXU_UI_SHOTS: shots, RUST_LOG: "hexu_ui=warn",
      },
    });
    const windowExit = await until("desktop smoke", 75, () => window.code).catch((error) => {
      throw new Error(`${error}\n${window.stderr.slice(-9000)}`);
    });
    if (windowExit !== 0 || /panicked at|panic in|daemon ws (closed|error|stream ended)/.test(window.stderr)) {
      throw new Error(`Desktop smoke failed (exit ${windowExit})\n${window.stderr.slice(-9000)}`);
    }
    const ui = window.stdout;
    const report = JSON.parse(ui.trim().split("\n").at(-1)!);
    if (report.length !== phases.length + 1 || report.some(({ frames }: { frames: number }) => frames < 1)) {
      throw new Error(`Some smoke test stages did not produce frames: ${ui}`);
    }
    const images = new Set<bigint>();
    for (const phase of phases) {
      const png = readFileSync(join(shots, `${phase}.png`));
      if (png.length < 24 || png.readUInt32BE(16) < 600 || png.readUInt32BE(20) < 400) {
        throw new Error(`Missing rendered window for ${phase}`);
      }
      const image = Bun.hash(png);
      if (images.has(image)) throw new Error(`The ${phase} screenshot duplicated another view`);
      images.add(image);
    }
    console.log(`Desktop rendered ${phases.join(", ")} and shut down cleanly`);
  } catch (error) {
    console.error("Upstream daemon log:\n" + (daemon.stdout + daemon.stderr).slice(-6000));
    throw error;
  }
}

for (const signal of ["SIGINT", "SIGTERM"] as const) {
  process.on(signal, () => interrupt.abort(new Error(`Interrupted by ${signal}`)));
}

try {
  await main();
} finally {
  try {
    await stopProcesses();
  } finally {
    rmSync(sandbox, { recursive: true, force: true });
  }
}

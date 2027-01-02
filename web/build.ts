#!/usr/bin/env bun
/**
 * Build and optionally serve the experimental hexu-ui Web (WASM) browser bundle.
 *
 * Usage:
 *   bun web/build.ts [--debug] [--out <dir>] [--no-opt]
 *   bun web/build.ts --serve [--port 4173] [--host 127.0.0.1] [--daemon http://127.0.0.1:6767] [--skip-build]
 */

import { existsSync, mkdirSync, readFileSync, statSync, copyFileSync } from "node:fs";
import path from "node:path";

const WEB_DIR = path.resolve(import.meta.dir);
const HEXU_UI_DIR = path.resolve(WEB_DIR, "..");
const REPO_ROOT = HEXU_UI_DIR;

interface CliOptions {
  release: boolean;
  outDir: string;
  optimize: boolean;
  serve: boolean;
  skipBuild: boolean;
  host: string;
  port: number;
  daemonUrl: string;
}

function parseArgs(argv: string[]): CliOptions {
  const opts: CliOptions = {
    release: true,
    outDir: path.join(REPO_ROOT, "builds/hexu-ui-web"),
    optimize: true,
    serve: false,
    skipBuild: false,
    host: "127.0.0.1",
    port: 4173,
    daemonUrl: "http://127.0.0.1:6767",
  };

  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i];
    switch (arg) {
      case "--debug":
        opts.release = false;
        break;
      case "--release":
        opts.release = true;
        break;
      case "--no-opt":
        opts.optimize = false;
        break;
      case "--serve":
        opts.serve = true;
        break;
      case "--skip-build":
        opts.skipBuild = true;
        break;
      case "--out": {
        const val = argv[++i];
        if (!val) {
          throw new Error("Missing value for --out");
        }
        opts.outDir = path.resolve(val);
        break;
      }
      case "--host": {
        const val = argv[++i];
        if (!val) {
          throw new Error("Missing value for --host");
        }
        opts.host = val;
        break;
      }
      case "--port": {
        const parsed = Number.parseInt(argv[++i] ?? "", 10);
        if (!Number.isFinite(parsed) || parsed <= 0 || parsed > 65535) {
          throw new Error("Invalid --port value");
        }
        opts.port = parsed;
        break;
      }
      case "--daemon": {
        const val = argv[++i];
        if (!val) {
          throw new Error("Missing value for --daemon");
        }
        opts.daemonUrl = val;
        break;
      }
      case "-h":
      case "--help":
        console.log(
          [
            "Build and optionally serve experimental hexu-ui Web (WASM).",
            "",
            "Options:",
            "  --release        Build release profile (default)",
            "  --debug          Build debug profile",
            "  --out <dir>      Output directory (default: builds/hexu-ui-web)",
            "  --no-opt         Skip wasm-opt even if installed",
            "  --serve          Serve output locally and proxy /ws to --daemon",
            "  --skip-build     Skip cargo/wasm-bindgen when using --serve",
            "  --host <host>    Bind address for --serve (default: 127.0.0.1)",
            "  --port <port>    Listen port for --serve (default: 4173)",
            "  --daemon <url>   Hexu server URL to proxy /ws to (default: http://127.0.0.1:6767)",
          ].join("\n"),
        );
        process.exit(0);
      default:
        throw new Error(`Unknown argument: ${arg}`);
    }
  }
  return opts;
}

function runOrThrow(cmd: string[], cwd: string): void {
  const proc = Bun.spawnSync(cmd, {
    cwd,
    stdout: "inherit",
    stderr: "inherit",
    env: process.env,
  });
  if (proc.exitCode !== 0) {
    throw new Error(`Command failed (${proc.exitCode}): ${cmd.join(" ")}`);
  }
}

function readLockedWasmBindgenVersion(): string | null {
  const lockPath = path.join(HEXU_UI_DIR, "Cargo.lock");
  if (!existsSync(lockPath)) {
    return null;
  }
  const text = readFileSync(lockPath, "utf8");
  const match = text.match(/name = "wasm-bindgen"\r?\nversion = "([^"]+)"/);
  return match?.[1] ?? null;
}

function checkTools(): void {
  const bindgen = Bun.spawnSync(["wasm-bindgen", "--version"], {
    stdout: "pipe",
    stderr: "pipe",
  });
  if (bindgen.exitCode !== 0) {
    throw new Error(
      "wasm-bindgen CLI not found. Install it with: cargo install wasm-bindgen-cli --version <version>",
    );
  }
  const cliVersion = bindgen.stdout.toString().trim().replace(/^wasm-bindgen\s+/, "");
  const lockedVersion = readLockedWasmBindgenVersion();
  if (lockedVersion && cliVersion !== lockedVersion) {
    throw new Error(
      `wasm-bindgen CLI version (${cliVersion}) does not match Cargo.lock (${lockedVersion}). Install the matching CLI: cargo install wasm-bindgen-cli --version ${lockedVersion} --locked`,
    );
  }
}

function formatBytes(bytes: number): string {
  if (bytes >= 1024 * 1024) {
    return `${(bytes / (1024 * 1024)).toFixed(2)} MiB (${bytes.toLocaleString()} bytes)`;
  }
  return `${(bytes / 1024).toFixed(1)} KiB (${bytes.toLocaleString()} bytes)`;
}

function buildBundle(opts: CliOptions): void {
  checkTools();

  const cargoArgs = [
    "cargo",
    "build",
    "--manifest-path",
    path.join(HEXU_UI_DIR, "Cargo.toml"),
    "--example",
    "hexu_ui_web",
    "--target",
    "wasm32-unknown-unknown",
    "--locked",
  ];
  if (opts.release) {
    cargoArgs.push("--profile", "wasm-release");
  }
  console.log("[hexu-ui-web] Compiling full desktop hexu-ui for wasm32-unknown-unknown...");
  runOrThrow(cargoArgs, REPO_ROOT);

  const profileDir = opts.release ? "wasm-release" : "debug";
  const targetDir = process.env.CARGO_TARGET_DIR
    ? path.resolve(process.env.CARGO_TARGET_DIR)
    : path.join(HEXU_UI_DIR, "target");
  const wasmInput = path.join(targetDir, "wasm32-unknown-unknown", profileDir, "examples", "hexu_ui_web.wasm");
  if (!existsSync(wasmInput)) {
    throw new Error(`Expected compiled WASM file not found: ${wasmInput}`);
  }

  mkdirSync(opts.outDir, { recursive: true });
  console.log(`[hexu-ui-web] Running wasm-bindgen -> ${opts.outDir}`);
  runOrThrow(
    [
      "wasm-bindgen",
      "--target",
      "web",
      "--out-dir",
      opts.outDir,
      "--out-name",
      "hexu_ui_web",
      "--no-typescript",
      wasmInput,
    ],
    REPO_ROOT,
  );

  const wasmOut = path.join(opts.outDir, "hexu_ui_web_bg.wasm");
  if (opts.release && opts.optimize && Bun.which("wasm-opt")) {
    console.log("[hexu-ui-web] Running wasm-opt -Oz...");
    runOrThrow(
      [
        "wasm-opt",
        "-Oz",
        "--strip-debug",
        "--strip-producers",
        "--enable-bulk-memory",
        "--enable-nontrapping-float-to-int",
        "--enable-sign-ext",
        wasmOut,
        "-o",
        wasmOut,
      ],
      REPO_ROOT,
    );
  }

  copyFileSync(path.join(WEB_DIR, "index.html"), path.join(opts.outDir, "index.html"));

  const rawBytes = readFileSync(wasmOut);
  const gzippedBytes = Bun.gzipSync(rawBytes, { level: 9 });
  console.log(`[hexu-ui-web] Bundle ready in ${opts.outDir}`);
  console.log(`[hexu-ui-web]   hexu_ui_web_bg.wasm raw:     ${formatBytes(rawBytes.byteLength)}`);
  console.log(`[hexu-ui-web]   hexu_ui_web_bg.wasm gzipped: ${formatBytes(gzippedBytes.byteLength)}`);
}

const MIME_TYPES: Record<string, string> = {
  ".html": "text/html; charset=utf-8",
  ".js": "application/javascript; charset=utf-8",
  ".mjs": "application/javascript; charset=utf-8",
  ".wasm": "application/wasm",
  ".css": "text/css; charset=utf-8",
  ".json": "application/json; charset=utf-8",
  ".png": "image/png",
  ".svg": "image/svg+xml",
  ".ico": "image/x-icon",
};

function toDaemonWsUrl(daemonUrl: string, reqUrl: URL): string {
  const target = new URL(daemonUrl);
  target.protocol = target.protocol === "https:" || target.protocol === "wss:" ? "wss:" : "ws:";
  target.pathname = reqUrl.pathname;
  target.search = reqUrl.search;
  return target.toString();
}

function safeCloseCode(code?: number): number {
  if (typeof code !== "number" || !Number.isInteger(code)) {
    return 1000;
  }
  if (code === 1000 || (code >= 3000 && code <= 4999)) {
    return code;
  }
  if (code >= 1001 && code <= 1014 && code !== 1004 && code !== 1005 && code !== 1006) {
    return code;
  }
  return 1000;
}

interface ProxySocketData {
  upstreamUrl: string;
  upstream?: WebSocket;
  pending: Array<string | Uint8Array>;
}

function serveBundle(opts: CliOptions): void {
  const rootDir = path.resolve(opts.outDir);
  if (!existsSync(path.join(rootDir, "index.html"))) {
    throw new Error(`No built bundle found in ${rootDir}. Run without --skip-build first.`);
  }

  const server = Bun.serve<ProxySocketData>({
    hostname: opts.host,
    port: opts.port,
    fetch(req, srv) {
      const reqUrl = new URL(req.url);
      if (reqUrl.pathname === "/ws" && req.headers.get("upgrade")?.toLowerCase() === "websocket") {
        const upstreamUrl = toDaemonWsUrl(opts.daemonUrl, reqUrl);
        const upgraded = srv.upgrade(req, {
          data: { upstreamUrl, pending: [] },
        });
        if (upgraded) {
          return undefined;
        }
        return new Response("WebSocket upgrade failed", { status: 400 });
      }

      let decodedPathname: string;
      try {
        decodedPathname = decodeURIComponent(reqUrl.pathname);
      } catch {
        return new Response("Bad Request", { status: 400 });
      }
      const relPath = decodedPathname === "/" ? "index.html" : decodedPathname.replace(/^\/+/, "");
      const candidate = path.resolve(rootDir, relPath);
      if (!candidate.startsWith(rootDir + path.sep) && candidate !== rootDir) {
        return new Response("Forbidden", { status: 403 });
      }
      if (!existsSync(candidate) || !statSync(candidate).isFile()) {
        return new Response("Not Found", { status: 404 });
      }
      const ext = path.extname(candidate).toLowerCase();
      const contentType = MIME_TYPES[ext] ?? "application/octet-stream";
      return new Response(Bun.file(candidate), {
        headers: {
          "Content-Type": contentType,
          "Cache-Control": "no-cache",
        },
      });
    },
    websocket: {
      open(ws) {
        const upstream = new WebSocket(ws.data.upstreamUrl);
        upstream.binaryType = "arraybuffer";
        ws.data.upstream = upstream;

        upstream.addEventListener("open", () => {
          for (const queued of ws.data.pending) {
            upstream.send(queued);
          }
          ws.data.pending = [];
        });
        upstream.addEventListener("message", (event) => {
          if (typeof event.data === "string") {
            ws.sendText(event.data);
          } else if (event.data instanceof ArrayBuffer) {
            ws.sendBinary(new Uint8Array(event.data));
          }
        });
        upstream.addEventListener("close", (event) => {
          ws.close(safeCloseCode(event.code), event.reason || "");
        });
        upstream.addEventListener("error", () => {
          ws.close(1011, "Hexu server connection failed");
        });
      },
      message(ws, message) {
        const upstream = ws.data.upstream;
        if (!upstream) return;
        const payload = typeof message === "string" ? message : new Uint8Array(message);
        if (upstream.readyState === WebSocket.OPEN) {
          upstream.send(payload);
        } else if (upstream.readyState === WebSocket.CONNECTING) {
          ws.data.pending.push(payload);
        }
      },
      close(ws, code, reason) {
        const upstream = ws.data.upstream;
        if (upstream && upstream.readyState <= WebSocket.OPEN) {
          upstream.close(safeCloseCode(code), reason || "");
        }
      },
    },
  });

  console.log(`[hexu-ui-web] Serving http://${opts.host}:${server.port}/`);
  console.log(`[hexu-ui-web] Interactive demo: http://${opts.host}:${server.port}/?demo`);
  console.log(`[hexu-ui-web] Proxying /ws -> ${opts.daemonUrl.replace(/\/$/, "")}/ws`);
}

const options = parseArgs(process.argv.slice(2));
if (!options.skipBuild) {
  buildBundle(options);
}
if (options.serve) {
  serveBundle(options);
}

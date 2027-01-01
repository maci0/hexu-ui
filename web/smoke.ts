import assert from "node:assert/strict";
import path from "node:path";

const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ?? "playwright");
const { exportPublicKey, generateKeyPair, openDaemonSecureChannel } =
  await import(process.env.HEXU_RELAY_MODULE ?? "@getpaseo/relay/e2ee");

export async function smoke(buildScript = path.join(import.meta.dir, "build.ts")) {
  const workspace = {
    id: "smoke-workspace", projectId: "smoke-project", projectDisplayName: "Browser smoke",
    projectRootPath: "/workspace/smoke", workspaceDirectory: "/workspace/smoke",
    projectKind: "directory", workspaceKind: "directory", name: "Browser smoke", status: "active",
  };
  const agent = {
    id: "smoke-agent", workspaceId: workspace.id, cwd: workspace.workspaceDirectory,
    title: "Browser smoke agent", status: "idle", provider: "test",
  };
  type Reply = (value: object) => void;
  const requests = new Map<string, { reply: Reply; requestId: string }>();
  const protocolErrors: string[] = [];
  const keyPair = generateKeyPair();
  const aliasPlugin = process.env.HEXU_ALIAS_PLUGIN;
  let aliasEnabled = false;
  let aliases: Record<string, string> = {};
  let aliasRevision = "revision-1";
  let expanded = false;
  const receive = (reply: Reply, frame: string | ArrayBuffer) => {
    try {
      assert.equal(typeof frame, "string");
      const root = JSON.parse(frame as string);
      if (root.type === "hello") {
        assert.equal(root.protocolVersion, 1);
        assert.equal(root.clientType, "browser");
        assert.ok(root.clientId);
        reply({
          type: "session",
          message: { type: "status", payload: { status: "server_info", serverId: "srv_smoke" } },
        });
        return;
      }
      assert.equal(root.type, "session");
      const message = root.message;
      assert.ok(message.type);
      const respond = (type: string, payload: object) => reply({
        type: "session", message: { type, payload: { requestId: message.requestId, ...payload } },
      });
      if (message.type === "plugin.list.request") {
        respond("plugin.list.response", {
          plugins: aliasEnabled ? [{ id: "alias", name: "Alias", enabled: true, status: "running" }] : [],
        });
      }
      if (aliasEnabled && message.type === "plugin.rpc.invoke.request" && message.pluginId === "alias") {
        if (message.method === "settings.aliases.write") {
          assert.equal(message.input.revision, aliasRevision);
          assert.equal(message.input.values.aliases.webcheck, "A prompt from browser Wasm");
          aliases = message.input.values.aliases;
          aliasRevision = "revision-2";
        } else {
          assert.equal(message.method, "settings.aliases.read");
        }
        respond("plugin.rpc.invoke.response", {
          output: { status: "ok", revision: aliasRevision, values: { aliases } },
        });
      }
      if (aliasEnabled && message.type === "send_agent_message_request") {
        assert.equal(message.agentId, agent.id);
        assert.equal(message.text, "A prompt from browser Wasm");
        expanded = true;
        respond("send_agent_message_response", { accepted: true });
      }
      if (["fetch_agents_request", "fetch_workspaces_request", "get_providers_snapshot_request"].includes(message.type)) {
        assert.ok(message.requestId);
        requests.set(message.type, { reply, requestId: message.requestId });
      }
    } catch (error) {
      protocolErrors.push(String(error));
    }
  };

  type Transport = import("@getpaseo/relay/e2ee").Transport;
  const daemon = Bun.serve<{ relay: boolean; transport?: Transport }>({
    hostname: "127.0.0.1",
    port: 0,
    fetch(req, server) {
      const url = new URL(req.url);
      assert.equal(url.pathname, "/ws");
      const relay = url.searchParams.get("role") === "client";
      if (relay) {
        assert.equal(url.searchParams.get("serverId"), "srv_smoke");
        assert.equal(url.searchParams.has("key"), false);
      }
      if (server.upgrade(req, { data: { relay } })) return;
      return new Response("Expected a WebSocket", { status: 400 });
    },
    websocket: {
      open(socket) {
        if (!socket.data.relay) return;
        const transport: Transport = {
          send(data) { socket.send(data); },
          close(code, reason) { socket.close(code, reason); },
          onmessage: null,
          onclose: null,
          onerror: null,
        };
        socket.data.transport = transport;
        const channel = openDaemonSecureChannel(transport, {
          daemonKeyPair: keyPair,
          minimumMode: "protected",
          events: {
            onmessage(frame: string | ArrayBuffer) {
              receive((value) => {
                void channel.then((ready: Awaited<ReturnType<typeof openDaemonSecureChannel>>) =>
                  ready.send(JSON.stringify(value))).catch((error: Error) => protocolErrors.push(error.message));
              }, frame);
            },
            onerror(error: Error) { protocolErrors.push(error.message); },
          },
        });
        void channel.catch((error: Error) => {
          protocolErrors.push(error.message);
          socket.close(1011, "Protected channel failed");
        });
      },
      message(socket, frame) {
        if (!socket.data.relay) {
          receive((value) => socket.send(JSON.stringify(value)), frame.toString());
          return;
        }
        const data = typeof frame === "string" ? frame : Uint8Array.from(frame).buffer;
        socket.data.transport?.onmessage?.({ data, isBinary: typeof frame !== "string" });
      },
      close(socket, code, reason) {
        socket.data.transport?.onclose?.(code, reason);
      },
    },
  });

  const child = Bun.spawn([
    process.execPath, buildScript, "--serve", "--skip-build", "--port", "0",
    "--daemon", `http://127.0.0.1:${daemon.port}`,
    ...(aliasPlugin ? ["--wasm-plugin", aliasPlugin] : []),
  ], { stdout: "pipe", stderr: "inherit" });
  let browser;
  try {
    const { value } = await child.stdout.getReader().read();
    const address = new TextDecoder().decode(value).match(/Serving (http:\/\/127\.0\.0\.1:\d+\/)/)?.[1];
    assert.ok(address, "The bundle server did not report a ready URL");
    browser = await chromium.launch({
      channel: "chromium",
      // SwiftShader's Vulkan compositor needs a display to present WebGPU
      // frames in Linux Chromium. CI supplies an off-screen X server.
      headless: false,
      args: [
        "--enable-unsafe-webgpu", "--enable-unsafe-swiftshader",
        "--use-gl=angle", "--use-angle=swiftshader", "--use-webgpu-adapter=swiftshader",
        "--enable-features=Vulkan", "--use-vulkan=swiftshader", "--disable-vulkan-surface",
      ],
    });
    await checkStartupRecovery(browser, address);
    const relay = `relay://127.0.0.1:${daemon.port}/srv_smoke?key=${encodeURIComponent(exportPublicKey(keyPair.publicKey))}`;
    const cases = [
      { name: "auto", query: "?demo", backend: "WebGL2" },
      { name: "WebGL2", query: "?renderer=webgl2&demo", backend: "WebGL2" },
      { name: "WebGPU", query: "?renderer=webgpu&theme=liquid-glass&demo", backend: "WebGPU" },
      { name: "auto fallback", query: "?demo", backend: "WebGPU", noWebGl: true },
      { name: "WebGPU unavailable", query: "?renderer=webgpu&demo", backend: "WebGL2", noWebGpu: true },
      { name: "WebGPU adapter fallback", query: "?renderer=webgpu&demo", backend: "WebGL2", noAdapter: true },
      { name: "live /ws", query: "?renderer=webgl2", backend: "WebGL2", live: true },
      { name: "protected relay", query: "?url=" + encodeURIComponent(relay), backend: "WebGL2", live: true, relay: true },
      { name: "Alias Wasm", query: "?renderer=webgl2", backend: "WebGL2", live: true, alias: true },
    ].filter((test) => !test.alias || aliasPlugin);
    for (const test of cases) {
      requests.clear();
      aliasEnabled = Boolean(test.alias);
      const page = await browser.newPage({ viewport: { width: 1100, height: 750 }, deviceScaleFactor: 1 });
      const errors: string[] = [];
      await page.addInitScript(() => {
        Error.stackTraceLimit = 40;
        const prototype = globalThis.GPUAdapter?.prototype;
        if (prototype) {
          const requestDevice = prototype.requestDevice;
          prototype.requestDevice = async function (...args) {
            const device = await requestDevice.apply(this, args);
            device.addEventListener("uncapturederror", (event) => console.error(event.error.message));
            return device;
          };
        }
      });
      page.on("pageerror", (error: Error) => errors.push(error.message));
      page.on("console", (message: { type(): string; text(): string }) => {
        if (message.type() === "error" || /panicked|uncaptured.*error|validation error|error while parsing wgsl/i.test(message.text())) {
          errors.push(message.text());
        }
      });
      page.on("websocket", (socket: { on(event: string, cb: (error: string) => void): void }) => {
        socket.on("socketerror", (error) => errors.push(error));
      });
      if (test.noWebGpu) {
        await page.addInitScript(() => Object.defineProperty(navigator, "gpu", { value: undefined }));
      }
      if (test.noAdapter) {
        await page.addInitScript(() => {
          GPU.prototype.requestAdapter = async () => null;
        });
      }
      if (test.noWebGl) {
        await page.addInitScript(() => {
          const original = HTMLCanvasElement.prototype.getContext;
          HTMLCanvasElement.prototype.getContext = function (kind: string, ...args: unknown[]) {
            if (kind === "webgl2" || kind === "webgl") return null;
            return Reflect.apply(original, this, [kind, ...args]);
          } as typeof original;
        });
      }
      try {
        await page.goto(address + test.query);
        await page.waitForSelector("#hexu-ui-boot[hidden], #hexu-ui-boot-actions:not([hidden])", {
          state: "attached", timeout: 60_000,
        });
        assert.equal(await page.locator("#hexu-ui-boot").getAttribute("hidden"), "");
        const canvas = page.locator("#hexu_ui_canvas");
        assert.equal(await canvas.getAttribute("data-renderer"), test.backend);
        assert.ok(await canvas.evaluate((element: HTMLCanvasElement) => element.width > 0 && element.height > 0));
        await waitFor(async () => (await pixels(page)).variance > 100, "canvas draws non-blank pixels");
        if (test.live) {
          await waitFor(() => requests.size === 3, "daemon receives all bootstrap requests");
          for (const [kind, entries] of [
            ["fetch_workspaces", [workspace]], ["fetch_agents", [{ agent }]], ["get_providers_snapshot", []],
          ] as const) {
            const { reply, requestId } = requests.get(kind + "_request")!;
            const before = entries.length ? (await pixels(page)).signature : "";
            reply({
              type: "session", message: { type: kind + "_response", payload: { entries, requestId } },
            });
            if (entries.length) {
              await waitFor(async () => (await pixels(page)).signature !== before, kind + " changes the sidebar");
            }
          }
        }
        if (test.alias) {
          await page.waitForTimeout(1000);
          await page.mouse.click(460, 644);
          await page.keyboard.insertText("/alias add webcheck A prompt from browser Wasm");
          await page.keyboard.press("Enter");
          await waitFor(() => aliasRevision === "revision-2", "the Wasm guest writes the new alias");
          await page.waitForTimeout(500);
          await page.mouse.click(460, 644);
          await page.keyboard.insertText("/webcheck");
          await page.keyboard.press("Enter");
          await waitFor(() => expanded, "the Wasm command sends the expanded prompt");
        }
        if (test.relay) {
          assert.equal(new URL(page.url()).searchParams.has("url"), false);
        }
        assert.deepEqual(protocolErrors, []);
        assert.deepEqual(errors, []);
        console.log(`${test.name}: ${test.backend}, canvas rendered with no browser errors`);
      } catch (error) {
        throw new Error(`${test.name}: ${await page.locator("#hexu-ui-boot-error").textContent()}\n${errors.join("\n")}`, { cause: error });
      } finally {
        await page.close();
      }
    }
  } finally {
    await browser?.close();
    child.kill();
    await child.exited;
    daemon.stop(true);
  }
}

async function checkStartupRecovery(browser: import("playwright").Browser, address: string) {
  const page = await browser.newPage({ colorScheme: "dark", viewport: { width: 320, height: 480 } });
  try {
    const inventory = "**/wasm-plugins.json";
    await page.route(inventory, (route) => route.fulfill({ status: 503 }));
    await page.goto(address + "?renderer=webgl2&demo");
    const reload = page.getByRole("button", { name: "Reload page" });
    await reload.waitFor({ timeout: 60_000 });
    const failure = page.getByRole("status");
    assert.equal(await failure.textContent(), "Hexu could not start in this browser.");
    const detail = page.getByText("Could not read the browser plugin inventory.");
    assert.equal(await detail.isVisible(), false);
    await page.keyboard.press("Tab");
    assert.equal(await reload.evaluate((button) => button === document.activeElement), true);
    await page.keyboard.press("Tab");
    await page.keyboard.press("Enter");
    assert.equal(await detail.isVisible(), true);

    await page.unroute(inventory);
    await reload.click();
    await page.locator('#hexu_ui_canvas[data-renderer="WebGL2"]').waitFor({ timeout: 60_000 });
    assert.equal(await failure.isVisible(), false);
    assert.equal(await page.locator("#hexu-ui-stage").getAttribute("inert"), null);
    console.log("Startup failure: technical details and keyboard navigation work, and reload recovers");
  } finally {
    await page.close();
  }
}

async function waitFor(predicate: () => boolean | Promise<boolean>, description: string) {
  const deadline = Date.now() + 15_000;
  while (Date.now() < deadline) {
    if (await predicate()) return;
    await Bun.sleep(100);
  }
  throw new Error(`Timed out waiting for ${description}`);
}

// Read composited pixels through a separate 2D canvas. This also works with
// WebGL's default framebuffer clearing and WebGPU swap-chain presentation.
async function pixels(page: import("playwright").Page) {
  const screenshot = await page.screenshot({ clip: { x: 0, y: 64, width: 200, height: 440 } });
  return page.evaluate(async (base64) => {
    const image = new Image();
    image.src = `data:image/png;base64,${base64}`;
    await image.decode();
    const buffer = document.createElement("canvas");
    buffer.width = image.width;
    buffer.height = image.height;
    const ctx = buffer.getContext("2d")!;
    ctx.drawImage(image, 0, 0);
    const { data } = ctx.getImageData(0, 0, buffer.width, buffer.height);
    let variance = 0;
    let hash = 0;
    for (let i = 0; i < data.length; i += 4) {
      const color = (data[i] << 16) | (data[i + 1] << 8) | data[i + 2];
      if (color !== ((data[0] << 16) | (data[1] << 8) | data[2])) variance++;
      hash = (Math.imul(hash, 31) + color) | 0;
    }
    return { variance, signature: String(hash) };
  }, screenshot.toString("base64"));
}

if (import.meta.main) await smoke();

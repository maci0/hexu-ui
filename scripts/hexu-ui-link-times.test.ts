import { expect, test } from "bun:test";
import { linkerMs, warmBinary } from "./hexu-ui-link-times.ts";

test("reads one native link in milliseconds without double counting nested or total spans", () => {
  const link = { name: "ExecuteLinker", dur: 123456 };
  expect(linkerMs({ traceEvents: [link, { name: "Link", dur: 99000 }, { ...link, name: "Total ExecuteLinker" }] })).toBe(123.456);
  expect(() => linkerMs({ traceEvents: [link, link] })).toThrow();
  expect(() => linkerMs({ traceEvents: [] })).toThrow();
});

test("excludes cold builds and cache hits without a fresh binary link", () => {
  const artifact = (name: string, kind: string, fresh: boolean) =>
    JSON.stringify({ reason: "compiler-artifact", target: { name, kind: [kind] }, fresh }) + "\n";
  const binary = artifact("hexu-ui", "bin", false);
  expect(warmBinary(artifact("hexu_ui", "lib", true) + binary)).toBe(true);
  expect(warmBinary(artifact("hexu_ui", "lib", false) + binary)).toBe(false);
  expect(warmBinary(artifact("hexu-ui", "bin", true))).toBe(false);
});

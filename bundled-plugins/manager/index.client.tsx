import type { PluginClientContext } from "@getpaseo/plugin/client";

/**
 * hexu-ui renders the pinned Manager chat natively at the top of the left sidebar.
 * This lightweight client entry keeps plugin hosts that inspect client modules loading cleanly.
 */
export default function contribute(_client: PluginClientContext): () => void {
  return () => {};
}

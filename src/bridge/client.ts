import { Channel } from "@tauri-apps/api/core";

import { commands, type AppStateView, type Envelope } from "../bindings";

export type { AppStateView, Envelope };

/** Load the full app state. A reload calls this again and loses no batch. */
export function loadAppState(): Promise<AppStateView> {
  return commands.getAppState();
}

/** Make one Tauri Channel that forwards every envelope to the handler. */
export function makeEventChannel(
  onEvent: (event: Envelope) => void,
): Channel<Envelope> {
  const channel = new Channel<Envelope>();
  channel.onmessage = onEvent;
  return channel;
}

/**
 * Reattach to whatever runs now. Each attach call replays the latest
 * event of each stage, then streams live events on the new Channel.
 * Returns the running attempt IDs it attached to.
 */
export async function attachAll(
  onEvent: (event: Envelope) => void,
): Promise<number[]> {
  const attempts: number[] = [];
  const batch = await commands.attachBatch(makeEventChannel(onEvent));
  if (batch !== null) {
    attempts.push(batch);
  }
  const scan = await commands.attachScan(makeEventChannel(onEvent));
  if (scan !== null) {
    attempts.push(scan);
  }
  const cuda = await commands.attachCudaDownload(makeEventChannel(onEvent));
  if (cuda !== null) {
    attempts.push(cuda);
  }
  return attempts;
}

export { commands };

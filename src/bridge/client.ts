import { Channel } from "@tauri-apps/api/core";

import {
  commands,
  type AppStateView_Serialize,
  type Envelope_Serialize,
} from "../bindings";

export type { AppStateView_Serialize, Envelope_Serialize };

/** Load the full app state. A reload calls this again and loses no batch. */
export function loadAppState(): Promise<AppStateView_Serialize> {
  return commands.getAppState();
}

/** Make one Tauri Channel that forwards every envelope to the handler. */
export function makeEventChannel(
  onEvent: (event: Envelope_Serialize) => void,
): Channel<Envelope_Serialize> {
  const channel = new Channel<Envelope_Serialize>();
  channel.onmessage = onEvent;
  return channel;
}

/**
 * Reattach to whatever runs now. Each attach call replays the latest
 * event of each stage, then streams live events on the new Channel.
 * Returns the running attempt IDs it attached to.
 */
export async function attachAll(
  onEvent: (event: Envelope_Serialize) => void,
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

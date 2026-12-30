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

export { commands };

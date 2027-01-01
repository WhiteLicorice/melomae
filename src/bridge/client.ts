// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
import { Channel } from "@tauri-apps/api/core";

import {
  commands,
  type AppStateView,
  type CompareEvent,
  type Envelope,
} from "../bindings";
import type { CompareSpectrogram } from "../screens/compare/spectrogram";

export type { AppStateView, CompareEvent, CompareSpectrogram, Envelope };

/** Load the full app state. A reload calls this again and loses no batch. */
export function loadAppState(): Promise<AppStateView> {
  return commands.getAppState();
}

/** Load spectrogram bytes for the open compare session. */
export function fetchCompareSpectrogram(): Promise<CompareSpectrogram> {
  return commands.getCompareSpectrogram();
}

/** Make one Tauri Channel that forwards every envelope to the handler. */
export function makeEventChannel(
  onEvent: (event: Envelope) => void,
): Channel<Envelope> {
  const channel = new Channel<Envelope>();
  channel.onmessage = onEvent;
  return channel;
}

/** Make one Tauri Channel that forwards every compare event to the handler. */
export function makeCompareChannel(
  onEvent: (event: CompareEvent) => void,
): Channel<CompareEvent> {
  const channel = new Channel<CompareEvent>();
  channel.onmessage = onEvent;
  return channel;
}

export { commands };

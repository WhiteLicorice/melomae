// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
/**
 * Whether the page runs on Windows. The first-run path preview uses the
 * separator of this system. The webview reports its platform in
 * `navigator.platform` on Windows and Linux, and jsdom reports it only in the
 * user agent.
 */
export function isWindowsPlatform(): boolean {
  const platform = navigator.platform || navigator.userAgent;
  return /win/i.test(platform);
}

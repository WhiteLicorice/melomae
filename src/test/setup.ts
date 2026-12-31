// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
import "@testing-library/jest-dom/vitest";

// Match index.html so document-level axe rules see the real page language and title.
document.documentElement.lang = "en";
document.title = "Melomae";

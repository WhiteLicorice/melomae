// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
import "@testing-library/jest-dom/vitest";
import { configure } from "@testing-library/react";

// The default wait of 1 s is too short on a busy machine. Stay below the test limit in vitest.config.ts.
configure({ asyncUtilTimeout: 4000 });

// Match index.html so document-level axe rules see the real page language and title.
document.documentElement.lang = "en";
document.title = "Melomae";

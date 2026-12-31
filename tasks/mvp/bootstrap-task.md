# Bootstrap handoff

**Status:** DONE
**Assigned to:** Owner

The owner supplies these inputs. Agents give current instructions through the human-input protocol in `tasks/README.md`. Agents do not perform these actions.

| # | Input | Needed by | Why |
| --- | --- | --- | --- |
| 1 | A MusicBrainz User-Agent contact: a project URL or an email address | Withdrawn on 2026-10-10 | Melomae no longer calls MusicBrainz (SRS §5.6). |
| 2 | A public GitHub repository and its remote | 00 (the CI runs), 27, 28 | The CI workflow runs the Linux build. The release assets need a home. |
| 3 | Confirm the app identifier. The proposal is `io.github.whitelicorice.melomae`. | 27 | Tauri keys the app data directory on the identifier. A change after the first release moves user data. |
| 4 | Decided on 2026-12-31: code signing comes later. The first Windows release ships unsigned, with a published SHA-256 checksum and docs that name the Windows warning. | 27 | An unsigned installer shows a SmartScreen warning. A certificate costs money and needs a secret store. |
| 5 | Acceptance of the YouTube Terms of Service and copyright risk for a public FOSS release | Withdrawn on 2026-10-10 | Melomae no longer downloads audio (SRS §1.5). |
| 6 | A name-conflict check for "Melomae" | 29 | A conflicting trademark forces a rename after release. |

## Completion evidence

For each item, record the non-secret evidence here: the repository URL, the confirmed identifier, the signing decision, and the name-check result with its date. Never record a secret in this file.

Signing decision (item 4), recorded on 2026-12-31. Code signing comes later. The first Windows release ships unsigned. The release publishes a SHA-256 checksum for the installer. The release docs tell the user about the Windows warning for an unsigned installer.

Repository (item 2): https://github.com/WhiteLicorice/melomae, public.

App identifier (item 3), confirmed by the owner on 2026-12-31: `io.github.whitelicorice.melomae`.

Name check (item 6), stated by the owner on 2026-12-31: the name is unique. A Google search shows only this repository. The owner did this check before the owner chose the name. No trademark database search is recorded.

# 75 — Publish the first release

**Status:** TODO
**Phase:** 5 — Packaging and release
**Depends on:** 29
**SRS:** §2, §3
**Stack:** §J
**Assigned to:** Agent
**Started:** —
**Outcome:** —

## Goal

Put the installer on GitHub Releases, and make each document true from that minute.

## Blocking inputs

- The Linux packages (task 28) are part of this release. The owner decided on 2026-12-31 that only a genuine blocker leaves them out.
- The owner approves the publication. The report of the finished release candidate comes first.

## Scope

1. Build the packages from the tagged commit. Run `tools/check_installer.py` and `tools/check_no_nvidia.py` on each one.
2. Upload each package with its SHA-256 file to a draft release. Download both again and compare the checksum.
3. Remove the line "No release is published yet." from `INSTALLING.md`. The owner already changed the opening line of the README steps.
4. Search `README.md`, `INSTALLING.md`, `FEATURES.md`, and `web/` for other text that says the same. Name only the systems that have a package in this release.
5. Check that each file name in the steps matches the file on the release page.
6. Publish the release after the owner approves it. Push the document change directly after that.
7. Deploy the site with `gh workflow run deploy-web.yml --ref master`. Check the download link on the live page.
8. Follow the README steps from the public page.

## Out of scope

- Code signing. It comes later (bootstrap item 4).

## Test-first plan

The checks are manual. Before step 3, run the search of step 4 and record each hit. After step 3, the same search finds nothing.

## Acceptance criteria

- [ ] The release page holds each package and its checksum, and the checksums match after a download.
- [ ] No document says that the release is not out.
- [ ] `README.md` and `INSTALLING.md` name only systems and files that the release has.
- [ ] A person followed the README steps from the public page to a restored song.

## Verify

```powershell
git grep -n -i -E "isn't out yet|no release is published" -- README.md INSTALLING.md FEATURES.md web
python tasks/validate_board.py
```

The first command prints nothing.

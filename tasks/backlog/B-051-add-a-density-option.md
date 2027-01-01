# B-051 — Add a density option

**Status:** TODO
**Severity:** Future-deferred non-MVP
**Depends on:** 19

## Impact

The app has one table density. A user who wants larger rows has no setting for it. The theme part of this ticket is done in task 78.

## Why this does not block MVP

The tokens pass the contrast check in both themes, and one density is enough to restore a library. Task 78 adds the Theme choice in Settings.

## Expected behavior

Settings has a Density row in the Appearance group: Compact and Comfortable. The app stores the value. `tasks/ux/interface-proposal.md` section 3.6 holds the proposal.

## Promotion condition

Promote this task when a user asks for a density setting.

## Acceptance criteria

- [ ] Each density value applies to the triage table, the queue, and the history table.
- [ ] The density choice survives a restart.
- [ ] The contrast test of task 39 passes for each density.

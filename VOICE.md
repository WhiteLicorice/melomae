# Melomae Voice

This file governs wording only. `PRODUCT.md` and `docs/melomae-srs.md` decide what is true. `DESIGN.md` holds the visual contract. `VOICE.md` holds the wording rules. A friendlier line that changes a verdict, a privacy guarantee, a storage boundary, or a button's actual effect is wrong, and the line changes.

Status: in force from ticket 73 (2026-12-31).

## Voice

The public voice is a bard who plays inside your house. He shows the broken strings first. He says what you get. He does not apologise for the songs and he does not sell.

- Show first. A picture, a reading, or a label carries the meaning. A sentence explains only when the picture cannot.
- Say the gain plainly. "Brighter, fuller versions of the songs you already own." No hedge stands in front of it.
- Keep the approved words. "Your songs are missing strings", "Fix the ones missing notes", "Same names, same covers, same shelves", "Nothing leaves the house", and "New strings, tuned to the old song" stay as they are.
- Credit only "mélomane". No public text or picture uses a name, a character, or art from The Elder Scrolls.
- Second person on public surfaces. Short lines. One idea per line.
- Numbers ride beside claims. A verdict shows its measured cutoff. A speed claim shows its machine and its measure.

App screens do not take the bard voice. `PLAYBOOK.md` section "Screens" binds every screen: labels, status, and errors only. This file never adds a sentence to a screen.

## Kinds

Every surface has one kind. The kind sets the tone.

| Kind | Tone | Surfaces |
| --- | --- | --- |
| Public pitch | Bard. Visual first. Plain gains. | Landing page in `web/`, `README.md`, the narrative in `FEATURES.md` |
| App screens | No voice added. Labels, status, values, and errors only. | Every window in the app |
| Plain zone: errors and settings | Plain. What happened, then the next step. | Row reasons, failed job text, settings values, confirm dialogs |
| Plain zone: consent and legal | Plain and complete. No shortening. | The first-run caveat, the CUDA consent screen, the About attribution, licence text |

These rules settle a clash.

1. A plain zone beats the bard voice on its own surfaces.
2. A screen sentence needs a line in `PLAYBOOK.md` section "Screens" that allows it. Otherwise the sentence goes behind a `?` tooltip or it goes away.
3. When unsure, write plain.

## Samples

Each sample quotes a string from this repository. The file and line cite the source. Samples 2, 3, 5, and 6 come from `lane/screens`. Sample 1 comes from `master`. Sample 4 comes from `master`.

1. Screen subtitle (`master`, `src/App.tsx:8`)
   - Before: "Restore your music collection on your own machine."
   - After: Cut it. A subtitle under a title breaks the Screens rule. The title and the picture carry the meaning.

2. Verdict explanation, behind a `?` (`lane/screens`, `src/screens/restore/triageModel.ts:58`)
   - Before: "The file lost high frequencies. Melomae can add plausible detail."
   - After: "The top end is missing. Melomae adds new detail for it."

3. Verdict explanation, behind a `?` (`lane/screens`, `src/screens/restore/triageModel.ts:66`)
   - Before: "The file kept most of its high frequencies. Restoring adds generated detail that may not help."
   - After: "The top end is mostly there. Restoring adds detail that may not help."

4. Command line description (`master`, `crates/melomae-cli/src/main.rs:18`)
   - Before: "Restore audio with Apollo, headless."
   - After: "Restore audio with Apollo from the command line."

5. First-run caveat (plain zone: consent and legal, `lane/screens`, `src/screens/FirstRunScreen.tsx:630`)
   - Before: "Melomae generates plausible high frequencies from patterns in its training data. It does not restore lost original data, so the result is an approximation."
   - After: Keep both sentences. The SRS requires this text. Plain zone copy stays complete.

6. Row reason summary (plain zone: errors, `lane/screens`, `src/screens/restore/triageModel.ts:126`)
   - Before: "Cannot open file"
   - After: Keep it. The full reason sits behind "Details". An error states what happened and the next step in short words.

## House Rules

- The words "lossless", "original quality", "recovered", and "AI" never describe the output. The label "Already full bandwidth" replaces the first word.
- The label "Generated detail" stays visible on every restored version. Its explanation goes behind a `?`.
- Verdicts are estimates. Copy that states a verdict says so near the verdict.
- No emoji, no em dash, and no decorative arrow in copy.
- Headings, buttons, and tabs use sentence case.
- An error message states what happened and the next step. Two short sentences at most.
- Legal and consent text stays plain and complete. Tone work never shortens it.

## Authority

When two documents disagree about a fact, the higher one wins.

1. `PRODUCT.md`
2. `docs/melomae-srs.md`
3. `DESIGN.md`
4. `VOICE.md`

`VOICE.md` governs how things are said. It never governs what is true.

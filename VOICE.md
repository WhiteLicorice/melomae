# Melomae Voice

This file governs wording only. `PRODUCT.md` and `docs/melomae-srs.md` decide what is true. `DESIGN.md` holds the visual contract. `VOICE.md` holds the wording rules. A friendlier line that changes a verdict, a privacy guarantee, a storage boundary, or a button's actual effect is wrong, and the line changes.

Status: in force from 2026-12-31.

## Voice

The public voice is a bard who plays inside your house. He shows the broken strings first. He says what you get. He does not apologise for the songs and he does not sell.

- Show first. A picture, a reading, or a label carries the meaning. A sentence explains only when the picture cannot.
- Say the gain plainly. "Melomae puts them back, in lossless FLAC." No hedge stands in front of it.
- Keep the approved words. "Your songs are missing strings", "Fix the ones missing notes", "Same names, same covers, same shelves", "Nothing leaves the house", and "New strings, tuned to the old song" stay as they are.
- Credit only "mélomane".
- Second person on public surfaces. Short lines. One idea per line.
- Numbers ride beside claims. A verdict shows its measured cutoff. A speed claim shows its machine and its measure.

App screens do not take the bard voice. `PLAYBOOK.md` section "Screens" binds every screen: labels, status, and errors only. This file never adds a sentence to a screen.

## Kinds

Every surface has one kind. The kind sets the tone.

| Kind | Tone | Surfaces |
| --- | --- | --- |
| Public pitch | Bard. Visual first. Plain gains. | Landing page in `web/`, `README.md` |
| Reference | Plain and short. No story. A busy reader finds one fact fast. | `FEATURES.md` |
| App screens | No voice added. Labels, status, values, and errors only. | Every window in the app |
| Plain zone: errors and settings | Plain. What happened, then the next step. | Row reasons, failed job text, settings values, confirm dialogs |
| Plain zone: consent and legal | Plain and complete. No shortening. | The first-run caveat, the CUDA consent screen, the About attribution, licence text |

These rules settle a clash.

1. A plain zone beats the bard voice on its own surfaces.
2. A screen sentence needs a line in `PLAYBOOK.md` section "Screens" that allows it. Otherwise the sentence goes behind a `?` tooltip or it goes away.
3. When unsure, write plain.

## Samples

Each sample quotes a string from this repository. The file cites the source.

1. Pitch headline (public pitch), `web/index.html`
   - Before: "Nobody can bring back what an MP3 threw away. Melomae strings a likeness in its place."
   - After: "Melomae puts them back, in lossless FLAC."
   - The first version hedges. It explains a loss first and promises a likeness second. The second version says what the user gets.

2. Pitch section heading (public pitch), `web/index.html`
   - Before: "Find the quiet ones. Give it a folder. It checks every song."
   - After: "Fix the ones missing notes"
   - The first version gives instructions. The second version shows the broken strings and the fix in one line.

3. Verdict explanation, behind a `?` (`src/screens/restore/triageModel.ts`)
   - Before: "The file lost high frequencies. Melomae can add plausible detail."
   - After: "The top end is missing. Melomae adds new detail for it."

4. Verdict explanation, behind a `?` (`src/screens/restore/triageModel.ts`)
   - Before: "The file kept most of its high frequencies. Restoring adds generated detail that may not help."
   - After: "The top end is mostly there. Restoring adds detail that may not help."

5. Command line description (`crates/melomae-cli/src/main.rs`)
   - Before: "Restore audio with Apollo, headless."
   - After: "Restore audio with Apollo from the command line."

6. First-run caveat (plain zone: consent and legal, `src/screens/FirstRunScreen.tsx`)
   - Before: "Melomae generates plausible high frequencies from patterns in its training data. It does not restore lost original data, so the result is an approximation."
   - After: Keep both sentences. The SRS requires this text. Plain zone copy stays complete.

7. Row reason summary (plain zone: errors, `src/screens/restore/triageModel.ts`)
   - Before: "Cannot open file"
   - After: Keep it. The full reason sits behind "Details". An error states what happened and the next step in short words.

## House Rules

- "Lossless" describes the file: the format or the bitrate. It never describes the sound. Do not write "lossless quality" or "lossless sound".
- The words "original quality", "recovered", and "AI" never describe the output. The verdict label stays "Already full bandwidth".
- The label "Generated detail" stays visible on every restored version. Its explanation goes behind a `?`.
- Verdicts are estimates. The `?` text beside a verdict in the app says so.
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

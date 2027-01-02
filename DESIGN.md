---
name: Melomae
description: A quiet repair bench for a music library the user already owns.
colors:
  canvas-light: "#F4F1EC"
  canvas-dark: "#171614"
  surface-light: "#FBF9F6"
  surface-dark: "#201E1B"
  ink-light: "#1C1A17"
  ink-dark: "#F2EDE6"
  ink-muted-light: "#5E5A54"
  ink-muted-dark: "#B3ACA2"
  border-light: "#D8D2C8"
  border-dark: "#3A3732"
  control-edge-light: "#857D71"
  control-edge-dark: "#7C746A"
  accent-light: "#9A4708"
  accent-dark: "#E9A66B"
  accent-ink-light: "#FFFFFF"
  accent-ink-dark: "#171614"
  focus-light: "#7C3806"
  focus-dark: "#FFC598"
  progress-fill-light: "#4B4A1E"
  progress-fill-dark: "#E3DCAC"
  cutoff-light: "#0F6E7A"
  cutoff-dark: "#7FD6DE"
  ok-light: "#2F6B4F"
  ok-dark: "#7FB694"
  warn-light: "#8A5A00"
  warn-dark: "#D9A441"
  danger-light: "#A23B2A"
  danger-dark: "#E08374"
typography:
  headline:
    fontFamily: 'system-ui, "Segoe UI", Cantarell, Ubuntu, "Noto Sans", sans-serif'
    fontSize: "20px"
    fontWeight: 600
    lineHeight: "28px"
  title:
    fontFamily: 'system-ui, "Segoe UI", Cantarell, Ubuntu, "Noto Sans", sans-serif'
    fontSize: "15px"
    fontWeight: 600
    lineHeight: "22px"
  body:
    fontFamily: 'system-ui, "Segoe UI", Cantarell, Ubuntu, "Noto Sans", sans-serif'
    fontSize: "13px"
    fontWeight: 400
    lineHeight: "18px"
  label:
    fontFamily: 'system-ui, "Segoe UI", Cantarell, Ubuntu, "Noto Sans", sans-serif'
    fontSize: "11px"
    fontWeight: 600
    lineHeight: "16px"
    letterSpacing: "0.04em"
  mono:
    fontFamily: 'ui-monospace, "Cascadia Mono", Consolas, "Liberation Mono", "DejaVu Sans Mono", monospace'
    fontSize: "12px"
    fontWeight: 400
    lineHeight: "18px"
rounded:
  sm: "4px"
  md: "6px"
  pill: "999px"
spacing:
  "2xs": "4px"
  xs: "8px"
  sm: "12px"
  md: "16px"
  lg: "24px"
  xl: "32px"
  "2xl": "48px"
---

# Design System: Melomae

## Overview

**Creative North Star: "The Repair Bench"**

A repair bench holds the tool, the part, and the measurement where the
technician can see them at once. The bench is quiet, the light is even, and
nothing on it is decoration. Melomae takes that posture. The file list, the
measured cutoff, and the plain verdict carry the screen. The chrome stays out
of the way.

The palette is a warm neutral range with one ember accent, one instrument
teal, and one olive bronze progress fill. The accent marks the action the
user takes. The teal marks the measurement the app records. The bronze
marks the progress of a running job. No color fills a large area. Depth comes
from a tonal step and a 1 px edge, never from a shadow. The type is the
system font, so the app looks native on Windows and on Linux and needs no
font file.

The system must read as a local tool that measures audio. It must not read as
a streaming service, a media browser, or an "AI" product.

**Key Characteristics:**

- A warm neutral canvas, one accent, one measurement color, and one progress
  color.
- A measurement first, and a verdict in plain words after it.
- Flat surfaces with 1 px edges and no shadow.
- The system font, tabular numerals, and a mono face for technical strings.
- Short motion, and no transforms when the OS asks for less motion.

## Colors

The palette is warm and low in chroma, so the cutoff meter and the status
colors stay the only strong signals on the screen.

Each color token carries a light value and a dark value. The `-light` and
`-dark` suffixes name the two themes. The Settings Theme row offers System,
Light, and Dark. System is the default and follows the OS setting. The Rust
side calls Tauri `set_theme` for the choice, so the `prefers-color-scheme`
media query stays the single source of the dark tokens and the window title
bar follows it. High contrast of the OS wins over every choice.

### Primary

- **Warm Ember** (`accent`): the fill of the primary button, the text of a
  focused link, and the left marker of the selected row. It is the only
  saturated color on an action.
- **Ember Ink** (`accent-ink`): the label on a primary button. It is the only
  text color that may sit on `accent`.
- **Banked Ember** (`focus`): the focus ring. It is the accent taken one step
  deeper in the light theme and one step paler in the dark theme, so the ring
  stays visible on the canvas beside an accent-filled button.
- **Progress Fill** (`progress-fill`): the filled portion of a progress bar.
  It is a muted olive bronze. It differs from the accent, the teal, and the
  status colors. It reaches 3:1 against both the canvas and the surface in
  both themes. No color reaches 3:1 against the dark accent and the dark
  surface at the same time. The surface needs a luminance of at least
  0.1394. The accent allows a luminance of at most 0.1189. No luminance
  meets both bounds at the same time. The
  Components rule gives the fill a track and an edge instead. Lightness
  separates the fill from the accent by 1.43 in light and by 1.49 in dark.
  Hue never carries the state alone.

### Secondary

- **Instrument Teal** (`cutoff`): the cutoff marker, the measured scale, and
  the kHz value in a triage row. It belongs to the measurement and to nothing
  else. Do not use it for an action, because an action is not a measurement.

### Neutral

- **Warm Canvas** (`canvas`): the window background behind every surface.
- **Raised Surface** (`surface`): panels, table rows, fields, and dialogs.
- **Warm Ink** (`ink`): primary text.
- **Quiet Ink** (`ink-muted`): secondary text, the relative folder path under a
  file name, and the unit beside a value.
- **Divider** (`border`): a rule between rows, between table columns, and
  between a header and its content. It is a divider and nothing else.
- **Control Edge** (`control-edge`): the outline of an input, a select, a
  checkbox, a secondary button, a chip, and the progress track. It reaches
  3:1 against both the canvas and the surface.
- **Restored Green** (`ok`): a done job and a restored file.
- **Caution Amber** (`warn`): a low-benefit verdict, a skipped file, and a
  measurement that is still running.
- **Fault Rust** (`danger`): a failed job and an unreadable file.

### Named Rules

**The Edge Rule.** `border` divides content. `control-edge` outlines a control
and the progress track.
A divider is never the only edge of something a user can operate.

**The Word and Shape Rule.** No state is carried by color alone. Every verdict
and every result also has a word and a shape.

### Contrast pairs

| Pair | Foreground | Background | Minimum |
| --- | --- | --- | --- |
| Body text on canvas | ink | canvas | 4.5 |
| Body text on surface | ink | surface | 4.5 |
| Secondary text on canvas | ink-muted | canvas | 4.5 |
| Secondary text on surface | ink-muted | surface | 4.5 |
| Action text on canvas | accent | canvas | 4.5 |
| Action text on surface | accent | surface | 4.5 |
| Label on a primary button | accent-ink | accent | 4.5 |
| Cutoff text on canvas | cutoff | canvas | 4.5 |
| Cutoff text on surface | cutoff | surface | 4.5 |
| Done text on canvas | ok | canvas | 4.5 |
| Done text on surface | ok | surface | 4.5 |
| Caution text on canvas | warn | canvas | 4.5 |
| Caution text on surface | warn | surface | 4.5 |
| Failure text on canvas | danger | canvas | 4.5 |
| Failure text on surface | danger | surface | 4.5 |
| Control edge on canvas | control-edge | canvas | 3 |
| Control edge on surface | control-edge | surface | 3 |
| Focus ring on canvas | focus | canvas | 3 |
| Focus ring on surface | focus | surface | 3 |
| Progress fill on canvas | progress-fill | canvas | 3 |
| Progress fill on surface | progress-fill | surface | 3 |

This table is the contract. `tests/design.test.ts` reads the rows and the
frontmatter, computes each pair in both themes, and fails below the stated
minimum. A new color token needs a row here before it ships.

## Typography

**UI Font:** the system stack, `system-ui`, then `Segoe UI` on Windows and
`Cantarell` or `Ubuntu` on Linux, then `Noto Sans`, then `sans-serif`.
**Mono Font:** the system mono stack, led by `ui-monospace`, then `Cascadia
Mono` on Windows and `Liberation Mono` or `DejaVu Sans Mono` on Linux, then
`monospace`.

**Character:** the UI face is the one the user already reads all day, so the
app inherits the desktop and never looks foreign. Numbers carry the screen, so
they use tabular figures. The mono face appears only where a string is
technical: a path, a hash, a sample rate, and the provenance line.

The app bundles no font file and requests no font from a network (SRS §3.4).

### Hierarchy

- **Headline** (600, 20/28): the screen title, once on a screen.
- **Title** (600, 15/22): a section title and the file name in the table.
- **Body** (400, 13/18): table text, field labels, and every sentence of copy.
- **Label** (600, 11/16, 0.04em, upright case): a column header, a chip, and the
  device or model state in the rail footer.
- **Mono** (400, 12/18): a path, a hash, a bitrate, and the provenance string.

### Named Rules

**The Tabular Rule.** The cutoff, duration, ETA, count, and progress columns use
tabular figures. A number that shifts its width while it counts is a defect.

## Layout

The window opens at 1100 x 720 and never goes below 800 x 600. The rail is
216 px wide at 640 px and above and does not collapse. Below an effective
width of 640 px (such as 800 x 600 at 200% zoom), the rail becomes one row
above the work area with the same four items in the same order. The work area
is fluid and stops at 1280 px, so a long table stays readable on a wide display.

Two widths govern the layout. 800 px is the floor, and every screen must work
there without horizontal scrolling. 1280 px is the ceiling, where the work
area stops growing. The stylesheet needs no other width breakpoint. No column
is hidden and no control is dropped at the narrow end, with one exception: on
the Restore screen below 960 px, the Duration column is hidden so the file name
keeps enough space to read, while the duration stays available inside the focus
full-name popup and to screen readers. A long file name truncates with an
ellipsis and keeps the full name in its title.

The spacing rhythm is 4 px. Named steps run 4, 8, 12, 16, 24, 32, and 48 px.
A table row is 36 px high. A control keeps a 44 px hit area, even where its
drawn shape is smaller.

The layout also works at 200% zoom at 800 x 600. That is the same problem as
a narrow window, and the same rule answers it: reflow, do not clip.

## Elevation & Depth

The system is flat. It has no shadow token and no state that adds one. Depth
comes from two tonal steps and one edge: `canvas` sits behind `surface`, and a
1 px `border` tells a panel from the page. A panel that must sit above the page
uses `surface` and a full 1 px outline in `border`.

**The Flat Rule.** A control does not lift on hover. It changes color, and the
change completes in 80 ms.

## Shapes

Corners are gentle and small. A button and an input use a 4 px radius. A panel
and a dialog use 6 px. A status chip is a full pill. A table, a rail, and a
meter track keep square corners.

Every edge is 1 px. A focus ring is 2 px wide with a 2 px offset, so it never
touches the shape it marks. The cutoff meter is a 3 px track with a 1 px
marker.

## Components

### Buttons

- **Shape:** 4 px radius (`sm`), 1 px outline, 32 px drawn height.
- **Primary:** `accent` fill, `accent-ink` label, no outline.
- **Secondary:** `surface` fill, `control-edge` outline, `ink` label.
- **Danger:** `surface` fill, `danger` outline and label. It marks `Remove all` and a destructive confirm.
- **Hover and press:** an 80 ms color change. No transform and no shadow.
- **Focus:** a 2 px `focus` ring with a 2 px offset.

### Fields

- **Shape:** `surface` fill, 1 px `control-edge` outline, 4 px radius.
- **Focus:** the outline stays, and a 2 px `focus` ring follows it at a 2 px
  offset.
- **Error:** a 1 px `danger` outline, a `danger` message under the field, and
  the field keeps its label and its value.

### Chips

- **Shape:** a full pill, 1 px `control-edge` outline, label type.
- **Verdict chip:** a shape, a word, and a color. The shape carries the same
  meaning as the word, so the chip survives a grayscale screen.
- **Selected filter:** `accent` text with a 1 px `accent` outline.

### Rows

- **Shape:** 36 px high, `surface` fill, a 1 px `border` rule between rows.
- **Selected:** the row keeps its fill and gains a 2 px `accent` marker on the
  leading edge.
- **Unreadable:** the row is not selectable, shows `Can't read` in
  `danger`, and keeps the decoder reason on the row.
- **Remove action:** the Restore row ends with a 24 px icon button in a
  32 px column. It keeps the 1 px `control-edge` outline, `surface` fill,
  `ink-muted` icon, and a 44 px hit area. It is always visible for touch
  and keyboard use. Its accessible name is `Remove` and the file name.
  It is disabled at 0.6 opacity while a scan runs or a start waits. The
  Duration column keeps a gap of at least 8 px from the button at every
  width.
- **Restore footer:** `Remove all` uses the danger button and sits to the
  left of the primary Restore button with at least 16 px between them.
  With no rows, neither button shows.

### Progress bars

- **Shape:** a square-cornered meter track. The track is 8 px high with its
  1 px outline included. It sits on `surface` and keeps the outline on every
  side. The fill spans the full inner height with no inset. It grows from
  the left edge of the track.
- **Separation:** the fill never touches an accent fill directly. The track
  and its edge sit between the fill and a primary button.
- **Text:** the percent text sits to the right of the track in `ink`. An `xs`
  gap (8 px) separates the text from the track. The text uses tabular
  figures. It keeps a fixed width of 5ch. The track stays still when the
  value changes. The filled width shows the fraction. The percent text
  gives the value.
- **Unknown value:** before the first percent value arrives, the track stays
  empty. The stage word stands beside the track in place of the percent
  text. No animation runs. The fill width changes at once with each new
  value and takes no transition.
- **Alignment:** beside a primary button, the 8 px track centers on the
  button height.

### Screen headers

- **Layout:** screen title at the left, optional transient status chip (such
  as `Saving` or `Saved`) at the right end of the same row.
- **Stability:** the header keeps a fixed minimum height (`36 px`), so a status
  chip appears and leaves without moving the content below. Never reserve an
  empty status strip under the title.

### Setting rows

- **Layout:** one horizontal line per setting with the label (and optional `?`
  trigger) at the left and the control at the right.
- **Size:** `36 px` to `44 px` minimum height (`44 px` for rows holding a
  control), separated by a 1 px `border` rule inside a panel.
- **Narrow reflow:** below `640 px` effective width, the control wraps cleanly
  below the label with no clipping and no horizontal scroll.
- **Spacing:** at least `16 px` (`md`) separates the label group from the
  control so a `44 px` `?` hit area never overlaps the control beside it.

### Segmented controls

- **Use:** two or three mutually exclusive choices that belong visible at once
  (such as output format or device), never hidden inside a wide drop-down.
- **Shape:** a single `4 px` radius (`sm`) container with a 1 px `control-edge`
  outline and 1 px `control-edge` dividers between segments.
- **Selection:** `accent` fill and `accent-ink` label for the selected segment.
  Unselected segments use `surface` fill and `ink` label, shifting to `canvas`
  on hover.
- **Disabled option:** muted ink at `0.6` opacity, not selectable, skipped by
  arrow-key navigation. Place a concise status chip beside the control when a
  choice is unavailable (such as `No GPU`).
- **Behavior:** `role="radiogroup"` with `role="radio"` buttons, roving
  `tabIndex`, and `ArrowLeft`/`ArrowRight`/`ArrowUp`/`ArrowDown`/`Home`/`End`
  navigation. Each segment keeps a `44 px` vertical hit area without overlapping
  its neighbors.

### Tooltips

- **Trigger:** a circled `?` button (`20 px` drawn diameter, `44 px` hit area)
  beside a label. It uses `surface`, a 1 px `control-edge` outline, and
  `ink-muted` text, turning `accent` on hover or open.
- **Popup:** `surface` fill, 1 px `control-edge` outline, 4 px radius (`sm`),
  `body` type, `ink` text, `max-width: 260 px` (or viewport minus 16 px).
- **Position:** fixed, 6 px below the trigger (flipped above near the bottom
  edge), clamped 8 px inside the window on every side.
- **States:** opens on hover, keyboard focus, or click/tap. A short close delay
  (`150 ms`) lets the pointer move from the trigger onto the popup without
  closing it (WCAG 1.4.13). Clicking an open pinned trigger closes it even if
  focus stays on the trigger. `Esc`, blur, or an outside click closes it.
  Linked to its control with `aria-describedby`.
- **Focus:** a 2 px `focus` ring with a 2 px offset on the trigger button.

### Compare spectrograms

- **Alignment:** the source frame sits directly under `Source` and the restored
  frame sits directly under `Restored`. The outer left edge matches `Source`,
  the outer right edge matches `Restored`, and an `xs` gap (`8 px`) sits at the
  center seam. Both frames keep the same width and height, and `Generated
  detail` stays below the restored frame.
- **Scale and marks:** both pictures share one linear frequency axis from `0`
  at the bottom to `22.05 kHz` at the top and one fixed dBFS scale from byte 0
  (-100 dBFS or less) to byte 255 (0 dBFS). Frequency marks
  (`20k`, `15k`, `10k`, `5k`, `0`, with `Hz` once) sit once on the outer left
  in muted label text and align across both frames with thin horizontal lines.
- **Color ramp:** a single ramp moves from `surface` through `accent` to `ink`
  in both themes, with the `accent` stop placed at its proportional CIE L*
  position. Lightness moves in one direction from silence to full scale so a
  color-blind reader can read level without hue. The byte-to-ramp curve is
  fixed for every song: byte 0 is `surface`, byte 255 is `ink`, and the ramp
  index is `(byte / 255) ** 0.6 * 255` (gamma 0.6). A straight scale left the
  restored band above 15 kHz pale in the light theme (byte 52 was 1.62:1
  against `surface`). Gamma 0.8 stayed below 2:1 (1.97:1). Gamma 0.6 shows
  the restored top plainly (2.67:1) while a quiet -90 dBFS tone stays faint
  (byte 25 is 1.81:1). In forced-colors mode, the
  frame uses `CanvasText` and `Canvas`, the ramp moves from `Canvas` to
  `CanvasText`, the marks use `CanvasText`, and the playhead uses `Highlight`
  bordered by `Canvas`.
- **Playhead:** a 3 px vertical marker (`1 px` `surface`, `1 px` `ink`, `1 px`
  `surface`) sits over each frame as its own element. It tracks the position
  slider with no transition and no animation.
- **Height and states:** each frame reserves its full height from first paint
  (`80 px` to `260 px`, sized from viewport height) so loading causes no layout
  shift. Loading and failed states keep calm empty frames and never block
  playback. In a blind test, both spectrograms and their labels leave the page.
- **Screen readers:** each frame is one `img` canvas named `Source spectrogram`
  or `Restored spectrogram`, with no keyboard stop and no explanatory prose.

### Motion

Motion is short and quiet. The A/B switch in the compare player has no
crossfade, because the comparison must land on the same sample (SRS §10.2).

- `motion-fast`: 80 ms, for hover and press.
- `motion-panel`: 140 ms, for a panel change and a step change in first run.
- `ease-out`: `cubic-bezier(0, 0, 0.2, 1)`, for both durations.

**The Reduced Motion Rule.** When the OS asks for reduced motion, every
transform is removed. Opacity and color changes stay, because they carry the
state and they do not move. No component is exempt.

## Text and Tooltips

Keep screens free of explanatory prose. No subtitle sits under a page title,
no hint paragraph sits under a setting, and no sentence repeats its label.
Communicate state and meaning through labels, grouping, values, icons with
labels, color-plus-shape states, and data-bearing bars.

Only these text kinds stay visible: labels, values, units, status words,
results, errors (what happened and what to do), one short status line in an
empty state, confirm-dialog consequences, and legal or safety text. When a
control still needs words, put one circled `?` tooltip beside its label with
one or two short sentences. If most rows on a screen need a `?`, redesign the
screen instead of adding tooltips.

## Do's and Don'ts

### Do:

- **Do** use `control-edge` for the outline of every input, select, checkbox,
  chip, secondary button, and progress track. Leave `border` for dividers.
- **Do** pair every state color with a word and a shape.
- **Do** use the system font stacks and tabular figures in a numeric column.
- **Do** keep a focus ring at 2 px with a 2 px offset on every control.
- **Do** keep motion at 80 ms for hover and press and 140 ms for a panel.
- **Do** mark the restored side with the words "Generated detail".
- **Do** put needed control explanations behind a shared `?` tooltip linked
  with `aria-describedby`.

### Don't:

- **Don't** use album art as a hero image or as a browsing surface.
- **Don't** use a waveform or an equalizer as decoration.
- **Don't** describe the sound as "AI restored", "lossless", "original
  quality", or "recovered" (SRS §1.4). A FLAC or WAV file is lossless.
- **Don't** use a shadow to lift a control or a panel.
- **Don't** show a state in color alone.
- **Don't** animate a transform when the OS asks for reduced motion.
- **Don't** bundle a font file or request one from a network.
- **Don't** show explanatory subtitles or hint paragraphs under titles or
  settings.

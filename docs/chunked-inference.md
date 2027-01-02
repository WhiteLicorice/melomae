# Chunked inference behavior

This document defines the behavior of chunked restore.
It states inputs, outputs, formulas, edge cases, and tolerances.
The tests in `chunk_tests.rs` and in the inference module pin this behavior.
Section 10 lists edge cases that `chunk_tests.rs` pins.
Section 11 lists the earlier tests and what each test fixes.
Section 13 is the short public interface list.

## 1. Purpose in audio terms

Restore splits one channel into short windows.
The model sees one window at a time.
Restore extends each window with context from the file.
The model output near a window edge is wrong.
Restore discards the pad regions at the edges of each window.
Restore keeps the center part of each window output.
Adjacent windows overlap.
Restore blends the kept parts in each overlap region.
The blend is linear.
Restore divides each output sample by the sum of its blend weights.
The division removes level changes at the joins.
Restore mirrors one second of audio at both channel ends before the model runs.
The source channel holds six more mirrored samples at the left end than a first run segment uses.
Restore drops the mirror parts after the blend.
Restore checks each chunk against its input below 5 kHz.
The check covers the first chunk, a short input, and a whole file run.
An early chunk runs again with its start three and then six samples earlier.
The run with the fewest early tenths wins.
A chunk that stays early in every run keeps its best run.

Definitions:

1. A chunk is the kept center part of one window.
2. The chunk length is `C` samples.
3. The overlap is `O` samples.
4. The pad is `P` samples of context on each side of a chunk.
5. A segment is the audio that one model call receives.
6. A segment holds the chunk and the pad that the file can supply.
7. The step is `C - O` samples.
8. The step is the distance between the starts of adjacent chunks.

Reasons:

1. The pad moves the degraded model edges away from the kept audio.
2. The overlap hides the join between chunks.
3. The clamp at the file end stops zero fill past the last sample.
4. Zero fill changes the model output near the file end.
5. The chunk length limits the model input size.
6. The memory chooser picks the chunk length in seconds.
7. The conversion in section 4 turns those seconds into samples.
8. The mirror moves the degraded model edges past the file ends.
9. The check finds a chunk that sits 1105 samples early.
10. The reruns move the segment start to a grid position.
11. The room at the left end lets a segment at the mirrored start move earlier.

## 2. Symbols

`R` is the sample rate.
`R` equals 44100 samples per second.
`N` is the number of samples in one input channel.
`N` is an integer and `N` is not negative.
`E` is the mirror length in samples.
`E` equals 44100 samples.
The mirrored channel length is `N + 2 * E` for `N > 0`.
The mirrored channel length is `0` for `N = 0`.
`W` is the rerun room in samples.
`W` equals `6` for `N > 0` and `0` for `N = 0`.
The source channel length is `N + 2 * E + W` for `N > 0`.
The source channel length is `0` for `N = 0`.
A first run segment reads the same samples as the segment in the mirrored channel without room.
A rerun reads up to `W` samples more at the left end of the source channel.
Chunk starts read mirrored coordinates without room.
Segment starts, segment ends, and checked ranges read source coordinates with room added.
Output accumulators and the result read input coordinates.
`C` is the chunk length in samples.
`O` is the overlap in samples.
`P` is the pad in samples.
`K` is the number of chunks in one channel.
`a_k` is the start of chunk `k` in samples.
`k` runs from `0` to `K - 1`.
`S_k` is the segment for chunk `k`.
`u_k` is the start of segment `k` in the channel.
`v_k` is the end of segment `k` in the channel.
`L_k` is the length of segment `k` in samples.
`x[i]` is input sample `i` of one channel.
`y[i]` is output sample `i` of the same channel.
`m_k` is the model output for segment `k`.
All sample indices start at `0`.

## 3. Inputs and outputs

### 3.1 Duration settings

The settings input has three fields.
The chunk duration is `chunk_seconds`.
Its type is optional `f64`.
`None` means no chunking.
The overlap duration is `overlap_seconds`.
Its type is `f64`.
The pad duration is `chunk_pad_seconds`.
Its type is `f64`.
All durations are in seconds.
The settings struct also has a default value.
The default has `chunk_seconds` equal to `None`.
The default has `overlap_seconds` equal to `1.0`.
The default has `chunk_pad_seconds` equal to `0.0`.

The resolved output has three fields.
Each field is a `usize` sample count.
`chunk` holds `C`.
`overlap` holds `O`.
`pad` holds `P`.
The resolved output is optional.
`None` means the whole file goes to the model in one call.
`Some` holds the values `C`, `O`, and `P`.

### 3.2 Chunk starts

The starts input is three `usize` values.
The first value is `N`.
The second value is `C`.
The third value is `O`.
The output is a list of `usize` starts.
Starts are in increasing order.
The first start is `0`.
Section 5 gives the full rule and its precondition.
The restore path passes the mirrored channel length as `N`.
The helper itself keeps the rule of section 5 for its input.

### 3.3 Blend weights

The weights input is a length `L`.
Its type is `usize`.
The overlap input is `O`.
Its type is `usize`.
The fade in input is a Boolean.
The fade out input is a Boolean.
The output is a list of `f32` weights.
The output length equals `L`.
Each weight is between `0.0` and `1.0` inclusive.

### 3.4 Whole file restore

The restore entry takes channels.
Each channel is a list of `f32` samples.
Each channel holds 44100 Hz audio.
The entry resolves the settings before any progress or model call.
The entry takes a progress callback.
The entry takes a cancel flag.
The cancel flag is an atomic Boolean.
The callback gets one progress value for each chunk of each channel.
A progress value holds a chunk index.
A progress value holds the chunk count for the channel.
A progress value holds the channel index.
All progress fields are `usize`.
The chunk index starts at `0`.
The channel index starts at `0`.

The result is an outcome or an error.
Complete holds the restored channels.
The restored channels keep the input order.
Each restored channel has the same length as its input channel.
Cancelled holds no channels.
Cancel returns Cancelled and returns no partial channels.

The model interface takes one channel segment.
The segment is a slice of `f32` samples.
The model returns a list of `f32` samples or an error.
Sections 7 and 9 state the length rule for the return.

## 4. Conversion from seconds to samples

Let `c_s`, `o_s`, and `p_s` be the three durations in seconds.
Let `C`, `O`, and `P` be the three counts in samples.
Each count is the duration times `R`.
The multiplication uses `f64` arithmetic.
The product rounds to the nearest integer.
A tie rounds to the even integer.
The rounded value converts to `usize`.
A value too large for `usize` converts to the largest `usize` value.
A test builds settings from sample counts through `samples / R`.
The conversion then returns the same sample counts.
The test proves the conversion for those exact values.

Validation rules that tests fix:

1. A present chunk duration must be positive and finite.
2. The chunk duration `0.0` fails.
3. The chunk duration positive infinity fails.
4. The overlap duration must be non negative and finite.
5. The overlap duration `-0.1` fails.
6. The overlap duration NaN fails.
7. The pad duration must be non negative and finite.
8. The pad duration `-1.0` fails.
9. The overlap must not exceed half the chunk.
10. Overlap `0.6` with chunk `1.0` fails.
11. A chunk that rounds to `0` samples fails.
12. Chunk duration `0.4 / R` fails for that reason.
13. Overlap `1.0` and pad `1.0` with no chunk are valid.

The error type is the settings error variant.
The settings variant holds the message text.
Tests assert that the text contains a key phrase.
The key phrases are `positive finite` and `non-negative finite`.
The key phrases are `half the chunk` and `shorter than one sample`.
The exact sentence text is not part of the behavior.
`chunk_tests.rs` pins the key phrase and the check order for each case.

The half rule uses converted sample counts.
The rule fails when `2 * O > C`.
The rule passes when `2 * O` equals `C`.
`chunk_tests.rs` pins the equality case.

## 5. Chunk starts formula

The step is `h = C - O`.
Start `0` is `a_0 = 0`.
Each next start adds the step.
`a_k = k * h`.
The sequence stops at the first start whose chunk reaches the file end.
That start satisfies `a_last + C >= N`.
The start before it satisfies `a_prev + C < N`.
For `N > C` and `h > 0` the chunk count is:
`K = 1 + ceil((N - C) / h)`.
For `N <= C` the chunk count is `1`.
For `N = 0` the list is `[0]`.

Precondition:
The list generation needs `h > 0` or `N <= C`.
Restore through the settings conversion gives `C >= 1`.
The conversion also gives `2 * O <= C`.
Those facts give `h >= 1` on the restore path.
A direct call with `h = 0` and `N > C` panics.
The panic message contains `step must be positive`.
Section 10 item 37 gives the test for that case.

Fixed example one:
`N = 793800`, `C = 264600`, and `O = 44100`.
Then `h = 220500`.
The starts are `0`, `220500`, `441000`, and `661500`.
The last start plus `C` is `926100` and reaches past `N`.
The start before it plus `C` is `705600` and stays below `N`.

Fixed example two:
`N = 1000`, `C = 2000`, and `O = 100`.
The starts list is `[0]` only.

Fixed counts from restore tests over mirrored lengths:
1. `N = 80000`, `C = 22050`, and `O = 4410` give `K = 10`.
2. `N = 44100`, `C = 22050`, and `O = 4410` give `K = 8`.
3. `N = 44100`, `C = 11025`, and `O = 2205` give `K > 1`.
4. `N = 793800` at `C = 264600` and `O = 44100` gives `K = 4`.

## 6. Blend weights formula

Let the segment length be `L`.
Let the fade length be `F`.
`F = min(O, L)`.
Let a position in the segment be `t` from `0` to `L - 1`.
Let the unit ramp at position `t` in a fade be:
`r(t) = t / (F - 1)` for `F > 1`.
For `F = 1` the ramp is `[0.0]`.
For `F = 0` there is no ramp.
The base weight is `1.0` at every position.
Fade in changes the first `F` positions.
At position `t < F` the weight is `r(t)`.
Fade out changes the last `F` positions.
At position `t` from `L - F` to `L - 1` the weight is:
`r(L - 1 - t)`.
Fade out starts at `1.0` for `F > 1` and ends at `0.0`.
Fade in starts at `0.0` and reaches `1.0` for `F > 1`.
Fade out applies after fade in.
Fade out wins where the two fades overlap.
`chunk_tests.rs` pins the overlap and `F = 1` cases.
The earlier tests fix only the single fade cases below.

Fixed example:
`L = 10` and `O = 4`.
Fade in only gives `[0, 1/3, 2/3, 1, 1, 1, 1, 1, 1, 1]`.
Fade out only gives `[1, 1, 1, 1, 1, 1, 1, 2/3, 1/3, 0]` with the tail below.
The exact fade out tail from the test is `[1, 2/3, 1/3, 0]`.
Adjacent chunks pair ramp values that sum to one:
`r(t) + r(O - 1 - t) = 1` for every `t` in the overlap.

## 7. Segment layout and overlap add

### 7.1 Whole file path

If chunking is off then restore uses the whole file path.
If the mirrored length is at most `C` then restore uses the whole file path.
The whole file path follows this observable order per channel:

1. Restore checks the cancel flag.
2. A true flag returns Cancelled with no progress and no model call.
3. Restore reports progress chunk `0` of `1` for the channel.
4. Restore makes the first model call with the full mirrored channel.
   The call starts after the `W` room samples in the source channel.
5. Restore checks the cancel flag again.
6. A true flag returns Cancelled and discards the model output.
7. A short model output fails with the short error.
8. Restore counts early tenths in the retained input part.
9. An early retained part runs again under section 7.5.
10. A non finite sample in the retained input part fails.
11. Restore returns the retained input part as the channel.

Step 4 reads the same samples as a whole file call with no room.
Step 9 keeps the segment end at the source channel end.

Step 11 drops extra samples past the mirrored end with the mirror parts.
`chunk_tests.rs` pins steps 2, 3, 8, and 9.
An empty channel takes this path and calls the model once with length `0`.

### 7.2 Chunked path segments

For each chunk `k` restore builds one segment.
The segment is a contiguous slice of the mirrored channel.
No segment contains inserted silence.
No segment runs past the mirrored end.
The formulas below read the mirrored length as `N`.
Let `M = C + 2 * P`.
Let `e_k = min(a_k + C, N)` be the chunk end.
Let `V_k = e_k - a_k` be the kept length.
Segment start rule:

1. If `P > 0` and `e_k = N` then `u_k = max(N - M, 0)`.
2. Otherwise `u_k = max(a_k - P, 0)`.

Segment end rule:
`v_k = min(u_k + M, N)`.
Segment `S_k` holds samples with indices from `u_k` to `v_k - 1` inclusive.
Left crop is `a_k - u_k` samples.
Right crop is `v_k - e_k` samples.
Restore discards both crops from the model output.
Restore keeps model positions that align with `a_k` to `e_k`.
The rules above read mirrored coordinates.
Source coordinates add `W` to `u_k`, `v_k`, `a_k`, and `e_k`.
A first run segment in source coordinates reads the same samples as the segment above.
A rerun segment starts `3` and then `6` samples earlier in source coordinates.
A rerun segment keeps its end at `v_k`.

Reading of the rules in audio terms:

1. The first chunk starts its segment at the mirrored start.
2. The first segment extends `2 * P` samples to the right.
3. An inner chunk extends `P` samples to each side.
4. A chunk whose right pad passes the mirrored end stops at the mirrored end.
5. The last chunk with pad shifts its segment start left.
6. The shift gives the last segment length `min(M, N)`.
7. The last chunk with no pad starts at `a_k` and ends at `N`.
8. The degraded model edges land in the mirror parts at the file ends.
9. Restore drops those parts from the blend.

Fixed segment lengths from recording models over mirrored channels:

1. `N = 1000`, `C = 600`, `O = 100`, and `P = 300`.
   The mirrored length is `89200` with `179` windows.
   The model receives `1200` samples 177 times, then `1000`, then `1200`.
   The restored channel equals the input within `1e-6`.
2. `N = 850`, `C = 400`, `O = 100`, and `P = 200`.
   The mirrored length is `89050` with `297` windows.
   The model receives `800` samples 295 times, then `750`, then `800`.
   The restored channel equals the input within `1e-6`.
3. `N = 1000`, `C = 600`, `O = 100`, and `P = 0`.
   The model receives `600` samples 178 times, then `200`.
   The restored channel equals the input within `1e-6`.
4. `N = 800`, `C = 100000`, `O = 0`, and `P = 0`.
   The model receives one segment of length `89000`.
   The result equals the input exactly.

The rules above give all four rows.
`chunk_tests.rs` pins one more length row.

### 7.3 Overlap add

Restore starts the output channel at zero for every input sample.
Restore starts the weight sum at zero for every input sample.
Only the input part of each kept chunk enters the accumulators.
Mirror parts never enter the accumulators.
For each chunk restore computes blend weights for the kept length `V_k`.
The weights use `O` from section 6.
The first chunk has no fade in.
The last chunk has no fade out.
Inner chunks have fade in and fade out.
For each kept sample restore adds `weight * model_sample` to the output.
Restore adds `weight` to the weight sum.
Chunks run in order.
Offsets within a chunk run in increasing order.
After all chunks restore checks each weight sum.
A weight sum of `0.0` or less fails with the uncovered error.
Restore then divides each output sample by its weight sum.
The division happens once per sample after all chunks.
An identity model reproduces the input within `1e-6` in the tests.

Zero overlap gives weight `1.0` for every kept sample.
Chunks then abut with no blend region.
`chunk_tests.rs` pins the zero overlap case.

### 7.4 Pad behavior at the edges

A degraded edge model marks the first `D` and last `D` samples.
`D` equals `2205` in the fixed test.
The pad equals `D` in that test.
Chunk is `22050` and overlap is `4410`.
Input length is `80000`.
No marker reaches the interior positions `D` to `N - D`.
The interior equals the input within `1e-6`.
No marker reaches the first `D` or last `D` input samples in this case.
The mirror gives the file edges outside audio for pad.
The mirror length `44100` exceeds `D`.
Restore therefore drops every marker with the mirror parts.

Pad wider than the step still works.
The fixed case has `C = 22050`, `O = 4410`, and `P = 22050`.
The step is `17640`.
The pad exceeds the step.
An identity model reproduces the input within `1e-6`.

### 7.5 Checked segment run

Both paths run each segment through one shared checked run.
The first run starts at the segment start in source coordinates.
The caller checks the cancel flag and reports progress before the first run.
The checked run makes the first model call without a new cancel check.
The checked part is the part of the kept chunk that lies in the input.
The mirror parts never enter the count.
Every chunk enters the count, the first chunk included.
A short input enters the count in every window.
A whole file run enters the count over its retained input part.
After each model call the checked run checks the cancel flag.
Cancel wins over the short output check.
A model error wins over cancel.
A rerun moves the segment start three and then six samples earlier.
A rerun keeps the segment end fixed.
A rerun reports no progress.
The run with the fewest early tenths wins.
A tie keeps the earlier run.
A chunk that stays early in every run keeps its best run.

## 8. Progress

Progress reports happen per chunk per channel on the chunked path.
The callback runs before the model call for that chunk.
The report holds the chunk index.
The report holds the total chunk count `K` for that channel.
The report holds the channel index.
Reports for one channel run in chunk order.
Channels run in input order.
Fixed case: two channels of `80000` samples at `C = 22050` and `O = 4410`.
Each channel reports `10` chunks over its mirrored length.
Report indices per channel run from `0` to `9` in order.
The `chunks` field is `10` in every report for that case.

The whole file path reports once per channel.
The report is chunk `0`, chunks `1`, and the channel index.
A rerun reports nothing on either path.
`chunk_tests.rs` pins this count.
Channels with different lengths report different counts per channel.
`chunk_tests.rs` pins that case.

The command line test counts temporal chunks.
It expects one progress line per temporal chunk.
It reads the expected count from the starts helper.
That test fixes the count at the command line surface.
It does not fix a different count at the library surface.

## 9. Cancel and errors

### 9.1 Cancel

Restore checks the cancel flag before each chunk progress report.
Restore checks the cancel flag after each model call.
The shared checked run checks the flag after each rerun call too.
A true flag returns the Cancelled outcome.
Cancel returns no channels.
Cancel stops the model calls within one chunk.
A flag set in a progress callback still allows that chunk model call.
The post call check then stops the restore.
A flag set before the first chunk gives no progress and no model call.
Restore checks the flag once more after the last channel.
A flag set at that point returns Cancelled, also for a call with zero channels.
`chunk_tests.rs` pins the preset flag case.

Fixed cancel cases:

1. The flag is set in the progress callback for chunk `2`.
   Progress seen is `[0, 1, 2]`.
   The model call count is `3`.
   The outcome is Cancelled.
2. The flag is set inside the last chunk model call.
   The outcome is Cancelled.
3. The flag is set inside the whole file model call.
   The outcome is Cancelled.
4. The flag is set inside the model call on the last channel.
   The outcome is Cancelled.
5. The flag is set in the callback at chunk `1` of a decoded file.
   The model call count is `2`.
   The outcome is Cancelled.

### 9.2 Model failure and short output

A model error returns at once.
No further chunk or channel runs.
Progress for the failed chunk has already happened.
`chunk_tests.rs` pins both paths.
A model error wins over a cancel flag that the same call set.

Restore takes the model lock after it resolves the settings.
A panic in an earlier model call leaves the lock poisoned.
Restore then returns a model error with the text `the model lock was poisoned`.
It does not panic.
This error wins over a cancel flag that is already set.

The model output must be at least the segment length.
A model that returns one sample fewer fails.
The error text contains `shorter`.
The error holds an expected length and an actual length.
Tests assert the variant fields and the word `shorter`.
Cancel after a model call wins over the short check.
`chunk_tests.rs` pins that order.
The short check runs before the finite check of section 9.3.

### 9.3 Non finite samples

Restore rejects a non finite sample in the kept part.
The error text contains the channel number.
The error text contains the word `index`.
A model of all NaN fails on the chunked path.
A model of all NaN fails on the whole file path.
Restore accepts a NaN in a discarded pad region.
The fixed case sets NaN from position `600` in the first segment.
Settings are `C = 600`, `O = 100`, and `P = 100` with `N = 1000`.
The outcome is Complete.
Tests assert substrings only for the error fields.
`chunk_tests.rs` pins exact channel and index values.

### 9.4 Error kinds and fallback

The settings error holds the message text.
The short output error holds `expected` and `got`.
The non finite error holds `channel` and `index`.
The uncovered error holds no fields.
Its text states that the overlap add left uncovered output samples.
The model error holds message text.
The run error holds message text.
The provider start error holds message text.
The out of memory error holds message text.
The insufficient memory error holds three byte counts.
Its budget is half the available memory.
The runtime error holds message text.
The io error holds message text.
Both failed holds a GPU error and a CPU error.

Fallback to CPU returns true for provider start errors.
Fallback returns true for run errors.
Fallback returns true for out of memory errors.
Fallback returns true for non finite errors.
Fallback returns true for insufficient memory errors.
Fallback returns false for settings errors.
Fallback returns false for model errors.
Fallback returns false for short output errors.
Fallback returns false for runtime errors.
Fallback returns false for io errors.
Fallback returns false for uncovered output errors.
Fallback returns false for both failed errors.

Run error text is `the inference run failed: ` plus the reason.
Out of memory text is `out of memory: ` plus the reason.
Short output text states the expected and actual lengths.
Non finite text states the channel and the index.

## 10. Edge cases pinned by `chunk_tests.rs`

Each item below states a case and its expected result.
Items 1 to 36 are tests in `chunk_tests.rs`.
Item 37 is the `chunk_offsets_zero_step_panics` test.
Items 38 to 40 are unit tests in the inference module.
Settings error tests assert the variant, the fields, and a key phrase.
The exact sentence text of settings and short output errors is not behavior.
Settings written as sample counts mean seconds equal to count divided by `R`.

1. No chunk skips all validation.
   Case: chunk `None`, overlap NaN, and pad `-1.0`.
   Expected output: success with result `None`.
   Second case: chunk `None`, overlap negative infinity, and pad NaN.
   Expected output: success with result `None`.
2. Validation order and key phrases.
   Case one: chunk `-1.0`, overlap NaN, and pad `-1.0`.
   Expected error text: the settings variant with a message that contains `positive finite`
   Case two: chunk `1.0`, overlap NaN, and pad `-1.0`.
   Expected error text: the settings variant with a message that contains `non-negative finite`
   Case three: chunk NaN gives the key phrase from case one.
   Case four: chunk `1.0` and overlap positive infinity give the overlap key phrase.
   Case five: chunk `1.0`, overlap `0.0`, and pad positive infinity.
   Expected error text: the settings variant with a message that contains `non-negative finite`
3. Half equality passes.
   Case: chunk `1.0`, overlap `0.5`, and pad `0.0`.
   Expected output: `C = 44100`, `O = 22050`, and `P = 0`.
4. Over half key phrase.
   Case: chunk `1.0`, overlap `0.6`, and pad `0.0`.
   Expected error text: the settings variant with a message that contains `half the chunk`
5. Shorter than one sample key phrase and ties.
   Case one: chunk duration `0.5 / R`.
   Expected error text: the settings variant with a message that contains `shorter than one sample`
   Case two: chunk duration `2.5 / R`, overlap `0.0`, and pad `0.0`.
   Expected output: `C = 2`.
   Case three: chunk `10 / R`, overlap `2.5 / R`, and pad `1.5 / R`.
   Expected output: `C = 10`, `O = 2`, and `P = 2`.
   Case four: chunk `1.0`, overlap negative zero, and pad `0.0`.
   Expected output: `O = 0`.
6. Huge chunk conversion saturates.
   Case: chunk `1.0e20` seconds, overlap `0.0`, and pad `0.0`.
   Expected output: `C` equals the largest `usize` value.
7. Empty and boundary starts.
   Cases:
   `N = 0`, `C = 600`, and `O = 100` give `[0]`.
   `N = 0`, `C = 0`, and `O = 0` give `[0]`.
   `N = 100`, `C = 100`, and `O = 0` give `[0]`.
   `N = 101`, `C = 100`, and `O = 25` give `[0, 75]`.
   `N = 175`, `C = 100`, and `O = 25` give `[0, 75]`.
   `N = 176`, `C = 100`, and `O = 25` give `[0, 75, 150]`.
   `N = 50`, `C = 100`, and `O = 100` give `[0]`.
   `N = 50`, `C = 100`, and `O = 200` give `[0]`.
8. Weights with no fade and empty length.
   Cases:
   Length `0`, overlap `4`, and both fades give `[]`.
   Length `10`, overlap `0`, and both fades give ten values of `1.0`.
   Length `10`, overlap `4`, and no fades give ten values of `1.0`.
9. Weights with both fades and no overlap of the fades.
   Case: length `10`, overlap `4`, and both fades.
   Expected output: `[0, 1/3, 2/3, 1, 1, 1, 1, 2/3, 1/3, 0]`.
10. Weights with both fades on one region.
    Cases:
    Length `6`, overlap `4`, and both fades give `[0, 1/3, 1, 2/3, 1/3, 0]`.
    Length `3`, overlap `2`, and both fades give `[0, 1, 0]`.
    Fade out wins in the shared region.
11. Weights with overlap one.
    Cases:
    Length `10`, overlap `1`, and fade in only starts with `0.0`.
    Length `10`, overlap `1`, and fade out only ends with `0.0`.
    Length `10`, overlap `1`, and both fades give `0.0`, eight values of `1.0`, and `0.0`.
    Length `1`, overlap `1`, and both fades give `[0.0]`.
12. Weights with length below overlap.
    Cases:
    Length `2`, overlap `10`, and fade in only give `[0.0, 1.0]`.
    Length `2`, overlap `10`, and fade out only give `[1.0, 0.0]`.
    Length `2`, overlap `10`, and both fades give `[1.0, 0.0]`.
13. Empty channel lists.
    Case: zero channels with default settings and an identity model.
    Expected output: Complete with no channels.
    Expected model calls: `0`.
    Expected progress reports: `0`.
    Second case: zero channels with the cancel flag true at entry.
    Expected output: Cancelled.
    Expected model calls: `0`.
14. One empty channel and one sample.
    Case: one empty channel at `C = 600`, `O = 100`, and `P = 100`.
    Expected output: Complete with one empty channel.
    Expected segment lengths: `[0]`.
    Expected progress: one report with chunk `0`, chunks `1`, and channel `0`.
    Second case: one sample with value `0.25` at the same settings.
    Expected output: Complete with `[0.25]`.
15. Cancel flag true at entry.
    Case: `N = 1000` with chunked settings `C = 600`, `O = 100`, and `P = 0`.
    Expected output: Cancelled with no progress and no model calls.
    Second case: `N = 1000` with default settings.
    Expected output: Cancelled with no progress and no model calls.
16. Whole file progress count.
    Case: `N = 1000` with default settings and an identity model.
    Expected progress: one report with chunk `0`, chunks `1`, and channel `0`.
17. Overlap one leaves the overlap sample uncovered as a known limit.
    Case: `N = 1000`, `C = 600`, `O = 1`, and `P = 0` with an identity model.
    Known limit: restore keeps this error for a one sample overlap.
    Expected output: the uncovered output error.
    Expected model calls: `149` windows over the mirrored channel.
    Expected progress: chunks `0` to `148` of `149`, channel `0`.
18. Zero overlap on the chunked path.
    Case: `N = 1000`, `C = 600`, `O = 0`, and `P = 0` with an identity model.
    Expected segment lengths: `600` samples 148 times, then `400`.
    Expected output: the input within `1e-6` per sample.
19. Longer model output on the whole file path.
    Case: a model that appends `999.0` to the whole mirrored channel.
    Expected output: Complete with the input length and the input samples.
    The extra sample falls away with the mirror parts.
20. Longer model output on the chunked path.
    Case: a model that appends `999.0` to each segment.
    Settings are `N = 1000`, `C = 600`, `O = 100`, and `P = 0`.
    Expected output: Complete, length `1000`, equal to the input within `1e-6`.
21. Chunk length equal to the input length uses the windowed path.
    Case: `N = 600`, `C = 600`, `O = 100`, and `P = 100`.
    A model appends `999.0` to its input.
    Expected output: Complete with length `600`.
    The mirrored length exceeds the chunk, so windows run.
22. Extra whole file sample gets no finite check.
    Case: a model appends NaN to the whole mirrored channel.
    Expected output: Complete with the input within `1e-6`.
    The extra sample falls past the retained part.
23. Extra chunked sample gets no finite check.
    Case: a model appends NaN to each segment.
    Settings are `N = 1000`, `C = 600`, `O = 100`, and `P = 0`.
    Expected output: Complete, equal to the input within `1e-6`.
24. Model error on the chunked path.
    Case: a model fails on call `1` with message `boom`.
    Settings are `N = 1000`, `C = 600`, `O = 100`, and `P = 0`.
    Expected error: the model variant with reason `boom`.
    Expected model calls: `1`.
    Expected progress: one report with chunk `0`, chunks `179`, and channel `0`.
25. Model error on the whole file path.
    Case: a model fails on call `1` with message `boom`.
    Settings are default settings with `N = 1000`.
    Expected error: the model variant with reason `boom`.
    Expected model calls: `1`.
26. Short output exact fields on the chunked path.
    Case: `N = 1000`, `C = 600`, `O = 100`, and `P = 0`.
    A model returns one sample fewer than its segment.
    Expected error fields: expected `600` and got `599`.
    Expected error text: a message that contains `shorter`.
27. Short output exact fields on the whole file path.
    Case: default settings with `N = 1000`.
    A model returns one sample fewer than the mirrored channel.
    Expected error fields: expected `89200` and got `89199`.
28. Cancel wins over a short output in the same call.
    Case: a model sets the cancel flag and returns one sample fewer.
    Case one uses chunked settings `C = 600`, `O = 100`, and `P = 0`.
    Case two uses default settings.
    Expected output in both cases: Cancelled as an outcome, not an error.
29. Non finite exact index on the whole file path.
    Case: a model sets mirrored sample `44105` to NaN with default settings.
    Expected error fields: channel `0` and index `5`.
30. Non finite exact index on the chunked path.
    Case: window `89` segment position `110` holds NaN.
    Settings are `N = 1000`, `C = 600`, `O = 100`, and `P = 0`.
    Window `89` starts at mirrored sample `44500`.
    Expected error fields: channel `0` and index `510`.
31. Positive infinity counts as non finite.
    Case: a model sets mirrored sample `44103` to positive infinity.
    Expected error fields: channel `0` and index `3`.
32. Non finite channel field on a later channel.
    Case: two channels of length `1000` with default settings.
    A model sets mirrored sample `44100` to NaN on call `2` only.
    Expected error fields: channel `1` and index `0`.
33. Channels with different lengths.
    Case: channel lengths `1000` and `800` at `C = 600`, `O = 100`, and `P = 0`.
    Expected output lengths: `1000` and `800`.
    Expected progress: chunks `0` to `178` of `179` on channel `0`.
    Then chunks `0` to `177` of `178` on channel `1`.
34. Segment formula at a new point.
    Case: `N = 1000`, `C = 400`, `O = 100`, and `P = 50`.
    The mirrored channel has `297` windows.
    Expected segment lengths: `500` samples for every window.
    Expected output: the input within `1e-6` per sample.
35. Settings failure beats a preset cancel flag.
    Case: chunk duration `0.0` with the cancel flag true at entry.
    Expected output: the settings variant with a message that contains `positive finite`.
    Expected progress reports: `0`.
    Expected model calls: `0`.
36. Settings errors do not fall back to the CPU.
    Case: a settings error value.
    Expected result: fallback returns false.
37. Starts with a step of zero panics.
    A direct call with `N > C` and `O >= C` panics.
    The panic message contains `step must be positive`.
    Case: `chunk_offsets(10000, 1000, 1000)` with a should panic test.
    Restore never gives that input through the conversion in section 4.
38. Early whole file run runs again.
    Case: a fake model moves its output 1105 samples early on the whole file path.
    Expected output: the input within `1e-5` per sample.
    Expected model calls: `3`.
    Expected progress: one report with chunk `0`, chunks `1`, and channel `0`.
39. Early first chunk of a long input runs again.
    Case: chunk `60000`, overlap `15000`, and pad `9000` over `200000` input samples.
    The first segment starts at the mirrored start and its kept part holds input samples.
    Expected output: the input within `1e-5` per sample.
    Expected model calls: more than the window count.
40. Short input with every segment at the start runs again.
    Case: `30000` input samples at chunk `100000`, overlap `20000`, and pad `30000`.
    Every segment starts at the mirrored start.
    Expected output: the input within `1e-5` per sample.
    Expected model calls: `2`.

## 11. Tests that fix sections 1 to 9

Each test below fixes the stated behavior.
The list order follows the source files.

Unit tests in the inference module:

1. `an_identity_model_reproduces_the_input`
   Fixes chunked identity output at `C = 3000`, `O = 1000`, and `P = 500` within `1e-6`.
2. `padding_wider_than_the_hop_reproduces_the_input`
   Fixes identity output when `P` exceeds the step within `1e-6`.
3. `a_degraded_edges_model_is_discarded_by_the_pad`
   Fixes pad discard in the interior at `D = 2205` and `P = 2205`.
4. `a_short_model_output_is_an_error`
   Fixes short output failure on the chunked path.
5. `only_the_provider_run_memory_non_finite_and_host_refusal_errors_fall_back_to_the_cpu`
   Fixes the fallback classification in section 9.4.
6. `the_run_and_out_of_memory_messages_name_the_reason_in_plain_words`
   Fixes run and out of memory error text.
7. `an_input_no_longer_than_one_chunk_takes_the_full_file_path`
   Fixes one whole file model call for mirrored length `89000`.
8. `the_last_segment_never_pads_past_the_mirrored_end`
   Fixes the mirrored segment lengths of section 7.2 and identity output.
   This test comes from task 36.
9. `a_chunk_before_the_last_stops_at_the_mirrored_end`
   Fixes the mirrored segment lengths of section 7.2.
   This test comes from task 48.
10. `the_last_segment_stops_at_the_mirrored_end_when_pad_is_zero`
    Fixes the mirrored segment lengths of section 7.2.
    This test comes from task 48.
11. `cancel_during_chunk_two_stops_the_run`
    Fixes progress order, call count, and Cancelled at chunk `2`.
12. `progress_reports_chunk_n_of_m_for_each_channel`
    Fixes per channel progress indices and counts.
13. `a_fake_restore_backend_drives_one_file_through_the_trait`
    Fixes progress value shape through the trait.
    A fake backend produces these values.
    The engine does not produce them in this test.
14. `chunk_offsets_cover_the_signal_without_a_redundant_final_chunk`
    Fixes the starts list in section 5 and the one chunk case.
15. `blend_weights_are_linear_ramps_at_the_edges`
    Fixes fade in and fade out lists for `L = 10` and `O = 4`.
    Fixes ramp pair sums within `1e-6`.
16. `chunk_settings_reject_invalid_durations`
    Fixes every validation rule in section 4.
17. `a_cancel_in_the_last_chunk_returns_cancelled`
    Fixes cancel detection after the last chunk model call.
18. `a_cancel_in_the_full_file_call_returns_cancelled`
    Fixes cancel detection in the whole file model call.
19. `a_cancel_in_the_last_channel_returns_cancelled`
    Fixes cancel detection in the last channel.
20. `a_short_full_file_output_is_an_error`
    Fixes short output failure on the whole file path.
21. `a_non_finite_retained_sample_is_an_error`
    Fixes non finite failure and error text substrings.
22. `a_non_finite_sample_outside_the_crop_is_not_an_error`
    Fixes acceptance of NaN in a discarded pad region.
23. `a_shifted_whole_file_run_runs_again_and_the_aligned_run_wins`
    Fixes the early check and the reruns on the whole file path.
    Fixes three model calls and one progress report.
    Fixes section 7.5 and item 38 in section 10.
24. `an_early_first_chunk_of_a_long_input_runs_again`
    Fixes the early check on a first chunk whose segment starts at the mirrored start.
    Fixes section 7.5 and item 39 in section 10.
25. `a_short_input_with_every_segment_at_the_start_runs_again`
    Fixes the early check when every segment starts at the mirrored start.
    Fixes section 7.5 and item 40 in section 10.

End to end tests through the public restore entry:

26. `e2e_inference_restore_backend_restores_a_decoded_file_channel_by_channel`
    Fixes stereo identity output within `1e-6`.
    Fixes progress on every channel with `K > 1`.
27. `e2e_inference_cancel_returns_no_channels`
    Fixes cancel at chunk `1` with `2` model calls.

Parity tests against the stock golden:

28. `inference_parity_with_stock_apollo_on_the_18s_input`
    Fixes golden agreement at chunk `6` seconds, overlap `1` second, and pad `1` second.
    The comparison skips the first and last half second of the file.
    The stock golden holds the degraded edges there.
    Max absolute difference must not exceed `1e-3`.
    RMSE must not exceed `1e-4` per channel.
29. `inference_parity_holds_across_chunk_lengths`
    Fixes golden agreement at chunk lengths `16`, `16.5`, `17`, and `19` seconds.
    The comparison skips the first and last half second as in test 28.
    Overlap is `1` second and pad is `1` second.
    The tolerances are the same as test 25.
    Lengths `16.5` and `17` reach the clamp path.
    Length `19` takes the whole file path.
    This test comes from tasks 36 and 48.

Command line golden and progress tests:

30. `e2e_restore_wav_matches_golden`
    Fixes golden agreement at fixed chunks `6` and `17` seconds.
    The tolerances and the skipped end half seconds are the same as test 28.
31. `e2e_restore_reports_one_progress_line_per_chunk`
    Fixes one stderr progress line per temporal chunk.
    Fixes indices `1` to `K` in order.
    The expected `K` comes from the starts helper.
    The overlap in the expectation is `44100` samples.
32. `e2e_restore_each_task03_fixture_decodes`
    Fixes output presence, rate, and channel count through the full pipeline.
    This test does not fix chunk mathematics.

GPU tests:

33. `gpu_restore_matches_the_cpu_restore_and_the_golden_within_srs_12_1`
    Fixes golden agreement on the GPU path at `6`, `1`, and `1` seconds.
    The GPU against CPU comparison covers the full file.
34. `gpu_out_of_memory_falls_back_to_the_cpu_and_reports_it`
    Fixes at least two CPU chunks after fallback.
    Fixes cancel at the third CPU chunk.
    This test does not fix segment mathematics.

Tests that do not fix this specification:

1. Chunk budget chooser tests.
   They fix memory choice of chunk seconds.
   They do not fix conversion or overlap add.
2. Device fallback tests with fake backends.
   They fix error classification at the device layer.
   They do not fix segment mathematics.
3. Provenance tests.
   They fix seconds text in output metadata.
   They do not fix sample conversion.

## 12. Numeric rules and tolerances

Sample counts use integer arithmetic.
Durations use `f64` seconds.
The conversion multiplies each duration by `44100.0` in `f64`.
The product rounds ties to even.
The rounded product converts to `usize` with saturation at the largest value.
The half check uses converted counts with the rule `2 * O > C`.
Weights use `f32`.
Model samples use `f32`.
The ramp divides `t` as `f32` by `F - 1` as `f32`.
Fade out reuses the same ramp values in reverse order.
The tests compare ramp values as exact `f32` fractions for `O = 4`.
Identity tests allow `1e-6` absolute error per sample.
Parity tests allow max absolute difference `1e-3`.
Parity tests allow RMSE `1e-4` per channel.
Ramp pair sums must match one within `1e-6`.
A sample in a valid chunked restore joins at most two chunks.
The overlap limit in section 4 gives that bound.
Summation order for two terms does not change the result.
Division by the weight sum happens once per sample after the joins.

## 13. Interface that callers and tests need

The following signatures must stay for unchanged callers and tests.
Types, order, and return types must stay.
Section 14 gives the final names for this list.

First signature:
`chunk_sizes(chunk_seconds: Option<f64>, overlap_seconds: f64, chunk_pad_seconds: f64) -> Result<Option<ChunkSizes>, InferenceError>`

Second signature:
`chunk_offsets(n: usize, c: usize, o: usize) -> Vec<usize>`

Third signature:
`blend_weights(length: usize, overlap: usize, fade_in: bool, fade_out: bool) -> Vec<f32>`

Fourth behavior has no current function name.
The public entry is:
`restore(channels: &[Vec<f32>], settings: &RestoreSettings, progress: &mut dyn FnMut(RestoreProgress), cancel: &AtomicBool) -> Result<RestoreOutcome, InferenceError>`

The model entry is:
`infer(samples: &[f32]) -> Result<Vec<f32>, InferenceError>`

Types that must stay:

1. `ChunkSizes` with fields `chunk`, `overlap`, and `pad` of type `usize`.
2. `RestoreSettings` with fields `chunk_seconds`, `overlap_seconds`, and `chunk_pad_seconds`.
3. `RestoreProgress` with fields `chunk`, `chunks`, and `channel`.
4. `RestoreOutcome` with variants `Complete` and `Cancelled`.
5. Every variant of `InferenceError` in section 9.4.
6. `SAMPLE_RATE` with value `44100`.
7. The method `RestoreSettings::chunk_sizes` with no arguments.
8. The backend wrapper `ChunkedInference::new` that takes one model.

Callers found in the tree:

1. The settings method calls the free conversion function.
2. The backend entry calls the settings method first.
3. The backend entry calls the per channel restore logic.
4. The per channel logic calls the starts, weights, and model entries.
5. The test in `crates/melomae-cli/tests/restore_e2e.rs` imports the starts function.
   It calls the starts function at line `371`.
6. Unit tests in the inference module call all three free functions.
7. The device layer calls the backend entry with settings from a closure.
8. The pipeline and tests call the backend entry with settings values.

A private helper gets no name in this specification.

## 14. Final names

The public interface uses these names:

1. `chunk_sizes` for the free conversion function.
2. `RestoreSettings::chunk_sizes` for the settings method.
3. `chunk_offsets` for the starts function.
4. `blend_weights` for the weights function.
5. No public name for the per channel restore logic.
   The backend entry `restore` holds that behavior.

Private helpers get no name in this specification.

## 15. Known limits and risks

The general segment start rule rests on limited points.
Tests fix the rule at the rows in section 7.2 and at item 34 in section 10.
A formula that matches those points may still differ at other points.
Progress in the whole file path rests on item 16 in section 10 at one point only.
Overflow with huge converted counts rests on item 6 in section 10 for the chunk count.
Huge overlap and huge pad counts can overflow later arithmetic.
No test covers those sums.
The relative order of the short check and the finite check has no test.
A model output that is short and non finite can give either error.
A model error in the same call that sets cancel has no test.
Stored chunks replay with no check.
The resume format separates checked runs from unchecked runs by version.
Version 4 is the first checked version.
The check covers the first chunk and the whole file path.
The last three tenths of the six-second parity clip stay early in every run tried. B-080 records that limit.

End of document.

# 71 — Continue a stopped restore inside the file

**Status:** DONE
**Phase:** 3 — Jobs and pipeline
**Depends on:** 17
**SRS:** §6, §9
**Stack:** §B, §G
**Assigned to:** Agent
**Started:** 2026-12-31
**Outcome:** Done on lane `lane/resume-file`. Each finished chunk writes its kept samples to one append-only file and syncs before the next chunk starts. A chunk takes seconds, so one sync per record costs little next to the model call. The header key holds the input hash, the model hash, the ORT version, the EP options word, chunk, overlap, and pad, the device, the sample rate, the thread count, the format version, and a decode fingerprint. Any mismatch starts the file again. The pipeline keeps one file per job beside the database. The CLI keeps one file per command in the temp folder and sweeps locked-aware stale files older than seven days at each start. The env override works in debug builds only. Gate passed 2027-01-01 at `1aaee67`, with the GPU and parity tests on the RTX 3060. GitHub run 53115608398 passed on Windows and Linux at `397e875`.

CPU kill proof (release CLI, generated 60 s stereo file, fixed 20 s chunk, four chunks per channel, log `rep/71-proof2.txt`). The killed run stopped at last channel chunk line 3 of 4 with six records stored (channel 0 chunks 0 to 3, channel 1 chunks 0 and 1). The resume file held 18 169 568 bytes. The resumed run started at chunk line 3, finished the restore in 27.7 s against 216.5 s for the uninterrupted store-off run, and its output matches the uninterrupted output byte for byte by SHA-256. The store-on uninterrupted output also matches. A first proof form with the free memory choice moved between five and four chunks under machine load, so its byte compare crossed two chunkings and proves only the within-pair resume (`rep/71-proof1.txt`).

Overhead. Whole run wall clocks under parallel lane load cannot resolve the store cost (both forms read negative, inside noise). One chunk write plus sync of 3 528 000 bytes averaged 3.61 ms on a quiet disk and 16.68 ms under load (R50 check 8, same script, max 44.79 ms). Against about 26 s of CPU model time per chunk the sync share stays at 0.014 to 0.064 percent. Against about 0.8 s per GPU chunk it reads about 0.5 percent quiet and about 2 percent under load. The under 2 percent bound holds on a quiet disk. No optimization follows the load reading.

GPU kill proof (same file, WAV out, 12 chunks in the last channel). Two uninterrupted runs differ by max abs 2.98e-08 and RMSE 2.43e-11. The killed run stopped at chunk line 2 of 12 with a 13 583 280 byte resume file. Killed plus resumed against the first uninterrupted run reads max abs 5.96e-08 and RMSE 5.11e-11. Both sit far inside SRS §12.1 (max abs 1e-3, RMSE 1e-4).

Little memory change, from the unit test with the real chooser and the exact rule of R50 check 4. One KiB above the exact fit for a recorded 12 s chunk keeps the 12 s choice. One byte under the exact fit drops the fresh choice to 11 s, and the recorded 12 s chunk still stands, because its total peak exceeds the half budget by less than one step of 541 471 232 bytes and leaves the 1 GiB host spare floor. Two steps under drops the choice to 10 s, and the restart begins at zero. For the 60 s stereo proof file the recorded 16 s total of 10 016 732 117 bytes exceeds a fresh 15 s half budget by at most 541 471 232 bytes (516.39 MiB) and stays at least 8 933 789 653 bytes under the real free memory. One step of free memory noise therefore keeps the stored work, and the peak stays within the half budget plus one step.

GPU failure restart, from the integration test. After a GPU failure the file holds CPU chunks. A CPU restart replays them. A GPU restart rewrites the header for the GPU attempt, the CPU fallback then starts at zero, and no chunk mixes across devices. No code syncs the resume folder entry (R50 F5). A power loss in the moment before the folder or file entry reaches the disk starts the next run from zero. It loses work only and never gives a wrong output. Windows has no plain folder sync to close that gap. Records addendum: the cost of the stored chunks. Measured again on 2027-01-01 with `.claygo/rep/71-proof/sync_cost.py`: 2.97 to 6.75 ms for each chunk in five runs (`.claygo/rep/71-proof/sync-2027-01-01.txt`). A GPU chunk takes about 0.8 s and a CPU chunk about 26 s, so the share is below 1 percent on the GPU and below 0.1 percent on the CPU. One earlier reading in review R50, beside parallel builds, gave 16.68 ms, which is 2.1 percent of a GPU chunk. A busy disk can pass the limit for a moment. The orchestrator ruled that the limit counts on a disk that no other program keeps busy, and ticked the box. The share is a calculation from these times. No run with the store off was timed.

## Goal

Continue a restore from its last finished chunk after the app closed, crashed, or lost power, so that a long file does not start again from zero.

## Evidence

- The owner asked for it on 2026-12-31: "Yes because this is expected UX from prior art now."
- Task 17 continues a batch, but not a file. The recovery puts an interrupted job back into the queue, and the job starts from its first chunk.
- The cost grows with the length. A CPU restore takes about three times the length of the audio (SRS §12.2 has the limit 3.24), so a stop near the end of a one-hour file loses about three hours.
- `restore_chunked` in `crates/melomae-core/src/inference/mod.rs` restores one channel after the other. Each chunk calls the model once, keeps the center part, and adds it with blend weights. The rest of the loop is cheap arithmetic.

## Scope

1. Store the kept part of each model output, before the blend, as soon as the chunk is finished. After a restart the same loop takes stored chunks from the disk and calls the model only for the rest. The blend then sees the same numbers, so the output is equal byte for byte to a run without a stop.
2. Write the chunks to one append-only file for each job, in the data folder of the app and not in the output folder. Each record holds its channel, its chunk number, its length, and a checksum. A torn last record is dropped. Decide how often the file is flushed to the disk, and record the reason.
3. A header names what the chunks belong to: the input SHA-256, the model SHA-256, the chunk, overlap, and pad sizes, the device, the sample rate, and the version of the format. A stored chunk is used only when every value matches.
4. The chunk size comes from the free memory at the start (SRS §6.4), so it can differ after a restart. Use the recorded size again when it fits into the memory now. Fits follows the tolerance rule in `docs/melomae-srs.md` §12.3: at most one chooser step over the half budget, with at least 1 GiB of host memory left free (256 MiB of video memory on the GPU pool). When it does not fit, start the file again.
5. The device must match too, because CPU and GPU results differ within the tolerance of SRS §12.1. When a GPU job falls back to the CPU in the middle, the CPU run starts from zero, as it does today.
6. Decode the input again and compare its SHA-256 with the header. A changed input starts from zero.
7. Delete the file when the job ends as done, failed, or cancelled by the user, and when its job row is gone. A closed window, a crash, and a power loss are not a cancel.
8. Limit the disk use. One hour in stereo needs about 1.3 GB (computed from the sample format, plus the overlap). When the disk has too little space or a write fails, the restore goes on without the file. It must never fail for this reason.
9. The progress event and the ETA start at the first chunk that is not stored yet.
10. A retry of a failed job starts from zero.
11. An exit handler that a later shell adds must not go through the user cancel path, because a cancel ends the job and deletes the file while an exit must keep both for the next start.

## Out of scope

- The encode stage. It takes a small part of the time and starts again.
- A pause button for the user

## Test-first plan

1. Stop a restore after chunk n with a fake model that counts its calls. Start again. The model gets only the chunks after n, and the output is equal byte for byte.
2. The same for a stop between the two channels, in the first chunk, and after the last chunk.
3. Change each value of the header in turn. Each change starts from zero.
4. Cut the file in the middle of the last record, and change one byte in an earlier record. The run uses the good records only.
5. A full disk and a folder without write access do not fail the job.
6. The file is gone after each kind of end, and after the recovery when its job row is gone.

Run the tests. They fail because no chunk is stored.

## Acceptance criteria

- [x] End the process of the release build in the middle of a real CPU restore. The next start continues, and the output is equal byte for byte to a run without a stop.
- [x] `Outcome` records the chunk numbers, the times, and the size of the stored file.
- [x] The stored chunks add less than 2 percent to the time of a restore.
- [x] The new tests failed first for the expected reason.
- [x] `pnpm verify` passes.

## Verify

```powershell
cargo test -p melomae-core inference
cargo test -p melomae-core --test pipeline
pnpm verify
```

## Most likely wrong

The claim that the output is equal byte for byte on the GPU. The CUDA provider can give small differences between two runs. When a measurement shows this, compare with the tolerance of SRS §12.1 and record it.

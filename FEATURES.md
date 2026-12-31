# Melomae features

[Back to README](README.md) · [Landing page](web/index.html) · [Contributing](CONTRIBUTING.md)

Follow one MP3 from your folder to the finished file.

## 1. You add the folder

- You drop or pick files or folders. Melomae searches each folder tree.
- The scan runs offline on your machine.
- A file with a name that is not valid Unicode gets no row. The scan shows the reason and scans the other files.
- A file Melomae cannot read keeps the other files moving. The row shows why.

## 2. Melomae measures the song

- Each file gets a reading: container, codec, bitrate, sample rate, duration, and measured cutoff.
- The cutoff sits on a 0 to 22.05 kHz scale beside the verdict.
- One verdict per file: Can restore, Little to gain, Looks converted, Already full bandwidth, or Can't read.
- A verdict is an estimate. The reading beside it drives the verdict.

## 3. You choose

- Melomae selects Can restore, Little to gain, and Looks converted by default. Already full bandwidth starts cleared.
- You can select or clear any file.
- You pick the output folder, the output format, and the device: Auto, CPU, or GPU.
- You can turn restore off for a job. The job then encodes the source audio and keeps its tags.

## 4. The song gets its strings back at home

- Apollo runs on your machine from a model the installer bundles. The first restore works offline.
- Melomae resamples the song to 44.1 kHz and restores it in chunks sized from free memory.
- The new high notes are generated.
- Progress shows chunk n of m and an ETA. Cancel takes effect within one chunk and leaves no partial output.
- A GPU failure retries on the CPU and tells you.
- Stop the app in the middle of a long file. The next start continues the file from its last finished chunk.
- One failed file does not stop the batch.

## 5. Tags and covers stay

- Every tag copies to the output, with sort fields, multi-value fields, and custom fields.
- Every embedded picture copies with its type and description. A front cover stays a front cover.
- A field the output format cannot hold lands in the job report. Melomae drops no field silently.
- Melomae looks up no tag online. It adds, corrects, and searches for nothing.

## 6. The finished file lands on its shelf

- The output mirrors your folder tree. The file keeps its name. Only the extension changes.
- Melomae writes to a temporary file first and moves it into place when it is complete.
- An output that already exists stays untouched. The job report says so. Your input files never change.
- Each output carries a provenance field with the app version, model, device, chunk settings, and date.
- Each job lands in a local history database with its input hash, verdict, settings, and result.

First run measures this machine and shows the expected minutes for a four-minute track on CPU, and on GPU when one exists.

## Formats

| Direction | Formats |
| --- | --- |
| In | MP3, M4A, WAV, AIFF, AIF, FLAC, Opus, OGG, WebM |
| Out | FLAC, 24-bit, 44.1 kHz (default) |
| Out | WAV, 32-bit float, 44.1 kHz |
| Out | Opus in Ogg, 48 kHz, 256 kb/s VBR |

## Systems

| System | Support |
| --- | --- |
| Windows 10 and 11, 64-bit | Yes |
| Linux, 64-bit, glibc 2.35 or later | Yes |
| macOS | Not available |
| Android | Not available |

## Privacy

- No network access is needed to install or run Melomae, at first run or later.
- No audio leaves your machine. Nothing uploads.
- The one network use is optional. After a consent screen, Melomae can download the CUDA runtime for GPU restore from its original sources. Decline, and the job runs on the CPU.
- Melomae lists no streaming service and no download tool.

## Limits

- The result is an approximation. Apollo writes plausible detail from patterns in its training data.
- A verdict is an estimate from one cutoff reading. You decide per file.
- An existing output file stops that file. Delete it or pick another output folder.
- Restore time grows with file length. A one-hour song takes far longer than a short one on the CPU.
- Samples outside the integer range clamp in FLAC output. The job report counts them.

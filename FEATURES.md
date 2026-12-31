# Melomae features

[Back to README](README.md) · [Landing page](web/index.html) · [Contributing](CONTRIBUTING.md)

Follow Evensong.mp3 from your folder to the shelf. Evensong is a small MP3 with a thin top end. You keep the original. Melomae puts a fuller copy beside it.

## Evensong comes home

You point Melomae at the folder that holds Evensong. Melomae walks the whole tree and lists every song it finds. Your files stay as they are.

- You drop or pick files or folders.
- The scan searches every folder inside the folders you add.
- The scan runs offline on your machine.
- A song with a name the computer cannot read as text gets no row. The scan shows the reason and scans the other songs.
- A song Melomae cannot read does not stop the scan. Its row shows why.

## Melomae measures the song

Evensong gets measured before anyone promises you anything. You see its reading beside its verdict, and the number on the scale tells you in plain words why the verdict says what it says.

- Each file gives a reading: file type, bitrate, sample rate, length, and top-end cutoff.
- The cutoff sits on a 0 to 22.05 kHz scale beside the verdict.
- One verdict per file: Can restore, Little to gain, Looks converted, Already full bandwidth, or Can't read.
- Evensong reads 16 kHz. Its verdict says Can restore.

## You choose the songs

The choice stays yours per song. Melomae marks a sensible starting set and you change any of it. Nothing restores until you say so.

- Melomae selects Can restore, Little to gain, and Looks converted by default. Already full bandwidth starts cleared.
- You can select or clear any file.
- You pick the output folder, the output format, and the device: Auto, CPU, or GPU.
- You can turn restore off for a job. The job then encodes the source audio and keeps its tags.

## Evensong gets its top end back

Now the bard sings. Evensong plays through the model on your machine and comes back brighter. You watch the piece count climb and you can stop any time.

- Apollo runs on your machine from a model the installer bundles. The first restore works offline.
- Melomae sets the song to 44.1 kHz and restores it in pieces sized to the memory free at the start.
- Progress shows how much of the song is done and how long is left.
- Cancel stops within one piece and leaves no half-finished file.
- A GPU failure retries on the CPU and tells you.
- Stop tonight and continue tomorrow. The next start continues Evensong from its last finished piece.
- One failed file does not stop the batch.
- First run measures this machine and shows the expected minutes for a four-minute track on CPU, and on GPU when one exists.

## The words and the picture stay

Evensong keeps its name tag and its cover. The fuller sound carries the same words. Nothing about the song gets lost on the way.

- Every tag copies to the output, with sort fields, repeated values, and your own extra fields.
- Every embedded picture copies with its type and description. A front cover stays a front cover.
- A field the output format cannot hold lands in the job report. Melomae drops no field silently.
- Melomae looks up no tag online. It adds, corrects, and searches for nothing.

## Evensong takes its place on the shelf

The finished Evensong lands where its folder says it belongs. Same shelf, same name, fuller sound. The thin original stays untouched for comparison.

- The output mirrors your folder tree. The file keeps its name. Only the extension changes.
- Melomae writes a temporary copy first and puts it in place when whole.
- An output that already exists stays untouched. The job report says so. Your input files never change.
- Each output carries a permanent note that says how it was made: app version, model, device, and date.
- Melomae records each job in a local history book with the song's fingerprint, its verdict, the settings, and the result.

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

- The new high notes are generated.
- The result is an approximation. Apollo writes plausible detail from patterns in its training data.
- A verdict is an estimate from one cutoff reading. You decide per file.
- An existing output file stops that file. Delete it or pick another output folder.
- Restore time grows with file length. A one-hour song takes far longer than a short one on the CPU.
- Sound louder than an integer format can hold gets trimmed to fit. The job report counts the trimmed samples.

## For the curious

- A chunk is one piece of restored audio. Chunk n of m counts the pieces. The ETA estimates the time left.
- The container is the file format that wraps the audio, such as MP3 or FLAC. Melomae reads the container and the codec inside it.
- The provenance field is the permanent note in each output. WAV carries it as ID3 `TXXX:MELOMAE_PROVENANCE`. FLAC and Opus carry it as the `MELOMAE_PROVENANCE` comment. Its value lists the app version, the model name or `none`, the model checksum, the device, the chunk settings, and the date. Earlier notes stay. Melomae adds its own.
- The input hash is the SHA-256 of the input file. The history book stores it with each job. A failed job may omit it when the file could not be read to its end.
- A name that is not valid Unicode gets no row. The scan records the skip and shows the reason.
- Clamp means trimming a sample to the range the format holds. For integer output, samples outside plus or minus 1.0 clamp to the edge.

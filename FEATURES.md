# Melomae features

[Back to README](README.md) · [Landing page](https://whitelicorice.github.io/melomae/) · [Contributing](CONTRIBUTING.md)

## Scan

- Add files or folders. Melomae searches every folder inside them.
- Each song shows its file type, bitrate, sample rate, length, and top-end cutoff.
- Each song gets one verdict: Can restore, Little to gain, Looks converted, Already full bandwidth, or Can't read.
- A song that Melomae cannot read does not stop the scan. You see the reason.

## Choose

- Melomae selects every song it can read, except those already at full bandwidth. You can change any selection.
- Pick the output folder, the format, the bitrate, and the device: Auto, CPU, or GPU.
- Turn restore off to only convert songs to another format.
- Remove a song from the list, or remove all. Your files stay on disk.

## Restore

- Apollo, the restoration model, comes with the installer and runs on your computer.
- You see the progress and the time left.
- Cancel at any time. No half-finished file stays behind.
- Stop today and continue later. Melomae resumes from the last finished part of the song.
- If the GPU fails, Melomae continues on the CPU and tells you.
- The GPU setup is for Windows with an NVIDIA graphics card. It may need a restart of Melomae to take effect.
- One failed song does not stop the others. Retry a failed or cancelled song from the queue.
- The first run measures your computer and shows how long a four-minute song takes.

## Compare

- Play the original and the restored song at the same volume, and switch between them.
- See the source and restored spectrograms side by side, and see what came back.
- Take a blind test to check whether you hear the difference.

## Keep

- Your original files never change.
- Tags and cover art copy to the new file. The job report lists any tag that the format cannot hold.
- The output keeps your folder layout and file names. Only the extension changes.
- Melomae never overwrites an existing file.
- Each output carries a note with the app version, the model, the device, and the date.
- History lists your past jobs, their settings, and their results.

## Settings

- Save your usual output folder, format, bitrate, and device.
- Use the light theme, the dark theme, or the one your system uses.

## Formats

| Direction | Format | Sample rate | Bitrate in kb/s |
| --- | --- | --- | --- |
| In | MP3, M4A, WAV, AIFF, AIF, FLAC, Opus, OGG, WebM | | |
| Out | FLAC, 24-bit (default) | 44.1 kHz | |
| Out | WAV, 32-bit float | 44.1 kHz | |
| Out | MP3 | 44.1 kHz | 128, 192, 256, 320 (default) |
| Out | Ogg Vorbis | 44.1 kHz | About 128, 192, 256, 320 (default), 500 |
| Out | Opus | 48 kHz | 128, 192, 256 (default), 320 |

## Systems

| System | Support |
| --- | --- |
| Windows 10 and 11, 64-bit | Yes |
| Linux, 64-bit, glibc 2.35 or later | Yes, on the CPU |
| macOS | No |
| Android | No |

## Privacy

- Your music never leaves your computer.
- Melomae works offline. Only the optional GPU download uses the network, and it asks you first.

## Limits

- The model generates the new high notes. They are a close guess, not the original recording.
- A verdict is an estimate. You decide for each song.
- The output folder cannot be inside a folder that you restore.
- Long songs take longer, most of all on the CPU.
- Sound that is too loud for the format is trimmed. The job report counts the trimmed samples.

## Technical details

- WAV and MP3 store the note as ID3 `TXXX:MELOMAE_PROVENANCE`. FLAC, Ogg Vorbis, and Opus store it as the `MELOMAE_PROVENANCE` comment. It also holds the model checksum and the chunk settings. Earlier notes stay.
- History stores the SHA-256 of each input file, unless Melomae could not read the file to its end.

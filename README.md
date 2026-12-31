# Melomae

Your songs are missing strings.

Brighter, fuller versions of the songs you already own. Melomae restores a music collection you already own, on your own machine. No audio leaves the house.

<img src="docs/images/landing.png" alt="The Melomae landing page. Strings run across a lute, a file list shows measured cutoffs, and a bard plays in a lit house window." width="840">

## Why you want it

- **See the missing top end.** Each file shows its measured cutoff and a verdict before you spend an hour of computer time restoring a batch that gains nothing.
- **Same names, same covers, same shelves.** Tags and pictures stay. The folder tree mirrors yours.
- **Everything stays home.** Restore runs offline on your machine.
- **Pick the output.** FLAC by default, or WAV or Opus.
- **One failure stops nothing.** A failed file does not stop the batch.
- **Free and open source.** GPL-3.0-only. No account.

## Install

No release is published yet. Melomae runs on Windows 10 and 11 and on Linux with glibc 2.35 or later. To build from source, follow [CONTRIBUTING.md](CONTRIBUTING.md).

## Links

- [Features](FEATURES.md) follows one song from folder to finished file.
- [Voice](VOICE.md) holds the rules for every word Melomae shows.
- [Contributing](CONTRIBUTING.md) holds the developer setup and the gate.

Melomae, after the French mélomane, a lover of music.

## License

Melomae is licensed under the GNU General Public License, version 3 only.
Some files in this repository use other licenses. README.md lists them.
Copyright (C) 2026 Rene Andre Bedonia Jocsing. The full text is in `LICENSE`.
`LICENSE-EXCEPTIONS` states an additional permission under section 7 of
that License. It covers the NVIDIA libraries that Melomae loads at run
time for its CUDA path. It applies only to Melomae code that the project
holds or has the right to license under `CLA.md`.

Files in this repository use these licenses:

| Path | License |
| --- | --- |
| The Melomae code | GPL-3.0-only with the section 7 permission in `LICENSE-EXCEPTIONS` |
| `models/apollo.onnx` | CC BY-SA 4.0 |
| `tools/export/vendor/` | CC BY-SA 4.0 |
| `fixtures/ori_wav.wav` | CC BY-SA 4.0 |
| `tools/parity/input_wav.wav` | CC BY-SA 4.0 |
| `.vendored/impeccable` and the `impeccable` skill copies | Apache-2.0 |
| `.vendored/ponytail` and the `ponytail*` skill copies | MIT |

`tools/export/real_dsp.py` carries the Apollo attribution.
The model notice is in `models/NOTICE.md`.

## Attribution

Melomae uses [Apollo](https://github.com/JusperLee/Apollo) under the hood:

```bibtex
@inproceedings{li2025apollo,
  title={Apollo: Band-sequence Modeling for High-Quality Music Restoration in Compressed Audio},
  author={Li, Kai and Luo, Yi},
  booktitle={IEEE International Conference on Acoustics, Speech and Signal Processing (ICASSP)},
  year={2025},
  organization={IEEE}
}
```

Apollo's code and weights are licensed CC BY-SA 4.0.
Melomae converts the model to ONNX. `docs/melomae-stack.md`
records the pinned revision and the checkpoint checksum.

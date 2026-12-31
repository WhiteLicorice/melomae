# Melomae

Your songs are missing strings.

Brighter, fuller versions of the songs you already own. Melomae restores your music collection on your own machine. No audio leaves the house.

<a href="https://whitelicorice.github.io/melomae/#hear"><img src="docs/images/sound.jpg" alt="Sound pictures of the same 25 seconds. As it is: the top half is empty. Restrung: the top half is full of new detail." width="840"></a>

“Tell My Ma” by Hanging Stones · [CC BY-SA 3.0](https://creativecommons.org/licenses/by-sa/3.0/) · [archive.org](https://archive.org/details/HangingStonesDemoCuts) · [Excerpt, changed](web/audio/LICENSES.md).

## Why you want it

- **Brighter, fuller sound.** The songs you own get their top end back.
- **See the missing top end.** Each file shows its cutoff and verdict before you choose.
- **Same names, same covers, same shelves.** Tags, pictures, and folders stay as they are.
- **Nothing leaves the house.** Restore runs offline on your machine.
- **Stop tonight, continue tomorrow.** A stopped job picks up where it left off.
- **Free and open source.** GPL-3.0-only. No account needed.

## Install

No release is published yet. Melomae runs on Windows 10 and 11 and on Linux with glibc 2.35 or later. To build from source, follow [CONTRIBUTING.md](CONTRIBUTING.md).

## Links

- [Features](FEATURES.md) follows one song from folder to finished file.
- [Contributing](CONTRIBUTING.md) holds the developer setup, the gate, and the voice guide.

Melomae, after the French mélomane, a lover of music.

## Install on Windows

The Windows installer has no code signature. Windows shows a warning for an unsigned app. You can check the download before you run it.

1. Download `Melomae_0.1.0_x64-setup.exe` and `Melomae_0.1.0_x64-setup.exe.sha256` from the release page. Put both files in one folder.
2. Open a command window in that folder. Run `certutil -hashfile Melomae_0.1.0_x64-setup.exe SHA256`.
3. Open the `.sha256` file in a text editor. The value in the file must match the value from step 2. Stop when the values differ.
4. Double-click the installer. Click Install. The installer needs no administrator rights.
5. Windows may show a blue window. It says that Windows protected your PC. Click "More info". Click "Run anyway".
6. Wait for the install to finish. Click Finish. Start Melomae from the Start menu.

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
| `web/audio/tellmyma-*.m4a` ("Tell My Ma" by Hanging Stones), `web/audio/karjala-*.m4a` ("Karjala" by Valkyrend Variete) | CC BY-SA 3.0. Each clip carries its entry in `web/audio/LICENSES.md`. |
| `web/audio/barthelasse-*.m4a` ("La Barthelasse" by Stefano Baldan) | CC BY 4.0. Each clip carries its entry in `web/audio/LICENSES.md`. |
| `web/audio/willow-*.m4a` ("The Willow Tree" by Fern Vale) | CC BY-SA 4.0. Each clip carries its entry in `web/audio/LICENSES.md`. |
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

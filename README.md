<div align="center">
  <img src="https://whitelicorice.github.io/melomae/icon.svg" alt="Melomae app icon" width="96" height="96">

  <h1>Melomae</h1>

  <p><strong>Your songs are missing strings.</strong></p>

  <p>Melomae puts them back, in lossless FLAC. It all happens on your own machine. No audio leaves the house.</p>

  <p>
    <a href="https://github.com/WhiteLicorice/melomae/releases/latest">Download</a> ·
    <a href="https://whitelicorice.github.io/melomae/#hear">Hear it</a> ·
    <a href="FEATURES.md">Features</a> ·
    <a href="CONTRIBUTING.md">Contributing</a>
  </p>

  <a href="https://whitelicorice.github.io/melomae/#hear"><img src="docs/images/sound.jpg" alt="Sound pictures of the same 25 seconds. As it is: the top half is empty. Restrung: the top half is full of new detail." width="840"></a>

  *Click this. Go on.*

  “Tell My Ma” by Hanging Stones · [CC BY-SA 3.0](https://creativecommons.org/licenses/by-sa/3.0/) · [archive.org](https://archive.org/details/HangingStonesDemoCuts) · [Excerpt, changed](web/audio/LICENSES.md).
</div>

## Why you want it

- **Lossless files.** Your songs come out as 24-bit FLAC, with new highs where the old file has gaps.
- **Your format.** FLAC and WAV, MP3 and Opus up to 320 kb/s, or Ogg Vorbis up to 500 kb/s.
- **See the missing top end.** Each file shows its cutoff and verdict before you choose.
- **Same names, same covers, same shelves.** Tags, pictures, and folders stay as they are.
- **Nothing leaves the house.** Restore runs offline on your machine.
- **Stop tonight, continue tomorrow.** A stopped job picks up where it left off, or just leave it overnight.
- **Free and open source.** GPL-3.0-only. No account needed.

## Restring your first song

As available in releases:

1. Download Melomae from [GitHub Releases](https://github.com/WhiteLicorice/melomae/releases/latest), then install it:
   - **Windows 10 or 11:** run the `setup.exe` file. Windows may warn you because the app isn't signed. Click "More info", then "Run anyway".
     - Melomae also needs the Microsoft Visual C++ runtime, available at https://aka.ms/vc14/vc_redist.x64.exe.
   - **Linux:** run the `.AppImage`, or install the `.deb`. It needs glibc 2.35 or later.
2. Pick a folder for the new files.
3. Drop your music in and press **Restore**.

[INSTALLING.md](INSTALLING.md) shows how to check the download. Nightly pre-releases stand on the releases page. They are not the latest release.

## Links

- [Features](FEATURES.md) lists what Melomae does, its formats, and its limits.
- [Contributing](CONTRIBUTING.md) holds the developer setup, the gate, and the voice guide.

_Melomae, after the French mélomane, a lover of music._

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

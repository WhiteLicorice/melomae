# Install Melomae

No release is published yet. To build from source, follow [CONTRIBUTING.md](CONTRIBUTING.md).

## Windows

1. Download the `setup.exe` file and its `.sha256` file from the release page.
2. Double-click the `setup.exe` file. Windows may show a blue window, because the installer has no code signature yet. Click "More info", then "Run anyway".
3. Click Install. Click Finish.
4. Start Melomae from the Start menu.

The installer never asks for administrator rights. Cancel it if Windows asks for them.

Melomae needs the Microsoft WebView2 runtime. Windows 11 has it, and most Windows 10 machines too. The installer downloads it from Microsoft when it is missing.

### Check the download

Do this before step 2 if you want proof that nobody changed the file.

1. Open a command window in the download folder.
2. Run `certutil -hashfile <name of the setup.exe file> SHA256`.
3. Open the `.sha256` file in a text editor. Both values must match. Delete the download if they differ.

# Install Melomae

No release is published yet. To build from source, follow [CONTRIBUTING.md](CONTRIBUTING.md).

## Windows

1. Download the `setup.exe` file and its `.sha256` file from the release page.
2. Optional: check the download. Open a command window in the download folder. Run `certutil -hashfile <name of the setup.exe file> SHA256`. Open the `.sha256` file in a text editor. Both values must match. Delete the download if they differ.
3. Double-click the `setup.exe` file. Windows may show a blue window, because the installer has no code signature yet. Click "More info", then "Run anyway".
4. Click Install. Click Finish.
5. Start Melomae from the Start menu.
6. If Melomae asks for the Microsoft Visual C++ runtime, follow its button, or install it from `https://aka.ms/vc14/vc_redist.x64.exe`. Windows asks for administrator rights for that one.

The installer never asks for administrator rights. Cancel it if Windows asks for them.

Melomae needs the Microsoft WebView2 runtime. Windows 11 has it, and most Windows 10 machines too. The installer downloads it from Microsoft when it is missing.

## Update

Close Melomae first. Then run the new `setup.exe` file over the current install. Your history, settings, stopped restores, and graphics card files stay. Both choices of the wizard keep them.

## Uninstall

Open Settings, Apps, Melomae. Click Uninstall.

The uninstaller removes the program files. It also removes the downloaded GPU runtime and the files of stopped restores. Those files can be gigabytes. Your history and your settings stay. Tick "Delete the application data" in the uninstaller to remove them too. Your songs and your output folders stay in every case.

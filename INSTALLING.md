# Install Melomae

Download the files from the [latest stable release](https://github.com/WhiteLicorice/melomae/releases/latest). To build from source, follow [CONTRIBUTING.md](CONTRIBUTING.md).

## Windows

1. Download the `setup.exe` file and `SHA256SUMS.txt` from the release page.
2. Optional: check the download. Open a command window in the download folder. Run `certutil -hashfile <name of the setup.exe file> SHA256`. Open `SHA256SUMS.txt` in a text editor. Find the line for the setup file. Both values must match. Delete the download if they differ.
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

A file that another program holds open stays. If you ticked that box and a folder is still there, delete it by hand: `%APPDATA%\io.github.whitelicorice.melomae` or `%LOCALAPPDATA%\io.github.whitelicorice.melomae`.

## Linux

Melomae needs a 64-bit Linux system with glibc 2.35 or newer. The Linux walks ran on Ubuntu 22.04 and on Ubuntu 24.04. The `.deb` file is for Ubuntu and Debian. The AppImage file is for other Linux distributions.

Two files exist. Use the `.deb` file for a normal install. Use the AppImage file to run Melomae with no install.

### The .deb file

1. Download the `.deb` file and `SHA256SUMS.txt`.
2. Check the download. The steps stand below.
3. Run `sudo apt install ./<name of the .deb file>`. Apt installs the libraries that Melomae needs. You install no library by hand. On Ubuntu 24.04 apt takes the t64 library names. The package lists both names.
4. Start Melomae from the applications menu. Or run `melomae` in a terminal.

To remove Melomae, run `sudo apt remove melomae`.

### The AppImage file

The AppImage file needs FUSE. FUSE mounts the file at run time. Most desktop installs have FUSE. A server install may not have it.

1. Download the AppImage file and `SHA256SUMS.txt`.
2. Check the download. The steps stand below.
3. Install FUSE if your system has no FUSE. On Ubuntu 22.04 run `sudo apt install libfuse2`. On Ubuntu 24.04 run `sudo apt install libfuse2t64`.
4. Run `chmod +x <name of the AppImage file>`.
5. Run `./<name of the AppImage file>`.

If the file does not start and no FUSE mount works, run `./<name of the AppImage file> --appimage-extract-and-run` instead. This form needs no FUSE. It writes the file contents to a temp folder at each start.

To remove Melomae, delete the AppImage file.

### Check the download

Do this before you install or run a file.

1. Open a terminal in the download folder.
2. Run `sha256sum -c SHA256SUMS.txt`.
3. The command must print `OK` for each file that stands in the folder. Delete the download if it prints a different result.

### What an uninstall leaves

An uninstall removes the program files. It does not remove your data.

Melomae keeps its database in `~/.local/share/io.github.whitelicorice.melomae/`. The folder holds `melomae.db` and the web view data of the app. The folder stays after an uninstall. Delete the folder if you want no trace of the app data.

Melomae can keep download files in `~/.cache/io.github.whitelicorice.melomae/`. The app creates this folder at the first start. It stays empty, because the GPU setup is for Windows. The folder stays after an uninstall. Delete the folder if you want no trace of it.

Melomae writes no files to `~/.config/`.

Your restored files stay in the output folder that you chose. An uninstall does not touch them.

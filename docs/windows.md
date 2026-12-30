# Run Globe ADE on Windows with WSLg

`Globe.exe` is a Windows launcher. The Linux version of Globe draws the window through WSLg. Git, provider CLIs, credentials, projects and chats use the selected Linux distribution. Each distribution has its own Start menu shortcut.

## Set up Globe

1. Use 64-bit Windows with .NET Framework 4.8, WSL 2 and WSLg already configured. In PowerShell, run `wsl.exe --list --verbose` and choose a version 2 distribution with a regular default user.
2. In that distribution, check that Linux GUI apps work. Globe needs Python 3.9 or later with `lzma`, `wslpath`, glibc 2.39 or later and a Vulkan driver. On Ubuntu 24.04 the runtime packages include `libvulkan1 mesa-vulkan-drivers libwayland-client0 libxkbcommon0 libxkbcommon-x11-0 libfontconfig1 libfreetype6 sqlite3`. Set up Git and your agent CLIs there.
3. Extract `globe-<version>-windows-x86_64.zip` into a permanent folder. Keep `Globe.exe` there. Get the matching Linux `.tar.xz` from the same trusted release. Leave the archive compressed and keep its original name on a local drive mounted in WSL. Use `uname -m` in the distribution to check the architecture.
4. Double-click **Globe.exe**, choose the distribution and browse to the Linux archive. If you already installed Globe at `~/.local/bin/globe-ade`, choose **Use the existing ~/.local/bin/globe-ade** instead.
5. Select **Install**, then open **Globe ADE (your distribution)** from Start. The launcher never installs WSL, downloads software, or changes machine settings.

## Open a project

From the extracted folder in PowerShell, use a Linux path, a Windows drive path or a WSL share for that distribution. Omit the path to open Globe by itself. Add `--installed` when using an existing Linux installation.

```powershell
.\Globe.exe launch --distro Ubuntu-24.04 '/home/me/Étude 1'
.\Globe.exe launch --distro Ubuntu-24.04 'C:\Work\Research & Design'
.\Globe.exe launch --distro Ubuntu-24.04 --installed '\\wsl.localhost\Ubuntu-24.04\home\me\研究'
```

## Deploy or remove Globe

Run setup as the Windows user who owns the distribution. For managed deployments, configure Globe policy inside each distribution. Run `~/.globe-ade-wsl/globe policy show` there to verify it. The launcher does not transfer Windows registry policies.

For unattended deployments, add `--quiet` and wait for the process. Exit code 0 means success and 1 means failure. Supply `--sha256` with the expected Linux archive digest from a trusted release manifest to pin the payload.

```powershell
$arguments = 'install --distro "Ubuntu-24.04" --archive "C:\Release Files\globe-0.3.0-linux-x86_64.tar.xz" --quiet'
$setup = Start-Process .\Globe.exe -ArgumentList $arguments -Wait -PassThru
if ($setup.ExitCode -ne 0) { throw 'Globe installation failed' }
```

To update, replace the launcher in place and repeat setup with the new release. To use the existing Linux installation or remove the shortcut, run the appropriate command.

```powershell
.\Globe.exe install --distro Ubuntu-24.04 --installed
.\Globe.exe uninstall --distro Ubuntu-24.04
```

Uninstall removes that shortcut and the managed binary in `~/.globe-ade-wsl`. It leaves `~/.local/bin/globe-ade`, chats, projects and agent profiles intact. After removing all shortcuts, delete the extracted Windows folder if you no longer need it.

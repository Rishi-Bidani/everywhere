# Roadmap

Everywhere targets Windows only for now. These are planned, not promised.

## Search inside WSL

WSL 2 keeps each distro's files in a virtual disk (`ext4.vhdx`) that Windows can't read directly.
They're only reachable through `\\wsl.localhost\<distro>\...`, which Everywhere skips today as it
isn't a local drive.

The plan:

- **Never start WSL.** Opening `\\wsl.localhost` boots the WSL VM, which costs hundreds of MB. Only
  scan a distro that is already running (`wsl --list --running`).
- **Scan home folders, not the whole distro.** `/home/<user>` plus folders the user adds. Skip
  `/proc`, `/sys`, `/dev`, and `/mnt` (that's the Windows drives again).
- **Keep the last scan when the distro stops**, so its results stay searchable. Opening one starts
  the distro, as Explorer would.
- **Refresh while it runs** by comparing folders' last-changed times every few minutes and
  re-reading only those that changed, as `updatedb` does. There is no change journal to follow.
- **Skip Docker Desktop's distros** (`docker-desktop`, `docker-desktop-data`).
- **Off by default**, with a WSL switch in Settings and perhaps a Linux filter chip.

Things to watch:

- Reading through `\\wsl.localhost` goes over 9P, which is far slower than the NTFS scan.
- Paths are case-sensitive and can hold characters Windows paths can't.

Later, if the refresh delay matters: a small helper inside the distro that watches home folders with
inotify and sends changes to Everywhere, for live results.

## Code signing

Sign `everywhere.exe` and the setup program so Windows shows a verified publisher instead of
"Unknown publisher". Needs a certificate (Microsoft Trusted Signing, or an OV certificate on a
hardware token), then a `SignTool` line in `installer/everywhere.iss` and a signing step in the
release workflow.

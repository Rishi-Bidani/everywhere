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

## Folder sizes

Showing each folder's total size in the file explorer was tried in December 2026 and shelved as too
slow. The index holds names only, so a folder's size has to come from disk.

What was measured, on an SSD, with Windows' cache warm unless noted:

| Folder | Files | Folders | Walk, warm | Walk, cold |
| --- | --: | --: | --: | --: |
| Downloads | 1,053 | 78 | 8 ms | 14 ms |
| `D:\development` | 389,000 | 61,000 | 7–9 s | 50 s |
| `C:\Windows` | 177,000 | 140,000 | 18 s | 37 s |
| A user profile, 153 GB | 957,000 | 189,000 | 23 s | 57 s |

"Walk" is one thread listing every folder inside and adding up the sizes that come with each
listing (`FindFirstFileExW`), skipping links and junctions. Its time follows the number of folders
more than the number of files. It needs no memory beyond the list of folders still to visit.

Tried and rejected:

- **Paths from the index, then a size read per file.** With the paths already in hand, reading
  389,000 sizes takes 4.6 s on one thread and 1.5 s on eight, but a cold disk took 66 s on one
  thread. Getting the paths out of the index is the slow part: names are stored packed for search
  to scan all at once, and unpacking them one folder at a time took about 450 µs per folder, 31 s
  for `D:\development` in all, and raised peak memory by about 9 MB. Spelling out all the paths
  at once instead would take about 95 MB.
- **Storing sizes in the index.** Instant everywhere, but about 24 MB more for 3 million files,
  which breaks the 50 MB promise. Keeping folder totals alone would still need every file's size
  to stay correct as files change.

A version that walked the disk in the background for the folders on screen, behind an off-by-default
setting, worked and cost no measurable memory, but big folders took too long to fill in to be
useful.

Ideas for when this comes back:

- **Walk several folders at once.** Untried. Likely a few times faster when cached, much less
  from a cold disk. Check the memory each thread adds.
- **Read the MFT.** `src/ntfs/` can already read it, and one pass gives every file's size with no
  per-folder cost. Needs administrator rights, so an elevated service, as for indexing files the
  normal scan can't see.
- **Remember totals between runs** and only redo folders whose contents changed, using the change
  journal the index already follows.

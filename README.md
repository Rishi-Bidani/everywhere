# Everywhere

Instant file search for Windows in native Rust. 3 million files in under 50 MB of RAM.

## Build and run

Needs Rust (MSVC toolchain), the Visual Studio C++ build tools (for zstd) and the Windows SDK.

```powershell
cargo build --release
.\target\release\everywhere.exe                # open
.\target\release\everywhere.exe --background   # start in the tray
.\target\release\everywhere.exe --quit         # exit
.\target\release\everywhere.exe --install      # install or update, and start at sign-in
.\target\release\everywhere.exe --uninstall    # undo that
```

`--install` needs no admin. It copies the exe to `%LOCALAPPDATA%\Programs\Everywhere`, adds a per-user
startup entry (Task Manager can switch it off) and starts it in the tray. The installed copy doesn't
lock the build, so to update, rebuild and run `--install` again.

If `cargo` is not found, add `%USERPROFILE%\.cargo\bin` to your PATH.

### Installer

```powershell
winget install JRSoftware.InnoSetup --scope user   # once
.\installer\build.ps1                               # makes target\installer\EverywhereSetup-<version>.exe
```

The setup program installs to the same place as `--install`, also without admin, and adds a Start
menu shortcut, an optional desktop shortcut and a "Start Everywhere when I sign in" choice. Running a
newer one over an older install updates it. `/VERYSILENT` installs or updates without asking and
leaves it running in the tray.

To uninstall, use "Uninstall Everywhere" in the Start menu, Everywhere in Settings > Apps, or
`everywhere --uninstall`, which hands over to the same uninstaller when the setup program did the
installing. It stops Everywhere and removes the program, its shortcuts, the startup entry and
`%LOCALAPPDATA%\Everywhere`, which holds the index, recent files and settings.

### Releases

`.github/workflows/build.yml` runs on GitHub. Every push and pull request is checked (format,
clippy, tests) and builds the setup program, which is kept as a download on the run's page. To
publish a release, bump `version` in `Cargo.toml`, commit, then tag and push:

```powershell
git tag v0.2.0
git push origin v0.2.0
```

That creates a GitHub release with the setup program, the bare exe and their SHA-256 sums. The
tag has to match the version in `Cargo.toml`, or the build stops. Planned features are in
[ROADMAP.md](ROADMAP.md).

### Updates

The installed copy checks GitHub for a newer release a minute after it starts and then once a day.
When there is one, Windows shows a notification; clicking it, or "Update to …" in the tray menu,
downloads that release's setup program, checks it against the release's SHA-256 sums and runs it
silently. It stops Everywhere, replaces it and starts it again in the tray, which then says it was
updated. "Check for updates" in the tray menu checks straight away.

The daily check only asks `github.com` which release is the latest, and sends nothing about you or
your files. Untick "Check for updates daily" in the tray menu to stop it (saved as `updates=off`
in `settings.txt`). Copies run from anywhere other than the install folder, such as a build or the
bare exe, never check.

The first launch indexes every fixed drive, which takes a minute or two. You can search while it
runs. After that it stays current by following each drive's NTFS change journal, within about a
second and a half. The journal also records what happened while Everywhere was closed, so a launch catches up in
about a second, from the index saved in `%LOCALAPPDATA%\Everywhere\index.bin`.

## Recent changes

With nothing typed, the list is the files you updated most recently. The filters work on it too, and
Folders shows folders that were created, renamed or changed. It updates within about five seconds, and
holds still while you scroll or move the pointer over it. Nothing is selected until you press Down or
click, so Enter can't open a file that just landed on top.

Over 95% of changes on a PC are software talking to itself, so `Windows`, `AppData`, `.git`, build
output and the like are hidden. "Show app noise" or Ctrl+H shows them. The rules are in
`src/recent/noise.rs`.

Learning a changed file's name means opening it for an instant, and Windows won't rename a folder
while anything inside is open. So noise is only opened while you are looking at it, and other files
three seconds after they were written, when installers and builds are done renaming.

Changes come from the change journal. A busy drive's journal only holds hours, so the first launch
also reads dates from disk once, in under a minute. The newest 400 of each category are kept, and
150 of each for noise, in `%LOCALAPPDATA%\Everywhere\recent.bin`. If a burst of files pushes
older ones out and is then deleted, the dates are read again to fill the gap, at most every 10 minutes.

## Themes

Settings, from the gear at the end of the filters, Ctrl+, or the tray icon's menu, shows each theme
as it would look, and a click switches to it. Windows 11, the default, looks like the new File
Explorer: Segoe UI Variable, a grey header holding a slim search box and the filters, small rounded
corners, grey highlights marked with a pill in your Windows accent color, and colored icons without
tiles. Melted pours butter, tangerine and raspberry off the search bar. Plain keeps the chunky bar
and drops the drips. Wizard looks like an old setup wizard, with grey 3D buttons, a sunken text box,
a navy title bar and Tahoma. All but Wizard follow the Windows light or dark setting; Wizard is
always grey, as those wizards were. The choice is saved in `%LOCALAPPDATA%\Everywhere\settings.txt`.
The accent color is read at start, so a change shows after Everywhere restarts.

Under the themes, the Colored icons switch turns off each kind's color, leaving every file and
folder icon grey in any theme. Fade hidden items, on by default, draws hidden and system files and
app noise (the things Recent leaves out, like dot folders in your profile) faint wherever they show.
Files get an icon for their type, like PDFs, archives, spreadsheets, scripts, fonts and disk images,
in their category's color; PDFs are red.

A theme is one file in `src/ui/theme/`. It picks the colors, fonts, roundness, a few sizes (the
search bar's among them) and words, and draws the shapes behind things: the backdrop, search bar,
clear button, chosen filter, icon tiles, selected row, scrollbar and footer. The layout and text stay the same. To add one, implement `Theme` and list it in `THEMES`.

## Searching

| Query | Finds |
| --- | --- |
| `annual report` | names containing both words, in any order |
| `"annual report"` | that exact phrase |
| `*.pdf`, `photo?.png` | wildcard match on the whole name |
| `ext:png,jpg` | by extension |
| `file:setup`, `folder:setup` | only files, or only folders |
| `src\main` | part of the path (`/` works too) |
| `report !draft` | excludes a word |

| Key | Action |
| --- | --- |
| Ctrl+Alt+Space | show or hide, from anywhere |
| Up, Down, PgUp, PgDn | move the selection |
| Enter | open |
| Ctrl+Enter | show in folder |
| Ctrl+Shift+C | copy path |
| Tab, Shift+Tab | change filter |
| Ctrl+H | show or hide app noise in recent changes |
| Ctrl+1, Ctrl+2, Ctrl+3 | sort by name, size or date modified; again to reverse |
| Ctrl+0 | back to the best matches first |
| Esc | clear, then hide |

## Sorting

Recent changes can be sorted the same way, by name, size or when they changed, which needs no
reading from disk as they already know. Changed goes newest first, as they come anyway; click it
again for the oldest first. One choice covers both lists.

Matches come best first. Click Name, Size or Date modified over them to sort by that instead:
names A to Z with folders first and numbers in order (`file2` before `file10`), the biggest or the
newest first. Click again to reverse it, and a third time to go back to the best matches. The
choice is remembered.

The index holds names only, so sorting by size or date reads them from disk for every match: about
2 seconds for 50,000 files read recently, longer from a cold disk, while the footer counts them. The
matches are spelled out first, in about half a second, so the index keeps up with changes while the
disk is read. What was read is trusted for 30 seconds, or until something in its folder changes, so
typing another letter or a refresh only reads what's new: sorting the same 50,000 again takes about
half a second. Memory peaks at 49 MB. Up to 50,000 matches are sorted; past that, the best 50,000
are, and the footer says so. Folders have no size, so they go last when sorting by size.

Closing the window keeps it in the tray. Right-click the tray icon to exit.

Files without an extension, or ending in a dot or space, are shown in their folder instead of opened,
because Windows can resolve those paths to a different file (`setup` to `setup.exe`).

## Browsing

Everywhere is also a file explorer. Enter on a folder, in matches or recent changes, opens it in
the window. Above the list are back, forward and up, and the folders on the way to where you are.
Up from a drive goes to This PC, with your own folders and each drive's free space, and up from
there goes back to searching everywhere. `everywhere.exe D:\Projects` opens a folder, and typing a
path such as `%USERPROFILE%\Downloads` into the search box and pressing Enter goes there.

Down the left, as in Explorer, are Everywhere, This PC, your own folders and your drives, with the
one you're in lit up. Files can be dropped on them, and right-clicking one gives Explorer's menu for
it. Windows narrower than about 860 pixels leave it out, to keep room for sizes and dates.

The filters only narrow a search, so they stay out of the way until you type, then slide open under
the search bar. A filter still chosen when the text is cleared shows as a small tag by the settings
button, and clicking its cross goes back to All. Tab picks filters either way.

Typing in a folder searches everything inside it, however deep, straight from the index, as fast as
a search of every drive. Folders show how many things they hold, also from the index, without
opening them. A folder is read from disk once, with sizes and dates in the same pass, and watched
while it's shown, so changes appear at once. The filters work on a folder too, and sorting by size
or date needs no extra reads there.

| Keys | What they do |
| --- | --- |
| Enter, double-click | Open a folder here, or a file in its app |
| Ctrl+Enter | Show a match in its folder |
| Backspace, Alt+Up | Up a folder |
| Alt+Left, Alt+Right, mouse side buttons | Back and forward |
| Alt+Home | Search everywhere |
| Ctrl+L, Alt+D, F4 | Type a path |
| Ctrl, Shift with click or arrows; Ctrl+A | Select several |
| Ctrl+C, Ctrl+X, Ctrl+V | Copy, cut and paste files, to and from Explorer too |
| Delete, Shift+Delete | To the Recycle Bin, or for good after asking |
| F2 | Rename in place |
| Ctrl+Shift+N | New folder |
| Alt+Enter | Properties |
| Menu key, Shift+F10 | The chosen file's menu |
| Ctrl+H | Show or hide hidden files, which starts as Explorer has it |
| F5 | Read the folder again |
| Ctrl+Shift+2, Ctrl+Shift+6 | Show folders as cards, or as a list, as Explorer's large icons and details |

The two buttons by the gear switch between a list and cards too, and it's remembered. With cards,
the arrow keys move along and between lines.

Right-clicking a file, or pressing the menu key or Shift+F10, gives a menu drawn in the app's theme:
Open, Open with and the apps Windows recommends, the commands apps add to files of that kind (such as
Open with Code or Git Bash Here), then cut, copy, rename, delete, copy path and Properties. These are
read from the registry, so no app's shell extension is loaded to show it. What needs one, like 7-Zip's
items, is under Show more options, which opens Windows' own menu and loads them all, as Windows 11
does. Right-clicking empty space in a folder offers paste, a new folder, Terminal and Explorer there. Files can be
dragged out to other apps, and dropped in from Explorer: onto a folder, or into the one shown.
A copy pasted into the folder it came from is numbered, as new folders are: `report (2).pdf`.
Copies, moves, deletes and renames go through Windows, so they show its progress and conflict
dialogs and can be undone with Ctrl+Z in Explorer.

## How it works

| File | Role |
| --- | --- |
| `src/index/names.rs` | each distinct name once, in zstd blocks (3.1M files share about 1M names) |
| `src/index/listing.rs`, `blocks.rs` | each folder's children as delta-coded references to names |
| `src/index/table.rs` | folder table, compressed in pages with a write-back cache |
| `src/index/filter.rs` | per-block filters, so searches skip blocks that cannot match |
| `src/index/compact.rs` | merges duplicate names in place |
| `src/index/keyed.rs` | keyed SipHash for name identity and change detection, so collisions can't be crafted |
| `src/index/stored.rs` | keeps long-lived blocks out of the main heap |
| `src/query.rs`, `src/glob.rs` | query syntax, matching and ranking |
| `src/path_pattern.rs` | matches paths without building path strings |
| `src/search.rs` | matches distinct names, then finds the entries that use them |
| `src/sort.rs` | orders matches by name, size or date |
| `src/scan.rs` | parallel directory walker |
| `src/ntfs/` | read-only MFT reader, not used by the app yet (see `examples/mft_probe.rs`) |
| `src/journal.rs` | reads the NTFS change journal without admin |
| `src/watch.rs` | `ReadDirectoryChangesW`, for drives without a journal |
| `src/recent/` | the most recently changed files, with their own journal positions |
| `src/update.rs` | applies a batch of changes from either |
| `src/setup.rs` | `--install`, `--uninstall` and `--quit` |
| `installer/` | The setup program (Inno Setup) and its build script |
| `src/ui/updater.rs` | finds newer releases on GitHub and installs them |
| `src/engine.rs` | threads, debouncing and saving |
| `src/ui/canvas.rs` | paints in 96-pixel strips with GDI text and antialiased shapes |
| `src/ui/theme/` | the themes, and the colors and shapes each one draws |
| `src/ui/goo.rs`, `lettering.rs` | shapes that fuse like liquid, and big words that can drip |

Reading a folder blocks renaming the folders above it, so changes are left to settle for a second
before they are read. Without that, about 1 in 2,000 write-then-rename installs failed.

A folder renamed onto another's name leaves its parent's listing identical, so every created or
renamed folder is re-read, and not just its parent. `tests/live.rs` guards this.

Size and date are not indexed, only kept for the recent changes. They are read for the rows on screen.

## Memory

Measured as private bytes with 3.15 million items on three drives:

| State | Private bytes |
| --- | --: |
| In the tray | 31-33 MB |
| Window open | 33-38 MB |
| Peak while searching, full screen | 47 MB |
| Peak during the first index, while searching (3 runs) | 45-48 MB |

Memory grows with the number of distinct names, so far larger disks will use more. Total working set
reads 10-25 MB higher, as it counts Windows DLLs shared with other apps.

When changing the index, renderer or scanner, check `PeakPagedMemorySize64` after a first run with
searches going. The peak is much easier to regress than the resting number.

## Limitations

- Folders your account cannot list (`WindowsApps`, `System Volume Information`, parts of `Windows`)
  are not indexed. Covering them needs an elevated service that reads the NTFS MFT, which would also
  about halve the first scan.
- Recent changes can't be searched by text. Drives without a journal only appear in them as of the
  first launch.
- No filtering by size or date, no regex and no content search. Sorting by size or date reads from
  disk, so it isn't instant for large result sets, and only the best 50,000 matches are sorted.
- A drive's journal has a fixed size. If more happened while Everywhere was closed than it holds
  (about 3 hours of use for a busy 32 MB journal), that drive gets a full re-read in the background.
- Drives without a journal (FAT, exFAT) are watched live, and re-read at each launch.
- Only fixed drives are indexed.
- Emoji in file names are drawn in monochrome.
- Searches pause for a second or so a few times during the first index, while names are merged.
- Path terms share 64 pattern states. A query beyond that (about 20 nested folders) finds nothing.
- The result list is not exposed to screen readers yet.

## Troubleshooting

A crash appends to `%LOCALAPPDATA%\Everywhere\crash.log`.

## Development

```powershell
cargo test --release      # includes exact-listing and corruption tests on real NTFS images
cargo clippy --all-targets
cargo run --release --example bench -- bench.idx notepad "*.pdf"
```

## License

MIT. See [LICENSE](LICENSE).

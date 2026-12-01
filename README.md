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

The first launch indexes every fixed drive, which takes a minute or two. You can search while it
runs. After that it stays current by following each drive's NTFS change journal, within about half a
second. The journal also records what happened while Everywhere was closed, so a launch catches up in
about a second, from the index saved in `%LOCALAPPDATA%\Everywhere\index.bin`.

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
| Esc | clear, then hide |

Closing the window keeps it in the tray. Right-click the tray icon to exit.

Files without an extension, or ending in a dot or space, are shown in their folder instead of opened,
because Windows can resolve those paths to a different file (`setup` to `setup.exe`).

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
| `src/scan.rs` | parallel directory walker |
| `src/ntfs/` | read-only MFT reader, not used by the app yet (see `examples/mft_probe.rs`) |
| `src/journal.rs` | reads the NTFS change journal without admin |
| `src/watch.rs` | `ReadDirectoryChangesW`, for drives without a journal |
| `src/update.rs` | applies a batch of changes from either |
| `src/setup.rs` | `--install` and `--uninstall` |
| `src/engine.rs` | threads, debouncing and saving |
| `src/ui/canvas.rs` | paints in 96-pixel strips with GDI text and antialiased shapes |

A folder renamed onto another's name leaves its parent's listing identical, so every created or
renamed folder is re-read, and not just its parent. `tests/live.rs` guards this.

Size and date are not indexed. They are read for the rows on screen.

## Memory

Measured as private bytes with 3.15 million items on three drives:

| State | Private bytes |
| --- | --: |
| In the tray | 32-33 MB |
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
  make the first scan much faster.
- No sorting or filtering by size or date, no regex and no content search.
- A drive's journal has a fixed size. If more happened while Everywhere was closed than it holds
  (about 3 hours of use for a busy 32 MB journal), that drive gets a full re-read in the background.
- Drives without a journal (FAT, exFAT) are watched live, and re-read at each launch.
- Only fixed drives are indexed.
- Emoji in file names are drawn in monochrome.
- Searches pause for a second or so a few times during the first index, while names are merged.
- Path terms share 64 pattern states. A query beyond that (about 20 nested folders) finds nothing.
- The result list is not exposed to screen readers yet.

## Development

```powershell
cargo test --release      # includes exact-listing and corruption tests on real NTFS images
cargo clippy --all-targets
cargo run --release --example bench -- bench.idx notepad "*.pdf"
```

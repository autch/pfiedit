# pfiedit

[日本語版 (Japanese)](README.ja.md)

pfiedit manages the flash file system (PFFS) of the Aquaplus P/ECE handheld, both on a real device
connected via USB and in PFI flash images used by emulators, with the same operations for both.
It aims to be an open-source replacement for WinISD from the P/ECE SDK.

It comes as `pfiedit-gui`, a window to move files between the PC and the P/ECE (an early version), and
`pfiedit`, a command-line tool with the same functions.

![pfiedit-gui: a PC folder on the left, the PFFS of a PFI image on the right](docs/images/main-window.png)

## Getting started

### USB setup

- **Windows**: install the WinUSB driver for `PIECE PME-001` with [Zadig](https://zadig.akeo.ie/)
  (the same setup as [pieceif-libusb](https://github.com/autch/pieceif-libusb)).
- **Linux**: copy `60-piece.rules` to `/etc/udev/rules.d/` (verified on Debian 13.8). It is next to the
  executables in the release zip, and in `dist/linux/` of the source tree.
  The rule (`uaccess`) gives access only to the user of the active local session: it does not work over
  remote sessions such as Xrdp or SSH. For those, use the commented-out `plugdev` line in the file instead
  and add the user to the `plugdev` group.
- **macOS**: no setup is needed (verified on macOS 27.2).

### Starting

```sh
pfiedit-gui [piece.pfi] [--dir DIR]   # the GUI, optionally with a PFI image and a PC folder
pfiedit --help                        # the command line
```

On macOS, the executables in the release zip are not signed, so Gatekeeper blocks them when the zip
was downloaded with a web browser. Either remove the quarantine attribute from the unzipped folder:

```sh
xattr -dr com.apple.quarantine pfiedit-<version>-macos-arm64
```

or, after macOS refuses to start a program, click "Open Anyway" in System Settings → Privacy & Security
(once for each of `pfiedit` and `pfiedit-gui`). Programs you build yourself run without either step.

To build the programs yourself, see [Building from source](#building-from-source).

## GUI (prototype)

The window shows a folder of the PC on the left and the PFFS of a PFI image or a connected P/ECE on the right,
with `.pex` titles and icons. Files are moved by drag and drop between the panes, from the OS file manager
into the PFFS pane, and from the PFFS pane out to the OS file manager (Wayland and macOS), or with the toolbar.
A folder dropped from the OS file manager onto the PC pane is opened there. A folder dropped onto the PFFS pane
writes the files directly in it (not those in subfolders), after asking.
Changes to a PFI image are saved immediately, just as they are applied immediately to a device.

The other operations of the command line are in the menus. *PFFS* has *Write File As…* (`put --as`),
*Rename…* (`mv`, also F2), *Delete…* (also the Delete key), *Properties…* (`info`), *Check…* (`check`),
*Defragment* (`defrag`, PFI images only) and *Format…* (`format`); the first ones are also in the menu of a right click on a file. The pane clicked last
is active (its header is underlined); F2 and Delete work only while the PFFS pane is active. While the
device is being accessed over USB, the PFFS pane is dimmed and shows a spinner with what is going on.

*Device* has *Run SRF/ELF…* (`run`; a `.srf` or `.elf` in the PC pane also has *Run on the P/ECE* in its right
click menu), *Capture Screen…* (`capture`; shows the screen and saves it as a PNG), *Save Flash as PFI Image…*
(`rip`) and *Write PFI Image to the P/ECE…* (`write-pfi`). *File → New PFI Image from all.bin…* (`mkpfi`)
asks for the flash size and gives an image without a PFFS an empty one.

Each window works on one PFI image or device. With several P/ECEs connected, *Connect P/ECE* asks which
USB location to use, and the *+* button opens another window, e.g. for a second P/ECE or to copy between an
image and a device. A device open in one window is not offered in the others.

The GUI is in English or Japanese. It follows the language of the OS until another one is chosen in
*View → Language*; the windows change to it at once, and the choice is kept in `pfiedit/language` under the
configuration directory (`~/.config` on Linux, `~/Library/Application Support` on macOS, `%APPDATA%` on
Windows). The command line is in English only. Messages from the underlying libraries, such as the problems
`check` lists, stay in English too.

## Command line

```sh
pfiedit -i piece.pfi ls                 # list a PFI image (with .pex titles)
pfiedit -i piece.pfi put game.pex       # write (replaces a file with the same name)
pfiedit -i piece.pfi put game.pfs       # write the files listed in a file set
pfiedit -i piece.pfi put @files.txt     # the same with a list file of any name
pfiedit put game.pex --force            # rewrite every sector of the file, even if it is the same
pfiedit -i piece.pfi get game.sav -o .  # copy to the PC
pfiedit -i piece.pfi rm game.sav
pfiedit -i piece.pfi check              # consistency check
pfiedit -i piece.pfi defrag             # put every file in consecutive sectors (PFI images only)
pfiedit mkpfi all.bin piece.pfi --size 2m
pfiedit ls                              # without -i, the device connected via USB is used
pfiedit rip piece.pfi                   # dump the device's flash into a PFI image
pfiedit run hello.elf                   # transfer a program (.srf or ELF) and run it
pfiedit capture screen.pgm              # screen capture
pfiedit devices                         # list connected P/ECEs with their number and USB location
pfiedit -d 3-1.4 ls                     # choose one when several are connected (or -d 1)
pfiedit write-pfi piece.pfi             # write the system area (kernel and fonts) of a PFI, like WinPKu
pfiedit write-pfi piece.pfi --pffs      # ... and the PFFS too
pfiedit write-pfi piece.pfi --pffs-only # only the PFFS
pfiedit write-pfi piece.pfi --force     # rewrite every sector, even where the device is already the same
```

A file set (`.pfs`, as used by WinISD) is a text file that lists the files of an application, one per line,
relative to the directory of the `.pfs`. `put` and the GUI write the listed files instead of the `.pfs`
itself (use `put --as NAME.pfs FILE` to store a `.pfs` as it is). `@LIST` reads any text file the same way.
Every listed file is read and the free space is checked before anything is written.

With several P/ECEs connected, commands for a device need `-d`: the kernel reports no USB serial number,
so units are told apart only by the USB port they are plugged into (`3-1.4` is bus 3, port 1, then port 4 of
a hub). The location stays the same as long as the device stays in the same port. Linux uses its own bus
numbers; on other systems the USB buses are numbered from 1, which stays the same as long as the USB
controllers of the PC do not change.

The emulator (`piece-emu-system`) writes flash changes back to the PFI file while it runs,
so do not edit a PFI image that is open in the emulator.

## Writing a PFI image to a device

![The dialog to write a PFI image to a device](docs/images/write-dialog.png)

`write-pfi` (and *Device → Write PFI Image to the P/ECE…* in the GUI) writes a PFI image to a real device,
as WinPKu does. In the GUI, a dialog first reads the device and shows what would change, lets you choose
the parts to write, and keeps a log of the whole process. The emergency kernel in the first two sectors is
never written, so the device can always be recovered.

- The **system area** (kernel and fonts, `0xc02000` up to the PFFS) is written by `ku`, the updater of the
  P/ECE SDK, which pfiedit sends to the P/ECE. Press A on the P/ECE when `ku` asks (or wait 10 seconds).
  Do not disconnect or reset the P/ECE while it writes. The P/ECE restarts after the kernel has been
  written, and pfiedit reads the area back to confirm it. Only the sectors that differ from the device are
  written, and nothing at all when the system area is already the same.
- The **PFFS** is written sector by sector, skipping sectors that are already the same. Every file on the
  device is replaced by the files of the image.

To write a part that is already the same anyway, e.g. to refresh the flash, use `--force` (or *Write anyway*
in the GUI, offered when a part is the same as the device): the whole system area is sent to `ku`, and every
sector of the PFFS is erased and written again. This wears the flash, so it is never done by default.

The image must have the same flash size and PFFS location as the device. The emergency kernel (started by
holding ↓ and SELECT while resetting) has no flash commands: with it, only the system area can be written
(then write the PFFS after the normal kernel is back).

The `ku` bundled with pfiedit is built into the pfiedit program and works only with pfiedit; it refuses
images sent by other tools such as WinPKu.

## Free space and flash wear

Every file takes whole 4 KiB sectors (even an empty one takes a directory entry), and the PFFS has only
96 directory entries. Especially on a 2 MiB flash, many small files can run out of sectors or entries while
plenty of bytes seem free. `info`, `ls` and the GUI therefore show free sectors and free directory entries,
and `ls` and the GUI show how many sectors each file takes. Files that would not fit are refused before
anything is written.

The flash of the P/ECE endures about 100,000 erase cycles per sector, so pfiedit erases as little as it can:
sectors that are already the same are not rewritten, and the changes of one operation are written together.
The command line reports how many sectors were erased and programmed after each operation.

## Consecutive sectors and defragmenting

The file API of the P/ECE has no streams: an application reads and writes a file by sector number, or gets
a pointer to a sector and reads it directly. Some applications therefore need their files in consecutive
sectors. The PFFS does not guarantee this: the kernel takes the free sectors from the lowest number up, one
by one, so once the free space is scattered, new files are scattered too.

- When pfiedit writes a file, it looks for a run of free consecutive sectors that is long enough (the
  shortest one that fits, so that long runs stay for long files). Only when there is none is the file spread
  over the free sectors. This writes no more sectors than before.
- `check` (*Check…* in the GUI) lists the files that are not in consecutive sectors as notices.
- `defrag` (*PFFS → Defragment* in the GUI) puts every file of a **PFI image** in consecutive sectors and
  packs the files from the start of the PFFS, keeping their order, so that the free sectors form one run at
  the end. Files that are already in place are not touched.

`defrag` does not work on a device: it may rewrite most of the PFFS, which wears the flash, and an
interruption would damage the PFFS. To defragment the files on a P/ECE, go through a PFI image:

```sh
pfiedit rip piece.pfi                   # save the flash (Device → Save Flash as PFI Image… in the GUI)
pfiedit -i piece.pfi defrag
pfiedit write-pfi piece.pfi --pffs-only # write the PFFS back (Device → Write PFI Image to the P/ECE…)
```

`write-pfi` skips the sectors that are already the same, so only the sectors that moved are erased.

## For developers

### Building from source

```sh
cargo build --release   # target/release/pfiedit and pfiedit-gui
```

Building needs Rust 1.100 or later (for the GUI). On Linux, the X11 and Wayland development packages are
needed as well (on Debian/Ubuntu: `libxkbcommon-x11-dev`, `libwayland-dev`, `libvulkan-dev` and friends).

### Layout

| Crate | Contents |
|---|---|
| `crates/piece-core` | PFI images, PFFS, SYSTEMINFO, `.pex` titles and icons, loading `.srf` and ELF programs. No OS or USB dependencies |
| `crates/piece-usb` | USB communication with a real device (the same protocol as `pieceif.dll`). Uses [nusb](https://docs.rs/nusb), so no C library is needed |
| `crates/pfiedit-cli` | The `pfiedit` command-line tool |
| `crates/pfiedit-gui` | The `pfiedit-gui` GUI, built with [gpui](https://gpui.rs) and [GPUI Kit](https://gpui-kit.com) |
| `firmware/ku` | The kernel updater `ku` of the P/ECE SDK, rebuilt with the LLVM S1C33 toolchain; the result is bundled into `piece-usb` |

The PFFS is implemented on top of the `Flash` trait (read, erase a 4 KiB sector, program), so the same code
works on a PFI image (`PfiImage`) and on a real device (`Piece`).
On a device, sectors are erased and programmed with the kernel's flash commands, and the running
application is stopped and restarted around each batch of changes.
File operations write only the PFFS area. The system area (kernel and fonts) is written only by
`write-pfi`, through `ku`; the first two sectors (the emergency kernel) are never touched.

### Flash wear

The flash chips of the P/ECE (SST39VF400A / SST39VF160) are rated for about 100,000 erase cycles per
sector (typical), so pfiedit tries hard to avoid unnecessary erases:

- Each sector is read and compared before writing. Identical sectors are left alone, and erased sectors
  are programmed without erasing them first. In the last sector of a file, bytes beyond the file size
  are ignored.
- The master block lives at a fixed location and is erased on every change. `Pffs::batch` groups several
  operations so that the master block is written only once at the end (the CLI's `put` and `rm` write all
  given files in one batch). Operations that change nothing (rewriting an identical file, formatting an
  already empty PFFS, ...) write nothing.
- Overwriting a file with the same number of sectors rewrites only the changed sectors in place by default
  (`OverwritePolicy::InPlace`). Choose `OverwritePolicy::CopyOnWrite` to keep the old file intact if the
  operation is interrupted, at the cost of rewriting every sector of the file.
- Before writing, the files are checked against the free sectors and directory entries, so a batch that
  would run out of either halfway is refused before anything is written.

### Writing the system area with ku

The kernel cannot rewrite the system area it runs from. As WinPKu does, pfiedit sends a compressed image
to SRAM and runs `ku`. pfiedit bundles `ku` rebuilt from the SDK's source with the LLVM S1C33 toolchain
(`firmware/ku`; `--ku` or `PFIEDIT_KU` selects another build, such as the SDK's `sysdev/ku/ku.srf`).
`ku` erases every sector it writes, so only the span of sectors that differ from the device is sent.

Writing is done only when the P/ECE has restarted (or, when only fonts are written, when the bundled `ku`
reports that it has finished), so that a forced write of the same data is not taken as done before `ku`
has written it. The bundled `ku` writes only images that carry a mark pfiedit puts into the image header.
[LICENSE-PIECE-SDK.md](LICENSE-PIECE-SDK.md) lists the changes made to the SDK's `ku`.

### GUI screenshots and UI tests

For development without a display, the `screenshot` feature renders the window offscreen
(WGPU on Linux, e.g. with Mesa lavapipe; Metal on macOS) and enables UI tests that drive it with simulated
pointer input:

```sh
cargo run -p pfiedit-gui --features screenshot -- --screenshot out.png piece.pfi
PFIEDIT_SCREENSHOT_DIALOG=write cargo run -p pfiedit-gui --features screenshot -- --screenshot out.png piece.pfi
cargo test -p pfiedit-gui --features screenshot
```

`PFIEDIT_SCREENSHOT_DIALOG` opens a dialog before the screenshot: `write` (with a made-up plan), `info`, `about`,
`rename`, `check`, `capture` (with a made-up screen) or `busy` (the PFFS pane while the device is busy), or
the menu of a right click: `pc-menu` or `pffs-menu`; `switch-ja` draws the window in English and then switches
it to Japanese from the menu. Screenshots are in English; `PFIEDIT_LANG=ja` takes them in Japanese.

The texts of the GUI are in `crates/pfiedit-gui/locales/*.yml`, each key with its English and Japanese text,
and are looked up with `t!` of [rust-i18n](https://crates.io/crates/rust-i18n). A test checks that every key
used in the sources has both.

### Tests

```sh
cargo test
```

Additional checks against real PFI images and the C tools are enabled with environment variables:

| Variable | Meaning |
|---|---|
| `PFIEDIT_TEST_IMAGES` | A directory containing `.pfi` files. Every file is read and the PFFS is checked |
| `PFIEDIT_PFAR` | Path to `pfar` from piece-emu. Files written by pfiedit must be readable by pfar, and vice versa |
| `PFIEDIT_TEST_SRF` | `.srf` files separated by `:`. They must parse |
| `PFIEDIT_TEST_ELF` | ELF executables separated by `:`. They must parse |
| `PFIEDIT_ELF2SRF` | Path to `elf2srf.py` from piece-toolchain-llvm. Each ELF in `PFIEDIT_TEST_ELF` is converted to an `.srf`, and both must load the same bytes at the same addresses |
| `PFIEDIT_EMU`, `PFIEDIT_EMU_PFI` | `piece-emu-system` and a PFI image. The bundled ku is run on the emulator (packed with an update image as `startup.pex` of a copy of the image), and the flash it writes is checked; the emergency kernel and the PFFS must stay untouched |
| `PFIEDIT_EMU_SOURCE` | With the above: a PFI image whose system area is written, so that ku rewrites the kernel and resets (otherwise a byte in the font area is changed) |
| `PFIEDIT_EMU_UNMARKED` | With the above: send the image without pfiedit's mark, as WinPKu would; ku must write nothing |
| `PFIEDIT_SDK` | The P/ECE SDK directory. `update/all.img` (made by ppack) is decoded and compared with `update/all.bin`, and the image pfiedit builds from `all.bin` is checked to decode to the same data |

## License

pfiedit: Copyright (c) 2026 Autch

pfiedit is under the [MIT License](LICENSE), except for the parts derived from
the P/ECE SDK.

Some files contain code derived from the P/ECE SDK (`sysdev/pcekn/file.c`, `tools/isd/pieceif.c`,
`tools/isd/isdsub.c` and `include/piece.h`, Copyright (C) 2001-2003 AQUAPLUS Co., Ltd. / OeRSTED, Inc.).
Those parts are redistributed under the terms set by AQUAPLUS for programs based on the P/ECE sources.
[LICENSE-PIECE-SDK.md](LICENSE-PIECE-SDK.md) lists the affected files and quotes the terms.

**AQUAPLUS Co., Ltd. is not responsible for any problem this software causes to your P/ECE or PC.
Do not contact AQUAPLUS about this software.**

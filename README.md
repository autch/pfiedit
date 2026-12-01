# pfiedit

[日本語版 (Japanese)](README.ja.md)

pfiedit manages the flash file system (PFFS) of the Aquaplus P/ECE handheld, both on a real device
connected via USB and in PFI flash images used by emulators, with the same operations for both.
It aims to be an open-source replacement for WinISD from the P/ECE SDK.

There are libraries, a command-line tool and an early GUI prototype.

## Layout

| Crate | Contents |
|---|---|
| `crates/piece-core` | PFI images, PFFS, SYSTEMINFO, `.pex` titles and icons, loading `.srf` and ELF programs. No OS or USB dependencies |
| `crates/piece-usb` | USB communication with a real device (the same protocol as `pieceif.dll`). Uses [nusb](https://docs.rs/nusb), so no C library is needed |
| `crates/pfiedit-cli` | The `pfiedit` command-line tool |
| `crates/pfiedit-gui` | The `pfiedit-gui` GUI prototype, built with [gpui](https://gpui.rs) and [GPUI Kit](https://gpui-kit.com) |

The PFFS is implemented on top of the `Flash` trait (read, erase a 4 KiB sector, program), so the same code
works on a PFI image (`PfiImage`) and on a real device (`Piece`).
On a device, sectors are erased and programmed with the kernel's flash commands, and the running
application is stopped and restarted around each batch of changes.
Only the PFFS area is ever written over USB; the kernel area and the first two sectors
(the emergency kernel) are never touched.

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
- The CLI reports how many sectors were erased and programmed after each operation.

### Free space

Every file takes whole 4 KiB sectors (even an empty one takes a directory entry), and the PFFS has only
96 directory entries. Especially on a 2 MiB flash, many small files can run out of sectors or entries while
plenty of bytes seem free. `info`, `ls` and the GUI therefore show free sectors and free directory entries,
and `ls` and the GUI show how many sectors each file takes.

## Usage

```sh
cargo build --release
pfiedit -i piece.pfi ls                 # list a PFI image (with .pex titles)
pfiedit -i piece.pfi put game.pex       # write (replaces a file with the same name)
pfiedit -i piece.pfi put game.pfs       # write the files listed in a file set
pfiedit -i piece.pfi put @files.txt     # the same with a list file of any name
pfiedit -i piece.pfi get game.sav -o .  # copy to the PC
pfiedit -i piece.pfi rm game.sav
pfiedit -i piece.pfi check              # consistency check
pfiedit mkpfi all.bin piece.pfi --size 2m
pfiedit ls                              # without -i, the device connected via USB is used
pfiedit rip piece.pfi                   # dump the device's flash into a PFI image
pfiedit run hello.elf                   # transfer a program (.srf or ELF) and run it
pfiedit capture screen.pgm              # screen capture
pfiedit devices                         # list connected P/ECEs with their number and USB location
pfiedit -d 3-1.4 ls                     # choose one when several are connected (or -d 1)
```

A file set (`.pfs`, as used by WinISD) is a text file that lists the files of an application, one per line,
relative to the directory of the `.pfs`. `put` and the GUI write the listed files instead of the `.pfs`
itself (use `put --as NAME.pfs FILE` to store a `.pfs` as it is). `@LIST` reads any text file the same way.
Every listed file is read and the free space is checked before anything is written.

With several P/ECEs connected, commands for a device need `-d`: the kernel reports no USB serial number,
so units are told apart only by the USB port they are plugged into (`3-1.4` is bus 3, port 1, then port 4 of
a hub). The location stays the same as long as the device stays in the same port.

The emulator (`piece-emu-system`) writes flash changes back to the PFI file while it runs,
so do not edit a PFI image that is open in the emulator.

## GUI (prototype)

```sh
cargo run --release -p pfiedit-gui -- [piece.pfi] [--dir DIR]
```

The window shows a folder of the PC on the left and the PFFS of a PFI image or a connected P/ECE on the right,
with `.pex` titles and icons. Files are moved by drag and drop between the panes, from the OS file manager
into the PFFS pane, and from the PFFS pane out to the OS file manager (Wayland and macOS), or with the toolbar.
Changes to a PFI image are saved immediately, just as they are applied immediately to a device.

Each window works on one PFI image or device. With several P/ECEs connected, *Connect P/ECE* asks which
USB location to use, and the *+* button opens another window, e.g. for a second P/ECE or to copy between an
image and a device. A device open in one window is not offered in the others.

Building the GUI needs Rust 1.100 or later. On Linux, the X11 and Wayland development packages are needed
as well (on Debian/Ubuntu: `libxkbcommon-x11-dev`, `libwayland-dev`, `libvulkan-dev` and friends).

For development without a display, the `screenshot` feature renders the window offscreen
(WGPU on Linux, e.g. with Mesa lavapipe; Metal on macOS) and enables UI tests that drive it with simulated
pointer input:

```sh
cargo run -p pfiedit-gui --features screenshot -- --screenshot out.png piece.pfi
cargo test -p pfiedit-gui --features screenshot
```

## USB setup

- **Windows**: install the WinUSB driver for `PIECE PME-001` with [Zadig](https://zadig.akeo.ie/)
  (the same setup as [pieceif-libusb](https://github.com/autch/pieceif-libusb)).
- **Linux**: copy `dist/linux/60-piece.rules` to `/etc/udev/rules.d/`.
- **macOS**: no setup should be needed (not yet verified).

## Tests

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

## License

pfiedit is under the [MIT License](LICENSE), except for the parts derived from the P/ECE SDK.

Some files contain code derived from the P/ECE SDK (`sysdev/pcekn/file.c`, `tools/isd/pieceif.c`,
`tools/isd/isdsub.c` and `include/piece.h`, Copyright (C) 2001-2003 AQUAPLUS Co., Ltd. / OeRSTED, Inc.).
Those parts are redistributed under the terms set by AQUAPLUS for programs based on the P/ECE sources.
[LICENSE-PIECE-SDK.md](LICENSE-PIECE-SDK.md) lists the affected files and quotes the terms.

**AQUAPLUS Co., Ltd. is not responsible for any problem this software causes to your P/ECE or PC.
Do not contact AQUAPLUS about this software.**

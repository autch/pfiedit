# Code derived from the P/ECE SDK

Some parts of pfiedit are derived from the source code that comes with the P/ECE SDK
(Copyright (C) 2001-2003 AQUAPLUS Co., Ltd. / OeRSTED, Inc.).
Those parts are redistributed under the terms set by AQUAPLUS, quoted below.
Everything else in this repository is under the MIT License (see [LICENSE](LICENSE)).

## Disclaimer

**AQUAPLUS Co., Ltd. is not responsible for any problem this software causes to your P/ECE or PC.
Do not contact AQUAPLUS about this software.**
AQUAPLUS bears no responsibility whatsoever for the contents of this modified software or for the results
of using it.

## Files derived from the P/ECE SDK

Paths of the SDK files are relative to the SDK installation directory (`/usr/piece` in the original SDK).

| File in this repository | Based on (P/ECE SDK) | What was derived |
|---|---|---|
| `crates/piece-core/src/pffs.rs` | `sysdev/pcekn/file.c`, `tools/isd/isdsub.c`, `include/piece.h` | PFFS on-flash structures (`pffsMASTERBLOCK`, `DIRECTORY`, `FAT`), the file name rules (`check_fname`), sector allocation, and the contents of a freshly formatted master block (`ismPFFSInit`) |
| `crates/piece-core/src/sysinfo.rs` | `include/piece.h` | The `SYSTEMINFO` structure |
| `crates/piece-core/src/pex.rs` | `include/piece.h` | The `pffsFileHEADER` structure of `.pex` files |
| `crates/piece-core/src/srf.rs` | `tools/isd/isdsub.c` | Reading SRF33 objects (`readfile_srf`) |
| `crates/piece-usb/src/lib.rs` | `tools/isd/pieceif.c`, `tools/isd/isdsub.c`, `include/piece.h`, `tools/winpku/winpku.c` | The USB protocol of `pieceif.dll` (command numbers, version handshake, application control, flash erase/program, RTC, LCD capture, required BIOS versions), the `PCETIME` structure, and the kernel update procedure of WinPKu (sending the image and `ku`) |
| `crates/piece-core/src/update.rs` | `tools/ppack/ppack.c`, `tools/ppack/iz.c`, `tools/winpku/winpku.c`, `sysdev/ku/fwr.c` | The compressed image format of `ppack -e` (header, zlib parameters, CRCs) and the addresses used by WinPKu and `ku` |

These files were rewritten in Rust; no C source was copied verbatim into them.

### ku (kernel updater)

`firmware/ku/` contains the source of `ku`, the kernel updater of the SDK (`sysdev/ku`: `boot.c`, `kumain.c`,
`kumain.h`, `fwr.c`, `inflate.c`, `inflate.h`, `doprnt.c`, `crc32.c`, `piecezl.h`), rebuilt with the LLVM
S1C33 toolchain. The program built from it, `crates/piece-usb/firmware/ku.elf`, is bundled into pfiedit.
The sources are the SDK's, with these changes (marked with `pfiedit:` comments):

- `boot.c`: the application header is marked `__attribute__((used))` so that the compiler keeps it.
- `fwr.c`: the jump to the reset vector after the update is written in C, because the LLVM assembler has no
  `xld.w` pseudo-instruction.
- `fwr.c`: when the kernel is rewritten, the USB connection is dropped (SoftConnect off on the D12) before
  writing, so that the host sees the device leave and enumerates it again after the restart.
- `fwr.c`: after writing the flash, the first byte of the image in SRAM (the `'X'` of its header) is
  overwritten with `'D'`, and the string `pfiedit-ku:done-mark` tells pfiedit that this `ku` does so. This
  lets pfiedit tell that `ku` has finished when the flash already held the same data.
- `fwr.c`, `kumain.c`: `ku` writes only images that carry the mark pfiedit puts into the reserved field of
  the header (`resv2` = `"PFED"`); for any other image, such as one sent by WinPKu, it writes nothing and
  shows that it is for pfiedit only, as soon as it starts. This `ku` is part of pfiedit and is not meant to
  be used by other tools; it is bundled inside the pfiedit program, not distributed as a file of its own.
- All files: the trailing end-of-file character (0x1a) was removed.

The Japanese comments and messages are kept in their original encoding (Shift_JIS), because the messages
are shown on the P/ECE.
The parts of these files that are not derived from the SDK are under the MIT License.

### Screenshots

The screenshots in `docs/images/` show the sample programs of the SDK (`app/pex`, with their titles and
icons) and a PFI image made from the SDK's `update/all.bin`.

## Redistribution terms of AQUAPLUS

From the [P/ECE official site](https://aquaplus.jp/piece/intr.html), section
"付属ソースを元にしたプログラムの再配布の扱いについて" (original Japanese text):

> ### 付属ソースを元にしたプログラムの再配布の扱いについて
>
> P/ECEは、カーネル、ライブラリ、アプリケーションのソースファイルを公開しています。
>
> P/ECE付属のセットアップCD、WEB等による配布での差分等によって得られる、ソースを元に、改造したプログラムを発表・配布・販売する事に関しての扱いをお知らせします。
>
> これらのソースに関しては、アクアプラスが著作権を所有していますが、P/ECE用のプログラムである限り、このソースを元にプログラムを改良して自由に再配布する事が可能です。
>
> WEBやCD−ROM等のメディアを使って発表する際に、アクアプラスの許可を得る必要はありません。
>
> 但し、配布する際には、元にしたソースファイル名が明確にドキュメントに記述されている必要があります。
>
> また、その改変されたプログラムにより、使用したユーザの P/ECE並びにPCに不具合が発生した場合の責任をアクアプラスに求めないように告知されていなければなりません。
>
> また、アクアプラスは、これらの変更を加えたプログラムの内容並び、適用した結果について、一切の責任を負うものではありません。

Unofficial English translation (the Japanese text above is authoritative):

> **Redistribution of programs based on the bundled source code**
>
> The source files of the P/ECE kernel, libraries and applications are published.
>
> This notice explains how programs modified from these sources (obtained from the setup CD bundled with
> the P/ECE, from distributions on the web, etc.) may be published, distributed and sold.
>
> AQUAPLUS owns the copyright of these sources, but as long as the result is a program for the P/ECE, you may
> improve programs based on these sources and redistribute them freely.
>
> You do not need permission from AQUAPLUS to publish them on the web or on media such as CD-ROMs.
>
> However, when distributing, the names of the source files you based your work on must be clearly stated in
> the documentation.
>
> You must also give notice that users must not hold AQUAPLUS responsible if the modified program causes
> problems with their P/ECE or PC.
>
> AQUAPLUS bears no responsibility whatsoever for the contents of such modified programs or for the results
> of applying them.

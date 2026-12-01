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
| `crates/piece-usb/src/lib.rs` | `tools/isd/pieceif.c`, `tools/isd/isdsub.c`, `include/piece.h` | The USB protocol of `pieceif.dll` (command numbers, version handshake, application control, flash erase/program, RTC, LCD capture, required BIOS versions) and the `PCETIME` structure |

These files were rewritten in Rust; no C source was copied verbatim.
The parts of these files that are not derived from the SDK are under the MIT License.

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

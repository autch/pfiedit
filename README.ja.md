# pfiedit

[English](README.md)

pfiedit は、Aquaplus の携帯機 P/ECE のフラッシュファイルシステム (PFFS) を、USB で接続した実機と
エミュレータ用の PFI フラッシュイメージの両方で、同じ操作で扱うためのツールです。
P/ECE SDK 付属の WinISD のオープンソースな代替を目指しています。

PC と P/ECE の間でファイルをやり取りするウィンドウの `pfiedit-gui`（試作版）と、同じ機能を持つ
コマンドライン版の `pfiedit` があります。

![pfiedit-gui：左が PC のフォルダ、右が PFI イメージの PFFS](docs/images/main-window.ja.png)

## はじめに

### USB の準備

- **Windows**: [Zadig](https://zadig.akeo.ie/) で `PIECE PME-001` に WinUSB ドライバを入れます
  （[pieceif-libusb](https://github.com/autch/pieceif-libusb) と同じ手順です）。
- **Linux**: `60-piece.rules`（リリースの zip では実行ファイルと同じフォルダ、ソースでは `dist/linux/`）を `/etc/udev/rules.d/` に
  コピーします（Debian 13.8 で確認済み）。
  このルール（`uaccess`）が使えるようにするのは、いま使っているローカルのセッションのユーザだけです。Xrdp や SSH
  などのリモートのセッションでは効きません。その場合は、ファイル中でコメントにしてある `plugdev` の行を代わりに使い、
  ユーザを `plugdev` グループに入れてください。
- **macOS**: 追加の設定は不要です（macOS 27.2 で確認済み）。

### 起動

```sh
pfiedit-gui [piece.pfi] [--dir DIR]   # GUI。PFI イメージと PC のフォルダを指定してもよい
pfiedit --help                        # コマンドライン版
```

macOS では、リリースの zip に入っている実行ファイルに署名がないため、Web ブラウザでダウンロードした zip から
取り出したものは Gatekeeper に止められます。展開したフォルダから隔離属性を外すか、

```sh
xattr -dr com.apple.quarantine pfiedit-<version>-macos-arm64
```

起動を止められたあと、「システム設定 → プライバシーとセキュリティ」で「このまま開く」を押してください
（`pfiedit` と `pfiedit-gui` のそれぞれで 1 回ずつ）。自分でビルドしたものは、どちらの手順も要りません。

自分でビルドするには、[ソースからのビルド](#ソースからのビルド)を見てください。

## GUI（試作版）

ウィンドウの左に PC のフォルダ、右に PFI イメージまたは接続した P/ECE の PFFS を表示します（`.pex` はタイトルとアイコン付き）。
ファイルは、左右のペインの間のドラッグ＆ドロップ、OS のファイルマネージャから PFFS ペインへのドロップ、
PFFS ペインから OS のファイルマネージャへのドラッグ（Wayland と macOS）、またはツールバーのボタンでやり取りします。
OS のファイルマネージャから PC ペインにフォルダをドロップすると、そのフォルダを開きます。PFFS ペインにフォルダを
ドロップすると、確認のうえ、そのフォルダの直下にあるファイルを書き込みます（サブフォルダの中は含めません）。
実機への変更がすぐに反映されるのと同じく、PFI イメージへの変更もすぐに保存されます。

コマンドラインのそのほかの操作はメニューにあります。*PFFS* メニューには *Write File As…*（`put --as`）、
*Rename…*（`mv`。F2 キーでも可）、*Delete…*（Delete キーでも可）、*Properties…*（`info`）、*Check…*（`check`）、
*Defragment*（`defrag`。PFI イメージのみ）、*Format…*（`format`）があります。前半の項目は、ファイルを右クリックしたときのメニューにもあります。
最後にクリックしたペインがアクティブになり、見出しに下線が付きます。F2 と Delete キーは、PFFS ペインがアクティブなときだけ働きます。
USB で実機にアクセスしている間は、PFFS ペインを薄く覆い、スピナーと作業の内容を表示します。

*Device* メニューには *Run SRF/ELF…*（`run`。PC ペインの `.srf` と `.elf` は右クリックの *Run on the P/ECE* でも可）、
*Capture Screen…*（`capture`。画面を表示し、PNG で保存）、*Save Flash as PFI Image…*（`rip`）、
*Write PFI Image to the P/ECE…*（`write-pfi`）があります。*File → New PFI Image from all.bin…*（`mkpfi`）は
フラッシュのサイズを尋ね、all.bin に PFFS がなければ空の PFFS を作ります。

ウィンドウ 1 つにつき、PFI イメージか実機を 1 つ開きます。P/ECE を複数台つないでいると、
*Connect P/ECE* でどの USB の位置のものを使うかを尋ねます。*+* ボタンで別のウィンドウを開けるので、
2 台目の P/ECE や、イメージと実機の間のコピーに使えます。あるウィンドウで開いている実機は、
ほかのウィンドウでは選択肢に出ません。

GUI は英語と日本語に対応しています。*View → Language*（日本語表示では *表示 → 言語*）で選ぶまでは OS の言語に従います。
選ぶとすべてのウィンドウがその場で切り替わり、選んだ言語は設定ディレクトリ（Linux は `~/.config`、macOS は
`~/Library/Application Support`、Windows は `%APPDATA%`）の `pfiedit/language` に保存されます。コマンドラインは英語だけです。
`check` が挙げる問題など、下のライブラリから来るメッセージも英語のままです。

## コマンドライン

```sh
pfiedit -i piece.pfi ls                 # PFI の中身を一覧（.pex はタイトルも表示）
pfiedit -i piece.pfi put game.pex       # 書き込み（同名のファイルは置き換え）
pfiedit -i piece.pfi put game.pfs       # ファイルセットに挙がったファイルを書き込み
pfiedit -i piece.pfi put @files.txt     # 任意の名前のリストファイルでも同じ
pfiedit put game.pex --force            # 同じ内容でもファイルのすべてのセクタを書き直す
pfiedit -i piece.pfi get game.sav -o .  # PC へ取り出し
pfiedit -i piece.pfi rm game.sav
pfiedit -i piece.pfi check              # 整合性の検査
pfiedit -i piece.pfi defrag             # 全ファイルを連続したセクタに置き直す（PFI イメージのみ）
pfiedit mkpfi all.bin piece.pfi --size 2m
pfiedit ls                              # -i を省略すると USB で接続した実機が対象
pfiedit rip piece.pfi                   # 実機のフラッシュを PFI に吸い出す
pfiedit run hello.elf                   # プログラム（.srf または ELF）を転送して実行
pfiedit capture screen.pgm              # 画面キャプチャ
pfiedit devices                         # 接続中の P/ECE を番号と USB の位置つきで一覧
pfiedit -d 3-1.4 ls                     # 複数台つないでいるときに 1 台を選ぶ（-d 1 でも可）
pfiedit write-pfi piece.pfi             # PFI のシステム領域（カーネルとフォント）を実機へ書く（WinPKu 相当）
pfiedit write-pfi piece.pfi --pffs      # PFFS も書く
pfiedit write-pfi piece.pfi --pffs-only # PFFS だけを書く
pfiedit write-pfi piece.pfi --force     # 実機と同じ部分も含め、すべてのセクタを書き直す
```

ファイルセット（`.pfs`。WinISD と同じもの）は、アプリケーションを構成するファイルを 1 行に 1 つずつ、
`.pfs` のあるフォルダからの相対パスで挙げたテキストファイルです。`put` と GUI は `.pfs` そのものではなく、
挙がっているファイルを書き込みます（`.pfs` をそのまま置くには `put --as NAME.pfs FILE`）。
`@LIST` を使うと、どんな名前のテキストファイルも同じように読みます。
書き込む前に、挙がったファイルをすべて読み、空き容量が足りるかを確かめます。

P/ECE を複数台つないでいるときは、実機を使うコマンドに `-d` が必要です。カーネルは USB のシリアル番号を
返さないので、どの P/ECE かは差し込んだ USB ポートでしか区別できません（`3-1.4` はバス 3 のポート 1、
その先のハブのポート 4）。同じポートに差している限り、位置は変わりません。バスの番号は、Linux では
OS の番号をそのまま使い、そのほかの OS では USB バスに 1 から振ります。PC の USB コントローラが変わらない限り、
番号は変わりません。

エミュレータ（`piece-emu-system`）は実行中にフラッシュへの変更を PFI ファイルへ書き戻すので、
エミュレータで開いている PFI イメージは編集しないでください。

## PFI イメージを実機へ書き込む

![PFI イメージを実機へ書き込むダイアログ](docs/images/write-dialog.ja.png)

`write-pfi`（GUI では *Device → Write PFI Image to the P/ECE…*）は、WinPKu と同じく PFI イメージを実機へ書き込みます。
GUI のダイアログは、まず実機を読んで何が変わるかを示し、書く範囲を選ばせ、作業の経過をすべてログに残します。
先頭 2 セクタの緊急カーネルは決して書き換えないので、実機はいつでも復旧できます。

- **システム領域**（カーネルとフォント。`0xc02000` から PFFS の手前まで）は、pfiedit が P/ECE に送る
  P/ECE SDK の更新プログラム `ku` が書きます。`ku` が求めたら P/ECE の A ボタンを押してください（10 秒待っても進みます）。
  書いている間は、ケーブルを抜いたりリセットしたりしないでください。カーネルを書き終えると P/ECE は再起動し、
  pfiedit は書いた範囲を読み戻して確かめます。書くのは実機と違うセクタだけで、システム領域が同じなら何も書きません。
- **PFFS** はセクタごとに書きます。内容が同じセクタは書きません。
  実機のファイルはすべて、イメージのファイルに置き換わります。

実機と同じ部分もあえて書き直したいとき（フラッシュのリフレッシュなど）は `--force`（GUI では、実機と同じ部分に
出る *Write anyway*）を使います。システム領域は全体を `ku` に送り、PFFS はすべてのセクタを消去して書き直します。
フラッシュが摩耗するので、既定では行いません。

イメージと実機は、フラッシュのサイズと PFFS の位置が同じでなければなりません。緊急カーネル（↓ と SELECT を
押しながらリセットすると起動します）はフラッシュの書き込みコマンドを持たないので、緊急カーネルでは
システム領域だけを書けます（PFFS は通常のカーネルに戻ってから書いてください）。

pfiedit に同梱の `ku` は pfiedit のプログラムに組み込んであり、pfiedit 専用です。WinPKu などほかのツールが送ったイメージは書きません。

## 空き容量とフラッシュの摩耗

ファイルは 4 KiB のセクタ単位で場所を取り（空のファイルでもディレクトリエントリを 1 つ使います）、
PFFS のディレクトリエントリは 96 個しかありません。特に 2 MiB のフラッシュでは、バイト数では空いていても、
小さなファイルが多いとセクタやエントリが先に尽きます。そこで `info`・`ls`・GUI では空きセクタ数と
空きディレクトリエントリ数を表示し、`ls` と GUI では各ファイルが使うセクタ数も表示します。
入りきらないファイルは、何も書かずに断ります。

P/ECE のフラッシュの書き換え耐性はセクタあたり約 10 万回なので、pfiedit は消去をできるだけ減らします。
内容が同じセクタは書き直さず、1 回の操作の変更はまとめて書きます。コマンドライン版は操作のたびに、
消去・書き込みしたセクタ数を表示します。

## 連続したセクタとデフラグ

P/ECE のファイル API にはストリームの考え方がありません。アプリはセクタ番号を指定してファイルを読み書きするか、
セクタへのポインタを得て直接読みます。そのため、ファイルが連続したセクタに置かれていることを前提にするアプリが
あります。一方、PFFS はこれを保証しません。カーネルは空きセクタを番号の小さい順に 1 つずつ取るので、
空きが飛び飛びになると、新しく書いたファイルも飛び飛びになります。

- pfiedit はファイルを書くとき、長さの足りる連続した空きセクタを探します（長いファイルのために長い空きを残すよう、
  入るもののうちいちばん短い空きを選びます）。見つからないときだけ、空きセクタに分けて書きます。
  書くセクタの数は今までと変わりません。
- `check`（GUI では *Check…*）は、連続したセクタにないファイルを notice として知らせます。
- `defrag`（GUI では *PFFS → Defragment*）は、**PFI イメージ**の全ファイルを連続したセクタに置き、
  並び順を保ったまま PFFS の先頭から詰めます。空きセクタは最後に 1 つながりになります。
  すでに正しい位置にあるファイルには触れません。

実機には `defrag` を使えません。PFFS の大部分を書き直すことがあってフラッシュを摩耗させるうえ、途中で止まると
PFFS が壊れるためです。P/ECE のファイルをデフラグしたいときは、PFI イメージを経由します。

```sh
pfiedit rip piece.pfi                   # フラッシュを保存（GUI では Device → Save Flash as PFI Image…）
pfiedit -i piece.pfi defrag
pfiedit write-pfi piece.pfi --pffs-only # PFFS を書き戻す（Device → Write PFI Image to the P/ECE…）
```

`write-pfi` は内容が同じセクタを飛ばすので、消去されるのは位置の変わったセクタだけです。

## 開発者向け

### ソースからのビルド

```sh
cargo build --release   # target/release/pfiedit と pfiedit-gui ができる
```

ビルドには Rust 1.100 以降が必要です（GUI のため）。Linux では X11 と Wayland の開発用パッケージも必要です
（Debian/Ubuntu では `libxkbcommon-x11-dev`、`libwayland-dev`、`libvulkan-dev` など）。

### 構成

| クレート | 内容 |
|---|---|
| `crates/piece-core` | PFI イメージ、PFFS、SYSTEMINFO、`.pex` のタイトルとアイコン、`.srf` と ELF の読み込み。OS や USB に依存しない |
| `crates/piece-usb` | 実機との USB 通信（`pieceif.dll` と同じプロトコル）。[nusb](https://docs.rs/nusb) を使うので C ライブラリ不要 |
| `crates/pfiedit-cli` | コマンドライン版 `pfiedit` |
| `crates/pfiedit-gui` | GUI の `pfiedit-gui`。[gpui](https://gpui.rs) と [GPUI Kit](https://gpui-kit.com) を使用 |
| `firmware/ku` | P/ECE SDK のカーネル更新プログラム `ku` を LLVM S1C33 ツールチェーンでビルドし直したもの。成果物は `piece-usb` に同梱 |

PFFS は `Flash` トレイト（読み出し、4 KiB セクタの消去、書き込み）の上に実装してあり、
PFI イメージ (`PfiImage`) と実機 (`Piece`) のどちらでも同じコードで動きます。
実機ではカーネルのフラッシュ消去・書き込みコマンドを使い、一連の変更の前後で実行中のアプリを停止・再開します。
ファイル操作で書き換えるのは PFFS 領域だけです。システム領域（カーネルとフォント）は `write-pfi` が `ku` を通してだけ書き、
先頭 2 セクタ（緊急カーネル）には一切書き込みません。

### フラッシュの摩耗への配慮

P/ECE のフラッシュ（SST39VF400A / SST39VF160）の書き換え耐性は、セクタあたり約 10 万回（typical）です。
pfiedit は不要な消去をできるだけ避けます。

- セクタは書く前に読んで比較し、内容が同じなら書き換えません。消去済みのセクタは消去せずに書き込みます。
  ファイルの最後のセクタでは、サイズより後ろの内容を問いません。
- マスターブロックは位置が固定で、変更のたびに消去されます。`Pffs::batch` で複数の操作をまとめると、
  マスターブロックは最後に 1 回だけ書かれます（CLI の `put` と `rm` は指定したファイルを 1 回にまとめます）。
  何も変わらない操作（同じファイルの再書き込み、空の PFFS の初期化など）では何も書きません。
- 同じセクタ数での上書きは、既定では変わったセクタだけをその場で書き換えます（`OverwritePolicy::InPlace`）。
  途中で中断されても元のファイルを残したい場合は `OverwritePolicy::CopyOnWrite` を選べます。
  その代わり、ファイルの全セクタを書き換えます。
- 書き込む前に、空きセクタと空きディレクトリエントリが足りるかを確かめます。途中でどちらかが尽きる場合は、
  何も書かずに断ります。

### ku によるシステム領域の書き込み

システム領域は、そこで動いているカーネル自身には書き換えられません。WinPKu と同じく、圧縮したイメージを
SRAM に送り、`ku` を実行します。pfiedit は、SDK の ku のソースを LLVM S1C33 ツールチェーンでビルドし直したものを
同梱しています（`firmware/ku`。SDK の `sysdev/ku/ku.srf` など別のビルドを使うには `--ku` か `PFIEDIT_KU` で指定）。
`ku` は書き込む範囲のセクタをすべて消去するので、実機と違うセクタの範囲だけを送ります。

完了とみなすのは、P/ECE が再起動したとき（フォントだけを書くときは、同梱の `ku` が書き終えたと知らせたとき）です。
同じ内容を強制して書くときに、`ku` が書く前に完了と判定しないためです。同梱の `ku` は、pfiedit がイメージの
ヘッダに付ける印のあるイメージしか書きません。SDK の `ku` に加えた変更は [LICENSE-PIECE-SDK.md](LICENSE-PIECE-SDK.md)
に挙げてあります。

### GUI のスクリーンショットと UI テスト

画面のない環境で開発するために、`screenshot` 機能でウィンドウをオフスクリーン描画できます
（Linux は WGPU。Mesa の lavapipe などで動きます。macOS は Metal）。疑似的なポインタ操作でウィンドウを動かす UI テストも
この機能で有効になります。

```sh
cargo run -p pfiedit-gui --features screenshot -- --screenshot out.png piece.pfi
PFIEDIT_SCREENSHOT_DIALOG=write cargo run -p pfiedit-gui --features screenshot -- --screenshot out.png piece.pfi
cargo test -p pfiedit-gui --features screenshot
```

`PFIEDIT_SCREENSHOT_DIALOG` を付けると、スクリーンショットの前にダイアログを開きます。値は `write`（見本の計画つき）、
`info`、`about`、`rename`、`check`、`capture`（見本の画面つき）、`busy`（実機にアクセス中の PFFS ペイン）、
または右クリックのメニューの `pc-menu`、`pffs-menu` です。`switch-ja` は、英語で描いたウィンドウをメニューから日本語に
切り替えます。スクリーンショットは英語で撮ります。`PFIEDIT_LANG=ja` を付けると日本語で撮ります。

GUI の文言は `crates/pfiedit-gui/locales/*.yml` にあり、キーごとに英語と日本語の文を持ちます。
[rust-i18n](https://crates.io/crates/rust-i18n) の `t!` で引きます。ソースで使うキーにどちらの文もあることをテストで確かめます。

### テスト

```sh
cargo test
```

実際の PFI イメージや C 版ツールとの相互検証は、環境変数で有効になります。

| 変数 | 内容 |
|---|---|
| `PFIEDIT_TEST_IMAGES` | `.pfi` を含むディレクトリ。全ファイルを読み出し、PFFS を検査する |
| `PFIEDIT_PFAR` | piece-emu の `pfar` のパス。pfiedit で書いたファイルを pfar で読めること、その逆を確かめる |
| `PFIEDIT_TEST_SRF` | `:` 区切りの `.srf`。解析できることを確かめる |
| `PFIEDIT_TEST_ELF` | `:` 区切りの ELF 実行ファイル。解析できることを確かめる |
| `PFIEDIT_ELF2SRF` | piece-toolchain-llvm の `elf2srf.py` のパス。`PFIEDIT_TEST_ELF` の各 ELF を `.srf` に変換し、両者が同じアドレスに同じバイト列を置くことを確かめる |
| `PFIEDIT_EMU`、`PFIEDIT_EMU_PFI` | `piece-emu-system` と PFI イメージ。同梱の ku を更新イメージと一緒に `startup.pex` としてイメージの複製に入れてエミュレータで動かし、ku が書いたフラッシュを確かめる。緊急カーネルと PFFS は変わってはならない |
| `PFIEDIT_EMU_SOURCE` | 上と組み合わせて、システム領域の書き込み元にする PFI イメージ。ku がカーネルを書き換えてリセットする場合を試す（指定しないとフォント領域の 1 バイトを変える） |
| `PFIEDIT_EMU_UNMARKED` | 上と組み合わせて、pfiedit の印を付けずに（WinPKu と同じように）イメージを送る。ku は何も書いてはならない |
| `PFIEDIT_SDK` | P/ECE SDK のディレクトリ。ppack が作った `update/all.img` を展開して `update/all.bin` と比べ、pfiedit が `all.bin` から作るイメージも同じ内容に展開されることを確かめる |

## ライセンス

pfiedit: Copyright (c) 2026 Autch

pfiedit は P/ECE SDK 由来の部分を除いて [MIT License](LICENSE) です。

一部のファイルには、P/ECE SDK のソース（`sysdev/pcekn/file.c`、`tools/isd/pieceif.c`、
`tools/isd/isdsub.c`、`include/piece.h`。Copyright (C) 2001-2003 AQUAPLUS Co., Ltd. / OeRSTED, Inc.）を
元にしたコードが含まれます。これらの部分は、アクアプラスが定める「付属ソースを元にしたプログラムの再配布の扱いについて」に
従って再配布しています。対象のファイルと条件の全文は [LICENSE-PIECE-SDK.md](LICENSE-PIECE-SDK.md) にあります。

**本ソフトウェアにより P/ECE や PC に不具合が発生しても、その責任をアクアプラスに求めないでください。
本ソフトウェアについてアクアプラスに問い合わせないでください。**

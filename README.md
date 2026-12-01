# pfiedit

P/ECE のフラッシュファイルシステム (PFFS) を、実機（USB）とエミュレータ用の PFI イメージの両方で
同じように操作するためのツールです。P/ECE SDK 付属の WinISD のオープンソースな代替を目指しています。

現在はライブラリとコマンドライン版のみで、GUI はこれからです。

## 構成

| クレート | 内容 |
|---|---|
| `crates/piece-core` | PFI イメージ、PFFS、SYSTEMINFO、.pex（タイトル・アイコン）、.srf の解析。OS や USB に依存しない |
| `crates/piece-usb` | 実機との USB 通信（pieceif.dll と同じプロトコル）。[nusb](https://docs.rs/nusb) を使うので C ライブラリ不要 |
| `crates/pfiedit-cli` | コマンドライン版 `pfiedit` |

PFFS は `Flash` トレイト（フラッシュの読み出しと 4KB セクタ単位の書き換え）の上に実装してあり、
PFI イメージ (`PfiImage`) と実機 (`Piece`) のどちらでも同じコードで動きます。
実機ではセクタの書き換えをカーネルの消去・書き込みコマンドで行い、一連の操作の前後でアプリを停止・再開します。
USB 経由で書き換えるのは PFFS 領域だけで、カーネル領域と先頭 2 セクタ（緊急カーネル）には書き込みません。

### フラッシュの摩耗への配慮

実機のフラッシュ（SST39VF400A / 39VF160）の書き換え耐性は、セクタあたり 10 万回程度（typical）です。

- セクタは書く前に読んで比較し、内容が同じなら書き換えません。消去済みのセクタは消去を省きます。
  ファイルの最後のセクタは、サイズより後ろの内容を問いません。
- マスターブロックは位置が固定で、操作のたびに同じセクタを消去します。
  `Pffs::batch` で複数の操作をまとめると、マスターブロックの書き換えは最後の 1 回だけになります（CLI の `put`・`rm` は複数ファイルを 1 回にまとめます）。
  内容が変わらない操作（同じファイルの再書き込み、空の PFFS の初期化など）では書き換えません。
- 同じセクタ数での上書きは、既定では変わったセクタだけをその場で書き換えます（`OverwritePolicy::InPlace`）。
  途中で失敗しても元のファイルを残したい場合は `OverwritePolicy::CopyOnWrite` を選べます。
- CLI は操作のたびに、消去・書き込みしたセクタ数を表示します。

## 使い方

```sh
cargo build --release
pfiedit -i piece.pfi ls                 # PFI の中身を一覧（.pex はタイトルも表示）
pfiedit -i piece.pfi put game.pex       # 書き込み（同名は置き換え）
pfiedit -i piece.pfi get game.sav -o .  # 取り出し
pfiedit -i piece.pfi rm game.sav
pfiedit -i piece.pfi check              # 整合性の検査
pfiedit mkpfi all.bin piece.pfi --size 2m
pfiedit ls                              # -i を省略すると USB の実機が対象
pfiedit rip piece.pfi                   # 実機のフラッシュを PFI に吸い出す
pfiedit run hello.srf                   # .srf を転送して実行
pfiedit capture screen.pgm              # 画面キャプチャ
```

エミュレータ（piece-emu-system）は実行中にフラッシュへの書き込みを PFI へ書き戻すので、
エミュレータで開いている PFI は編集しないでください。

## USB の準備

- **Windows**: [Zadig](https://zadig.akeo.ie/) で `PIECE PME-001` に WinUSB ドライバを入れます（pieceif-libusb と同じ）。
- **Linux**: `dist/linux/60-piece.rules` を `/etc/udev/rules.d/` に置きます。
- **macOS**: 追加の設定は不要の見込みです（未確認）。

## テスト

```sh
cargo test
```

手元の PFI イメージや C 版ツールとの相互検証は、環境変数で有効になります。

| 変数 | 内容 |
|---|---|
| `PFIEDIT_TEST_IMAGES` | .pfi を含むディレクトリ。全ファイルの読み出しと整合性を検査する |
| `PFIEDIT_PFAR` | piece-emu の `pfar`。こちらで書いたファイルを pfar で読めること、その逆を確かめる |
| `PFIEDIT_TEST_SRF` | `:` 区切りの .srf。解析できることを確かめる |

## ライセンス

[The Unlicense](https://unlicense.org/)（パブリックドメイン）。
PFFS・USB プロトコル・.srf の扱いは、P/ECE SDK の `sysdev/pcekn/file.c`、`tools/isd/pieceif.c`、
`tools/isd/isdsub.c` を参考に新たに書いたものです。

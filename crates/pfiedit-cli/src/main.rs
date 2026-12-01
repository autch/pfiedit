//! pfiedit のコマンドライン版。PFI イメージ（`--image`）または USB 接続の実機を操作する。

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand, ValueEnum};
use piece_core::pex::PexInfo;
use piece_core::{Flash, FlashSize, Pffs, PfiImage, SECTOR_SIZE, SystemInfo, suggest_name, validate_name};
use piece_usb::Piece;

#[derive(Parser)]
#[command(
    name = "pfiedit",
    version,
    about = "P/ECE のフラッシュファイルシステム (PFFS) と PFI イメージを操作します"
)]
struct Cli {
    /// 操作する PFI イメージ。省略すると USB で接続した実機を操作する
    #[arg(short, long, global = true, value_name = "PFI")]
    image: Option<PathBuf>,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// SYSTEMINFO と PFFS の使用状況を表示する
    Info,
    /// ファイル一覧を表示する
    Ls,
    /// PC のファイルを書き込む（同名のファイルは置き換える）
    Put {
        #[arg(required = true)]
        files: Vec<PathBuf>,
        /// PFFS 上の名前（ファイルを 1 つだけ指定した場合）
        #[arg(long = "as", value_name = "NAME")]
        name: Option<String>,
        /// PFFS で使えない名前を自動で直す（小文字化、使えない文字を '_' に）
        #[arg(long)]
        fix_names: bool,
    },
    /// ファイルを PC へ取り出す
    Get {
        #[arg(required = true)]
        names: Vec<String>,
        /// 保存先のディレクトリ
        #[arg(short, long, default_value = ".")]
        output: PathBuf,
    },
    /// ファイルを削除する
    Rm {
        #[arg(required = true)]
        names: Vec<String>,
    },
    /// ファイル名を変更する
    Mv { old: String, new: String },
    /// PFFS の整合性を検査する
    Check,
    /// PFFS を初期化する（全ファイルが消える）
    Format {
        /// 確認のため必須
        #[arg(long)]
        yes: bool,
    },
    /// all.bin から新しい PFI を作る
    Mkpfi {
        all_bin: PathBuf,
        output: PathBuf,
        #[arg(long, value_enum, default_value_t = Size::K512)]
        size: Size,
        /// 作成後に PFFS を初期化する（all.bin に PFFS が含まれていない場合）
        #[arg(long)]
        format: bool,
    },
    /// 実機のフラッシュ全体を PFI に吸い出す
    Rip { output: PathBuf },
    /// 接続されている P/ECE を一覧する
    Devices,
    /// .srf を実機へ転送して実行する
    Run {
        srf: PathBuf,
        /// 転送するだけで実行しない
        #[arg(long)]
        no_run: bool,
    },
    /// 実機の画面をキャプチャして PGM 画像に保存する
    Capture { output: PathBuf },
}

#[derive(Clone, Copy, ValueEnum)]
enum Size {
    #[value(name = "512k")]
    K512,
    #[value(name = "2m")]
    M2,
}

/// 操作対象（PFI ファイルまたは実機）。
enum Target {
    Image { path: PathBuf, pfi: PfiImage },
    Usb(Piece),
}

impl Target {
    fn open(image: Option<&Path>) -> Result<Self> {
        match image {
            Some(path) => {
                let pfi = PfiImage::load(path).with_context(|| format!("{} を開けません", path.display()))?;
                Ok(Target::Image {
                    path: path.to_path_buf(),
                    pfi,
                })
            }
            None => {
                let piece = Piece::open_first()?;
                if piece.is_emergency_kernel() {
                    eprintln!("注意: 緊急カーネルで動作しています。PFFS は操作できません。");
                }
                Ok(Target::Usb(piece))
            }
        }
    }

    fn flash(&mut self) -> &mut dyn Flash {
        match self {
            Target::Image { pfi, .. } => pfi,
            Target::Usb(p) => p,
        }
    }

    fn pffs(&mut self) -> Result<Pffs<&mut dyn Flash>> {
        Ok(Pffs::open(self.flash())?)
    }

    /// PFI なら変更を保存する（実機は書き込んだ時点で反映済み）。
    fn finish(self) -> Result<()> {
        if let Target::Image { path, mut pfi } = self
            && pfi.is_modified()
        {
            pfi.save(&path)
                .with_context(|| format!("{} に保存できません", path.display()))?;
        }
        Ok(())
    }

    fn usb(&mut self) -> Result<&mut Piece> {
        match self {
            Target::Usb(p) => Ok(p),
            Target::Image { .. } => bail!("このコマンドは実機専用です（--image を外してください）"),
        }
    }
}

fn main() {
    if let Err(e) = run(Cli::parse()) {
        eprintln!("エラー: {e:#}");
        std::process::exit(1);
    }
}

fn run(cli: Cli) -> Result<()> {
    match cli.command {
        Command::Mkpfi {
            all_bin,
            output,
            size,
            format,
        } => return mkpfi(&all_bin, &output, size, format),
        Command::Devices => return devices(),
        _ => {}
    }

    let mut target = Target::open(cli.image.as_deref())?;
    match cli.command {
        Command::Info => info(&mut target)?,
        Command::Ls => ls(&mut target)?,
        Command::Put {
            files,
            name,
            fix_names,
        } => put(&mut target, &files, name, fix_names)?,
        Command::Get { names, output } => get(&mut target, &names, &output)?,
        Command::Rm { names } => {
            let mut pffs = target.pffs()?;
            pffs.batch(|b| {
                for n in &names {
                    b.delete_file(n)?;
                    println!("削除: {n}");
                }
                Ok(())
            })?;
            print_wear(&pffs);
        }
        Command::Mv { old, new } => {
            let mut pffs = target.pffs()?;
            pffs.rename_file(&old, &new)?;
            println!("{old} -> {new}");
            print_wear(&pffs);
        }
        Command::Check => {
            let problems = target.pffs()?.check();
            if problems.is_empty() {
                println!("問題は見つかりませんでした");
            }
            for p in &problems {
                println!("{p}");
            }
            if problems.iter().any(|p| p.is_error()) {
                bail!("エラーが見つかりました");
            }
        }
        Command::Format { yes } => {
            if !yes {
                bail!("全ファイルが消えます。実行するには --yes を付けてください");
            }
            let p = Pffs::format(target.flash())?;
            println!("PFFS を初期化しました（空き {} セクタ）", p.free_sectors());
            print_wear(&p);
        }
        Command::Rip { output } => rip(&mut target, &output)?,
        Command::Run { srf, no_run } => {
            let data = std::fs::read(&srf).with_context(|| format!("{} を読めません", srf.display()))?;
            target.usb()?.load_srf(&data, !no_run)?;
            println!(
                "{} を転送しました{}",
                srf.display(),
                if no_run { "" } else { "（実行開始）" }
            );
        }
        Command::Capture { output } => {
            let pixels = target.usb()?.capture_lcd()?;
            write_pgm(&output, &pixels)?;
            println!("{} に保存しました", output.display());
        }
        Command::Mkpfi { .. } | Command::Devices => unreachable!(),
    }
    target.finish()
}

fn info(target: &mut Target) -> Result<()> {
    if let Target::Image { path, pfi } = target {
        println!(
            "{} (イメージのオフセット {})",
            path.display(),
            pfi.source_offset()
        );
    }
    let si = *target.flash().sysinfo();
    println!("{si}");
    if si.is_emergency_kernel() {
        return Ok(());
    }
    match target.pffs() {
        Ok(p) => {
            let used: u64 = p.files().iter().map(|f| f.size as u64).sum();
            println!(
                "{} ファイル, {} バイト使用, 空き {} / {} セクタ ({} KiB)",
                p.files().len(),
                used,
                p.free_sectors(),
                p.capacity_sectors(),
                p.free_sectors() * SECTOR_SIZE / 1024
            );
        }
        Err(e) => println!("PFFS: {e}"),
    }
    Ok(())
}

fn ls(target: &mut Target) -> Result<()> {
    let mut pffs = target.pffs()?;
    let files = pffs.files();
    println!("{:>3}  {:<12} {:>8}  タイトル", "#", "名前", "サイズ");
    for f in &files {
        let title = if f.name.ends_with(".pex") {
            pffs.read_file_head(&f.name, SECTOR_SIZE)
                .ok()
                .and_then(|h| PexInfo::parse(&h).ok())
                .and_then(|i| i.title)
                .unwrap_or_default()
        } else {
            String::new()
        };
        println!("{:>3}  {:<12} {:>8}  {title}", f.index, f.name, f.size);
    }
    println!(
        "{} ファイル, 空き {} セクタ ({} バイト)",
        files.len(),
        pffs.free_sectors(),
        pffs.free_sectors() * SECTOR_SIZE
    );
    Ok(())
}

fn put(target: &mut Target, files: &[PathBuf], name: Option<String>, fix_names: bool) -> Result<()> {
    if name.is_some() && files.len() != 1 {
        bail!("--as はファイルを 1 つだけ指定したときに使えます");
    }
    // 先に名前の検査と読み込みを済ませ、フラッシュに触る前に失敗させる。
    let mut jobs = Vec::new();
    for path in files {
        let host = path
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let pffs_name = match &name {
            Some(n) => n.clone(),
            None if validate_name(&host).is_ok() => host.clone(),
            None if fix_names => {
                suggest_name(&host).with_context(|| format!("{host}: PFFS で使える名前に直せません"))?
            }
            None => {
                let hint = suggest_name(&host)
                    .map(|s| format!("（例: --as {s} または --fix-names）"))
                    .unwrap_or_default();
                bail!("{host}: PFFS で使えない名前です{hint}");
            }
        };
        validate_name(&pffs_name).map_err(|e| anyhow::anyhow!("{pffs_name}: {e}"))?;
        let data = std::fs::read(path).with_context(|| format!("{} を読めません", path.display()))?;
        jobs.push((path, pffs_name, data));
    }

    // マスターブロックの書き換えを 1 回で済ませるため、まとめて 1 つのバッチで書く。
    let mut pffs = target.pffs()?;
    pffs.batch(|b| {
        for (path, pffs_name, data) in &jobs {
            b.write_file(pffs_name, data)?;
            println!(
                "書き込み: {} -> {pffs_name} ({} バイト)",
                path.display(),
                data.len()
            );
        }
        Ok(())
    })?;
    print_wear(&pffs);
    Ok(())
}

/// 実際に行った書き換えの回数を表示する（実機のフラッシュの消耗の目安）。
fn print_wear<F: Flash>(pffs: &Pffs<F>) {
    let w = pffs.wear_stats();
    println!(
        "セクタの書き換え: 消去 {} / 消去なしで書き込み {} / 内容が同じで省略 {}",
        w.erased, w.programmed_only, w.unchanged
    );
}

fn get(target: &mut Target, names: &[String], output: &Path) -> Result<()> {
    let mut pffs = target.pffs()?;
    std::fs::create_dir_all(output)?;
    for n in names {
        let data = pffs.read_file(n)?;
        let dest = output.join(n);
        std::fs::write(&dest, &data).with_context(|| format!("{} に書けません", dest.display()))?;
        println!("取り出し: {n} -> {} ({} バイト)", dest.display(), data.len());
    }
    Ok(())
}

fn mkpfi(all_bin: &Path, output: &Path, size: Size, format: bool) -> Result<()> {
    let bin = std::fs::read(all_bin).with_context(|| format!("{} を読めません", all_bin.display()))?;
    let size = match size {
        Size::K512 => FlashSize::K512,
        Size::M2 => FlashSize::M2,
    };
    let mut pfi = PfiImage::from_all_bin(&bin, size)?;
    match Pffs::open(&mut pfi) {
        Ok(p) => println!(
            "PFFS: {} ファイル, 空き {} セクタ",
            p.files().len(),
            p.free_sectors()
        ),
        Err(piece_core::Error::NotFormatted) if format => {
            let p = Pffs::format(&mut pfi)?;
            println!("PFFS を初期化しました（空き {} セクタ）", p.free_sectors());
        }
        Err(piece_core::Error::NotFormatted) => {
            println!("注意: all.bin に PFFS が含まれていません。--format を付けると初期化します");
        }
        Err(e) => return Err(e.into()),
    }
    pfi.save(output)
        .with_context(|| format!("{} に保存できません", output.display()))?;
    println!("{} を作成しました", output.display());
    Ok(())
}

fn devices() -> Result<()> {
    let list = piece_usb::list_devices()?;
    if list.is_empty() {
        println!("P/ECE は接続されていません");
    }
    for (i, d) in list.iter().enumerate() {
        println!("#{i}: bus {} port {:?}", d.bus_id(), d.port_chain());
    }
    Ok(())
}

fn rip(target: &mut Target, output: &Path) -> Result<()> {
    let piece = target.usb()?;
    let si: SystemInfo = *piece.sysinfo();
    si.validate()
        .context("この実機の SYSTEMINFO からはフラッシュ容量が分かりません")?;
    println!("{si}");
    let data = piece.read_flash(|done, total| {
        eprint!("\r読み出し中 {:>4} / {} KiB", done / 1024, total / 1024);
    })?;
    eprintln!();
    let mut pfi = PfiImage::from_flash_contents(si, data)?;
    pfi.save(output)
        .with_context(|| format!("{} に保存できません", output.display()))?;
    println!("{} に保存しました", output.display());
    Ok(())
}

/// 階調 0〜3（0 が白）のドットを 8 ビットグレーの PGM で書く。
fn write_pgm(path: &Path, pixels: &[u8]) -> Result<()> {
    let (w, h) = (piece_usb::LCD_WIDTH, piece_usb::LCD_HEIGHT);
    let mut out = format!("P5\n{w} {h}\n255\n").into_bytes();
    out.extend(pixels.iter().map(|&p| 255 - (p & 3) * 85));
    std::fs::write(path, out)?;
    Ok(())
}

use crate::pffs::NameError;

/// piece-core の操作で起きるエラー。
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("I/O エラー: {0}")]
    Io(#[from] std::io::Error),

    #[error("PFI ファイルではありません（シグネチャが一致しません）")]
    NotPfi,

    #[error("データが短すぎます（{what}: {len} バイト）")]
    Truncated { what: &'static str, len: usize },

    #[error("SYSTEMINFO の値が不正です: {0}")]
    BadSystemInfo(String),

    #[error("all.bin ではありません（\"Piece Kernel Program\" が見つかりません）")]
    NotAllBin,

    #[error("all.bin がフラッシュ容量を超えています（{size} バイト）")]
    AllBinTooLarge { size: usize },

    #[error("PFFS が初期化されていません（マスターブロックの署名がありません）")]
    NotFormatted,

    #[error("不正なファイル名 \"{name}\": {reason}")]
    BadName { name: String, reason: NameError },

    #[error("ファイルが見つかりません: {0}")]
    FileNotFound(String),

    #[error("同名のファイルが既にあります: {0}")]
    FileExists(String),

    #[error("ディレクトリエントリが足りません（最大 {0} 個）")]
    DirectoryFull(usize),

    #[error("空き容量が足りません（必要 {needed} セクタ、空き {free} セクタ）")]
    NoSpace { needed: usize, free: usize },

    #[error("FAT チェーンが壊れています（{name}: {detail}）")]
    BrokenChain { name: String, detail: String },

    #[error("アドレス 0x{addr:06x}（長さ {len}）はフラッシュの範囲外です")]
    OutOfRange { addr: u32, len: usize },

    #[error("アドレス 0x{0:06x} はセクタ境界ではありません")]
    Unaligned(u32),

    #[error("セクタに書き込むデータが大きすぎます（{0} バイト）")]
    SectorOverflow(usize),

    #[error("PFFS 領域の外へは書き込めません（0x{0:06x}）")]
    OutsidePffs(u32),

    #[error("SRF ファイルが不正です: {0}")]
    BadSrf(String),

    #[error("デバイスエラー: {0}")]
    Device(#[source] Box<dyn std::error::Error + Send + Sync>),
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

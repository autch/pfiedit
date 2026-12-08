use crate::pffs::NameError;

/// Errors returned by piece-core operations.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Io(#[from] std::io::Error),

    #[error("not a PFI file (signature mismatch)")]
    NotPfi,

    #[error("data too short ({what}: {len} bytes)")]
    Truncated { what: &'static str, len: usize },

    #[error("invalid SYSTEMINFO: {0}")]
    BadSystemInfo(String),

    #[error("not an all.bin kernel image (\"Piece Kernel Program\" not found)")]
    NotAllBin,

    #[error("all.bin does not fit in the flash ({size} bytes)")]
    AllBinTooLarge { size: usize },

    #[error("PFFS is not formatted (master block signature not found)")]
    NotFormatted,

    #[error("invalid file name \"{name}\": {reason}")]
    BadName { name: String, reason: NameError },

    #[error("file not found: {0}")]
    FileNotFound(String),

    #[error("a file with the same name already exists: {0}")]
    FileExists(String),

    #[error("directory is full (at most {0} entries)")]
    DirectoryFull(usize),

    #[error("not enough free space ({needed} sectors needed, {free} free)")]
    NoSpace { needed: usize, free: usize },

    #[error("cannot read the file set {}", path.display())]
    FileSet {
        path: std::path::PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("invalid kernel update image: {0}")]
    BadImage(String),

    #[error("the files do not fit ({0})")]
    WontFit(crate::pffs::Space),

    #[error("the PFFS has errors ({0}); run a check")]
    BadPffs(String),

    #[error("broken FAT chain ({name}: {detail})")]
    BrokenChain { name: String, detail: String },

    #[error("address 0x{addr:06x} (length {len}) is outside the flash")]
    OutOfRange { addr: u32, len: usize },

    #[error("address 0x{0:06x} is not sector-aligned")]
    Unaligned(u32),

    #[error("data does not fit in one sector ({0} bytes)")]
    SectorOverflow(usize),

    #[error("refusing to write outside the PFFS area (0x{0:06x})")]
    OutsidePffs(u32),

    #[error("invalid SRF file: {0}")]
    BadSrf(String),

    #[error("invalid program file: {0}")]
    BadProgram(String),

    #[error(transparent)]
    Device(Box<dyn std::error::Error + Send + Sync>),
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

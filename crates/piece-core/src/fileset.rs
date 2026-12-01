//! File sets (`.pfs`): text files listing the files that make up an application, as used by WinISD.
//!
//! Each line names one file, relative to the directory of the `.pfs` file. Lines end with CR LF or LF;
//! surrounding whitespace and blank lines are ignored. The name on the PFFS is the file name part of
//! each line. Listed files are taken as they are: a `.pfs` inside a file set is not expanded again.

use std::path::{Path, PathBuf};

use crate::{Error, Result};

/// Extension of file sets.
pub const FILE_SET_EXT: &str = "pfs";

/// Whether the path names a file set (by its extension, ignoring case).
pub fn is_file_set(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case(FILE_SET_EXT))
}

/// Parse the text of a file set. Relative entries are resolved against `base`.
pub fn parse_file_set(text: &str, base: &Path) -> Vec<PathBuf> {
    text.trim_start_matches('\u{feff}')
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(|l| base.join(l))
        .collect()
}

/// Read a file set (whatever its extension). Entries are relative to the file set's directory.
pub fn read_file_set(path: &Path) -> Result<Vec<PathBuf>> {
    let bytes = std::fs::read(path).map_err(|source| Error::FileSet {
        path: path.to_path_buf(),
        source,
    })?;
    let base = path.parent().unwrap_or(Path::new(""));
    Ok(parse_file_set(&String::from_utf8_lossy(&bytes), base))
}

/// Replace every `.pfs` among `paths` with the files it lists, keeping the order.
pub fn expand_file_sets(paths: &[PathBuf]) -> Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    for p in paths {
        if is_file_set(p) {
            out.extend(read_file_set(p)?);
        } else {
            out.push(p.clone());
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_crlf_lf_blank_lines_and_bom() {
        let base = Path::new("/apps/tank");
        let text = "\u{feff}tank.pex\r\n\r\n  kokone.tnk \r\ndata/alpha.tnk\ntheta.tnk";
        assert_eq!(
            parse_file_set(text, base),
            [
                base.join("tank.pex"),
                base.join("kokone.tnk"),
                base.join("data/alpha.tnk"),
                base.join("theta.tnk")
            ]
        );
    }

    #[test]
    fn expands_only_pfs() {
        let dir = std::env::temp_dir().join(format!("pfiedit-fileset-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let set = dir.join("Game.PFS");
        std::fs::write(&set, "game.pex\r\ngame.sav\r\n").unwrap();
        let other = PathBuf::from("x.dat");
        let out = expand_file_sets(&[other.clone(), set]).unwrap();
        assert_eq!(out, [other, dir.join("game.pex"), dir.join("game.sav")]);
        assert!(matches!(
            expand_file_sets(&[dir.join("missing.pfs")]),
            Err(Error::FileSet { .. })
        ));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

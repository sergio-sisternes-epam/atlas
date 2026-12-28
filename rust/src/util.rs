//! Small stdlib equivalents shared across ports (`shutil.which`,
//! `hashlib.sha256`, atomic replace, `str.splitlines`, lossy UTF-8 reads).

use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

/// `shutil.which(cmd)`.
pub fn which(cmd: &str) -> Option<PathBuf> {
    if cmd.contains('/') || cmd.contains(std::path::MAIN_SEPARATOR) {
        let p = PathBuf::from(cmd);
        return if is_executable(&p) { Some(p) } else { None };
    }
    let path = std::env::var_os("PATH")?;
    #[cfg(windows)]
    let exts: Vec<String> = std::env::var("PATHEXT")
        .unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into())
        .split(';')
        .map(|s| s.to_lowercase())
        .collect();
    for dir in std::env::split_paths(&path) {
        let cand = dir.join(cmd);
        if is_executable(&cand) {
            return Some(cand);
        }
        #[cfg(windows)]
        for e in &exts {
            let c = dir.join(format!("{cmd}{e}"));
            if c.is_file() {
                return Some(c);
            }
        }
    }
    None
}

#[cfg(unix)]
fn is_executable(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(p)
        .map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

#[cfg(not(unix))]
fn is_executable(p: &Path) -> bool {
    p.is_file()
}

pub fn sha256_hex(data: &[u8]) -> String {
    hex(&Sha256::digest(data))
}

pub fn sha256_file(p: &Path) -> std::io::Result<String> {
    use std::io::Read;
    let mut f = std::fs::File::open(p)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(hex(&h.finalize()))
}

pub fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(s, "{b:02x}");
    }
    s
}

/// `path.read_text(encoding="utf-8", errors="replace")`, universal newlines included.
pub fn read_text_lossy(p: &Path) -> std::io::Result<String> {
    let b = std::fs::read(p)?;
    Ok(universal_newlines(String::from_utf8_lossy(&b).into_owned()))
}

/// Python's text-mode reading: `\r\n` and a lone `\r` both become `\n`.
pub fn universal_newlines(text: String) -> String {
    if text.contains('\r') {
        text.replace("\r\n", "\n").replace('\r', "\n")
    } else {
        text
    }
}

/// Write to a sibling temp file then rename over `path` (`os.replace`).
pub fn atomic_write(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let tmp = parent.join(format!(".{name}.{}.tmp", std::process::id()));
    std::fs::write(&tmp, data)?;
    match std::fs::rename(&tmp, path) {
        Ok(()) => Ok(()),
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            Err(e)
        }
    }
}

/// `str.splitlines()` (drops line terminators; splits on the same set of
/// boundaries Python does).
pub fn splitlines(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let b = s.as_bytes();
    let mut start = 0;
    let mut i = 0;
    while i < s.len() {
        let c = s[i..].chars().next().unwrap();
        let cl = c.len_utf8();
        let is_break = matches!(
            c,
            '\n' | '\r' | '\u{b}' | '\u{c}' | '\u{1c}' | '\u{1d}' | '\u{1e}' | '\u{85}' | '\u{2028}' | '\u{2029}'
        );
        if is_break {
            out.push(&s[start..i]);
            if c == '\r' && i + 1 < b.len() && b[i + 1] == b'\n' {
                i += 1;
            }
            start = i + cl;
        }
        i += cl;
    }
    if start < s.len() {
        out.push(&s[start..]);
    }
    out
}

/// Create a unique private (0700) temporary directory (`tempfile.mkdtemp(prefix=...)`).
pub fn mkdtemp(prefix: &str) -> std::io::Result<PathBuf> {
    let base = std::env::temp_dir();
    let pid = std::process::id();
    for n in 0..10_000u32 {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or(0);
        let p = base.join(format!("{prefix}{pid:x}{nanos:x}{n}"));
        match crate::fsx::mkdir_private(&p) {
            Ok(()) => return Ok(p),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::other("could not create temporary directory"))
}

/// `tempfile.mkdtemp(prefix=..., dir=...)`: a fresh private (0700) directory under `dir`.
pub fn mkdtemp_in(dir: &Path, prefix: &str) -> std::io::Result<PathBuf> {
    for _ in 0..10_000u32 {
        let p = dir.join(format!("{prefix}{}", temp_name()));
        match crate::fsx::mkdir_private(&p) {
            Ok(()) => return Ok(p),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::other("could not create temporary directory"))
}

/// `tempfile._RandomNameSequence`: eight characters from `[a-z0-9_]`.
pub fn temp_name() -> String {
    const CHARS: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789_";
    let rnd = crate::core::owned_lock::uuid4_hex();
    rnd.as_bytes()[..16]
        .chunks(2)
        .map(|c| {
            let v = u8::from_str_radix(std::str::from_utf8(c).unwrap_or("00"), 16).unwrap_or(0);
            CHARS[v as usize % CHARS.len()] as char
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splitlines_matches_python() {
        assert_eq!(splitlines("a\nb\r\nc\rd"), vec!["a", "b", "c", "d"]);
        assert_eq!(splitlines("a\n"), vec!["a"]);
        assert_eq!(splitlines(""), Vec::<&str>::new());
    }

    #[cfg(unix)]
    #[test]
    fn mkdtemp_creates_owner_only_directories() {
        use crate::fsx::MetadataExt;
        let first = mkdtemp("atlas-rs-mkdtemp-test-").unwrap();
        let second = mkdtemp_in(&first, "inner-").unwrap();
        for dir in [&first, &second] {
            assert_eq!(
                crate::fsx::lstat(dir).unwrap().mode() & 0o7777,
                0o700,
                "{}",
                dir.display()
            );
        }
        std::fs::remove_dir_all(&first).unwrap();
    }

    #[test]
    fn universal_newlines_matches_python_text_mode() {
        assert_eq!(universal_newlines("a\r\nb\rc\r\r\nd\n\re".into()), "a\nb\nc\n\nd\n\ne");
        assert_eq!(universal_newlines("plain\n".into()), "plain\n");
    }

    #[test]
    fn sha256_known_vector() {
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}

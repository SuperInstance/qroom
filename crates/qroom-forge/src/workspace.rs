//! The agent's workspace: a directory it may read and write freely and can
//! never leave. Paths are relative, plain components only — no `..`, no
//! absolute paths, no symlinks — and files are capped.

use std::path::{Path, PathBuf};

/// Most bytes one file may hold.
pub const FILE_LIMIT: usize = 256 * 1024;
/// Most entries a listing returns.
pub const LIST_LIMIT: usize = 512;
/// Deepest a listing walks.
pub const DEPTH_LIMIT: usize = 4;

/// Why a file operation was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FsError {
    /// The path leaves the workspace or is malformed.
    Denied(String),
    /// No such file.
    NotFound(String),
    /// Over [`FILE_LIMIT`].
    TooLarge,
    /// Something else.
    Io(String),
}

impl std::fmt::Display for FsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FsError::Denied(p) => write!(f, "path {p:?} is not allowed in the workspace"),
            FsError::NotFound(p) => write!(f, "no file {p:?} in the workspace"),
            FsError::TooLarge => write!(f, "file exceeds {FILE_LIMIT} bytes"),
            FsError::Io(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for FsError {}

impl FsError {
    /// Wire code.
    pub fn code(&self) -> &'static str {
        match self {
            FsError::Denied(_) => "denied",
            FsError::NotFound(_) => "not_found",
            FsError::TooLarge => "too_large",
            FsError::Io(_) => "io",
        }
    }
}

/// A directory the agent owns.
#[derive(Debug, Clone)]
pub struct Workspace {
    root: PathBuf,
}

impl Workspace {
    /// A workspace rooted at `root` (created if needed).
    pub fn new(root: &Path) -> std::io::Result<Workspace> {
        std::fs::create_dir_all(root)?;
        Ok(Workspace {
            root: root.to_path_buf(),
        })
    }

    /// The root directory.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Resolve a relative path inside the workspace, refusing anything that
    /// could leave it or follow a link out.
    pub fn resolve(&self, path: &str) -> Result<PathBuf, FsError> {
        if path.is_empty()
            || path.len() > 1024
            || path.bytes().any(|b| b == 0 || b == b'\\')
            || path.starts_with('/')
        {
            return Err(FsError::Denied(path.into()));
        }
        let mut full = self.root.clone();
        for part in path.split('/') {
            if part.is_empty() || part == "." || part == ".." {
                return Err(FsError::Denied(path.into()));
            }
            full.push(part);
            match std::fs::symlink_metadata(&full) {
                Ok(m) if m.file_type().is_symlink() => return Err(FsError::Denied(path.into())),
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                    return Err(FsError::Io(e.to_string()))
                }
                _ => {}
            }
        }
        Ok(full)
    }

    /// Read a UTF-8 text file.
    pub fn read(&self, path: &str) -> Result<String, FsError> {
        let full = self.resolve(path)?;
        let meta = std::fs::metadata(&full).map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                FsError::NotFound(path.into())
            } else {
                FsError::Io(e.to_string())
            }
        })?;
        if !meta.is_file() {
            return Err(FsError::NotFound(path.into()));
        }
        if meta.len() as usize > FILE_LIMIT {
            return Err(FsError::TooLarge);
        }
        let bytes = std::fs::read(&full).map_err(|e| FsError::Io(e.to_string()))?;
        String::from_utf8(bytes).map_err(|_| FsError::Io("file is not utf-8".into()))
    }

    /// Write a UTF-8 text file, creating directories as needed.
    pub fn write(&self, path: &str, content: &str) -> Result<(), FsError> {
        if content.len() > FILE_LIMIT {
            return Err(FsError::TooLarge);
        }
        let full = self.resolve(path)?;
        if let Some(parent) = full.parent() {
            std::fs::create_dir_all(parent).map_err(|e| FsError::Io(e.to_string()))?;
        }
        std::fs::write(&full, content).map_err(|e| FsError::Io(e.to_string()))
    }

    /// Delete a file or an empty directory.
    pub fn remove(&self, path: &str) -> Result<(), FsError> {
        let full = self.resolve(path)?;
        let missing = |e: std::io::Error| {
            if e.kind() == std::io::ErrorKind::NotFound {
                FsError::NotFound(path.into())
            } else {
                FsError::Io(e.to_string())
            }
        };
        if full.is_dir() {
            std::fs::remove_dir(&full).map_err(missing)
        } else {
            std::fs::remove_file(&full).map_err(missing)
        }
    }

    /// List files whose path starts with `prefix`, relative to the root.
    pub fn list(&self, prefix: &str) -> Result<Vec<String>, FsError> {
        let start = if prefix.is_empty() {
            self.root.clone()
        } else {
            self.resolve(prefix)?
        };
        if !start.exists() {
            return Err(FsError::NotFound(prefix.into()));
        }
        let mut out = Vec::new();
        let mut queue: Vec<(PathBuf, usize)> = vec![(start, 0)];
        while let Some((dir, depth)) = queue.pop() {
            for entry in std::fs::read_dir(&dir)
                .map_err(|e| FsError::Io(e.to_string()))?
                .flatten()
            {
                if out.len() >= LIST_LIMIT {
                    return Ok(out);
                }
                let path = entry.path();
                let rel = path
                    .strip_prefix(&self.root)
                    .map_err(|_| FsError::Denied(path.to_string_lossy().into_owned()))?
                    .to_string_lossy()
                    .replace('\\', "/");
                let ty = entry.file_type().map_err(|e| FsError::Io(e.to_string()))?;
                if ty.is_symlink() {
                    continue;
                }
                if ty.is_dir() {
                    if depth < DEPTH_LIMIT {
                        queue.push((path, depth + 1));
                    }
                } else {
                    out.push(rel);
                }
            }
        }
        out.sort();
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ws() -> (Workspace, PathBuf) {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "qroom-ws-{}-{}-{:?}",
            std::process::id(),
            n,
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let w = Workspace::new(&dir).unwrap();
        (w, dir)
    }

    fn done(dir: &Path) {
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn paths_cannot_leave() {
        let (w, dir) = ws();
        for bad in [
            "",
            "/etc/passwd",
            "../x",
            "a/../b",
            ".",
            "a/./b",
            "a//b",
            "a/",
            "x\0y",
            "a\\b",
        ] {
            assert_eq!(
                w.resolve(bad).unwrap_err(),
                FsError::Denied(bad.into()),
                "{bad:?}"
            );
        }
        assert!(w.write("sub/notes.md", "# hi").is_ok());
        assert_eq!(w.read("sub/notes.md").unwrap(), "# hi");
        assert_eq!(w.list("").unwrap(), vec!["sub/notes.md"]);
        assert_eq!(w.list("sub").unwrap(), vec!["sub/notes.md"]);
        assert_eq!(
            w.list("nope").unwrap_err(),
            FsError::NotFound("nope".into())
        );
        assert_eq!(
            w.read("gone.txt").unwrap_err(),
            FsError::NotFound("gone.txt".into())
        );
        assert!(w.remove("sub/notes.md").is_ok());
        assert!(w.remove("sub").is_ok());
        assert_eq!(
            w.remove("sub").unwrap_err(),
            FsError::NotFound("sub".into())
        );
        assert_eq!(
            w.resolve("a/b")
                .unwrap()
                .strip_prefix(&dir)
                .unwrap()
                .to_string_lossy(),
            "a/b"
        );
        done(&dir);
    }

    #[test]
    fn symlinks_out_are_refused_and_sizes_capped() {
        let (w, dir) = ws();
        let outside = std::env::temp_dir().join(format!("qroom-outside-{}", std::process::id()));
        std::fs::write(&outside, "secret").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, dir.join("link")).unwrap();
        assert_eq!(w.read("link").unwrap_err(), FsError::Denied("link".into()));
        assert_eq!(
            w.write("link", "x").unwrap_err(),
            FsError::Denied("link".into())
        );
        assert!(w.list("").unwrap().is_empty(), "the listing skips symlinks");
        let big = "x".repeat(FILE_LIMIT + 1);
        assert_eq!(w.write("big.txt", &big).unwrap_err(), FsError::TooLarge);
        assert!(w.write("ok.txt", &"x".repeat(FILE_LIMIT)).is_ok());
        std::fs::write(dir.join("huge.bin"), vec![7u8; FILE_LIMIT + 1]).unwrap();
        assert_eq!(w.read("huge.bin").unwrap_err(), FsError::TooLarge);
        std::fs::write(dir.join("bin.dat"), vec![0xffu8; 10]).unwrap();
        assert!(matches!(w.read("bin.dat").unwrap_err(), FsError::Io(_)));
        assert_eq!(FsError::TooLarge.to_string(), "file exceeds 262144 bytes");
        assert_eq!(FsError::Denied("a".into()).code(), "denied");
        std::fs::remove_file(&outside).unwrap();
        done(&dir);
    }

    #[test]
    fn listings_are_bounded() {
        let (w, dir) = ws();
        for i in 0..20 {
            w.write(&format!("d{i}/f.txt"), "x").unwrap();
        }
        for d in 0..7 {
            w.write(
                &format!(
                    "{}/{}",
                    (0..=d).map(|k| k.to_string()).collect::<Vec<_>>().join("/"),
                    "leaf"
                ),
                "deep",
            )
            .unwrap();
        }
        assert_eq!(
            w.list("").unwrap().len(),
            20 + 4,
            "only four directory levels are walked"
        );
        let listed = w.list("").unwrap();
        assert!(
            listed.contains(&"0/1/2/3/leaf".to_string())
                && !listed.contains(&"0/1/2/3/4/leaf".to_string())
        );
        assert_eq!(w.list("d3").unwrap(), vec!["d3/f.txt"]);
        assert_eq!(w.list("../").unwrap_err(), FsError::Denied("../".into()));
        assert!(Workspace::new(&dir.join("nested/again")).is_ok());
        done(&dir);
    }
}

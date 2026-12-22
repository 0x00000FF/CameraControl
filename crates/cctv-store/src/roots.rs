//! Limits on where the admin screen may place footage.
use std::{
    fs,
    io::Write,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Component, Path, PathBuf},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum PathError {
    #[error("outside the allowed storage roots")]
    OutsideRoots,
    #[error("a system directory")]
    System,
    #[error("not found")]
    NotFound,
    #[error("not a directory")]
    NotDirectory,
    #[error("not writable")]
    NotWritable,
    #[error("already exists")]
    Exists,
    #[error("invalid name")]
    InvalidName,
}

#[derive(Debug, Clone)]
pub struct Volume {
    pub path: PathBuf,
    pub fs: String,
    pub total: u64,
    pub free: u64,
    pub writable: bool,
}

#[derive(Debug, Clone)]
pub struct Directory {
    pub name: String,
    pub path: PathBuf,
    pub writable: bool,
}

#[derive(Debug, Clone)]
pub struct Roots(Vec<PathBuf>);

/// Never used themselves, whatever the configuration says.
const NOT_ITSELF: [&str; 9] = [
    "/",
    "/home",
    "/media",
    "/mnt",
    "/opt",
    "/srv",
    "/tmp",
    "/var",
    "/run/media",
];
/// Never used, nor anything below.
const NOT_BELOW: [&str; 13] = [
    "/bin", "/boot", "/dev", "/etc", "/lib", "/lib32", "/lib64", "/proc", "/root", "/run", "/sbin",
    "/sys", "/usr",
];

fn is_system(p: &Path) -> bool {
    NOT_ITSELF.iter().any(|s| p == Path::new(s))
        || (!p.starts_with("/run/media") && NOT_BELOW.iter().any(|s| p.starts_with(s)))
}

fn writable(p: &Path) -> bool {
    rustix::fs::access(
        p,
        rustix::fs::Access::WRITE_OK | rustix::fs::Access::EXEC_OK,
    )
    .is_ok()
}

impl Roots {
    pub fn new(roots: Vec<PathBuf>) -> Self {
        Self(roots)
    }

    /// Resolves symlinks and `..`, then requires the result to be a directory
    /// at or below a root. Roots are resolved each time: they may be mount
    /// points or links that change.
    pub fn resolve(&self, path: &Path) -> Result<PathBuf, PathError> {
        // Judged before looking, so that nobody can probe for files elsewhere.
        let lexical = path.is_absolute()
            && !path.components().any(|c| matches!(c, Component::ParentDir))
            && self.0.iter().any(|r| {
                path.starts_with(r) || r.canonicalize().is_ok_and(|r| path.starts_with(r))
            });
        if !lexical {
            return Err(PathError::OutsideRoots);
        }
        let real = path.canonicalize().map_err(|_| PathError::NotFound)?;
        if !self
            .0
            .iter()
            .filter_map(|r| r.canonicalize().ok())
            .any(|r| real.starts_with(r))
        {
            return Err(PathError::OutsideRoots);
        }
        if real.is_dir() {
            Ok(real)
        } else {
            Err(PathError::NotDirectory)
        }
    }

    /// `resolve`, and the directory may hold footage: no system directory,
    /// and a real write succeeds.
    pub fn check_storage(&self, path: &Path) -> Result<PathBuf, PathError> {
        let real = self.resolve(path)?;
        if is_system(&real) {
            return Err(PathError::System);
        }
        let probe = real.join(format!(
            ".cctv-write-test-{}",
            crate::files::random_name().map_err(|_| PathError::NotWritable)?
        ));
        let written = (|| -> std::io::Result<bool> {
            let data = [0x5a; 4096];
            let mut f = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&probe)?;
            f.write_all(&data)?;
            f.sync_all()?;
            Ok(fs::read(&probe)? == data)
        })();
        let _ = fs::remove_file(&probe);
        if matches!(written, Ok(true)) {
            Ok(real)
        } else {
            Err(PathError::NotWritable)
        }
    }

    pub fn list(&self, path: &Path) -> Result<Vec<Directory>, PathError> {
        let real = self.resolve(path)?;
        let mut out = vec![];
        for e in fs::read_dir(&real)
            .map_err(|_| PathError::NotFound)?
            .flatten()
        {
            // Links are not offered; they could lead out.
            if !e.file_type().is_ok_and(|t| t.is_dir()) {
                continue;
            }
            let Ok(name) = e.file_name().into_string() else {
                continue;
            };
            if name.starts_with('.') || name == "lost+found" {
                continue;
            }
            out.push(Directory {
                writable: writable(&e.path()),
                path: e.path(),
                name,
            });
        }
        out.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(out)
    }

    pub fn create(&self, path: &Path) -> Result<Directory, PathError> {
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or(PathError::InvalidName)?;
        if name.len() > 100
            || name.starts_with(['.', '-', ' '])
            || name.chars().any(|c| c.is_control() || c == '\\')
        {
            return Err(PathError::InvalidName);
        }
        let parent = self.resolve(path.parent().ok_or(PathError::OutsideRoots)?)?;
        let new = parent.join(name);
        if is_system(&new) {
            return Err(PathError::System);
        }
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&new)
            .map_err(|e| match e.kind() {
                std::io::ErrorKind::AlreadyExists => PathError::Exists,
                _ => PathError::NotWritable,
            })?;
        let new = self.resolve(&new)?;
        Ok(Directory {
            name: name.to_owned(),
            writable: writable(&new),
            path: new,
        })
    }

    /// The roots, and disks mounted below them.
    pub fn volumes(&self) -> Vec<Volume> {
        let mounts: Vec<(PathBuf, String)> = fs::read_to_string("/proc/self/mountinfo")
            .unwrap_or_default()
            .lines()
            .filter_map(|l| {
                let (left, right) = l.split_once(" - ")?;
                let at = unescape(left.split(' ').nth(4)?);
                Some((PathBuf::from(at), right.split(' ').next()?.to_owned()))
            })
            .collect();
        let mut paths: Vec<PathBuf> = vec![];
        for r in self.0.iter().filter_map(|r| r.canonicalize().ok()) {
            paths.extend(
                mounts
                    .iter()
                    .map(|m| m.0.clone())
                    .filter(|m| m.starts_with(&r) && m.is_dir()),
            );
            paths.push(r);
        }
        paths.sort();
        paths.dedup();
        paths
            .into_iter()
            .filter_map(|path| {
                let s = rustix::fs::statvfs(&path).ok()?;
                // The last mount above a path is the one in effect.
                let on = mounts
                    .iter()
                    .filter(|m| path.starts_with(&m.0))
                    .max_by_key(|m| m.0.components().count());
                Some(Volume {
                    fs: on.map(|m| m.1.clone()).unwrap_or_default(),
                    total: s.f_blocks * s.f_frsize,
                    free: s.f_bavail * s.f_frsize,
                    writable: writable(&path),
                    path,
                })
            })
            .collect()
    }
}

/// mountinfo writes blanks and backslashes in octal.
fn unescape(s: &str) -> String {
    s.replace("\\040", " ")
        .replace("\\011", "\t")
        .replace("\\012", "\n")
        .replace("\\134", "\\")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn confinement() {
        let t = tempfile::tempdir().unwrap();
        let base = t.path().canonicalize().unwrap();
        let root = base.join("root");
        fs::create_dir_all(root.join("a/b")).unwrap();
        fs::create_dir_all(base.join("other/x")).unwrap();
        fs::create_dir_all(base.join("root2")).unwrap();
        std::os::unix::fs::symlink(base.join("other"), root.join("link")).unwrap();
        std::os::unix::fs::symlink(root.join("a"), root.join("inside")).unwrap();
        fs::write(root.join("file"), b"").unwrap();
        let r = Roots::new(vec![root.clone()]);
        assert_eq!(r.check_storage(&root.join("a/b")), Ok(root.join("a/b")));
        assert_eq!(r.resolve(&root.join("inside/b")), Ok(root.join("a/b")));
        for bad in ["../other", "a/../../other", "link", "link/x"] {
            assert_eq!(
                r.resolve(&root.join(bad)),
                Err(PathError::OutsideRoots),
                "{bad}"
            );
        }
        for bad in ["/etc", "/", "relative", ""] {
            assert_eq!(
                r.resolve(Path::new(bad)),
                Err(PathError::OutsideRoots),
                "{bad}"
            );
        }
        assert_eq!(
            r.resolve(&base.join("root2")),
            Err(PathError::OutsideRoots),
            "a prefix is not a parent"
        );
        assert_eq!(r.resolve(&root.join("file")), Err(PathError::NotDirectory));
        assert_eq!(
            r.create(&root.join("link/new")).unwrap_err(),
            PathError::OutsideRoots
        );
        assert_eq!(
            r.create(&root.join("a/..")).unwrap_err(),
            PathError::InvalidName
        );
        assert!(r.create(&root.join("new")).unwrap().writable);
        assert_eq!(r.create(&root.join("new")).unwrap_err(), PathError::Exists);
        let names: Vec<_> = r.list(&root).unwrap().into_iter().map(|d| d.name).collect();
        assert_eq!(names, ["a", "new"]);
        assert_eq!(
            fs::read_dir(root.join("a/b")).unwrap().count(),
            0,
            "no trace of the write test"
        );
        assert!(r.volumes().iter().any(|v| v.path == root && v.total > 0));
    }

    #[test]
    fn system_directories() {
        let r = Roots::new(vec!["/".into()]);
        for bad in [
            "/",
            "/etc",
            "/usr/share",
            "/srv",
            "/mnt",
            "/tmp",
            "/dev/shm",
        ] {
            assert_eq!(
                r.check_storage(Path::new(bad)),
                Err(PathError::System),
                "{bad}"
            );
        }
    }
}

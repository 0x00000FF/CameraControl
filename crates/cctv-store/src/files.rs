//! Files below a storage directory. The database holds only relative paths, and every
//! access goes through [`DataDir`], which refuses anything that leaves it.
use anyhow::{Context, Result, bail, ensure};
use std::{
    fs,
    io::Write,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Component, Path, PathBuf},
};

const MARKER: &str = ".cctv-store";

pub(crate) fn random_name() -> Result<String> {
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).map_err(|e| anyhow::anyhow!("system randomness: {e}"))?;
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}

fn is_plain(rel: &Path) -> bool {
    rel.components().next().is_some() && rel.components().all(|c| matches!(c, Component::Normal(_)))
}

#[derive(Clone)]
pub(crate) struct DataDir {
    /// Canonical.
    root: PathBuf,
}

impl DataDir {
    /// `root` must be canonical.
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Creates a private directory and checks that it is not a link leading out.
    pub fn ensure_dir(&self, rel: &str) -> Result<()> {
        ensure!(is_plain(Path::new(rel)), "invalid relative path");
        let abs = self.root.join(rel);
        // Not `recursive`, which would recreate a root that has vanished.
        let mut cur = self.root.clone();
        for c in Path::new(rel).components() {
            cur.push(c);
            match fs::DirBuilder::new().mode(0o700).create(&cur) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e).with_context(|| format!("creating {}", cur.display())),
            }
        }
        let real = abs.canonicalize()?;
        ensure!(
            real.starts_with(&self.root),
            "{} leads outside the storage directory",
            abs.display()
        );
        Ok(())
    }

    /// Absolute path of an existing entry, or an error if it is not inside.
    pub fn resolve(&self, rel: &str) -> Result<PathBuf> {
        let p = Path::new(rel);
        ensure!(is_plain(p), "invalid relative path");
        let abs = self.root.join(p);
        let parent = abs.parent().context("no parent")?.canonicalize()?;
        ensure!(
            parent.starts_with(&self.root),
            "path leads outside the storage directory"
        );
        Ok(parent.join(abs.file_name().context("no file name")?))
    }

    /// Relative form of an absolute path inside.
    pub fn relative(&self, abs: &Path) -> Result<String> {
        let parent = abs.parent().context("no parent")?.canonicalize()?;
        let full = parent.join(abs.file_name().context("no file name")?);
        let rel = full
            .strip_prefix(&self.root)
            .context("file is outside the storage directory")?;
        ensure!(is_plain(rel), "invalid path");
        Ok(rel.to_str().context("path is not UTF-8")?.to_owned())
    }

    /// Writes a file atomically with mode 0600.
    pub fn write(&self, rel: &str, data: &[u8], sync: bool) -> Result<()> {
        let (dir, name) = rel.rsplit_once('/').context("no directory")?;
        self.ensure_dir(dir)?;
        let abs = self.resolve(rel)?;
        let dir_abs = abs.parent().context("no parent")?;
        let tmp = dir_abs.join(format!(".tmp-{name}"));
        let written = (|| -> std::io::Result<()> {
            let mut f = fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .mode(0o600)
                .open(&tmp)?;
            f.write_all(data)?;
            if sync {
                f.sync_all()?;
            }
            fs::rename(&tmp, &abs)?;
            if sync {
                fs::File::open(dir_abs)?.sync_all()?;
            }
            Ok(())
        })();
        if written.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        written.with_context(|| format!("writing {}", abs.display()))
    }

    pub fn read(&self, rel: &str) -> Result<Vec<u8>> {
        let abs = self.resolve(rel)?;
        fs::read(&abs).with_context(|| format!("reading {}", abs.display()))
    }

    /// Deletes one regular file. An already missing file is fine.
    pub fn delete(&self, rel: &str) -> Result<()> {
        let abs = match self.resolve(rel) {
            Ok(p) => p,
            Err(e) if is_not_found(&e) => return Ok(()),
            Err(e) => return Err(e),
        };
        match fs::symlink_metadata(&abs) {
            Ok(m) if m.is_dir() => bail!("{rel} is a directory"),
            Ok(_) => fs::remove_file(&abs).with_context(|| format!("deleting {}", abs.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.into()),
        }
    }

    /// Removes empty directories from `rel`'s parent up, below the top level.
    pub fn prune_parents(&self, rel: &str) {
        let mut p = Path::new(rel).parent();
        while let Some(d) = p.filter(|d| d.components().count() > 1) {
            if fs::remove_dir(self.root.join(d)).is_err() {
                break;
            }
            p = d.parent();
        }
    }

    /// Relative paths of all regular files below `rel`. Links are not followed.
    /// Entries that vanish meanwhile are skipped.
    pub fn walk(&self, rel: &str) -> Result<Vec<String>> {
        let mut out = vec![];
        let mut stack = vec![self.root.join(rel)];
        while let Some(dir) = stack.pop() {
            let entries = match fs::read_dir(&dir) {
                Ok(d) => d,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e).with_context(|| format!("reading {}", dir.display())),
            };
            for e in entries {
                let e = e?;
                let t = e.file_type()?;
                if t.is_dir() {
                    stack.push(e.path());
                } else if t.is_file()
                    && let Some(r) = e
                        .path()
                        .strip_prefix(&self.root)
                        .ok()
                        .and_then(Path::to_str)
                {
                    out.push(r.to_owned());
                }
            }
        }
        Ok(out)
    }

    /// Id of this directory; see locations.rs.
    pub fn marker(&self) -> Result<Option<String>> {
        match fs::read_to_string(self.root.join(MARKER)) {
            Ok(s) => Ok(Some(s.trim().to_owned())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e).context("reading the storage directory's marker"),
        }
    }

    pub fn set_marker(&self, id: &str) -> Result<()> {
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(self.root.join(MARKER))
            .context("marking the storage directory")?;
        f.write_all(id.as_bytes())?;
        Ok(f.sync_all()?)
    }

    pub fn disk(&self) -> Result<Disk> {
        let s = rustix::fs::statvfs(&self.root).context("reading free disk space")?;
        Ok(Disk {
            total: s.f_blocks * s.f_frsize,
            free: s.f_bavail * s.f_frsize,
        })
    }
}

pub(crate) fn is_not_found(e: &anyhow::Error) -> bool {
    e.downcast_ref::<std::io::Error>()
        .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound)
}

#[derive(Debug, Clone, Copy)]
pub struct Disk {
    pub total: u64,
    pub free: u64,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn never_leaves_the_root() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("data");
        fs::create_dir(&root).unwrap();
        let outside = t.path().join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("x.jpg"), b"x").unwrap();
        std::os::unix::fs::symlink(&outside, root.join("link")).unwrap();
        let d = DataDir::new(root.canonicalize().unwrap());
        for bad in [
            "../outside/x.jpg",
            "/etc/passwd",
            "link/x.jpg",
            "",
            "a/../../outside/x.jpg",
        ] {
            assert!(d.delete(bad).is_err(), "{bad}");
        }
        assert!(d.ensure_dir("link").is_err());
        assert!(outside.join("x.jpg").exists());
        assert!(d.relative(&outside.join("x.jpg")).is_err());
        assert!(d.delete("missing/x.jpg").is_ok());
    }

    #[test]
    fn private_modes() {
        let t = tempfile::tempdir().unwrap();
        let d = DataDir::new(t.path().canonicalize().unwrap());
        d.write("snapshots/a/b/x.jpg", b"jpg", true).unwrap();
        let abs = d.resolve("snapshots/a/b/x.jpg").unwrap();
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&abs), 0o600);
        assert_eq!(mode(abs.parent().unwrap()), 0o700);
        assert_eq!(fs::read_dir(abs.parent().unwrap()).unwrap().count(), 1);
        assert!(d.write("../x.jpg", b"", true).is_err());
    }
}

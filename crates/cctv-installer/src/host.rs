//! The host to install on. In the Compose installation this program runs in a
//! container and sees the host's files below `root`; all paths elsewhere are
//! the host's real ones.
use crate::{
    disks::inside,
    problem::{Problem, problem},
};
use anyhow::{Context, Result, ensure};
use rustix::{
    fs::{CWD, Mode, OFlags, ResolveFlags},
    io::Errno,
};
use serde::Serialize;
use std::{
    fs::{self, File},
    io::{Read, Seek, Write},
    os::{
        fd::{AsFd, AsRawFd, OwnedFd},
        unix::{
            fs::{FileTypeExt, MetadataExt},
            process::CommandExt,
        },
    },
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Compose,
    Systemd,
}

#[derive(Debug, Clone)]
pub struct Host {
    pub kind: Kind,
    pub root: PathBuf,
    /// The source directory.
    pub repo: PathBuf,
    pub project: String,
    /// This container, to be removed at the end.
    pub container: Option<(String, String)>,
    /// Address of HAProxy, which users open.
    pub front: std::net::SocketAddr,
    /// Where the certificate and what is known about it lie.
    pub certs: PathBuf,
    pub api_port: u16,
    pub uid: Option<u32>,
    pub gid: Option<u32>,
    /// Groups that may open the camera and the video encoder.
    pub groups: Vec<u32>,
    pub timezone: String,
    pub name: String,
    pub allow_volatile: bool,
}

/// A path with links resolved as far as it exists.
#[derive(Debug, Clone, PartialEq)]
pub struct Resolved {
    pub path: PathBuf,
    /// The path itself, or its nearest parent that exists.
    pub existing: PathBuf,
}
impl Resolved {
    pub fn exists(&self) -> bool {
        self.path == self.existing
    }
}

const NOBODY_IN_PARTICULAR: u32 = 10_001;

impl Host {
    pub fn inside(&self, path: &Path) -> PathBuf {
        inside(&self.root, path)
    }

    /// Opens a directory of the host. Links are followed the way the host
    /// would follow them, not out of the mounted tree.
    pub fn open_dir(&self, path: &Path) -> Result<OwnedFd, Errno> {
        let root = rustix::fs::openat(
            CWD,
            &self.root,
            OFlags::PATH | OFlags::DIRECTORY,
            Mode::empty(),
        )?;
        let relative = path.strip_prefix("/").map_err(|_| Errno::INVAL)?;
        let relative = if relative.as_os_str().is_empty() {
            Path::new(".")
        } else {
            relative
        };
        let how = ResolveFlags::IN_ROOT | ResolveFlags::NO_MAGICLINKS;
        rustix::fs::openat2(
            root,
            relative,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
            how,
        )
    }

    fn real(&self, fd: &impl AsRawFd) -> Option<PathBuf> {
        let at = fs::read_link(format!("/proc/self/fd/{}", fd.as_raw_fd())).ok()?;
        Some(Path::new("/").join(at.strip_prefix(&self.root).ok()?))
    }

    pub fn resolve(&self, path: &Path) -> Result<Resolved, Problem> {
        let text = path.to_str().unwrap_or_default();
        let plain = path.is_absolute() && text.len() <= 1000 && !text.chars().any(char::is_control);
        if !plain || path.components().any(|c| matches!(c, Component::ParentDir)) {
            return Err(problem(
                "invalid_path",
                "the path must be absolute and without ..",
            ));
        }
        // Drops doubled and trailing slashes.
        let path: PathBuf = path.components().collect();
        for at in path.ancestors() {
            let missing = path.strip_prefix(at).expect("an ancestor");
            match self.open_dir(at) {
                Ok(fd) => {
                    let existing = self
                        .real(&fd)
                        .ok_or_else(|| problem("no_access", "the path cannot be resolved"))?;
                    if let Some(next) = missing.components().next()
                        && fs::symlink_metadata(self.inside(&existing).join(next)).is_ok()
                    {
                        return Err(problem(
                            "broken_link",
                            format!("{} is a link that leads nowhere", at.join(next).display()),
                        ));
                    }
                    let whole = if missing.as_os_str().is_empty() {
                        existing.clone()
                    } else {
                        existing.join(missing)
                    };
                    return Ok(Resolved {
                        path: whole,
                        existing,
                    });
                }
                Err(Errno::NOENT) => {}
                Err(Errno::NOTDIR) => {
                    return Err(problem(
                        "not_directory",
                        format!("{} is not a directory", at.display()),
                    ));
                }
                Err(e) => return Err(problem("no_access", format!("{}: {e}", at.display()))),
            }
        }
        Err(problem("invalid_path", "no part of the path exists"))
    }

    /// Whether a file can be written in this directory, leaving no trace.
    /// `user` tests as the user the server will run as.
    pub fn can_write(&self, dir: &Path, user: Option<(u32, u32)>) -> bool {
        let Ok(fd) = self.open_dir(dir) else {
            return false;
        };
        let Some((uid, gid)) = user else {
            return write_test(&fd).is_ok();
        };
        // The directory is handed over as stdin: its parents may be closed to
        // that user, which does not matter once it is mounted.
        let Ok(me) = std::env::current_exe() else {
            return false;
        };
        let mut c = Command::new(me);
        c.arg("write-test")
            .uid(uid)
            .gid(gid)
            .stdin(Stdio::from(fd))
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        c.status().is_ok_and(|s| s.success())
    }

    /// Makes a directory and what is missing above it, and gives only the
    /// directory itself to `owner`. An existing one keeps its contents as they
    /// are.
    pub fn make_dir(
        &self,
        path: &Path,
        owner: Option<(u32, u32)>,
        mode: u32,
    ) -> Result<OwnedFd, Problem> {
        let r = self.resolve(path)?;
        let failed = |e: Errno| {
            let code = if e == Errno::NOSPC {
                "disk_full"
            } else {
                "not_writable"
            };
            problem(code, format!("{}: {e}", r.path.display()))
                .with("path", r.path.to_string_lossy())
        };
        let mut at = self.open_dir(&r.existing).map_err(failed)?;
        for name in r.path.strip_prefix(&r.existing).expect("a parent") {
            let above = rustix::fs::fstat(&at).map_err(failed)?;
            match rustix::fs::mkdirat(&at, name, Mode::from_raw_mode(0o755)) {
                Ok(()) | Err(Errno::EXIST) => {}
                Err(e) => return Err(failed(e)),
            }
            let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
            at = rustix::fs::openat(&at, name, flags, Mode::empty()).map_err(failed)?;
            give(&at, (above.st_uid, above.st_gid)).map_err(failed)?;
        }
        if let Some(o) = owner {
            give(&at, o).map_err(failed)?;
            rustix::fs::fchmod(&at, Mode::from_raw_mode(mode)).map_err(failed)?;
        }
        Ok(at)
    }

    /// Writes a file of ours into the source directory, for its owner to read.
    pub fn write_generated(&self, name: &str, text: &str) -> Result<()> {
        let path = self.inside(&self.repo).join(name);
        let dir = path.parent().context("no directory")?;
        let owner = self
            .owner(&self.repo)
            .context("reading the source directory's owner")?;
        if !dir.is_dir() {
            fs::create_dir(dir).with_context(|| format!("creating {}", dir.display()))?;
            std::os::unix::fs::chown(dir, Some(owner.0), Some(owner.1))?;
        }
        let new = path.with_extension("new");
        let mut f = File::create(&new).with_context(|| format!("writing {name}"))?;
        f.write_all(text.as_bytes())?;
        f.sync_all()?;
        std::os::unix::fs::fchown(&f, Some(owner.0), Some(owner.1))?;
        fs::rename(&new, &path).with_context(|| format!("writing {name}"))
    }

    pub fn read_generated(&self, name: &str) -> Option<String> {
        fs::read_to_string(self.inside(&self.repo).join(name)).ok()
    }

    pub fn owner(&self, path: &Path) -> Option<(u32, u32)> {
        fs::metadata(self.inside(path))
            .ok()
            .map(|m| (m.uid(), m.gid()))
    }

    fn etc(&self, file: &str) -> String {
        fs::read_to_string(self.inside(Path::new("/etc")).join(file)).unwrap_or_default()
    }

    /// Name of a user on the host, else the number.
    /// User and group id of a user.
    pub fn user_id(&self, name: &str) -> Option<(u32, u32)> {
        let passwd = self.etc("passwd");
        let line = passwd.lines().find(|l| l.split(':').next() == Some(name))?;
        let mut f = line.split(':').skip(2);
        Some((f.next()?.parse().ok()?, f.next()?.parse().ok()?))
    }

    pub fn user_name(&self, uid: u32) -> String {
        let passwd = self.etc("passwd");
        let found = passwd.lines().find_map(|l| {
            let mut f = l.split(':');
            let name = f.next()?;
            (f.nth(1)?.parse() == Ok(uid)).then(|| name.to_owned())
        });
        found.unwrap_or_else(|| uid.to_string())
    }

    fn zone(&self) -> String {
        let link = fs::read_link(self.inside(Path::new("/etc/localtime"))).ok();
        let zone = link
            .as_ref()
            .and_then(|l| Some(l.to_str()?.split_once("zoneinfo/")?.1.to_owned()));
        let zone = zone.unwrap_or_else(|| self.etc("timezone").trim().to_owned());
        let plain = |c: char| c.is_ascii_alphanumeric() || "/_+-".contains(c);
        if zone.is_empty() || !zone.chars().all(plain) {
            "UTC".into()
        } else {
            zone
        }
    }

    /// From the device files if they are there, and by name in case the camera
    /// is plugged in later.
    fn device_groups(&self) -> Vec<u32> {
        let mut out: Vec<u32> = vec![];
        for (dir, prefix) in [("/dev", "video"), ("/dev/dri", "renderD")] {
            for e in fs::read_dir(self.inside(Path::new(dir)))
                .into_iter()
                .flatten()
                .flatten()
            {
                let device = e.file_name().to_string_lossy().starts_with(prefix);
                out.extend(
                    e.metadata()
                        .ok()
                        .filter(|m| device && m.file_type().is_char_device())
                        .map(|m| m.gid()),
                );
            }
        }
        for l in self.etc("group").lines() {
            let f: Vec<_> = l.split(':').collect();
            if f.len() > 2 && matches!(f[0], "video" | "render") {
                out.extend(f[2].parse::<u32>());
            }
        }
        out.retain(|g| *g != 0);
        out.sort();
        out.dedup();
        out
    }

    /// Fills in what is found out rather than asked.
    pub fn detect(mut self) -> Result<Self> {
        if self.kind == Kind::Compose {
            let there = self.inside(&self.repo).join("compose.yaml").is_file();
            ensure!(there, "{} is not the source directory", self.repo.display());
            // Never root: the owner of the source directory, who started this.
            let owner = self
                .owner(&self.repo)
                .context("reading the source directory's owner")?;
            let (uid, gid) = if owner.0 == 0 {
                (NOBODY_IN_PARTICULAR, NOBODY_IN_PARTICULAR)
            } else {
                owner
            };
            (self.uid, self.gid) = (Some(uid), Some(gid));
        }
        self.groups = self.device_groups();
        self.timezone = self.zone();
        self.name = self.etc("hostname").trim().to_owned();
        Ok(self)
    }
}

fn give(dir: &impl AsFd, owner: (u32, u32)) -> Result<(), Errno> {
    let now = rustix::fs::fstat(dir)?;
    if (now.st_uid, now.st_gid) == owner {
        return Ok(());
    }
    rustix::fs::fchown(
        dir,
        Some(rustix::fs::Uid::from_raw(owner.0)),
        Some(rustix::fs::Gid::from_raw(owner.1)),
    )
}

fn write_test(dir: &impl AsFd) -> std::io::Result<()> {
    let mode = Mode::from_raw_mode(0o600);
    let flags = OFlags::RDWR | OFlags::CLOEXEC;
    let mut f = match rustix::fs::openat(dir, ".", flags | OFlags::TMPFILE, mode) {
        Ok(fd) => File::from(fd),
        // Not every file system can make a file without a name.
        Err(Errno::OPNOTSUPP | Errno::ISDIR | Errno::INVAL | Errno::NOENT) => {
            let name = format!(".cctv-write-test-{}", std::process::id());
            let fd = rustix::fs::openat(dir, &name, flags | OFlags::CREATE | OFlags::EXCL, mode)?;
            rustix::fs::unlinkat(dir, &name, rustix::fs::AtFlags::empty())?;
            File::from(fd)
        }
        Err(e) => return Err(e.into()),
    };
    let (data, mut back) = ([0x5a; 4096], vec![]);
    f.write_all(&data)?;
    f.sync_all()?;
    f.rewind()?;
    f.read_to_end(&mut back)?;
    if back == data {
        Ok(())
    } else {
        Err(std::io::Error::other("read back something else"))
    }
}

/// `cctv-installer write-test`, with the directory as stdin.
pub fn write_test_stdin() -> bool {
    write_test(&std::io::stdin()).is_ok()
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub fn host(root: &Path) -> Host {
        let root = root.canonicalize().unwrap();
        for d in ["etc", "srv/disk", "home/me", "code"] {
            fs::create_dir_all(root.join(d)).unwrap();
        }
        fs::write(
            root.join("etc/passwd"),
            "root:x:0:0::/root:/bin/sh\nme:x:1000:1000::/home/me:/bin/sh\n",
        )
        .unwrap();
        fs::write(
            root.join("etc/group"),
            "root:x:0:\nvideo:x:44:me\nrender:x:988:\n",
        )
        .unwrap();
        fs::write(root.join("code/compose.yaml"), "").unwrap();
        let _ = std::os::unix::fs::symlink(
            "/usr/share/zoneinfo/Asia/Seoul",
            root.join("etc/localtime"),
        );
        Host {
            kind: Kind::Compose,
            root,
            repo: "/code".into(),
            project: "cctv".into(),
            container: None,
            front: ([127, 0, 0, 1], 443).into(),
            certs: "/nowhere".into(),
            api_port: 8080,
            uid: None,
            gid: None,
            groups: vec![],
            timezone: String::new(),
            name: String::new(),
            allow_volatile: true,
        }
        .detect()
        .unwrap()
    }

    #[test]
    fn resolves_like_the_host() {
        let t = tempfile::tempdir().unwrap();
        let h = host(t.path());
        let link = |to: &str, at: &str| std::os::unix::fs::symlink(to, h.root.join(at)).unwrap();
        link("/srv/disk", "home/me/absolute");
        link("../../../../../../srv", "home/me/climbing");
        link("/nowhere", "home/me/dead");
        fs::write(h.root.join("srv/file"), "").unwrap();
        let r = |p: &str| {
            h.resolve(Path::new(p))
                .map(|r| (r.path.to_str().unwrap().to_owned(), r.exists()))
                .map_err(|e| e.code)
        };
        assert_eq!(r("/home/me/absolute"), Ok(("/srv/disk".into(), true)));
        assert_eq!(
            r("/home/me/absolute/new/deep//"),
            Ok(("/srv/disk/new/deep".into(), false))
        );
        assert_eq!(r("/home/me/climbing/disk"), Ok(("/srv/disk".into(), true)));
        assert_eq!(r("/"), Ok(("/".into(), true)));
        for (bad, code) in [
            ("/home/me/dead", "broken_link"),
            ("/home/me/dead/x", "broken_link"),
            ("/srv/file", "not_directory"),
            ("/srv/file/x", "not_directory"),
            ("/srv/../etc", "invalid_path"),
            ("srv", "invalid_path"),
            ("", "invalid_path"),
            ("/srv/a\nb", "invalid_path"),
        ] {
            assert_eq!(r(bad), Err(code.into()), "{bad}");
        }
    }

    #[test]
    fn detects() {
        let t = tempfile::tempdir().unwrap();
        let h = host(t.path());
        assert_eq!(h.timezone, "Asia/Seoul");
        assert_eq!(h.groups, [44, 988]);
        assert_eq!(h.user_name(1000), "me");
        assert_eq!(h.user_name(7), "7");
        assert!(h.can_write(Path::new("/srv/disk"), None));
        assert_eq!(
            fs::read_dir(h.root.join("srv/disk")).unwrap().count(),
            0,
            "no trace"
        );
        assert!(!h.can_write(Path::new("/srv/none"), None));
    }
}

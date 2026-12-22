//! Mounted disks: free space and what kind of hardware is below.
use serde::Serialize;
use std::{
    fs,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Ssd,
    Hdd,
    /// USB or otherwise removable.
    Removable,
    Network,
    /// Lost at a restart.
    Memory,
    Unknown,
}

#[derive(Debug, Clone)]
pub struct Mount {
    dev: String,
    root: String,
    pub at: PathBuf,
    pub fs: String,
    source: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Volume {
    pub path: PathBuf,
    pub fs: String,
    pub kind: Kind,
    pub model: Option<String>,
    pub total: u64,
    pub free: u64,
    /// The disk the system itself runs from.
    pub system: bool,
}

/// mountinfo writes blanks and backslashes in octal.
fn unescape(s: &str) -> String {
    s.replace("\\040", " ")
        .replace("\\011", "\t")
        .replace("\\012", "\n")
        .replace("\\134", "\\")
}

fn parse(info: &str) -> Vec<Mount> {
    let line = |l: &str| {
        let (left, right) = l.split_once(" - ")?;
        let (left, right): (Vec<_>, Vec<_>) =
            (left.split(' ').collect(), right.split(' ').collect());
        Some(Mount {
            dev: left.get(2)?.to_string(),
            root: unescape(left.get(3)?),
            at: unescape(left.get(4)?).into(),
            fs: right.first()?.to_string(),
            source: unescape(right.get(1)?),
        })
    };
    info.lines().filter_map(line).collect()
}

/// The host's mounts under their real paths. In a container the host's tree is
/// mounted at `root`.
pub fn mounts(root: &Path) -> Vec<Mount> {
    let all = parse(&fs::read_to_string("/proc/self/mountinfo").unwrap_or_default());
    let real = |mut m: Mount| {
        m.at = Path::new("/").join(m.at.strip_prefix(root).ok()?);
        Some(m)
    };
    all.into_iter().filter_map(real).collect()
}

/// The mount in effect at an existing, resolved path: the last one of the deepest.
pub fn mount_of<'a>(mounts: &'a [Mount], path: &Path) -> Option<&'a Mount> {
    mounts
        .iter()
        .filter(|m| path.starts_with(&m.at))
        .max_by_key(|m| m.at.components().count())
}

fn is_network(fs: &str) -> bool {
    [
        "nfs",
        "cifs",
        "smb",
        "ceph",
        "9p",
        "glusterfs",
        "fuse.sshfs",
        "fuse.rclone",
        "fuse.s3fs",
        "afs",
        "ocfs2",
    ]
    .iter()
    .any(|n| fs.starts_with(n))
}

fn read(p: PathBuf) -> Option<String> {
    fs::read_to_string(p)
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

/// The whole disks a block device (partition, LVM, RAID, encryption) lies on.
fn disks_below(sys: PathBuf, depth: u8) -> Vec<PathBuf> {
    let disk = if sys.join("partition").exists() {
        sys.parent().map(Path::to_owned).unwrap_or(sys)
    } else {
        sys
    };
    let below: Vec<_> = fs::read_dir(disk.join("slaves"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.path().canonicalize().ok())
        .collect();
    if below.is_empty() || depth == 0 {
        vec![disk]
    } else {
        below
            .into_iter()
            .flat_map(|d| disks_below(d, depth - 1))
            .collect()
    }
}

impl Mount {
    fn hardware(&self, root: &Path) -> (Kind, Option<String>) {
        if is_network(&self.fs) {
            return (Kind::Network, Some(self.source.clone()));
        }
        if matches!(self.fs.as_str(), "tmpfs" | "ramfs" | "devtmpfs") {
            return (Kind::Memory, None);
        }
        // btrfs and others report made-up device numbers; the source is real.
        let dev = match fs::metadata(root.join(self.source.trim_start_matches('/'))) {
            Ok(m) if self.source.starts_with("/dev/") => {
                format!(
                    "{}:{}",
                    rustix::fs::major(m.rdev()),
                    rustix::fs::minor(m.rdev())
                )
            }
            _ => self.dev.clone(),
        };
        let Ok(sys) = Path::new("/sys/dev/block").join(dev).canonicalize() else {
            return (Kind::Unknown, None);
        };
        let disks = disks_below(sys, 4);
        let model = disks.first().and_then(|d| read(d.join("device/model")));
        let any = |f: &dyn Fn(&PathBuf) -> bool| disks.iter().any(f);
        let kind = if any(&|d| {
            d.to_string_lossy().contains("/usb")
                || read(d.join("removable")).as_deref() == Some("1")
        }) {
            Kind::Removable
        } else if any(&|d| read(d.join("queue/rotational")).as_deref() == Some("1")) {
            Kind::Hdd
        } else if any(&|d| d.join("queue/rotational").exists()) {
            Kind::Ssd
        } else {
            Kind::Unknown
        };
        (kind, model)
    }

    pub fn volume(&self, root: &Path, all: &[Mount]) -> Option<Volume> {
        let s = rustix::fs::statvfs(inside(root, &self.at)).ok()?;
        let (kind, model) = self.hardware(root);
        Some(Volume {
            path: self.at.clone(),
            fs: self.fs.clone(),
            kind,
            model,
            total: s.f_blocks * s.f_frsize,
            free: s.f_bavail * s.f_frsize,
            system: mount_of(all, Path::new("/")).is_some_and(|r| r.dev == self.dev),
        })
    }
}

/// Where the host's `path` is found from here.
pub fn inside(root: &Path, path: &Path) -> PathBuf {
    root.join(path.strip_prefix("/").unwrap_or(path))
}

/// Never offered: parts of the system, and mounts that programs make for themselves.
const HIDDEN: [&str; 12] = [
    "/boot",
    "/dev",
    "/etc",
    "/proc",
    "/run",
    "/snap",
    "/sys",
    "/usr",
    "/var/lib/containerd",
    "/var/lib/docker",
    "/var/lib/snapd",
    "/var/snap",
];
const PSEUDO: [&str; 12] = [
    "autofs",
    "devtmpfs",
    "ecryptfs",
    "efivarfs",
    "nsfs",
    "overlay",
    "proc",
    "ramfs",
    "squashfs",
    "sysfs",
    "tmpfs",
    "fuse.lxcfs",
];

/// Disks a person would recognise as such.
pub fn volumes(root: &Path) -> Vec<Volume> {
    let all = mounts(root);
    let mut out: Vec<Volume> = vec![];
    for (i, m) in all.iter().enumerate() {
        let hidden = PSEUDO.contains(&m.fs.as_str())
            || m.fs.starts_with("fuse.gvfs")
            || m.fs.starts_with("fuse.portal")
            || !m.at.starts_with("/run/media") && HIDDEN.iter().any(|h| m.at.starts_with(h));
        // A bind mount shows a directory again that is listed already.
        let again = all[..i].iter().any(|o| {
            o.dev == m.dev && Path::new(&m.root).starts_with(&o.root) && !m.fs.starts_with("btrfs")
        });
        let covered = all[i + 1..].iter().any(|o| o.at == m.at);
        if covered || (m.at != Path::new("/") && (hidden || again)) || !inside(root, &m.at).is_dir()
        {
            continue;
        }
        out.extend(m.volume(root, &all).filter(|v| v.total > 0));
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deepest_mount_wins() {
        let m = parse(
            "1 0 8:1 / / rw - ext4 /dev/sda1 rw\n\
             2 1 8:2 / /srv/a\\040b rw shared:1 - xfs /dev/sdb1 rw\n\
             3 1 0:50 / /mnt/nas rw - nfs4 nas:/x rw\nbroken",
        );
        assert_eq!(m.len(), 3);
        assert_eq!(mount_of(&m, Path::new("/srv/a b/c")).unwrap().fs, "xfs");
        assert_eq!(mount_of(&m, Path::new("/srv/a bc")).unwrap().fs, "ext4");
        assert_eq!(
            m[2].hardware(Path::new("/")),
            (Kind::Network, Some("nas:/x".into()))
        );
    }

    #[test]
    fn this_host() {
        assert!(
            volumes(Path::new("/"))
                .iter()
                .any(|v| v.path == Path::new("/") && v.system && v.total >= v.free)
        );
    }
}

//! Whether a directory may hold footage or the database. Reads and tests,
//! changes nothing.
use crate::{
    disks::{self, Volume},
    existing::{self, Found, Source},
    host::{Host, Kind, Resolved},
    problem::{Problem, problem},
    systemd,
};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Use {
    Data,
    Database,
}

/// Marks a directory of ours, so that it is recognised later and so that the
/// database does not start on an empty mount point when its disk is missing.
pub const DB_MARKER: &str = ".cctv-database";
/// Written by cctv-store into each storage directory.
pub const DATA_MARKER: &str = ".cctv-store";
pub const POSTGRES: u32 = 18;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DbMarker {
    pub product: String,
    pub kind: String,
    pub postgres: u32,
}

const GB: u64 = 1_000_000_000;

/// Never used themselves.
const NOT_ITSELF: [&str; 11] = [
    "/",
    "/home",
    "/media",
    "/mnt",
    "/opt",
    "/run/media",
    "/srv",
    "/tmp",
    "/var",
    "/var/lib",
    "/var/tmp",
];
/// Never used, nor anything below.
const NOT_BELOW: [&str; 16] = [
    "/bin",
    "/boot",
    "/dev",
    "/etc",
    "/lib",
    "/lib32",
    "/lib64",
    "/lost+found",
    "/nix",
    "/proc",
    "/root",
    "/run",
    "/sbin",
    "/snap",
    "/sys",
    "/usr",
];

fn is_system(p: &Path, kind: Kind) -> bool {
    let home = p.parent() == Some(Path::new("/home"));
    // Programs keep their state in /var; only a name of our own is safe there.
    let state = p.starts_with("/var") && !p.starts_with("/var/tmp") && {
        let own = p
            .strip_prefix("/var/lib")
            .ok()
            .and_then(|p| p.components().next());
        !own.is_some_and(|c| c.as_os_str().to_string_lossy().starts_with("cctv-"))
    };
    let removable = kind == Kind::Compose && p.starts_with("/run/media");
    home || state
        || NOT_ITSELF.iter().any(|s| p == Path::new(s))
        || !removable && NOT_BELOW.iter().any(|s| p.starts_with(s))
}

#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub path: PathBuf,
    pub exists: bool,
    /// Holds a database or footage of this product already.
    pub ours: bool,
    /// Recordings and backups of an earlier installation.
    pub found: Option<Found>,
    /// Who the old files belong to, if the server can run as that user.
    pub owner: Option<String>,
    pub volume: Option<Volume>,
    pub writable: bool,
    pub problems: Vec<Problem>,
    pub warnings: Vec<Problem>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Directory {
    pub name: String,
    pub path: PathBuf,
    /// May be opened, but not chosen.
    pub system: bool,
}

pub fn list(host: &Host, path: &Path) -> Result<(PathBuf, Vec<Directory>), Problem> {
    let at = host.resolve(path)?;
    if !at.exists() {
        return Err(problem("not_found", "no such directory"));
    }
    let entries = fs::read_dir(host.inside(&at.path))
        .map_err(|e| problem("no_access", format!("{}: {e}", at.path.display())))?;
    let mut out = vec![];
    for e in entries.flatten() {
        // Links are not offered: what they lead to is listed where it is.
        let Ok(name) = e.file_name().into_string() else {
            continue;
        };
        if !e.file_type().is_ok_and(|t| t.is_dir()) || name.starts_with('.') || name == "lost+found"
        {
            continue;
        }
        let path = at.path.join(&name);
        let closed = NOT_BELOW
            .iter()
            .any(|s| path == Path::new(s) && *s != "/run");
        if !closed {
            out.push(Directory {
                system: is_system(&path, host.kind),
                name,
                path,
            });
        }
    }
    out.sort_by_key(|d| d.name.to_lowercase());
    out.truncate(2000);
    Ok((at.path, out))
}

/// Names in a directory, but for what mkfs leaves behind.
fn contents(host: &Host, dir: &Path) -> std::io::Result<Vec<String>> {
    let names =
        fs::read_dir(host.inside(dir))?.map(|e| Ok(e?.file_name().to_string_lossy().into_owned()));
    Ok(names
        .collect::<std::io::Result<Vec<_>>>()?
        .into_iter()
        .filter(|n| n != "lost+found")
        .collect())
}

pub fn db_marker(host: &Host, dir: &Path) -> Option<DbMarker> {
    let text = fs::read_to_string(host.inside(dir).join(DB_MARKER)).ok()?;
    serde_json::from_str(&text).ok()
}

/// Whether a PostgreSQL for this version is here, and the newest there is.
fn postgres_here(host: &Host, version: Option<u32>) -> (bool, u32) {
    match host.kind {
        Kind::Compose => (version == Some(POSTGRES), POSTGRES),
        Kind::Systemd => {
            let all = systemd::postgres_versions(host);
            (
                version.is_some_and(|v| all.contains(&v)),
                all.last().copied().unwrap_or(POSTGRES),
            )
        }
    }
}

/// `reuse` is the source of the database when existing data is taken over.
pub fn check(
    host: &Host,
    used: Use,
    path: &Path,
    other: Option<&Path>,
    reuse: Option<Source>,
) -> Result<Report, Problem> {
    let Resolved { path, existing } = host.resolve(path)?;
    let exists = path == existing;
    let (mut problems, mut warnings) = (vec![], vec![]);
    let mounts = disks::mounts(&host.root);
    let volume = disks::mount_of(&mounts, &existing).and_then(|m| m.volume(&host.root, &mounts));
    let mut ours = false;
    let (mut found, mut old_owner) = (None, None);
    let mut writable = true;

    let nested = |o: &Path| o.starts_with(&path) || path.starts_with(o);
    if is_system(&path, host.kind) {
        problems.push(
            problem("system_directory", "belongs to the system")
                .with("path", path.to_string_lossy()),
        );
    } else if host.kind == Kind::Systemd && path.starts_with("/home") {
        problems.push(problem(
            "home_directory",
            "services cannot use home directories",
        ));
    } else if nested(&host.repo) {
        problems.push(
            problem("program_directory", "holds the program itself")
                .with("path", host.repo.to_string_lossy()),
        );
    } else if other
        .and_then(|o| host.resolve(o).ok())
        .is_some_and(|o| nested(&o.path))
    {
        problems.push(problem(
            "nested",
            "footage and database must not lie inside each other",
        ));
    }
    let plain = |c: char| c.is_ascii_alphanumeric() || "/._:+@-".contains(c);
    if host.kind == Kind::Systemd && !path.to_string_lossy().chars().all(plain) {
        problems.push(problem(
            "characters",
            "only plain letters, digits and ._:+@- are possible",
        ));
    }
    if problems.is_empty() {
        let held = if exists {
            contents(host, &path)
        } else {
            Ok(vec![])
        };
        let held = held.map_err(|e| problem("no_access", format!("{}: {e}", path.display())))?;
        let has = |n: &str| held.iter().any(|h| h == n);
        let owner = host.owner(&existing).map_or(0, |o| o.0);
        let foreign = || {
            problem("foreign_owner", "belongs to another user").with("user", host.user_name(owner))
        };
        if !host.can_write(&existing, None) {
            writable = false;
            problems.push(
                problem("not_writable", "writing failed").with("path", existing.to_string_lossy()),
            );
        }
        match used {
            Use::Database
                if has(DB_MARKER) && matches!(reuse, Some(Source::Backup | Source::Footage)) =>
            {
                problems.push(problem(
                    "database_there",
                    "holds a database that would not be used",
                ));
            }
            Use::Database if has(DB_MARKER) => match db_marker(host, &path) {
                Some(m) if m.kind != format!("{:?}", host.kind).to_lowercase() => {
                    problems.push(problem("other_type", "made by the other installation type"));
                }
                Some(m) if !postgres_here(host, Some(m.postgres)).0 => {
                    problems.push(
                        problem("postgres_version", "another PostgreSQL version")
                            .with("found", m.postgres)
                            .with("wanted", postgres_here(host, None).1),
                    );
                }
                Some(_)
                    if reuse.is_some()
                        && !postgres_here(host, existing::postgres_version(host, &path)).0 =>
                {
                    problems.push(match existing::postgres_version(host, &path) {
                        Some(v) => problem("postgres_version", "another PostgreSQL version")
                            .with("found", v)
                            .with("wanted", postgres_here(host, None).1),
                        None => problem("no_database", "holds no database"),
                    });
                }
                Some(_) => {
                    ours = true;
                    warnings.push(problem(
                        "database_found",
                        "an earlier database is kept and used",
                    ));
                }
                None => problems.push(problem("not_empty", "the marker file is unreadable")),
            },
            Use::Database if reuse == Some(Source::Database) => {
                problems.push(problem("no_database", "holds no database of this product"));
            }
            Use::Database => {
                if !held.is_empty() {
                    problems.push(problem("not_empty", "holds other files"));
                } else if exists && owner != 0 && Some(owner) != host.uid {
                    problems.push(foreign());
                }
            }
            Use::Data if reuse.is_some() => {
                found = existing::look(host, &path);
                ours = found.is_some();
                let user = existing::owner(host, &path);
                let old_owner_id = user.filter(|u| match host.kind {
                    Kind::Compose => u.0 != 0 && host.can_write(&path, Some(*u)),
                    // The service has a user of its own, who may not exist yet.
                    Kind::Systemd => host.user_id(systemd::USER).is_some_and(|c| c.0 == u.0),
                });
                old_owner = old_owner_id.map(|u| host.user_name(u.0));
                if !ours {
                    problems.push(problem(
                        "no_footage",
                        "holds nothing of an earlier installation",
                    ));
                } else if old_owner.is_none() {
                    warnings.push(problem(
                        "change_owner",
                        "the server cannot run as the owner of the old files",
                    ));
                }
            }
            Use::Data => {
                found = existing::look(host, &path);
                ours = has(DATA_MARKER);
                if ours {
                    problems.push(problem(
                        "footage_found",
                        "holds footage of an earlier installation",
                    ));
                } else if !held.is_empty() {
                    warnings.push(
                        problem("other_files", "holds other files, which stay")
                            .with("count", held.len()),
                    );
                }
                if exists
                    && writable
                    && let (Some(uid), Some(gid)) = (host.uid, host.gid)
                {
                    // An empty directory of root's is handed over.
                    writable =
                        (held.is_empty() && owner == 0) || host.can_write(&path, Some((uid, gid)));
                    if !writable {
                        problems.push(foreign());
                    }
                } else if host.kind == Kind::Systemd
                    && !held.is_empty()
                    && owner != 0
                    && host.user_name(owner) != "cctv"
                {
                    problems.push(foreign());
                }
            }
        }
    }
    if let Some(v) = &volume {
        disk(host, used, v, ours, &mut problems, &mut warnings);
    }
    Ok(Report {
        path,
        exists,
        ours,
        found,
        owner: old_owner,
        volume,
        writable,
        problems,
        warnings,
    })
}

fn disk(
    host: &Host,
    used: Use,
    v: &Volume,
    ours: bool,
    problems: &mut Vec<Problem>,
    warnings: &mut Vec<Problem>,
) {
    use disks::Kind::*;
    let limited = [
        "vfat",
        "exfat",
        "msdos",
        "ntfs",
        "ntfs3",
        "fuseblk",
        "cifs",
        "smb3",
        "fuse.sshfs",
    ]
    .contains(&v.fs.as_str());
    match (used, v.kind) {
        (_, Memory) if !host.allow_volatile => {
            problems.push(problem("in_memory", "lost at a restart"))
        }
        (_, Memory) => warnings.push(problem("in_memory", "lost at a restart")),
        (Use::Database, _) if limited => {
            problems.push(
                problem("no_owners", "the file system has no file owners")
                    .with("fs", v.fs.as_str()),
            );
        }
        (_, Network) => warnings.push(problem("network_disk", "a network disk")),
        (_, Removable) => warnings.push(problem("removable_disk", "a removable disk")),
        (Use::Database, Hdd) => warnings.push(problem(
            "slow_disk",
            "a hard disk; an SSD is better for the database",
        )),
        (Use::Data, _) if limited => {
            warnings.push(problem("limited_disk", "no file owners").with("fs", v.fs.as_str()))
        }
        (Use::Data, _) if v.system => {
            warnings.push(problem("system_disk", "shared with the system"))
        }
        _ => {}
    }
    let (least, good) = match used {
        Use::Data => (5 * GB, 70 * GB),
        Use::Database => (GB, 5 * GB),
    };
    let short = |code: &str, need: u64| {
        problem(code, "little space is left")
            .with("free", v.free)
            .with("needed", need)
    };
    if v.free < least && !ours {
        problems.push(short("no_space", least));
    } else if v.free < good {
        warnings.push(short("little_space", good));
    }
}

/// Proposals that pass the checks: footage on the roomiest extra disk, the
/// database on an SSD.
pub fn suggest(host: &Host, volumes: &[Volume]) -> (Option<PathBuf>, Option<PathBuf>) {
    let home = |name: &str| {
        let parent = host
            .repo
            .parent()
            .filter(|p| p.starts_with("/home") && host.kind == Kind::Compose);
        parent.map_or(PathBuf::from("/var/lib/cctv-data").join(name), |p| {
            p.join("cctv-data").join(name)
        })
    };
    let usable =
        |v: &&Volume| !v.system && !matches!(v.kind, disks::Kind::Network | disks::Kind::Memory);
    let mut best: Vec<_> = volumes.iter().filter(usable).collect();
    best.sort_by_key(|v| (v.kind == disks::Kind::Removable, std::cmp::Reverse(v.free)));
    let own = |v: &Volume| {
        if contents(host, &v.path).is_ok_and(|c| c.is_empty()) {
            v.path.clone()
        } else {
            v.path.join("cctv")
        }
    };
    let good =
        |used, p: &PathBuf| check(host, used, p, None, None).is_ok_and(|r| r.problems.is_empty());
    let data = best
        .iter()
        .map(|v| own(v))
        .chain([home("footage")])
        .find(|p| good(Use::Data, p));
    let ssd = best
        .iter()
        .filter(|v| v.kind == disks::Kind::Ssd)
        .map(|v| v.path.join("cctv-database"));
    let apart = |p: &PathBuf| {
        data.as_ref()
            .is_none_or(|d| !p.starts_with(d) && !d.starts_with(p))
    };
    let database = [home("database")]
        .into_iter()
        .chain(ssd)
        .find(|p| apart(p) && good(Use::Database, p));
    (data, database)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::tests::host;

    fn codes(l: &[Problem]) -> Vec<&str> {
        l.iter().map(|p| p.code.as_str()).collect()
    }

    #[test]
    fn system_directories() {
        for bad in [
            "/",
            "/etc",
            "/etc/x",
            "/usr/share/x",
            "/home",
            "/home/me",
            "/srv",
            "/var",
            "/var/lib",
            "/var/lib/docker/x",
            "/var/log/x",
            "/run/x",
            "/tmp",
            "/root/x",
            "/var/lib/cctv",
            "/var/lib/cctv/x",
        ] {
            assert!(is_system(Path::new(bad), Kind::Compose), "{bad}");
        }
        for good in [
            "/srv/x",
            "/home/me/x",
            "/mnt/disk",
            "/data",
            "/var/lib/cctv-db",
            "/var/lib/cctv-data/db",
            "/run/media/me/usb",
        ] {
            assert!(!is_system(Path::new(good), Kind::Compose), "{good}");
        }
        assert!(is_system(Path::new("/run/media/me/usb"), Kind::Systemd));
    }

    #[test]
    fn judges() {
        let t = tempfile::tempdir().unwrap();
        let h = host(t.path());
        let c = |u, p: &str, o: Option<&str>| {
            check(&h, u, Path::new(p), o.map(Path::new), None).unwrap()
        };
        let first = |u, p: &str, o: Option<&str>| {
            codes(&c(u, p, o).problems).first().map(|s| s.to_string())
        };
        assert_eq!(first(Use::Data, "/srv/disk/new", None), None);
        assert!(!c(Use::Data, "/srv/disk/new", None).exists);
        assert_eq!(
            first(Use::Database, "/srv/disk/db", Some("/srv/disk")).as_deref(),
            Some("nested")
        );
        assert_eq!(
            first(Use::Data, "/srv/disk", Some("/srv/disk/db/x")).as_deref(),
            Some("nested")
        );
        assert_eq!(
            first(Use::Database, "/srv/disk", Some("/srv/disk")).as_deref(),
            Some("nested")
        );
        assert_eq!(
            first(Use::Database, "/srv/disk-db", Some("/srv/disk")),
            None
        );
        assert_eq!(
            first(Use::Data, "/code/data", None).as_deref(),
            Some("program_directory")
        );

        let disk = h.root.join("srv/disk");
        fs::create_dir(disk.join("lost+found")).unwrap();
        assert_eq!(first(Use::Database, "/srv/disk", None), None);
        fs::write(disk.join("holiday.jpg"), "").unwrap();
        assert_eq!(
            first(Use::Database, "/srv/disk", None).as_deref(),
            Some("not_empty")
        );
        assert!(codes(&c(Use::Data, "/srv/disk", None).warnings).contains(&"other_files"));
        let mark = |kind: &str, postgres| {
            let m = DbMarker {
                product: "cctv".into(),
                kind: kind.into(),
                postgres,
            };
            fs::write(disk.join(DB_MARKER), serde_json::to_string(&m).unwrap()).unwrap();
        };
        mark("compose", POSTGRES);
        assert_eq!(first(Use::Database, "/srv/disk", None), None);
        assert!(c(Use::Database, "/srv/disk", None).ours);
        mark("compose", 17);
        assert_eq!(
            first(Use::Database, "/srv/disk", None).as_deref(),
            Some("postgres_version")
        );
        mark("systemd", POSTGRES);
        assert_eq!(
            first(Use::Database, "/srv/disk", None).as_deref(),
            Some("other_type")
        );
        let old = |s| {
            let r = check(&h, Use::Database, Path::new("/srv/disk"), None, Some(s)).unwrap();
            codes(&r.problems).first().map(|s| s.to_string())
        };
        assert_eq!(old(Source::Backup).as_deref(), Some("database_there"));
        mark("compose", POSTGRES);
        assert_eq!(old(Source::Database).as_deref(), Some("no_database"));
        fs::create_dir_all(disk.join("17/docker")).unwrap();
        fs::write(disk.join("17/docker/PG_VERSION"), "17\n").unwrap();
        assert_eq!(old(Source::Database).as_deref(), Some("postgres_version"));
        let data = || {
            check(
                &h,
                Use::Data,
                Path::new("/srv/disk"),
                None,
                Some(Source::Footage),
            )
            .unwrap()
        };
        assert_eq!(codes(&data().problems), ["no_footage"]);
        fs::write(disk.join(DATA_MARKER), "id").unwrap();
        assert!(data().problems.is_empty() && data().ours);
        assert_eq!(
            first(Use::Data, "/srv/disk", None).as_deref(),
            Some("footage_found")
        );
    }

    #[test]
    fn lists() {
        let t = tempfile::tempdir().unwrap();
        let h = host(t.path());
        fs::create_dir(h.root.join("srv/.hidden")).unwrap();
        std::os::unix::fs::symlink("/etc", h.root.join("srv/link")).unwrap();
        let names = |p: &str| {
            list(&h, Path::new(p))
                .unwrap()
                .1
                .into_iter()
                .map(|d| (d.name, d.system))
                .collect::<Vec<_>>()
        };
        assert_eq!(names("/srv"), [("disk".to_owned(), false)]);
        assert_eq!(
            names("/"),
            [
                ("code".to_owned(), false),
                ("home".to_owned(), true),
                ("srv".to_owned(), true)
            ]
        );
        assert_eq!(list(&h, Path::new("/none")).unwrap_err().code, "not_found");
    }
}

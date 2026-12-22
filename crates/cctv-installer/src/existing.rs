//! Reinstalling: what an old disk holds. Looks only; databases are opened as
//! a copy, never in place.
use crate::{
    compose::{compose, docker},
    disks,
    host::{Host, Kind},
    paths::{DATA_MARKER, DB_MARKER, POSTGRES},
    problem::{Problem, problem},
    run::Runner,
    systemd,
};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::process::Command;
use zeroize::Zeroizing;

/// Where the database of a reinstallation comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    /// The old PostgreSQL directory, used in place.
    Database,
    Backup,
    /// Nothing but recordings, which are indexed again.
    Footage,
}

/// Quick look at a data directory, without reading files.
#[derive(Debug, Clone, Serialize)]
pub struct Found {
    /// First and last day with recordings, YYYY-MM-DD.
    pub first: Option<String>,
    pub last: Option<String>,
    pub backups: usize,
}

/// What this product keeps in a data directory.
const OURS: [&str; 5] = [DATA_MARKER, "recordings", "snapshots", "previews", "backup"];

fn numbered(dir: &Path) -> Vec<String> {
    let names = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok());
    let mut names: Vec<_> = names
        .filter(|n| n.len() <= 4 && n.bytes().all(|b| b.is_ascii_digit()))
        .collect();
    names.sort();
    names
}

/// The first day at one end, in YYYY/MM/DD.
fn day(dir: &Path, last: bool) -> Option<String> {
    let pick = |mut l: Vec<String>| -> Vec<String> {
        if last {
            l.reverse();
        }
        l
    };
    for y in pick(numbered(dir)) {
        for m in pick(numbered(&dir.join(&y))) {
            if let Some(d) = pick(numbered(&dir.join(&y).join(&m))).into_iter().next() {
                return Some(format!("{y}-{m}-{d}"));
            }
        }
    }
    None
}

pub fn look(host: &Host, data: &Path) -> Option<Found> {
    let at = host.inside(data);
    if !at.join(DATA_MARKER).exists()
        && !at.join("recordings").is_dir()
        && !at.join("backup").is_dir()
    {
        return None;
    }
    let recordings = at.join("recordings");
    let files = fs::read_dir(at.join("backup"))
        .into_iter()
        .flatten()
        .flatten();
    let backups = files
        .filter(|e| e.path().extension().is_some_and(|x| x == "dump"))
        .count();
    Some(Found {
        first: day(&recordings, false),
        last: day(&recordings, true),
        backups,
    })
}

/// User and group of the old files.
pub fn owner(host: &Host, data: &Path) -> Option<(u32, u32)> {
    let at = host.inside(data);
    let m = OURS
        .iter()
        .find_map(|n| fs::symlink_metadata(at.join(n)).ok())?;
    Some((m.uid(), m.gid()))
}

/// Gives the old files of this product, and nothing else, to `to`.
pub fn change_owner(host: &Host, data: &Path, to: (u32, u32)) -> std::io::Result<u64> {
    fn walk(at: &Path, to: (u32, u32), n: &mut u64) -> std::io::Result<()> {
        std::os::unix::fs::lchown(at, Some(to.0), Some(to.1))?;
        *n += 1;
        if fs::symlink_metadata(at)?.is_dir() {
            for e in fs::read_dir(at)? {
                walk(&e?.path(), to, n)?;
            }
        }
        Ok(())
    }
    let (at, mut n) = (host.inside(data), 0);
    std::os::unix::fs::lchown(&at, Some(to.0), Some(to.1))?;
    for name in OURS {
        let p = at.join(name);
        if fs::symlink_metadata(&p).is_ok() {
            walk(&p, to, &mut n)?;
        }
    }
    Ok(n)
}

/// Looks for old directories near the top of the disks, and beside `near`.
/// Returns data directories and database directories.
pub fn search(host: &Host, near: Option<&Path>) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let volumes = disks::volumes(&host.root);
    let local = volumes
        .iter()
        .filter(|v| v.kind != disks::Kind::Network)
        .map(|v| v.path.clone());
    let mut queue: std::collections::VecDeque<_> = local.map(|p| (p, 0)).collect();
    queue.extend(near.and_then(Path::parent).map(|p| (p.to_owned(), 2)));
    let (mut data, mut databases, mut seen) = (vec![], vec![], std::collections::HashSet::new());
    while let Some((dir, depth)) = queue.pop_front() {
        // Bounded: this is a convenience, the picker finds the rest.
        if seen.len() > 5000 || !seen.insert(dir.clone()) {
            continue;
        }
        let at = host.inside(&dir);
        if at.join(DATA_MARKER).exists() {
            data.push(dir);
            continue;
        }
        if at.join(DB_MARKER).exists() {
            databases.push(dir);
            continue;
        }
        let skip = [
            "/proc",
            "/sys",
            "/dev",
            "/run",
            "/usr",
            "/snap",
            "/etc",
            "/boot",
            "/var/lib/docker",
        ];
        if depth > 3 || skip.iter().any(|s| dir == Path::new(s)) {
            continue;
        }
        for e in fs::read_dir(&at).into_iter().flatten().flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if e.file_type().is_ok_and(|t| t.is_dir()) && !name.starts_with('.') {
                queue.push_back((dir.join(name), depth + 1));
            }
        }
    }
    (data, databases)
}

/// What is inspected, and with it the validity of the answer.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Subject {
    pub data_dir: PathBuf,
    pub source: Source,
    pub database_dir: Option<PathBuf>,
    pub backup: Option<String>,
}

pub fn steps(kind: Kind) -> &'static [&'static str] {
    if kind == Kind::Compose {
        &["images", "inspect"]
    } else {
        &["inspect"]
    }
}

/// `--mount` takes one CSV record; quotes keep commas in paths.
fn mount(from: &Path, to: &str) -> String {
    format!(
        "type=bind,\"source={}\",target={to},readonly",
        from.to_string_lossy().replace('"', "\"\"")
    )
}

fn names(host: &Host) -> (String, String, String) {
    let p = &host.project;
    (
        format!("{p}-inspect-db"),
        format!("{p}_inspect-data"),
        format!("{p}_inspect-socket"),
    )
}

async fn clear(host: &Host) {
    if host.kind == Kind::Systemd {
        return systemd::clear().await;
    }
    let (container, data, socket) = names(host);
    let _ = docker(&["rm", "-f", "-v", &container]).output().await;
    let _ = docker(&["volume", "rm", "-f", &data, &socket])
        .output()
        .await;
}

/// Prepares the programs and asks cctv-server what is there.
pub async fn inspect(
    host: &Host,
    run: &Runner,
    s: &Subject,
    key: Option<Zeroizing<String>>,
) -> Result<Value, Problem> {
    // With systemd the programs are there already.
    if host.kind == Kind::Compose && !run.is_done("images") {
        run.start("images");
        let built = async {
            run.command(
                "images",
                compose(host, &["pull", "--policy", "missing", "db"]),
            )
            .await?;
            run.command("images", compose(host, &["build", "api"]))
                .await
        };
        let built = built.await;
        run.end("images", built.clone());
        built?;
    }
    run.start("inspect");
    clear(host).await;
    let result = ask(host, run, s, key).await;
    clear(host).await;
    run.end("inspect", result.as_ref().map(|_| ()).map_err(Clone::clone));
    result
}

async fn ask(
    host: &Host,
    run: &Runner,
    s: &Subject,
    key: Option<Zeroizing<String>>,
) -> Result<Value, Problem> {
    let first = match host.kind {
        Kind::Compose => inspection(host, run, s).await?,
        Kind::Systemd => systemd::inspection(host, run, s).await?,
    };
    // Kept to ask a second time.
    let program = first.as_std().get_program().to_owned();
    let args: Vec<_> = first.as_std().get_args().map(ToOwned::to_owned).collect();
    if let Some(k) = &key {
        let input = Zeroizing::new(
            serde_json::to_vec(&json!({ "recovery_key": k.as_str() })).unwrap_or_default(),
        );
        match run.ask("inspect", first, Some(input)).await {
            Err(e) if e.code == "recovery_key_invalid" => {}
            r => return r,
        }
    }
    let mut again = Command::new(program);
    again.args(args);
    let mut found = run
        .ask("inspect", again, Some(Zeroizing::new(b"{}".to_vec())))
        .await?;
    if key.is_some() && found["database"].is_object() {
        // Mistyped; what is there is known all the same.
        found["database"]["recovery_key_ok"] = json!(false);
    }
    Ok(found)
}

async fn inspection(host: &Host, run: &Runner, s: &Subject) -> Result<Command, Problem> {
    let (uid, gid) = owner(host, &s.data_dir).unwrap_or((0, 0));
    let mut c = docker(&[
        "run",
        "--rm",
        "-i",
        "--network",
        "none",
        "--read-only",
        "--tmpfs",
        "/tmp",
        "--cap-drop",
        "ALL",
    ]);
    c.args([
        "--user",
        &format!("{uid}:{gid}"),
        "--mount",
        &mount(&s.data_dir, "/data"),
    ]);
    let mut more = vec![];
    match (s.source, &s.backup, &s.database_dir) {
        (Source::Backup, Some(b), _) => {
            more = vec!["--backup".to_owned(), format!("/data/backup/{b}")]
        }
        (Source::Database, _, Some(dir)) => {
            open_copy(host, run, dir).await?;
            c.args(["-v", &format!("{}:/var/run/postgresql", names(host).2)]);
            more = vec![
                "--database".to_owned(),
                "postgresql://cctv@/cctv?host=/var/run/postgresql".to_owned(),
            ];
        }
        _ => {}
    }
    // The project's own image name, whatever compose.yaml calls it.
    let config = compose(host, &["config", "--images", "api"])
        .output()
        .await
        .context("asking for the image")
        .map_err(Problem::from)?;
    let images = String::from_utf8_lossy(&config.stdout).into_owned();
    let image = images
        .lines()
        .find(|l| l.contains("api"))
        .ok_or_else(|| problem("internal", "no API image"))?;
    c.args([image, "inspect", "--data-dir", "/data"]).args(more);
    Ok(c)
}

/// Starts PostgreSQL on a copy of an old directory. Recovering from a crash
/// writes, so even looking must not happen in the original.
async fn open_copy(host: &Host, run: &Runner, dir: &Path) -> Result<(), Problem> {
    let (container, data, socket) = names(host);
    let image = format!("postgres:{POSTGRES}");
    let mut copy = docker(&[
        "run",
        "--rm",
        "--network",
        "none",
        "--mount",
        &mount(dir, "/old"),
        "-v",
        &format!("{data}:/copy"),
    ]);
    copy.args([
        "--entrypoint",
        "sh",
        &image,
        "-c",
        "cp -a /old/. /copy/ && rm -f /copy/*/docker/postmaster.pid",
    ]);
    run.command("inspect", copy).await?;
    let mut start = docker(&[
        "run",
        "-d",
        "--name",
        &container,
        "--network",
        "none",
        "-v",
        &format!("{data}:/var/lib/postgresql"),
    ]);
    start.args([
        "-v",
        &format!("{socket}:/var/run/postgresql"),
        "-e",
        "POSTGRES_HOST_AUTH_METHOD=trust",
        &image,
    ]);
    start.args(["postgres", "-c", "listen_addresses=", "-c", "fsync=off"]);
    run.command("inspect", start).await?;
    for _ in 0..120 {
        let ready = docker(&[
            "exec",
            &container,
            "pg_isready",
            "-q",
            "-U",
            "cctv",
            "-d",
            "cctv",
        ])
        .output()
        .await;
        if ready.is_ok_and(|o| o.status.success()) {
            return Ok(());
        }
        let state = docker(&["inspect", "-f", "{{.State.Running}}", &container])
            .output()
            .await;
        if !state.is_ok_and(|o| o.stdout.starts_with(b"true")) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    let _ = run
        .command("inspect", docker(&["logs", "--tail", "30", &container]))
        .await;
    Err(problem(
        "database_damaged",
        "PostgreSQL does not start with this directory",
    ))
}

/// PostgreSQL's major version in a directory of ours, if it holds one.
pub fn postgres_version(host: &Host, dir: &Path) -> Option<u32> {
    let sub = if host.kind == Kind::Compose {
        "docker"
    } else {
        "main"
    };
    let entries = fs::read_dir(host.inside(dir)).ok()?.flatten();
    let versions = entries.filter_map(|e| {
        fs::read_to_string(e.path().join(sub).join("PG_VERSION"))
            .ok()?
            .trim()
            .parse()
            .ok()
    });
    versions.max()
}

/// Drops what an interrupted restore left. Only for a directory that this
/// installation started empty.
pub fn recreate(host: &Host) -> Command {
    let sql = "dropdb -U cctv --force --if-exists cctv && createdb -U cctv cctv";
    compose(host, &["exec", "-T", "db", "sh", "-c", sql])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::tests::host;

    #[test]
    fn looks() {
        let t = tempfile::tempdir().unwrap();
        let h = host(t.path());
        let (disk, at) = (Path::new("/srv/disk"), h.root.join("srv/disk"));
        assert!(look(&h, disk).is_none() && owner(&h, disk).is_none());
        for d in [
            "recordings/2025/11/03",
            "recordings/2025/12/30",
            "recordings/2026/01",
            "backup",
            "holiday",
        ] {
            fs::create_dir_all(at.join(d)).unwrap();
        }
        fs::write(at.join("backup/a.dump"), "").unwrap();
        fs::write(at.join("backup/a.json"), "").unwrap();
        let f = look(&h, disk).unwrap();
        assert_eq!(
            (f.first.as_deref(), f.last.as_deref(), f.backups),
            (Some("2025-11-03"), Some("2025-12-30"), 1)
        );
        fs::write(at.join(DATA_MARKER), "x").unwrap();
        fs::create_dir_all(h.root.join("srv/old-db")).unwrap();
        fs::write(h.root.join("srv/old-db").join(DB_MARKER), "{}").unwrap();
        assert_eq!(
            search(&h, Some(disk)),
            (vec![disk.to_owned()], vec!["/srv/old-db".into()])
        );
        let me = owner(&h, disk).unwrap();
        assert_eq!(
            change_owner(&h, disk, me).unwrap(),
            12,
            "not what is someone else's"
        );
    }

    #[test]
    fn mounts() {
        assert_eq!(
            mount(Path::new("/a,\"b"), "/data"),
            "type=bind,\"source=/a,\"\"b\",target=/data,readonly"
        );
    }
}

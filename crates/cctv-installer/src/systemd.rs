//! The systemd installation; deploy/systemd/install.sh does the work, one
//! step a call.
use crate::{
    checks::{Check, blocking, ok, space},
    compose::{docker, healthy},
    existing::{self, Source, Subject},
    host::Host,
    paths::DB_MARKER,
    problem::{Problem, problem},
    run::Runner,
    tls,
    wizard::{Record, Wizard},
};
use anyhow::{Context, Result};
use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::process::Command;

pub const ACTIONS: [&str; 6] = [
    "directories",
    "database",
    "config",
    "admin",
    "server",
    "health",
];
pub const USER: &str = "cctv";
pub const STATE: &str = "/var/lib/cctv-installer";
const CONFIG: &str = "/etc/cctv/config.toml";
const UNIT: &str = "cctv-installer.service";

/// The programs lie together: bin/ and share/cctv/.
fn prefix() -> PathBuf {
    let me = std::env::current_exe()
        .ok()
        .and_then(|p| Some(p.parent()?.parent()?.to_owned()));
    me.unwrap_or_else(|| "/usr/local".into())
}

fn server() -> PathBuf {
    prefix().join("bin/cctv-server")
}

fn command(program: impl AsRef<std::ffi::OsStr>, args: &[&str]) -> Command {
    let mut c = Command::new(program);
    c.args(args);
    c
}

fn step(id: &str) -> Command {
    let mut c = command("bash", &[]);
    c.arg(prefix().join("share/cctv/setup/install.sh"))
        .args(["--step", id]);
    c
}

/// cctv-server as the service itself runs it.
fn as_service(args: &[&str]) -> Command {
    let mut c = command(
        "runuser",
        &["-u", USER, "-g", USER, "-G", "video", "-G", "render", "--"],
    );
    c.arg(server()).args(["--config", CONFIG]).args(args);
    c
}

/// PostgreSQL versions installed here, oldest first.
pub fn postgres_versions(host: &Host) -> Vec<u32> {
    let dirs = fs::read_dir(host.inside(Path::new("/usr/lib/postgresql")))
        .into_iter()
        .flatten()
        .flatten();
    let dirs = dirs.filter(|d| d.path().join("bin/postgres").exists());
    let mut v: Vec<u32> = dirs
        .filter_map(|d| d.file_name().to_str()?.parse().ok())
        .collect();
    v.sort_unstable();
    v
}

pub async fn checks(host: &Host) -> Vec<Check> {
    let mut missing = vec![];
    if postgres_versions(host).is_empty() || !Path::new("/usr/bin/pg_createcluster").exists() {
        missing.push("postgresql");
    }
    if !["/usr/bin/ffmpeg", "/usr/local/bin/ffmpeg"]
        .iter()
        .any(|p| Path::new(p).exists())
    {
        missing.push("ffmpeg");
    }
    let packages = if missing.is_empty() {
        ok(
            "packages",
            problem("packages_ok", "all needed packages are installed"),
        )
    } else {
        let names = missing.join(" ");
        let p = problem("packages_missing", "packages are missing").with("names", names.clone());
        blocking("packages", p, Some(format!("sudo apt install {names}")))
    };
    let mut running = docker(&[
        "ps",
        "--filter",
        "label=cctv.product=cctv",
        "--format",
        "{{.Label \"com.docker.compose.project\"}}",
    ]);
    let running = running
        .output()
        .await
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
        .unwrap_or_default();
    let earlier = if let Some(project) = running.lines().next() {
        let p = problem("earlier_compose", "a copy in Docker is running").with("project", project);
        blocking(
            "earlier",
            p,
            Some(format!("docker compose -p {project} down")),
        )
    } else if Path::new("/var/lib/cctv/face.key").exists() {
        ok(
            "earlier",
            problem(
                "earlier_key",
                "the encryption key of an earlier installation is kept",
            ),
        )
    } else {
        ok(
            "earlier",
            problem("earlier_none", "no earlier installation"),
        )
    };
    vec![
        packages,
        space(host, Path::new("/var/lib"), 1_000_000_000, 3_000_000_000),
        earlier,
    ]
}

pub async fn act(w: &Wizard, id: &str, r: &Record) -> Result<(), Problem> {
    let (host, run) = (&w.host, &w.runner);
    match id {
        "directories" => {
            let mut c = step(id);
            c.arg("--storage").arg(&r.data_dir);
            run.command(id, c).await?;
            if r.change_owner {
                let user = host
                    .user_id(USER)
                    .ok_or_else(|| problem("internal", "the service user is missing"))?;
                let n = existing::change_owner(host, &r.data_dir, user);
                let n = n.map_err(|e| {
                    problem("not_writable", e.to_string())
                        .with("path", r.data_dir.to_string_lossy())
                })?;
                run.log(id, &format!("{n} files now belong to {USER}"));
            }
            Ok(())
        }
        "database" => {
            if host.inside(&r.database_dir).join(DB_MARKER).exists() {
                run.note(id, problem("database_kept", "the earlier database is kept"));
            }
            let mut c = step(id);
            c.arg("--database-dir").arg(&r.database_dir);
            run.command(id, c).await?;
            if r.restoring && r.source == Some(Source::Footage) {
                run.command(id, step("empty-database")).await?;
            }
            Ok(())
        }
        "config" => {
            let mut c = step(id);
            c.arg("--storage").arg(&r.data_dir);
            c.args([
                "--listen",
                &format!("127.0.0.1:{}", r.api_port),
                "--public-url",
                &r.public_url,
            ]);
            for u in tls::own_urls(host) {
                c.args(["--origin", &u]);
            }
            run.command(id, c).await
        }
        "restore" => {
            w.restore(id, r, step("empty-database"), |file| {
                as_service(&["restore", "--backup", file])
            })
            .await
        }
        "admin" => {
            w.provision(id, as_service(&[Wizard::admin_command(r)]), r)
                .await
        }
        "server" => run.command(id, step(id)).await,
        "health" => {
            let ok = healthy(w, Duration::from_secs(120)).await;
            if ok.is_err() {
                let _ = run
                    .command(
                        id,
                        command(
                            "journalctl",
                            &["-u", "cctv", "-n", "40", "--no-pager", "-o", "cat"],
                        ),
                    )
                    .await;
            }
            ok
        }
        _ => Err(problem("internal", format!("no action {id}"))),
    }
}

/// A shell script or program that can write nowhere but below /tmp and in the
/// directories given, and has no network.
fn confined(writable: &[&Path]) -> Command {
    let mut c = command("systemd-run", &["--quiet", "--collect", "--pipe", "--wait"]);
    for p in [
        "ProtectSystem=strict",
        "ReadOnlyPaths=/",
        "PrivateNetwork=yes",
        "PrivateTmp=yes",
        "NoNewPrivileges=yes",
    ] {
        c.args(["-p", p]);
    }
    for w in writable {
        c.arg("-p").arg(format!("ReadWritePaths={}", w.display()));
    }
    c
}

/// As in `existing::inspect`: `ask` gets the command that looks.
pub async fn inspection(host: &Host, run: &Runner, s: &Subject) -> Result<Command, Problem> {
    let mut c = confined(&[]);
    c.arg("--")
        .arg(server())
        .args(["inspect", "--data-dir"])
        .arg(&s.data_dir);
    match (s.source, &s.backup, &s.database_dir) {
        (Source::Backup, Some(b), _) => {
            c.arg("--backup").arg(s.data_dir.join("backup").join(b));
        }
        (Source::Database, _, Some(dir)) => {
            open_copy(host, run, dir).await?;
            c.args([
                "--database",
                &format!("postgresql://postgres@/cctv?host={STATE}/inspect"),
            ]);
        }
        _ => {}
    }
    Ok(c)
}

const COPY_UNIT: &str = "cctv-installer-inspect.service";

/// Starts PostgreSQL on a copy of an old cluster, whose configuration stayed
/// behind in the old system's /etc.
async fn open_copy(host: &Host, run: &Runner, dir: &Path) -> Result<(), Problem> {
    let version = existing::postgres_version(host, dir)
        .ok_or_else(|| problem("no_database", "holds no database"))?;
    let (at, bin) = (
        format!("{STATE}/inspect"),
        format!("/usr/lib/postgresql/{version}/bin/postgres"),
    );
    let old = dir.join(version.to_string()).join("main");
    let prepare = "set -e; install -d -o postgres -g postgres -m 700 \"$1\"; cp -a \"$2\" \"$1/data\"; \
        rm -f \"$1/data/postmaster.pid\"; echo 'local all all trust' > \"$1/hba\"; : > \"$1/conf\"; \
        chown -R postgres:postgres \"$1\"; chmod 711 \"$(dirname \"$1\")\"";
    let mut c = command("sh", &["-c", prepare, "sh", &at]);
    c.arg(&old);
    run.command("inspect", c).await?;
    let mut c = confined_service(&at);
    c.args([
        "--",
        &bin,
        "-D",
        &format!("{at}/data"),
        "-k",
        &at,
        "-c",
        &format!("config_file={at}/conf"),
    ]);
    c.args([
        "-c",
        &format!("hba_file={at}/hba"),
        "-c",
        "listen_addresses=",
        "-c",
        "fsync=off",
    ]);
    run.command("inspect", c).await?;
    for _ in 0..120 {
        let ready = command(
            "psql",
            &[
                "-X", "-h", &at, "-U", "postgres", "-d", "cctv", "-c", "select 1",
            ],
        )
        .output()
        .await;
        if ready.is_ok_and(|o| o.status.success()) {
            return Ok(());
        }
        let alive = command("systemctl", &["is-active", "--quiet", COPY_UNIT])
            .status()
            .await;
        if !alive.is_ok_and(|s| s.success()) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    let _ = run
        .command(
            "inspect",
            command(
                "journalctl",
                &["-u", COPY_UNIT, "-n", "30", "--no-pager", "-o", "cat"],
            ),
        )
        .await;
    Err(problem(
        "database_damaged",
        "PostgreSQL does not start with this directory",
    ))
}

fn confined_service(at: &str) -> Command {
    let mut c = command(
        "systemd-run",
        &[
            "--quiet",
            "--collect",
            "--unit",
            COPY_UNIT,
            "-p",
            "User=postgres",
        ],
    );
    c.args([
        "-p",
        "ProtectSystem=strict",
        "-p",
        "PrivateNetwork=yes",
        "-p",
        &format!("ReadWritePaths={at}"),
    ]);
    c
}

pub async fn clear() {
    let _ = command("systemctl", &["stop", COPY_UNIT]).output().await;
    let _ = fs::remove_dir_all(format!("{STATE}/inspect"));
}

/// Takes the unit and this program away; what is left cannot start again.
pub async fn remove_self() -> Result<()> {
    let _ = command("systemctl", &["disable", "--quiet", UNIT])
        .status()
        .await;
    fs::remove_file(Path::new("/etc/systemd/system").join(UNIT)).context("removing the unit")?;
    let _ = fs::remove_file(format!("{STATE}/state.json"));
    let _ = fs::remove_file(std::env::current_exe()?);
    let _ = command("systemctl", &["daemon-reload"]).status().await;
    Ok(())
}

/// The record of the installation is not kept in the
/// source directory: that may go once everything is installed.
pub fn record_file() -> PathBuf {
    Path::new(STATE).join("install.json")
}

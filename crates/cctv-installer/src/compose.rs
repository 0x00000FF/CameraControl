//! The Docker Compose installation. Everything specific to this host goes into
//! two generated places: compose.override.yaml, which plain `docker compose`
//! reads by itself, and deploy/local/.
use crate::{
    existing,
    host::Host,
    paths::{DB_MARKER, DbMarker, POSTGRES},
    problem::{Problem, problem},
    tls,
    wizard::{OVERRIDE, Record, Wizard},
};
use anyhow::{Context, Result, bail, ensure};
use rustix::fs::{Mode, OFlags};
use serde_json::{Value, json};
use std::{
    fs::File,
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::process::Command;

pub const ACTIONS: [&str; 6] = [
    "directories",
    "config",
    "database",
    "admin",
    "server",
    "health",
];
const CONFIG: &str = "deploy/local/config.toml";
/// Mounted whole by compose.yaml, so that disks added later appear too.
const MOUNTED: [&str; 3] = ["/srv", "/mnt", "/media"];

pub fn docker(args: &[&str]) -> Command {
    let mut c = Command::new("docker");
    c.args(args);
    c
}

/// `docker compose` as if called in the source directory on the host.
pub fn compose(host: &Host, args: &[&str]) -> Command {
    let mut c = docker(&["compose", "-p", &host.project, "--progress", "plain"]);
    // Go takes the working directory from PWD, which keeps the link's name.
    c.args(args).current_dir(&host.repo).env("PWD", &host.repo);
    c
}

/// The images that `docker compose up` left for the installation to start:
/// the server's, whatever compose.yaml calls it, and the database's.
pub async fn images(host: &Host) -> Result<[String; 2]> {
    let out = compose(host, &["config", "--format", "json"])
        .output()
        .await
        .context("running docker")?;
    ensure!(
        out.status.success(),
        "reading compose.yaml: {}",
        String::from_utf8_lossy(&out.stderr).trim()
    );
    let v: Value = serde_json::from_slice(&out.stdout)?;
    let of = |s: &str| {
        let name = v["services"][s]["image"].as_str();
        name.map(str::to_owned)
            .with_context(|| format!("compose.yaml names no image for {s}"))
    };
    Ok([of("api")?, of("db")?])
}

/// Finds out from Docker which container this is, and from which directory on
/// the host it was started.
pub async fn identify() -> Result<(String, String, String, PathBuf)> {
    let mounts = std::fs::read_to_string("/proc/self/mountinfo")?;
    let is_id = |s: &&str| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit());
    let id = mounts
        .lines()
        // Docker's own mount; those below --root may be of another container.
        .filter(|l| l.split(' ').nth(4) == Some("/etc/hostname"))
        .filter_map(|l| l.split_once("/containers/")?.1.split('/').next())
        .find(is_id);
    let id = id.context("not running in a Docker container")?.to_owned();
    let out = docker(&["container", "inspect", &id])
        .output()
        .await
        .context("running docker")?;
    ensure!(
        out.status.success(),
        "asking Docker: {}",
        String::from_utf8_lossy(&out.stderr).trim()
    );
    let v: Value = serde_json::from_slice(&out.stdout)?;
    let label = |n: &str| {
        v[0]["Config"]["Labels"][n]
            .as_str()
            .map(str::to_owned)
            .with_context(|| format!("no label {n}"))
    };
    let image = v[0]["Image"].as_str().context("no image")?.to_owned();
    Ok((
        id,
        image,
        label("com.docker.compose.project")?,
        label("com.docker.compose.project.working_dir")?.into(),
    ))
}

/// Makes the source directory appear under its real path here, so that Compose
/// resolves relative paths to those of the host.
pub fn link_repo(host: &Host) -> Result<()> {
    let to = host.inside(&host.repo);
    if std::fs::read_link(&host.repo).is_ok_and(|l| l == to) {
        return Ok(());
    }
    std::fs::create_dir_all(host.repo.parent().context("the source directory is /")?)?;
    match std::os::unix::fs::symlink(&to, &host.repo) {
        Err(e) if e.kind() == ErrorKind::AlreadyExists => {
            bail!(
                "the source directory cannot be {}; move it below another directory",
                host.repo.display()
            )
        }
        r => r.context("linking the source directory"),
    }
}

fn yaml(s: &str) -> String {
    // JSON strings are YAML strings; `$` would start a variable.
    json!(s.replace('$', "$$")).to_string()
}

pub fn override_file(host: &Host, r: &Record, config_hash: &str) -> String {
    let bind = |from: &Path, to: &Path, more: &str| {
        let (from, to) = (yaml(&from.to_string_lossy()), yaml(&to.to_string_lossy()));
        format!("      - {{ type: bind, source: {from}, target: {to}{more} }}\n")
    };
    let mut out = String::from(
        "# Written by the installer for this host. Read by `docker compose` by itself.\nservices:\n",
    );
    if r.installed {
        out +=
            "  # Installation is over: never started again.\n  installer: { profiles: [setup] }\n";
    }
    out += "  db:\n    scale: 1\n    volumes:\n";
    out += &bind(
        &r.database_dir,
        Path::new("/var/lib/postgresql"),
        ", bind: { create_host_path: false }",
    );
    out += "  api:\n";
    if r.settled {
        out += "    scale: 1\n";
    } else {
        out += "    # Not started by anyone before it is safe: old footage would be deleted.\n    scale: 0\n";
    }
    out += &format!("    user: \"{}:{}\"\n", r.uid, r.gid);
    let groups: Vec<_> = host.groups.iter().map(|g| format!("\"{g}\"")).collect();
    out += &format!("    group_add: [{}]\n", groups.join(", "));
    out += &format!("    environment: {{ TZ: {} }}\n", yaml(&host.timezone));
    out += &format!(
        "    # Changes with the configuration, which restarts the server.\n    labels: {{ cctv.config: \"{config_hash}\" }}\n    volumes:\n"
    );
    out += &bind(
        &host.repo.join(CONFIG),
        Path::new("/etc/cctv/config.toml"),
        ", read_only: true, bind: { create_host_path: false }",
    );
    for m in &r.mounts {
        out += &bind(
            m,
            m,
            ", bind: { propagation: rslave, create_host_path: false }",
        );
    }
    if r.api_port != host.api_port {
        out += &format!(
            "  haproxy:\n    environment: {{ CCTV_API: \"127.0.0.1:{}\" }}\n",
            r.api_port
        );
    }
    out
}

/// Fills the template, or an earlier file, whose other values stay.
pub fn config_file(text: &str, r: &Record, own_urls: &[String]) -> Result<String> {
    use toml_edit::{Array, DocumentMut, value};
    let mut doc: DocumentMut = text.parse().context("reading the configuration")?;
    let mut roots: Vec<String> = doc["storage_roots"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().map(str::to_owned))
        .collect();
    for m in &r.mounts {
        let m = m.to_string_lossy().into_owned();
        if !roots.contains(&m) {
            roots.push(m);
        }
    }
    doc["storage_roots"] = value(roots.iter().collect::<Array>());
    doc["server"]["listen"] = value(format!("127.0.0.1:{}", r.api_port));
    doc["server"]["public_url"] = value(r.public_url.as_str());
    doc["server"]["allowed_origins"] = value(
        own_urls
            .iter()
            .filter(|o| **o != r.public_url)
            .collect::<Array>(),
    );
    doc["server"]["secure_cookie"] = value(r.public_url.starts_with("https://"));
    Ok(doc.to_string())
}

pub fn is_mounted(p: &Path) -> bool {
    MOUNTED.iter().any(|m| p.starts_with(m))
}

/// The generated files, for this state of the installation.
pub fn generate(host: &Host, r: &Record) -> Result<()> {
    let template = host
        .read_generated("deploy/docker/config.toml")
        .context("deploy/docker/config.toml is missing")?;
    let before = host.read_generated(CONFIG);
    let config = config_file(
        before.as_deref().unwrap_or(&template),
        r,
        &tls::own_urls(host),
    )?;
    if before.as_ref() != Some(&config) {
        host.write_generated(CONFIG, &config)?;
    }
    let hash = &crate::token::hash(&config)[..16];
    host.write_generated(OVERRIDE, &override_file(host, r, hash))?;
    r.write(host)
}

pub async fn act(w: &Wizard, id: &str, r: &Record) -> Result<(), Problem> {
    let (host, run) = (&w.host, &w.runner);
    match id {
        "directories" => {
            if r.change_owner {
                let n = existing::change_owner(&w.host, &r.data_dir, (r.uid, r.gid));
                let n = n.map_err(|e| {
                    problem("not_writable", e.to_string())
                        .with("path", r.data_dir.to_string_lossy())
                })?;
                run.log(
                    id,
                    &format!("{n} files now belong to {}", host.user_name(r.uid)),
                );
            }
            let exists = host.resolve(&r.data_dir)?.exists();
            let give = !exists
                || r.source.is_none()
                    && host
                        .owner(&r.data_dir)
                        .is_some_and(|o| o.0 == 0 && r.uid != 0);
            host.make_dir(&r.data_dir, give.then_some((r.uid, r.gid)), 0o750)?;
            run.log(id, &format!("{}", r.data_dir.display()));
            let db = host.make_dir(&r.database_dir, None, 0)?;
            let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC;
            match rustix::fs::openat(&db, DB_MARKER, flags, Mode::from_raw_mode(0o644)) {
                Ok(fd) => {
                    let m = DbMarker {
                        product: "cctv".into(),
                        kind: "compose".into(),
                        postgres: POSTGRES,
                    };
                    let mut f = File::from(fd);
                    let written = writeln!(f, "{}", serde_json::to_string(&m).unwrap_or_default())
                        .and_then(|()| f.sync_all());
                    written.map_err(|e| {
                        problem("not_writable", e.to_string())
                            .with("path", r.database_dir.to_string_lossy())
                    })?;
                }
                Err(rustix::io::Errno::EXIST) => {
                    run.note(id, problem("database_kept", "the earlier database is kept"))
                }
                Err(e) => {
                    return Err(problem("not_writable", e.to_string())
                        .with("path", r.database_dir.to_string_lossy()));
                }
            }
            run.log(id, &format!("{}", r.database_dir.display()));
            Ok(())
        }
        "config" => {
            generate(host, r)?;
            for f in [CONFIG, OVERRIDE] {
                run.log(id, &format!("{}", host.repo.join(f).display()));
            }
            Ok(())
        }
        "database" => {
            // The image decides which user the server runs as.
            let image = format!("postgres:{POSTGRES}");
            let ask = [
                "run",
                "--rm",
                "--pull",
                "never",
                "--network",
                "none",
                "--entrypoint",
                "sh",
                &image,
                "-c",
                "echo $(id -u postgres) $(id -g postgres)",
            ];
            let out = docker(&ask)
                .output()
                .await
                .context("running docker")
                .map_err(Problem::from)?;
            let text = String::from_utf8_lossy(&out.stdout).into_owned();
            let ids: Vec<u32> = text
                .split_whitespace()
                .filter_map(|n| n.parse().ok())
                .collect();
            let [uid, gid] = ids[..] else {
                return Err(problem(
                    "command_failed",
                    String::from_utf8_lossy(&out.stderr).trim(),
                )
                .with("command", "docker run"));
            };
            host.make_dir(&r.database_dir, Some((uid, gid)), 0o700)?;
            let up = run
                .command(
                    id,
                    compose(
                        host,
                        &[
                            "up",
                            "-d",
                            "--no-build",
                            "--pull",
                            "never",
                            "--wait",
                            "--wait-timeout",
                            "180",
                            "db",
                        ],
                    ),
                )
                .await;
            if up.is_err() {
                let _ = run
                    .command(
                        id,
                        compose(host, &["logs", "--no-log-prefix", "--tail", "40", "db"]),
                    )
                    .await;
            }
            up.map_err(|e| {
                if e.code == "command_failed" {
                    problem("database_failed", e.message)
                } else {
                    e
                }
            })?;
            if r.restoring && r.source == Some(existing::Source::Footage) {
                // Left by a restore that was given up.
                run.command(id, existing::recreate(host)).await?;
            }
            Ok(())
        }
        "restore" => {
            let restore = |file: &str| {
                let c = [
                    "run",
                    "--rm",
                    "--pull",
                    "never",
                    "-T",
                    "--no-deps",
                    "api",
                    "--config",
                    "/etc/cctv/config.toml",
                    "restore",
                    "--backup",
                    file,
                ];
                compose(host, &c)
            };
            w.restore(id, r, existing::recreate(host), restore).await
        }
        "admin" => {
            let c = compose(
                host,
                &[
                    "run",
                    "--rm",
                    "--pull",
                    "never",
                    "-T",
                    "--no-deps",
                    "api",
                    "--config",
                    "/etc/cctv/config.toml",
                    Wizard::admin_command(r),
                ],
            );
            w.provision(id, c, r).await?;
            let mut r = r.clone();
            r.settled = true;
            Ok(generate(host, &r)?)
        }
        "server" => {
            let mut up = vec![
                "up",
                "-d",
                "--no-build",
                "--pull",
                "never",
                "--no-deps",
                "api",
            ];
            // Only then does HAProxy need to restart, which cuts the page's connection.
            if r.api_port != host.api_port {
                up.push("haproxy");
            }
            run.command(id, compose(host, &up)).await
        }
        "health" => {
            let ok = healthy(w, Duration::from_secs(120)).await;
            if ok.is_err() {
                let _ = run
                    .command(
                        id,
                        compose(host, &["logs", "--no-log-prefix", "--tail", "40", "api"]),
                    )
                    .await;
            }
            ok
        }
        _ => Err(problem("internal", format!("no action {id}"))),
    }
}

/// Waits for the console's own address to answer, as a browser would.
pub async fn healthy(w: &Wizard, limit: Duration) -> Result<(), Problem> {
    let started = std::time::Instant::now();
    loop {
        let status =
            tokio::time::timeout(Duration::from_secs(8), get(w.host.front, "/api/session")).await;
        let what = match status {
            Ok(Ok(200)) => return Ok(()),
            Ok(Ok(s)) => format!("HTTP {s}"),
            Ok(Err(e)) => e.to_string(),
            Err(_) => "no answer".into(),
        };
        if started.elapsed() > limit {
            return Err(problem(
                "no_answer",
                format!("https://{}/api/session: {what}", w.host.front),
            )
            .with("detail", what));
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

/// The certificate is made out to another name, and may be self-signed; on
/// the way through loopback it proves nothing anyway.
async fn get(at: std::net::SocketAddr, path: &str) -> Result<u16> {
    let mut c = Command::new("curl");
    c.args([
        "-sk",
        "--max-time",
        "5",
        "-o",
        "/dev/null",
        "-w",
        "%{http_code}",
    ]);
    c.args(["--noproxy", "*", "--connect-to", &format!("::{at}")]);
    c.arg(format!("https://localhost{path}")).kill_on_drop(true);
    let out = c.output().await.context("running curl")?;
    let status = String::from_utf8_lossy(&out.stdout)
        .trim()
        .parse()
        .unwrap_or(0);
    ensure!(status != 0, "no answer");
    Ok(status)
}

/// Removes this container for good, and with it the access to Docker. A second
/// container does it: nothing survives its own removal.
pub async fn remove_self(host: &Host) -> Result<()> {
    let Some((id, image)) = &host.container else {
        return Ok(());
    };
    let run = [
        "run",
        "-d",
        "--rm",
        "--network",
        "none",
        "--security-opt",
        "label=disable",
        "-v",
        "/var/run/docker.sock:/var/run/docker.sock",
        "--entrypoint",
        "sh",
        image,
        "-c",
        "sleep 1; docker rm -f \"$0\"",
        id,
    ];
    let out = docker(&run).output().await?;
    ensure!(
        out.status.success(),
        "removing the installer: {}",
        String::from_utf8_lossy(&out.stderr).trim()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::tests::host;

    fn record() -> Record {
        Record {
            data_dir: "/home/me/my $footage: \"1\"".into(),
            database_dir: "/srv/db".into(),
            uid: 1000,
            gid: 1000,
            api_port: 8080,
            mounts: vec!["/home/me/my $footage: \"1\"".into()],
            public_url: "https://localhost".into(),
            ..Default::default()
        }
    }

    #[test]
    fn generates() {
        let t = tempfile::tempdir().unwrap();
        let (h, mut r) = (host(t.path()), record());
        let o = override_file(&h, &r, "abc");
        assert!(
            o.contains(r#"source: "/home/me/my $$footage: \"1\"""#),
            "{o}"
        );
        assert!(
            o.contains("group_add: [\"44\", \"988\"]")
                && o.contains("user: \"1000:1000\"")
                && o.contains("Asia/Seoul")
        );
        assert!(!o.contains("installer:") && !o.contains("haproxy"));
        let api = |o: &str| {
            o.split("  api:\n")
                .nth(1)
                .unwrap()
                .lines()
                .nth(1)
                .unwrap()
                .trim()
                .to_owned()
        };
        assert_eq!(api(&o), "scale: 0", "not before old data is taken over");
        (r.settled, r.installed, r.api_port) = (true, true, 8081);
        let o = override_file(&h, &r, "abc");
        assert!(o.contains("\n  api:\n    scale: 1\n"));
        assert!(o.contains("installer: { profiles: [setup] }") && o.contains("127.0.0.1:8081"));
    }

    #[test]
    fn configures() {
        let template = include_str!("../../../deploy/docker/config.toml");
        let mut r = record();
        let own = [
            "https://cctv.tail.ts.net",
            "https://localhost",
            "https://127.0.0.1",
        ];
        let own = own.map(String::from);
        let first = config_file(template, &r, &own).unwrap();
        assert_eq!(config_file(&first, &r, &own).unwrap(), first, "repeatable");
        r.public_url = "https://cctv.tail.ts.net".into();
        let c: toml_edit::DocumentMut =
            config_file(&first.replace("[models]", "[models] # mine"), &r, &own)
                .unwrap()
                .parse()
                .unwrap();
        assert_eq!(c["storage_roots"].as_array().unwrap().len(), 4);
        assert_eq!(c["server"]["secure_cookie"].as_bool(), Some(true));
        assert_eq!(c["server"]["allowed_origins"].as_array().unwrap().len(), 2);
        assert!(c.to_string().contains("# mine"));
    }

    /// What `healthy` asks must be what HAProxy listens at, with TLS.
    #[test]
    fn front_is_where_haproxy_listens() {
        let compose = include_str!("../../../compose.yaml");
        let after = |text: &'static str, key: &str| {
            let rest = text.split_once(key).unwrap_or_else(|| panic!("no {key}")).1;
            rest.lines().next().unwrap().trim()
        };
        let front = after(compose, "\"--front\", \"").split('"').next().unwrap();
        let port = front.rsplit(':').next().unwrap();
        let listens: Vec<_> = after(compose, "CCTV_HTTPS:").split(',').collect();
        assert_eq!(listens, [format!("0.0.0.0:{port}"), format!(":::{port}")]);
        let api = after(compose, "\"--api-port\", \"").split('"').next();
        assert_eq!(after(compose, "CCTV_API: 127.0.0.1:"), api.unwrap());

        let haproxy = include_str!("../../../deploy/haproxy.cfg");
        let console = haproxy.split_once("\nfrontend cctv\n").unwrap().1;
        assert!(after(console, "bind \"${CCTV_HTTPS}\"").contains("ssl crt"));

        let front = include_str!("../../../deploy/systemd/cctv-installer.service.in");
        assert!(front.contains("--front 127.0.0.1:@HTTPS_PORT@"));
        let script = include_str!("../../../deploy/systemd/install.sh");
        assert!(script.contains("s|@HTTPS@|$(addresses \"$https_port\")|"));
        assert!(script.contains("s|@HTTPS_PORT@|$https_port|"));
    }
}

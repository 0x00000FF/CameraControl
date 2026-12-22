//! Installs the CCTV system from the browser; see docs/INSTALLER.md. Runs as
//! the `installer` service until that is done, then removes itself.
mod checks;
mod compose;
mod disks;
mod existing;
mod host;
mod paths;
mod problem;
mod run;
mod server;
mod systemd;

mod tls;
mod token;
mod wizard;

use anyhow::{Context, Result, bail};
use host::{Host, Kind};
use std::{net::SocketAddr, os::unix::fs::PermissionsExt, path::PathBuf};
use tokio::{net::UnixListener, signal::unix::SignalKind};
use wizard::{Record, Wizard};

const USAGE: &str = "\
usage: cctv-installer [options]      started by compose.yaml or cctv-installer.service

  --kind compose|systemd   what to install (default compose)
  --socket FILE            where HAProxy reaches the API
  --state DIR              keeps the wizard's state over a restart
  --root DIR               where the host's file tree is (default /)
  --repo DIR               source directory; found through Docker for compose
  --front ADDR             address:port of HAProxy (default 127.0.0.1:443)
  --certs DIR              where cert.sh keeps the certificate (default /certs)
  --api-port PORT          first choice for the API server (default 8080)
  --allow-volatile         accept directories in memory (tmpfs); for tests";

struct Args {
    host: Host,
    socket: PathBuf,
    state: PathBuf,
}

fn parse() -> Result<Args> {
    let mut a = Args {
        host: Host {
            kind: Kind::Compose,
            root: "/".into(),
            repo: PathBuf::new(),
            project: "cctv".into(),
            container: None,
            front: SocketAddr::from(([127, 0, 0, 1], 443)),
            certs: "/certs".into(),
            api_port: 8080,
            uid: None,
            gid: None,
            groups: vec![],
            timezone: String::new(),
            name: String::new(),
            allow_volatile: false,
        },
        socket: "/run/cctv/installer.sock".into(),
        state: "/var/lib/cctv-installer".into(),
    };
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let mut value = || args.next().with_context(|| format!("{arg} needs a value"));
        match arg.as_str() {
            "write-test" => std::process::exit(i32::from(!host::write_test_stdin())),
            "--kind" => {
                a.host.kind = match value()?.as_str() {
                    "compose" => Kind::Compose,
                    "systemd" => Kind::Systemd,
                    k => bail!("unknown kind {k}"),
                }
            }
            "--socket" => a.socket = value()?.into(),
            "--state" => a.state = value()?.into(),
            "--root" => a.host.root = value()?.into(),
            "--repo" => a.host.repo = value()?.into(),
            "--front" => a.host.front = value()?.parse().context("--front must be address:port")?,
            "--certs" => a.host.certs = value()?.into(),
            "--api-port" => {
                a.host.api_port = value()?.parse().context("--api-port must be a number")?
            }
            "--allow-volatile" => a.host.allow_volatile = true,
            "-h" | "--help" => {
                println!("{USAGE}");
                std::process::exit(0);
            }
            _ => bail!("unknown option {arg}\n\n{USAGE}"),
        }
    }
    Ok(a)
}

#[tokio::main]
async fn main() {
    if let Err(e) = start().await {
        eprintln!("error: {e:#}");
        // Restarted by Docker or systemd; not in a tight loop.
        tokio::time::sleep(std::time::Duration::from_secs(3)).await;
        std::process::exit(1);
    }
}

async fn start() -> Result<()> {
    let mut args = parse()?;
    // The password passes through this process; keep it out of core dumps.
    let none = rustix::process::Rlimit {
        current: Some(0),
        maximum: Some(0),
    };
    let _ = rustix::process::setrlimit(rustix::process::Resource::Core, none);

    if args.host.kind == Kind::Compose {
        let (id, image, project, repo) = compose::identify().await?;
        args.host.container = Some((id, image));
        (args.host.project, args.host.repo) = (project, repo);
    }
    let host = args.host.detect()?;
    if Record::read(&host).is_some_and(|r| r.installed) {
        println!("Installed already; the installer does not run again.");
        return leave(&host).await;
    }
    if host.kind == Kind::Compose {
        compose::link_repo(&host)?;
    }
    let (wizard, token) = Wizard::open(host, &args.state)?;
    if let Some(dir) = args.socket.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let _ = std::fs::remove_file(&args.socket);
    let listener = UnixListener::bind(&args.socket)
        .with_context(|| format!("listening on {}", args.socket.display()))?;
    // HAProxy runs as another user. The directory is shared with nobody else.
    std::fs::set_permissions(&args.socket, std::fs::Permissions::from_mode(0o666))?;

    match token {
        Some(t) => {
            let cert = tls::Cert::read(&wizard.host.certs);
            println!(
                "\n  Open {} and enter the installation token\n  웹 브라우저에서 열고 설치 토큰을 입력하세요 / ブラウザーで開き、トークンを入力してください\n\n      {t}\n",
                tls::default_url(&wizard.host)
            );
            if cert.source == "self-signed" {
                println!(
                    "  The certificate is self-signed, so the browser warns. Compare its SHA-256 fingerprint before going on\n  자체 서명 인증서라서 브라우저가 경고합니다. SHA-256 지문을 비교하세요 / 自己署名証明書のため警告が出ます。SHA-256 フィンガープリントを確認してください\n\n      {}\n",
                    cert.sha256
                );
            }
        }
        None => {
            println!("Continuing; the installation token printed at the first start stays valid.")
        }
    }

    let router = server::router(wizard.clone());
    let mut term = tokio::signal::unix::signal(SignalKind::terminate())?;
    tokio::select! {
        r = async { axum::serve(listener, router).await } => r?,
        _ = term.recv() => {}
        _ = tokio::signal::ctrl_c() => {}
        () = wizard.finished() => {
            // Lets the answer to the last request out.
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            println!("Installation finished; the installer stops for good.");
            let _ = std::fs::remove_file(&args.socket);
            return leave(&wizard.host).await;
        }
    }
    let _ = std::fs::remove_file(&args.socket);
    // Child processes hold nothing that needs an orderly end.
    std::process::exit(0);
}

/// Gives up the access to the host. Waits to be removed rather than exiting,
/// because Docker would start the container again.
async fn leave(host: &Host) -> Result<()> {
    match host.kind {
        Kind::Compose => {
            compose::remove_self(host).await?;
            tokio::time::sleep(std::time::Duration::from_secs(60)).await;
            bail!("still here");
        }
        Kind::Systemd => systemd::remove_self().await,
    }
}

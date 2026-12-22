use anyhow::{Context, Result, bail, ensure};
use cctv_core::config::BootConfig;
use cctv_server::{
    auth::password,
    error::{Problem, codes},
    provision,
    reinstall::{self, Subject},
    run::devices::Devices,
    serve,
};
use cctv_store::Store;
use std::{
    io::{BufRead, IsTerminal, Write},
    path::PathBuf,
    sync::Arc,
};
use tokio::{
    net::TcpListener,
    signal::unix::{SignalKind, signal},
};
use tokio_util::sync::CancellationToken;

const USAGE: &str = "usage: cctv-server --config <file> [--check-config | reset-auth <user>]
       cctv-server --config <file> provision | adopt           (JSON on stdin)
       cctv-server --config <file> restore --backup <file>
       cctv-server inspect [--data-dir <dir>] [--backup <file> | --database <url>]";

enum Command {
    Serve,
    Check,
    ResetAuth(String),
    Provision,
    Adopt,
    Restore,
    Inspect,
}

fn parse() -> Result<(Option<PathBuf>, Command, Subject)> {
    let (mut config, mut command, mut subject) = (None, Command::Serve, Subject::default());
    let mut args = std::env::args_os().skip(1);
    while let Some(a) = args.next() {
        let mut value = || args.next().context(USAGE);
        match a.to_str() {
            Some("--config") => config = Some(value()?.into()),
            Some("--data-dir") => subject.data_dir = Some(value()?.into()),
            Some("--backup") => subject.backup = Some(value()?.into()),
            Some("--database") => {
                subject.database = Some(value()?.into_string().ok().context(USAGE)?)
            }
            Some("--check-config") => command = Command::Check,
            Some("reset-auth") => {
                command = Command::ResetAuth(value()?.into_string().ok().context(USAGE)?)
            }
            Some("provision") => command = Command::Provision,
            Some("adopt") => command = Command::Adopt,
            Some("restore") => command = Command::Restore,
            Some("inspect") => command = Command::Inspect,
            Some("-h" | "--help") => {
                println!("{USAGE}");
                std::process::exit(0);
            }
            Some("-V" | "--version") => {
                println!("cctv-server {}", env!("CARGO_PKG_VERSION"));
                std::process::exit(0);
            }
            _ => bail!("{USAGE}"),
        }
    }
    Ok((config, command, subject))
}

/// The commands for the installer: one JSON object on stdout, whatever
/// happens.
async fn for_installer(
    command: Command,
    boot: Result<BootConfig>,
    subject: Subject,
    devices: &dyn Devices,
) -> Result<serde_json::Value, provision::Failure> {
    let read = || {
        let stdin = std::io::stdin();
        if stdin.is_terminal() {
            Ok(String::new())
        } else {
            std::io::read_to_string(stdin)
        }
    };
    let input = |r: std::io::Result<String>| {
        r.map_err(|_| {
            provision::failure(&Problem::detail(
                codes::INVALID_REQUEST,
                "the input is not text",
            ))
        })
    };
    if let Command::Inspect = command {
        return reinstall::inspect(subject, &input(read())?).await;
    }
    let boot = boot.map_err(|e| provision::failure(&Problem::detail(codes::INVALID_CONFIG, e)))?;
    match command {
        Command::Restore => reinstall::restore(&boot, subject.backup).await,
        Command::Adopt => reinstall::adopt(&boot, devices, &input(read())?).await,
        _ => provision::run(&boot, devices, &input(read())?).await,
    }
}

/// Finds mistakes without changing anything or needing the database.
fn check(c: &BootConfig) -> Result<()> {
    let key_dir = c.key_file.parent().context("key_file has no directory")?;
    ensure!(c.key_file.is_absolute(), "key_file must be absolute");
    ensure!(
        key_dir.is_dir(),
        "the directory of key_file, {}, does not exist",
        key_dir.display()
    );
    if c.key_file.exists() {
        std::fs::File::open(&c.key_file)
            .with_context(|| format!("reading {}", c.key_file.display()))?;
    }
    for r in c.storage_roots.iter().filter(|r| !r.is_dir()) {
        eprintln!("warning: storage root {} does not exist", r.display());
    }
    if !c.models.dir.is_dir() {
        eprintln!(
            "warning: no models in {}; recognition will be off",
            c.models.dir.display()
        );
    }
    for u in c.server.public_url.iter().chain(&c.server.allowed_origins) {
        let u = url::Url::parse(u).with_context(|| format!("{u:?} is not a URL"))?;
        ensure!(
            matches!(u.scheme(), "http" | "https") && u.has_host(),
            "{u} is not a web address"
        );
        ensure!(
            u.path() == "/" && u.query().is_none(),
            "{u} must not have a path"
        );
    }
    Ok(())
}

fn read_password() -> Result<String> {
    let stdin = std::io::stdin();
    let mut line = String::new();
    if stdin.is_terminal() {
        eprint!("New password (visible while typing): ");
        std::io::stderr().flush()?;
    }
    stdin.lock().read_line(&mut line)?;
    let p = line.trim_end_matches(['\r', '\n']).to_owned();
    ensure!(
        p.chars().count() >= 10,
        "the password needs at least 10 characters"
    );
    Ok(p)
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info,sqlx=warn,ort=warn".into()),
        )
        .with_writer(std::io::stderr)
        .with_ansi(std::io::stderr().is_terminal())
        .init();
    let (path, command, subject) = parse()?;
    let boot = match &path {
        Some(p) => BootConfig::load(p).and_then(|b| check(&b).map(|()| b)),
        None => Err(anyhow::anyhow!("--config <file> is missing\n{USAGE}")),
    };
    #[cfg(feature = "fake-devices")]
    let devices: Arc<dyn Devices> = Arc::new(cctv_server::run::fake::Fake::default());
    #[cfg(not(feature = "fake-devices"))]
    let devices: Arc<dyn Devices> = Arc::new(cctv_server::run::devices::Real);
    if matches!(
        command,
        Command::Provision | Command::Adopt | Command::Restore | Command::Inspect
    ) {
        let result = for_installer(command, boot, subject, &*devices).await;
        let (answer, code) = result.map_or_else(|e| e, |v| (v, 0));
        println!("{answer}");
        std::process::exit(code);
    }
    let boot = boot?;
    match command {
        Command::Check => {
            println!("ok");
            return Ok(());
        }
        Command::ResetAuth(user) => {
            let hash = password::hash(read_password()?).await;
            match Store::reset_auth(&boot, &user, &hash).await {
                Ok(()) => println!(
                    "Password changed; second factor, passkeys and sessions of {user} removed."
                ),
                Err(cctv_store::Error::NotFound) => bail!("no user {user}"),
                Err(e) => return Err(e.into()),
            }
            return Ok(());
        }
        _ => {}
    }

    #[cfg(feature = "fake-devices")]
    tracing::warn!("built with fake-devices: camera and recognition are synthetic");

    let listener = TcpListener::bind(boot.server.listen)
        .await
        .with_context(|| format!("listening on {}", boot.server.listen))?;
    tracing::info!("listening on {}", boot.server.listen);
    let stop = CancellationToken::new();
    let (mut term, mut int) = (
        signal(SignalKind::terminate())?,
        signal(SignalKind::interrupt())?,
    );
    let on_signal = stop.clone();
    tokio::spawn(async move {
        tokio::select! { _ = term.recv() => {}, _ = int.recv() => {} }
        on_signal.cancel();
    });
    let result = serve(boot, devices, listener, stop).await;
    if let Err(e) = &result {
        tracing::error!("{e:#}");
    }
    // Do not wait for blocking threads that may hang in a driver.
    std::process::exit(result.is_err().into());
}

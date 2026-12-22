//! PostgreSQL's own programs. They learn how to connect from their
//! environment, which other users cannot read, unlike their arguments.
use anyhow::{Context, Result, anyhow, bail};
use sqlx::{AssertSqlSafe, PgConnection, query_as, query_scalar};
use std::{path::PathBuf, process::Stdio, sync::OnceLock};
use tokio::{
    io::AsyncReadExt,
    process::{Child, Command},
};
use url::Url;

static DIRECTORY: OnceLock<PathBuf> = OnceLock::new();

/// Where to find pg_dump, pg_restore and psql if not on the PATH. For tests.
#[doc(hidden)]
pub fn use_client_programs(dir: PathBuf) {
    let _ = DIRECTORY.set(dir);
}

/// libpq allows a user without a host, `postgresql://cctv@/cctv?host=...`;
/// parsers of web addresses do not.
pub(crate) fn readable(url: &str) -> String {
    let user = url
        .split_once("://")
        .and_then(|(_, r)| r.split(['/', '?']).next());
    match user {
        Some(u) if u.ends_with('@') => url.replacen(u, &format!("{u}localhost"), 1),
        _ => url.to_owned(),
    }
}

/// `database.url` as libpq's environment variables.
fn environment(url: &str) -> Result<Vec<(&'static str, String)>> {
    // Not the parser's error: it may quote the URL.
    let bad = || anyhow!("database.url is not a valid PostgreSQL URL");
    let u = Url::parse(&readable(url)).map_err(|_| bad())?;
    let text = |s: &str| {
        let pair = format!("x={}", s.replace('+', "%2B"));
        url::form_urlencoded::parse(pair.as_bytes())
            .next()
            .map(|p| p.1.into_owned())
            .unwrap_or_default()
    };
    let mut out = vec![];
    let mut set = |k, v: String| {
        if !v.is_empty() {
            out.retain(|x: &(&str, String)| x.0 != k);
            out.push((k, v));
        }
    };
    set(
        "PGHOST",
        text(u.host_str().unwrap_or_default())
            .trim_matches(['[', ']'])
            .to_owned(),
    );
    set(
        "PGPORT",
        u.port().map(|p| p.to_string()).unwrap_or_default(),
    );
    set("PGUSER", text(u.username()));
    set("PGPASSWORD", text(u.password().unwrap_or_default()));
    set("PGDATABASE", text(u.path().trim_start_matches('/')));
    let mut options = String::new();
    for (k, v) in u.query_pairs() {
        let v = v.into_owned();
        match &*k {
            "host" | "hostaddr" => set("PGHOST", v),
            "port" => set("PGPORT", v),
            "user" => set("PGUSER", v),
            "password" => set("PGPASSWORD", v),
            "dbname" => set("PGDATABASE", v),
            "sslmode" | "ssl-mode" => set("PGSSLMODE", v),
            "sslrootcert" | "ssl-root-cert" | "ssl-ca" => set("PGSSLROOTCERT", v),
            "sslcert" | "ssl-cert" => set("PGSSLCERT", v),
            "sslkey" | "ssl-key" => set("PGSSLKEY", v),
            "options" => options = v,
            k => {
                if let Some(name) = k.strip_prefix("options[").and_then(|k| k.strip_suffix(']')) {
                    options += &format!(" -c {name}={v}");
                }
            }
        }
    }
    set("PGOPTIONS", options.trim().to_owned());
    Ok(out)
}

/// Killed when dropped. Its stderr is piped.
pub(crate) fn program(name: &str, url: Option<&str>) -> Result<Command> {
    let mut c = Command::new(
        DIRECTORY
            .get()
            .map_or_else(|| name.into(), |d| d.join(name)),
    );
    if let Some(url) = url {
        c.envs(environment(url)?).env("PGCONNECT_TIMEOUT", "10");
    }
    c.env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    Ok(c)
}

pub(crate) fn start(name: &str, c: &mut Command) -> Result<Child> {
    c.spawn().with_context(|| {
        format!("{name} cannot be started; are PostgreSQL's client programs installed?")
    })
}

/// Waits for the end. The error holds only the first complaint, since later
/// lines may quote data.
pub(crate) async fn finish(name: &str, mut child: Child) -> Result<()> {
    let mut said = String::new();
    if let Some(e) = child.stderr.take() {
        let mut all = vec![];
        let _ = e.take(64 * 1024).read_to_end(&mut all).await;
        said = String::from_utf8_lossy(&all).into_owned();
    }
    let status = child.wait().await?;
    if !status.success() {
        let why = said
            .lines()
            .find(|l| l.contains("rror:") || l.contains("ERROR"))
            .or(said.lines().next())
            .unwrap_or("");
        bail!(
            "{name} failed ({status}): {}",
            why.chars().take(300).collect::<String>()
        );
    }
    Ok(())
}

/// What a database holds, judged by its tables.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DatabaseState {
    Empty,
    /// Ours, with these migrations applied.
    Ours(Vec<i64>),
    Other,
}

pub(crate) async fn state(c: &mut PgConnection) -> sqlx::Result<DatabaseState> {
    let tables: Vec<String> = query_scalar(
        "SELECT tablename::text FROM pg_tables WHERE schemaname NOT IN ('pg_catalog', 'information_schema')",
    )
    .fetch_all(&mut *c)
    .await?;
    let has = |n: &str| tables.iter().any(|t| t == n);
    if tables.is_empty() {
        return Ok(DatabaseState::Empty);
    }
    if !has("_sqlx_migrations") {
        return Ok(DatabaseState::Other);
    }
    let applied: Vec<(i64,)> = query_as(AssertSqlSafe(
        "SELECT version FROM public._sqlx_migrations ORDER BY version".to_owned(),
    ))
    .fetch_all(c)
    .await?;
    let applied: Vec<i64> = applied.into_iter().map(|v| v.0).collect();
    Ok(
        match (applied.is_empty(), has("locations") && has("meta")) {
            // The first migration failed.
            (true, _) if tables.len() == 1 => DatabaseState::Empty,
            (false, true) => DatabaseState::Ours(applied),
            _ => DatabaseState::Other,
        },
    )
}

/// The newest schema this program knows.
pub fn supported_schema() -> i64 {
    crate::MIGRATIONS
        .iter()
        .map(|m| m.version)
        .max()
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls() {
        let env = |u| {
            environment(u)
                .unwrap()
                .into_iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect::<Vec<_>>()
                .join(" ")
        };
        assert_eq!(
            env("postgres://a%40b:p%2Fw+x@db.example:5433/cctv?sslmode=require"),
            "PGHOST=db.example PGPORT=5433 PGUSER=a@b PGPASSWORD=p/w+x PGDATABASE=cctv PGSSLMODE=require"
        );
        assert_eq!(
            env("postgresql://cctv@/cctv?host=/var/run/postgresql"),
            "PGUSER=cctv PGDATABASE=cctv PGHOST=/var/run/postgresql"
        );
        let o = readable("postgresql://cctv@/cctv?host=/var/run/postgresql")
            .parse::<sqlx::postgres::PgConnectOptions>()
            .unwrap();
        assert_eq!(
            (o.get_username(), o.get_socket()),
            ("cctv", Some(&"/var/run/postgresql".into()))
        );
        assert_eq!(
            env("postgresql:///cctv?options[statement_timeout]=5s"),
            "PGDATABASE=cctv PGOPTIONS=-c statement_timeout=5s"
        );
        let e = environment("postgres://u:secret@:x/")
            .unwrap_err()
            .to_string();
        assert!(!e.contains("secret"));
    }
}

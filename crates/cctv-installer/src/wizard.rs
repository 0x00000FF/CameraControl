//! What the person has chosen so far, and the run that follows from it.
//! Choices survive a restart of the installer; passwords and keys do not.
use crate::{
    checks, compose, disks,
    host::{Host, Kind},
    paths::{self, Report, Use},
    problem::{Problem, problem},
    run::{Progress, Runner, State, now_ms},
    systemd, token,
};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};
use tokio::{process::Command, sync::Notify};
use zeroize::Zeroizing;

pub const OVERRIDE: &str = "compose.override.yaml";
const RECORD: &str = "deploy/local/install.json";

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Choices {
    pub licensed: bool,
    pub data_dir: Option<PathBuf>,
    pub database_dir: Option<PathBuf>,
    pub username: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Change {
    licensed: Option<bool>,
    data_dir: Option<PathBuf>,
    database_dir: Option<PathBuf>,
    username: Option<String>,
}

/// What the run was started with. Kept beside the generated files, so that an
/// installer that starts again knows an unfinished or a finished installation.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Record {
    pub installed: bool,
    pub data_dir: PathBuf,
    pub database_dir: PathBuf,
    pub username: String,
    pub uid: u32,
    pub gid: u32,
    pub api_port: u16,
    pub public_url: String,
    /// Directories mounted beside /srv, /mnt and /media.
    pub mounts: Vec<PathBuf>,
}

impl Record {
    pub fn read(host: &Host) -> Option<Self> {
        serde_json::from_str(&host.read_generated(RECORD)?).ok()
    }

    pub fn write(&self, host: &Host) -> Result<()> {
        host.write_generated(RECORD, &(serde_json::to_string_pretty(self)? + "\n"))
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum KeyState {
    #[default]
    None,
    /// Waiting to be stored by the person.
    Ready,
    Stored,
    /// Gone with a restart; the console can show it.
    Lost,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Saved {
    token: String,
    /// Hash and expiry in Unix milliseconds.
    sessions: Vec<(String, u64)>,
    choices: Choices,
    progress: Progress,
    recovery_key: KeyState,
}

#[derive(Default)]
struct Secrets {
    password: Option<Zeroizing<String>>,
    recovery_key: Option<Zeroizing<String>>,
}

pub struct Wizard {
    pub host: Host,
    pub runner: Runner,
    pub throttle: Mutex<token::Throttle>,
    saved: Mutex<Saved>,
    secrets: Mutex<Secrets>,
    file: PathBuf,
    over: Notify,
}

const SESSION: u64 = 12 * 3600 * 1000;
const PASSWORD: std::ops::RangeInclusive<usize> = 10..=256;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Wizard {
    /// Also returns the token when it was made just now, to be shown once.
    pub fn open(host: Host, dir: &Path) -> Result<(Arc<Self>, Option<String>)> {
        fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        let file = dir.join("state.json");
        let mut saved: Saved = fs::read(&file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        let mut fresh = None;
        if saved.token.is_empty() {
            let t = token::new_token()?;
            saved.token = token::hash(&token::normal(&t));
            fresh = Some(t);
        }
        if saved.recovery_key == KeyState::Ready {
            saved.recovery_key = KeyState::Lost;
        }
        // Left by an installer whose own state is gone.
        if saved.choices == Choices::default()
            && let Some(r) = Record::read(&host)
        {
            saved.choices.data_dir = Some(r.data_dir);
            saved.choices.database_dir = Some(r.database_dir);
            saved.choices.username = Some(r.username);
        }
        let runner = Runner::new(std::mem::take(&mut saved.progress));
        let w = Self {
            host,
            runner,
            throttle: Mutex::default(),
            saved: Mutex::new(saved),
            secrets: Mutex::default(),
            file,
            over: Notify::new(),
        };
        w.save()?;
        Ok((Arc::new(w), fresh))
    }

    fn save(&self) -> Result<()> {
        let mut s = lock(&self.saved);
        s.progress = self.runner.progress();
        let new = self.file.with_extension("new");
        let mut f = fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&new)?;
        f.write_all(&serde_json::to_vec(&*s)?)?;
        f.sync_all()?;
        fs::rename(&new, &self.file).context("saving the state")
    }

    fn save_or_say(&self) {
        if let Err(e) = self.save() {
            eprintln!("warning: {e:#}");
        }
    }

    pub fn sign_in(&self, typed: &str) -> Result<Option<String>> {
        {
            let mut s = lock(&self.saved);
            // Hashes are compared, so timing tells nothing about the token.
            if token::hash(&token::normal(typed)) != s.token {
                return Ok(None);
            }
            s.sessions.retain(|(_, until)| *until > now_ms());
            if s.sessions.len() >= 8 {
                s.sessions.remove(0);
            }
        }
        let session = token::new_session()?;
        lock(&self.saved).sessions.push((token::hash(&session), now_ms() + SESSION));
        self.save()?;
        Ok(Some(session))
    }

    pub fn is_signed_in(&self, session: &str) -> bool {
        let h = token::hash(session);
        lock(&self.saved).sessions.iter().any(|(s, until)| *s == h && *until > now_ms())
    }

    pub fn choices(&self) -> Choices {
        lock(&self.saved).choices.clone()
    }

    pub fn state(&self) -> Value {
        let (choices, key) = {
            let s = lock(&self.saved);
            (s.choices.clone(), s.recovery_key)
        };
        let suggested = paths::suggest(&self.host, &disks::volumes(&self.host.root));
        let needs_password = !self.runner.is_done("admin") && lock(&self.secrets).password.is_none();
        let record = Record::read(&self.host);
        json!({
            "version": env!("CARGO_PKG_VERSION"),
            "kind": self.host.kind,
            "host": {
                "name": self.host.name,
                "user": self.host.uid.map(|u| self.host.user_name(u)),
                "timezone": self.host.timezone,
                "repo": self.host.repo,
                "project": self.host.project,
            },
            "address": record.map_or_else(|| format!("http://localhost:{}", self.host.front.port()), |r| r.public_url),
            "choices": choices,
            "suggested": { "data_dir": suggested.0, "database_dir": suggested.1 },
            "progress": self.runner.progress(),
            "needs_password": needs_password,
            "recovery_key": key,
        })
    }

    /// Directories of a run that did not finish are ours to continue with.
    fn begun(&self) -> Option<Record> {
        Record::read(&self.host).filter(|r| !r.installed)
    }

    pub fn check(&self, used: Use, path: &Path) -> Result<Report, Problem> {
        let data = self.choices().data_dir;
        let other = if used == Use::Database { data.as_deref() } else { None };
        let mut r = paths::check(&self.host, used, path, other)?;
        if used == Use::Data && self.begun().is_some_and(|b| b.data_dir == r.path) {
            r.problems.retain(|p| p.code != "footage_found");
        }
        Ok(r)
    }

    fn accept(&self, used: Use, path: &Path) -> Result<PathBuf, Problem> {
        let r = self.check(used, path)?;
        r.problems.into_iter().next().map_or(Ok(r.path), Err)
    }

    pub fn change(&self, c: Change) -> Result<(), Problem> {
        if self.runner.progress().state == State::Running {
            return Err(problem("running", "the installation is running"));
        }
        let data = c.data_dir.map(|p| self.accept(Use::Data, &p)).transpose()?;
        if let Some(d) = data {
            let mut s = lock(&self.saved);
            // Judged again on its own step.
            s.choices.database_dir.take_if(|db| db.starts_with(&d) || d.starts_with(db));
            s.choices.data_dir = Some(d);
        }
        if let Some(p) = c.database_dir {
            let p = self.accept(Use::Database, &p)?;
            lock(&self.saved).choices.database_dir = Some(p);
        }
        if let Some(u) = c.username {
            let u = u.trim().to_owned();
            if u.is_empty() || u.chars().count() > 64 || u.chars().any(char::is_control) {
                return Err(problem("invalid_name", "the name needs 1 to 64 characters"));
            }
            lock(&self.saved).choices.username = Some(u);
        }
        if let Some(l) = c.licensed {
            lock(&self.saved).choices.licensed = l;
        }
        Ok(self.save()?)
    }

    fn plan(&self, origin: Option<&str>) -> Result<Record, Problem> {
        let c = self.choices();
        let missing = |step: &str| problem("incomplete", format!("{step} is not chosen yet")).with("step", step);
        if !c.licensed {
            return Err(problem("not_licensed", "the licence is not accepted"));
        }
        let data_dir = self.accept(Use::Data, &c.data_dir.ok_or_else(|| missing("data"))?)?;
        let database_dir = self.accept(Use::Database, &c.database_dir.ok_or_else(|| missing("database"))?)?;
        let username = c.username.ok_or_else(|| missing("admin"))?;
        let before = self.begun();
        let api_port = match &before {
            Some(b) => b.api_port,
            None => checks::free_port(self.host.api_port).ok_or_else(|| problem("port_in_use", "no free port"))?,
        };
        let mut mounts = before.map(|b| b.mounts).unwrap_or_default();
        mounts.retain(|m| self.host.inside(m).is_dir());
        if !compose::is_mounted(&data_dir) && !mounts.contains(&data_dir) {
            mounts.push(data_dir.clone());
        }
        // The name used now is the one to sign in under, if it can carry passkeys.
        let named = origin.filter(|o| o.starts_with("https://") && !o.contains("://["));
        let named =
            named.filter(|o| o.rsplit(['/', ':']).any(|h| h.contains(|c: char| c.is_ascii_alphabetic()) && h.contains('.')));
        let public_url = named.map_or_else(|| format!("http://localhost:{}", self.host.front.port()), str::to_owned);
        let (uid, gid) = (self.host.uid.unwrap_or(0), self.host.gid.unwrap_or(0));
        Ok(Record { installed: false, data_dir, database_dir, username, uid, gid, api_port, public_url, mounts })
    }

    pub fn run(self: &Arc<Self>, password: Option<Zeroizing<String>>, again: bool, origin: Option<&str>) -> Result<(), Problem> {
        if self.runner.progress().state == State::Running {
            return Err(problem("running", "the installation is running"));
        }
        let mut record = self.plan(origin)?;
        if let Some(p) = password {
            if !PASSWORD.contains(&p.chars().count()) {
                return Err(problem("weak_password", "the password needs at least 10 characters").with("min", *PASSWORD.start()));
            }
            lock(&self.secrets).password = Some(p);
        }
        let known = lock(&self.secrets).password.clone();
        match known {
            Some(p) => self.runner.hide(p),
            None if again && self.runner.is_done("admin") => {}
            None => return Err(problem("password_needed", "the password is needed")),
        }
        let ids: &[&str] = match self.host.kind {
            Kind::Compose => &compose::ACTIONS,
            Kind::Systemd => &systemd::ACTIONS,
        };
        if !self.runner.begin(ids, again) {
            return Err(problem("running", "the installation is running"));
        }
        let w = self.clone();
        tokio::spawn(async move {
            let ok = w.execute(ids, &mut record).await;
            if ok {
                lock(&w.secrets).password = None;
            }
            w.runner.finish(ok);
            w.save_or_say();
        });
        Ok(())
    }

    async fn execute(&self, ids: &[&str], record: &mut Record) -> bool {
        for id in ids {
            if self.runner.is_done(id) {
                continue;
            }
            self.runner.start(id);
            self.save_or_say();
            let mut result = match self.host.kind {
                Kind::Compose => compose::act(self, id, record).await,
                Kind::Systemd => systemd::act(self, id, record).await,
            };
            if result.is_ok() && ids.last() == Some(id) {
                // From here on this program refuses to start again.
                record.installed = true;
                result = match self.host.kind {
                    Kind::Compose => compose::generate(&self.host, record),
                    Kind::Systemd => record.write(&self.host),
                }
                .map_err(Problem::from);
            }
            let ok = result.is_ok();
            self.runner.end(id, result);
            self.save_or_say();
            if !ok {
                return false;
            }
        }
        true
    }

    /// Creates the administrator with the given command, which reads its
    /// orders from stdin.
    pub async fn provision(&self, id: &str, command: Command, r: &Record) -> Result<(), Problem> {
        let password = lock(&self.secrets).password.clone();
        let password = password.ok_or_else(|| problem("password_needed", "the password is needed"))?;
        #[derive(Serialize)]
        struct Order<'a> {
            username: &'a str,
            password: &'a str,
            data_dir: &'a Path,
        }
        let order = Order { username: &r.username, password: &password, data_dir: &r.data_dir };
        let order = Zeroizing::new(serde_json::to_vec(&order).context("writing JSON").map_err(Problem::from)?);
        match self.runner.ask(id, command, Some(order)).await {
            Ok(answer) => {
                if let Some(k) = answer["recovery_key"].as_str() {
                    let key = Zeroizing::new(k.to_owned());
                    self.runner.hide(key.clone());
                    lock(&self.secrets).recovery_key = Some(key);
                    lock(&self.saved).recovery_key = KeyState::Ready;
                }
            }
            // Created by an earlier attempt, or with an earlier database.
            Err(e) if e.code == "already_set_up" => {
                self.runner.note(id, problem("admin_kept", "an administrator exists and stays as it is"));
            }
            Err(e) => return Err(e),
        }
        lock(&self.secrets).password = None;
        Ok(())
    }

    pub fn recovery_key(&self) -> Option<Zeroizing<String>> {
        lock(&self.secrets).recovery_key.clone()
    }

    pub fn recovery_key_stored(&self) {
        lock(&self.secrets).recovery_key = None;
        lock(&self.saved).recovery_key = KeyState::Stored;
        self.save_or_say();
    }

    /// Ends the installer, if there is nothing left to do.
    pub fn close(&self) -> Result<(), Problem> {
        if self.runner.progress().state != State::Done {
            return Err(problem("not_finished", "the installation is not finished"));
        }
        self.over.notify_one();
        Ok(())
    }

    /// Resolves when the last page is left, or an hour after success.
    pub async fn finished(&self) {
        let mut changes = self.runner.follow();
        let late = async {
            while self.runner.progress().state != State::Done {
                if changes.changed().await.is_err() {
                    return;
                }
            }
            tokio::time::sleep(Duration::from_secs(3600)).await;
        };
        tokio::select! { () = self.over.notified() => {}, () = late => {} }
    }
}

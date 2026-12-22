//! What the person has chosen so far, and the run that follows from it.
//! Choices survive a restart of the installer; passwords and keys do not.
use crate::{
    checks, compose, disks,
    existing::{self, Source, Subject},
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
    /// Take over existing data instead of starting anew.
    pub existing: bool,
    pub source: Option<Source>,
    pub backup: Option<String>,
    /// Go on without the recovery key: what it protects is erased.
    pub drop_encrypted: bool,
    /// Give root's old files to the user the server runs as.
    pub change_owner: bool,
    /// Set a new password for the old administrator instead of using the old one.
    pub reset_password: bool,
    pub licensed: bool,
    pub data_dir: Option<PathBuf>,
    pub database_dir: Option<PathBuf>,
    pub username: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Change {
    existing: Option<bool>,
    source: Option<Source>,
    backup: Option<String>,
    drop_encrypted: Option<bool>,
    change_owner: Option<bool>,
    reset_password: Option<bool>,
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
    /// Set for a reinstallation.
    pub source: Option<Source>,
    pub backup: Option<String>,
    pub drop_encrypted: bool,
    pub change_owner: bool,
    pub reset_password: bool,
    /// The recovery key is needed to finish.
    pub needs_key: bool,
    /// A restore began; until it is done, the database may be half filled.
    pub restoring: bool,
    pub restored: bool,
    /// The administrator is set and, with old data, deletion is paused.
    /// Until then nothing may start the server, not even a reboot.
    pub settled: bool,
    pub uid: u32,
    pub gid: u32,
    pub api_port: u16,
    pub public_url: String,
    /// Directories mounted beside /srv, /mnt and /media.
    pub mounts: Vec<PathBuf>,
}

impl Record {
    pub fn read(host: &Host) -> Option<Self> {
        let text = match host.kind {
            Kind::Compose => host.read_generated(RECORD)?,
            Kind::Systemd => fs::read_to_string(systemd::record_file()).ok()?,
        };
        serde_json::from_str(&text).ok()
    }

    pub fn write(&self, host: &Host) -> Result<()> {
        let text = serde_json::to_string_pretty(self)? + "\n";
        match host.kind {
            Kind::Compose => host.write_generated(RECORD, &text),
            Kind::Systemd => {
                let new = systemd::record_file().with_extension("new");
                fs::write(&new, text)?;
                fs::File::open(&new)?.sync_all()?;
                fs::rename(&new, systemd::record_file()).context("writing the record")
            }
        }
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
    /// Typed in, and right for the inspected data.
    old_key: Option<Zeroizing<String>>,
}

pub struct Wizard {
    pub host: Host,
    pub runner: Runner,
    pub inspector: Runner,
    /// What was looked at last, and what is there if that succeeded.
    inspected: Mutex<Option<(Subject, Option<Value>)>>,
    pub throttle: Mutex<token::Throttle>,
    saved: Mutex<Saved>,
    secrets: Mutex<Secrets>,
    file: PathBuf,
    over: Notify,
}

/// Secrets that come with the start or a retry.
#[derive(Default)]
pub struct Given {
    pub password: Option<Zeroizing<String>>,
    pub recovery_key: Option<Zeroizing<String>>,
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
        let mut saved: Saved = fs::read(&file)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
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
            saved.choices.existing = r.source.is_some();
            saved.choices.source = r.source;
            saved.choices.backup = r.backup;
            saved.choices.drop_encrypted = r.drop_encrypted;
            saved.choices.change_owner = r.change_owner;
            saved.choices.reset_password = r.reset_password;
        }
        let runner = Runner::new(std::mem::take(&mut saved.progress));
        let w = Self {
            host,
            runner,
            inspector: Runner::new(Progress::default()),
            inspected: Mutex::default(),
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
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&new)?;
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
        lock(&self.saved)
            .sessions
            .push((token::hash(&session), now_ms() + SESSION));
        self.save()?;
        Ok(Some(session))
    }

    pub fn is_signed_in(&self, session: &str) -> bool {
        let h = token::hash(session);
        lock(&self.saved)
            .sessions
            .iter()
            .any(|(s, until)| *s == h && *until > now_ms())
    }

    pub fn choices(&self) -> Choices {
        lock(&self.saved).choices.clone()
    }

    /// The address to sign in at: the one in use now, if it can carry passkeys.
    fn address(&self, origin: Option<&str>) -> String {
        address(origin, self.host.front.port())
    }

    /// `origin` is that of the page asking.
    pub fn state(&self, origin: Option<&str>) -> Value {
        let (choices, key) = {
            let s = lock(&self.saved);
            (s.choices.clone(), s.recovery_key)
        };
        let mut suggested = paths::suggest(&self.host, &disks::volumes(&self.host.root));
        let mut old_databases = vec![];
        if choices.existing {
            let found = existing::search(&self.host, choices.data_dir.as_deref());
            suggested.0 = found.0.into_iter().next();
            old_databases = found.1;
        }
        let record = Record::read(&self.host);
        let settled = self.runner.is_done("admin");
        let secrets = lock(&self.secrets);
        let needs_password = !settled && secrets.password.is_none();
        let needs_key = !settled
            && secrets.old_key.is_none()
            && record.as_ref().is_some_and(|r| r.needs_key && !r.installed);
        drop(secrets);
        json!({
            "version": env!("CARGO_PKG_VERSION"),
            "kind": self.host.kind,
            "host": {
                "name": self.host.name,
                "user": match self.host.kind {
                    Kind::Compose => self.host.uid.map(|u| self.host.user_name(u)),
                    Kind::Systemd => Some(systemd::USER.to_owned()),
                },
                "timezone": self.host.timezone,
                "repo": self.host.repo,
                "project": self.host.project,
            },
            "address": match record {
                // What is in the configuration, once that is not chosen any more.
                Some(r) if settled => r.public_url,
                _ => self.address(origin),
            },
            "choices": choices,
            "suggested": { "data_dir": suggested.0, "database_dir": suggested.1, "old_databases": old_databases },
            "settled": settled,
            "needs_key": needs_key,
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
        let c = self.choices();
        let other = if used == Use::Database {
            c.data_dir.as_deref()
        } else {
            None
        };
        let reuse = c.existing.then(|| c.source.unwrap_or(Source::Footage));
        let mut r = paths::check(&self.host, used, path, other, reuse)?;
        if let Some(b) = self.begun() {
            if b.data_dir == r.path {
                r.problems.retain(|p| p.code != "footage_found");
            }
            if b.database_dir == r.path {
                r.problems.retain(|p| p.code != "database_there");
            }
        }
        Ok(r)
    }

    fn accept(&self, used: Use, path: &Path) -> Result<PathBuf, Problem> {
        let r = self.check(used, path)?;
        r.problems.into_iter().next().map_or(Ok(r.path), Err)
    }

    /// All of it or nothing.
    pub fn change(&self, c: Change) -> Result<(), Problem> {
        let before = self.choices();
        let result = self.apply(c);
        if result.is_err() {
            lock(&self.saved).choices = before;
        }
        result
    }

    fn apply(&self, c: Change) -> Result<(), Problem> {
        if self.runner.progress().state == State::Running {
            return Err(problem("running", "the installation is running"));
        }
        // From there on the database names the data directory and its owner.
        if self.runner.is_done("admin") {
            return Err(problem(
                "settled",
                "the administrator and the directories are set already",
            ));
        }
        {
            let mut s = lock(&self.saved);
            let now = &mut s.choices;
            if let Some(e) = c.existing.filter(|e| *e != now.existing) {
                *now = Choices {
                    existing: e,
                    licensed: now.licensed,
                    ..Default::default()
                };
            }
            if let Some(source) = c.source.filter(|x| Some(*x) != now.source) {
                (now.source, now.database_dir, now.backup, now.drop_encrypted) =
                    (Some(source), None, None, false);
            }
            if let Some(b) = c.backup {
                if b.contains('/') || b.starts_with('.') || b.chars().any(char::is_control) {
                    return Err(problem("invalid_path", "not the name of a backup"));
                }
                now.backup = Some(b);
            }
            now.drop_encrypted = c.drop_encrypted.unwrap_or(now.drop_encrypted);
            now.change_owner = c.change_owner.unwrap_or(now.change_owner);
            now.reset_password = c.reset_password.unwrap_or(now.reset_password);
        }
        let data = c.data_dir.map(|p| self.accept(Use::Data, &p)).transpose()?;
        if let Some(d) = data {
            let mut s = lock(&self.saved);
            // Judged again on its own step.
            s.choices
                .database_dir
                .take_if(|db| db.starts_with(&d) || d.starts_with(db));
            if s.choices.data_dir.as_ref() != Some(&d) {
                (s.choices.source, s.choices.backup) = (None, None);
            }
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

    fn subject(&self) -> Result<Subject, Problem> {
        let c = self.choices();
        let missing = |what| problem("incomplete", format!("the {what} is not chosen yet"));
        // Before a source is chosen, a look at the files tells which there are.
        let (data_dir, source) = (
            c.data_dir.ok_or_else(|| missing("data directory"))?,
            c.source.unwrap_or(Source::Footage),
        );
        match source {
            Source::Database if c.database_dir.is_none() => {
                return Err(missing("database directory"));
            }
            Source::Backup if c.backup.is_none() => return Err(missing("backup")),
            _ => {}
        }
        let database_dir = c.database_dir.filter(|_| source == Source::Database);
        Ok(Subject {
            data_dir,
            source,
            database_dir,
            backup: c.backup.filter(|_| source == Source::Backup),
        })
    }

    /// Looks into the chosen source, and checks a recovery key against it.
    pub fn inspect(self: &Arc<Self>, key: Option<Zeroizing<String>>) -> Result<(), Problem> {
        let subject = self.subject()?;
        if self.runner.progress().state == State::Running
            || !self.inspector.begin(existing::steps(self.host.kind), true)
        {
            return Err(problem("running", "already at work"));
        }
        if let Some(k) = &key {
            self.inspector.hide(k.clone());
        }
        *lock(&self.inspected) = Some((subject.clone(), None));
        lock(&self.secrets).old_key = None;
        let w = self.clone();
        tokio::spawn(async move {
            let result = existing::inspect(&w.host, &w.inspector, &subject, key.clone()).await;
            let ok = result.is_ok();
            if let Ok(found) = result {
                if found["database"]["recovery_key_ok"] == true {
                    lock(&w.secrets).old_key = key;
                }
                *lock(&w.inspected) = Some((subject, Some(found)));
            }
            w.inspector.finish(ok);
        });
        Ok(())
    }

    /// Progress of the inspection, and its result if it fits what is chosen.
    pub fn inspection(&self) -> Value {
        let subject = self.subject().ok();
        let looked = lock(&self.inspected)
            .clone()
            .filter(|(s, _)| Some(s) == subject.as_ref());
        let (current, found) = (looked.is_some(), looked.and_then(|(_, v)| v));
        let last = self.inspector.log_after(0).pop().map(|l| l.text);
        json!({ "progress": self.inspector.progress(), "last": last, "current": current, "found": found, "key_ok": lock(&self.secrets).old_key.is_some() })
    }

    /// What must be true before existing data is touched.
    fn reusable(&self, c: &Choices) -> Result<bool, Problem> {
        if c.source.is_none() {
            return Err(
                problem("incomplete", "the source of the database is not chosen yet")
                    .with("step", "database"),
            );
        }
        let subject = self.subject()?;
        let looked = lock(&self.inspected).clone().filter(|(s, _)| *s == subject);
        let found = looked
            .and_then(|(_, v)| v)
            .ok_or_else(|| problem("not_inspected", "the source is not inspected yet"))?;
        if subject.source == Source::Footage {
            return Ok(false);
        }
        let db = &found["database"];
        if !db.is_object() && subject.source == Source::Database {
            return Err(problem("database_empty", "the database is empty"));
        }
        if !db.is_object() {
            return Err(problem(
                "database_damaged",
                "the source holds no usable database",
            ));
        }
        if db["newer"] == true {
            return Err(problem(
                "database_newer",
                "made by a newer version of this program",
            ));
        }
        let encrypted = db["encrypted"] == true;
        if encrypted && !c.drop_encrypted && lock(&self.secrets).old_key.is_none() {
            return Err(problem("key_needed", "the recovery key is needed"));
        }
        Ok(encrypted && !c.drop_encrypted)
    }

    fn plan(&self, origin: Option<&str>, again: bool) -> Result<Record, Problem> {
        let c = self.choices();
        let missing = |step: &str| {
            problem("incomplete", format!("{step} is not chosen yet")).with("step", step)
        };
        if !c.licensed {
            return Err(problem("not_licensed", "the licence is not accepted"));
        }
        let before = self.begun();
        let needs_key = match &before {
            _ if !c.existing => false,
            Some(b) if again => b.needs_key,
            _ => self.reusable(&c)?,
        };
        let data = self.check(
            Use::Data,
            c.data_dir.as_deref().ok_or_else(|| missing("data"))?,
        )?;
        if let Some(p) = data.problems.into_iter().next() {
            return Err(p);
        }
        let data_dir = data.path;
        let database_dir = self.accept(
            Use::Database,
            c.database_dir
                .as_deref()
                .ok_or_else(|| missing("database"))?,
        )?;
        let username = c.username.ok_or_else(|| missing("admin"))?;
        let api_port = match &before {
            Some(b) => b.api_port,
            None => checks::free_port(self.host.api_port)
                .ok_or_else(|| problem("port_in_use", "no free port"))?,
        };
        // Only the directory this very run began to fill may be emptied.
        let same = before.as_ref().filter(|b| b.database_dir == database_dir);
        let (mut restoring, mut restored) =
            same.map_or((false, false), |b| (b.restoring, b.restored));
        if restored && same.is_some_and(|b| b.source != c.source || b.backup != c.backup) {
            // It holds another backup than the one wanted now.
            (restoring, restored) = (true, false);
        }
        let kept_url = before
            .as_ref()
            .filter(|_| again)
            .map(|b| b.public_url.clone());
        let mut mounts = before.map(|b| b.mounts).unwrap_or_default();
        mounts.retain(|m| self.host.inside(m).is_dir());
        if self.host.kind == Kind::Compose
            && !compose::is_mounted(&data_dir)
            && !mounts.contains(&data_dir)
        {
            mounts.push(data_dir.clone());
        }
        // A retry may come from another address than the configuration has.
        let public_url = kept_url.unwrap_or_else(|| self.address(origin));
        let mut user = (self.host.uid.unwrap_or(0), self.host.gid.unwrap_or(0));
        if c.existing {
            match data.owner {
                Some(_) => user = existing::owner(&self.host, &data_dir).unwrap_or(user),
                None if c.change_owner => {}
                None => {
                    return Err(problem(
                        "change_owner",
                        "the owner of the old files must change",
                    ));
                }
            }
        }
        Ok(Record {
            installed: false,
            data_dir,
            database_dir,
            username,
            source: c.source.filter(|_| c.existing),
            backup: c.backup,
            drop_encrypted: c.drop_encrypted,
            change_owner: c.existing && data.owner.is_none(),
            reset_password: c.reset_password,
            needs_key,
            restoring,
            restored,
            settled: self.runner.is_done("admin"),
            uid: user.0,
            gid: user.1,
            api_port,
            public_url,
            mounts,
        })
    }

    pub fn run(
        self: &Arc<Self>,
        given: Given,
        again: bool,
        origin: Option<&str>,
    ) -> Result<(), Problem> {
        if self.runner.progress().state == State::Running
            || self.inspector.progress().state == State::Running
        {
            return Err(problem("running", "the installation is running"));
        }
        let mut record = self.plan(origin, again)?;
        if let Some(k) = given.recovery_key {
            // Judged by cctv-server when it is used.
            lock(&self.secrets).old_key = Some(k);
        }
        let old_key = lock(&self.secrets).old_key.clone();
        match old_key {
            Some(k) => self.runner.hide(k),
            None if record.needs_key && !self.runner.is_done("admin") => {
                return Err(problem("key_needed", "the recovery key is needed"));
            }
            None => {}
        }
        if let Some(p) = given.password {
            // An old password is right or wrong, never too short.
            let old = matches!(record.source, Some(Source::Database | Source::Backup))
                && !record.reset_password;
            if !old && !PASSWORD.contains(&p.chars().count()) {
                return Err(
                    problem("weak_password", "the password needs at least 10 characters")
                        .with("min", *PASSWORD.start()),
                );
            }
            lock(&self.secrets).password = Some(p);
        }
        let known = lock(&self.secrets).password.clone();
        match known {
            Some(p) => self.runner.hide(p),
            None if again && self.runner.is_done("admin") => {}
            None => return Err(problem("password_needed", "the password is needed")),
        }
        let mut ids = match self.host.kind {
            Kind::Compose => compose::ACTIONS.to_vec(),
            Kind::Systemd => systemd::ACTIONS.to_vec(),
        };
        if record.source == Some(Source::Backup) {
            ids.insert(
                ids.iter().position(|i| *i == "admin").unwrap_or(0),
                "restore",
            );
        }
        if !self.runner.begin(&ids, again) {
            return Err(problem("running", "the installation is running"));
        }
        let w = self.clone();
        tokio::spawn(async move {
            let ok = w.execute(&ids, &mut record).await;
            if ok {
                let mut s = lock(&w.secrets);
                (s.password, s.old_key) = (None, None);
            }
            w.runner.finish(ok);
            w.save_or_say();
        });
        Ok(())
    }

    async fn execute(&self, ids: &[&str], record: &mut Record) -> bool {
        if self.host.kind == Kind::Systemd
            && let Err(e) = record.write(&self.host)
        {
            eprintln!("warning: {e:#}");
        }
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
            if result.is_ok() && *id == "admin" {
                record.settled = true;
            }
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

    /// Fills the new database from the chosen backup. `file` makes the command
    /// for it; `empty` makes a half-filled database new again.
    pub async fn restore(
        &self,
        id: &str,
        r: &Record,
        empty: Command,
        file: impl Fn(&str) -> Command,
    ) -> Result<(), Problem> {
        if r.restored {
            return Ok(());
        }
        if r.restoring {
            self.runner.command(id, empty).await?;
        }
        let mut r = r.clone();
        r.restoring = true;
        r.write(&self.host)?;
        let backup = r
            .data_dir
            .join("backup")
            .join(r.backup.as_deref().unwrap_or_default());
        self.runner
            .ask(id, file(&backup.to_string_lossy()), None)
            .await?;
        (r.restoring, r.restored) = (false, true);
        Ok(r.write(&self.host)?)
    }

    /// Which subcommand of cctv-server sets up the administrator.
    pub fn admin_command(r: &Record) -> &'static str {
        if matches!(r.source, Some(Source::Database | Source::Backup)) {
            "adopt"
        } else {
            "provision"
        }
    }

    /// Creates or takes over the administrator with the given command, which
    /// reads its orders from stdin.
    pub async fn provision(&self, id: &str, command: Command, r: &Record) -> Result<(), Problem> {
        let password = lock(&self.secrets).password.clone();
        let password =
            password.ok_or_else(|| problem("password_needed", "the password is needed"))?;
        #[derive(Serialize)]
        struct Admin<'a> {
            username: &'a str,
            password: &'a str,
            #[serde(skip_serializing_if = "Option::is_none")]
            reset: Option<bool>,
        }
        #[derive(Serialize)]
        #[serde(untagged)]
        enum Order<'a> {
            Provision {
                #[serde(flatten)]
                admin: Admin<'a>,
                data_dir: &'a Path,
            },
            Adopt {
                data_dir: &'a Path,
                #[serde(skip_serializing_if = "Option::is_none")]
                recovery_key: Option<&'a str>,
                #[serde(skip_serializing_if = "std::ops::Not::not")]
                drop_encrypted: bool,
                administrator: Admin<'a>,
            },
        }
        let old_key = lock(&self.secrets).old_key.clone();
        let adopt = Self::admin_command(r) == "adopt";
        let admin = Admin {
            username: &r.username,
            password: &password,
            reset: adopt.then_some(r.reset_password),
        };
        let order = if adopt {
            Order::Adopt {
                data_dir: &r.data_dir,
                recovery_key: old_key.as_ref().map(|k| k.as_str()),
                drop_encrypted: r.drop_encrypted,
                administrator: admin,
            }
        } else {
            Order::Provision {
                admin,
                data_dir: &r.data_dir,
            }
        };
        let order = Zeroizing::new(
            serde_json::to_vec(&order)
                .context("writing JSON")
                .map_err(Problem::from)?,
        );
        match self.runner.ask(id, command, Some(order)).await {
            Ok(answer) => {
                if let Some(n) = answer["damaged"].as_u64().filter(|n| *n > 0) {
                    self.runner.note(
                        id,
                        problem("values_damaged", "some protected values do not decrypt")
                            .with("count", n),
                    );
                }
                if answer["unfit"].as_object().is_some_and(|u| !u.is_empty()) {
                    self.runner.note(
                        id,
                        problem(
                            "settings_unfit",
                            "camera or encoder settings do not fit this host",
                        ),
                    );
                }
                if let Some(k) = answer["recovery_key"].as_str() {
                    let key = Zeroizing::new(k.to_owned());
                    self.runner.hide(key.clone());
                    lock(&self.secrets).recovery_key = Some(key);
                    lock(&self.saved).recovery_key = KeyState::Ready;
                }
            }
            // Created by an earlier attempt, or with an earlier database.
            Err(e) if e.code == "already_set_up" => {
                self.runner.note(
                    id,
                    problem("admin_kept", "an administrator exists and stays as it is"),
                );
            }
            Err(e) => {
                // Asked for again at the next attempt.
                let mut s = lock(&self.secrets);
                match e.code.as_str() {
                    "invalid_credentials" | "weak_password" => s.password = None,
                    "recovery_key_wrong" | "recovery_key_required" | "recovery_key_invalid" => {
                        s.old_key = None
                    }
                    _ => {}
                }
                return Err(e);
            }
        }
        let mut s = lock(&self.secrets);
        (s.password, s.old_key) = (None, None);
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

fn address(origin: Option<&str>, port: u16) -> String {
    let is_name = |o: &&str| {
        let name = o
            .strip_prefix("https://")
            .and_then(|h| h.split(':').next())
            .unwrap_or("");
        name.contains('.') && name.parse::<std::net::IpAddr>().is_err() && !name.starts_with('[')
    };
    origin
        .filter(is_name)
        .map_or_else(|| format!("http://localhost:{port}"), str::to_owned)
}

#[cfg(test)]
mod tests {
    #[test]
    fn address() {
        let a = |o| super::address(o, 8000);
        assert_eq!(
            a(Some("https://cctv.tail1.ts.net")),
            "https://cctv.tail1.ts.net"
        );
        for o in [
            None,
            Some("http://cctv.tail1.ts.net"),
            Some("https://192.168.0.4"),
            Some("https://[::1]:8443"),
            Some("https://localhost"),
        ] {
            assert_eq!(a(o), "http://localhost:8000", "{o:?}");
        }
    }
}

//! The installation as a list of actions, each safe to repeat, with progress
//! for the pages to follow.
use crate::problem::{Problem, problem};
use serde::{Deserialize, Serialize};
use std::{
    collections::VecDeque,
    process::Stdio,
    sync::{Mutex, MutexGuard},
    time::{SystemTime, UNIX_EPOCH},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader},
    process::Command,
    sync::watch,
};
use zeroize::Zeroizing;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    #[default]
    Waiting,
    Running,
    Failed,
    Done,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Action {
    pub id: String,
    pub state: State,
    /// Unix milliseconds.
    pub started: Option<u64>,
    pub ended: Option<u64>,
    pub error: Option<Problem>,
    /// Things worth knowing that are no failure.
    pub notes: Vec<Problem>,
}

/// What survives a restart of this program.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Progress {
    pub state: State,
    pub actions: Vec<Action>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Line {
    pub seq: u64,
    pub action: String,
    pub text: String,
}

#[derive(Default)]
struct Inner {
    progress: Progress,
    log: VecDeque<Line>,
    seq: u64,
    secrets: Vec<Zeroizing<String>>,
}

pub struct Runner {
    inner: Mutex<Inner>,
    changed: watch::Sender<u64>,
}

const LINES: usize = 2000;

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// Output for a person: no colours or cursor movements, the last state of a
/// line that overwrites itself.
fn clean(raw: &str) -> String {
    let mut out = String::new();
    let mut chars = raw
        .rsplit('\r')
        .find(|s| !s.trim().is_empty())
        .unwrap_or("")
        .chars()
        .peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            if chars.next_if_eq(&'[').is_some() {
                while chars.next().is_some_and(|c| !c.is_ascii_alphabetic()) {}
            }
        } else if c == '\t' {
            out.push(' ');
        } else if !c.is_control() {
            out.push(c);
        }
    }
    out.chars().take(1000).collect()
}

impl Runner {
    /// Continues from what was saved. An action cut off by a restart failed.
    pub fn new(mut saved: Progress) -> Self {
        if saved.state == State::Running {
            saved.state = State::Failed;
            for a in saved
                .actions
                .iter_mut()
                .filter(|a| a.state == State::Running)
            {
                (a.state, a.ended) = (State::Failed, Some(now_ms()));
                a.error = Some(problem("interrupted", "the installer was restarted"));
            }
        }
        let inner = Inner {
            progress: saved,
            ..Default::default()
        };
        Self {
            inner: Mutex::new(inner),
            changed: watch::Sender::new(0),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn touch(&self) {
        self.changed.send_modify(|n| *n += 1);
    }

    pub fn follow(&self) -> watch::Receiver<u64> {
        self.changed.subscribe()
    }

    pub fn progress(&self) -> Progress {
        self.lock().progress.clone()
    }

    pub fn log_after(&self, seq: u64) -> Vec<Line> {
        self.lock()
            .log
            .iter()
            .filter(|l| l.seq > seq)
            .cloned()
            .collect()
    }

    /// Starts over with these actions, or with those left when they are the
    /// same. False while running.
    pub fn begin(&self, ids: &[&str], again: bool) -> bool {
        let mut i = self.lock();
        if i.progress.state == State::Running {
            return false;
        }
        let same = i
            .progress
            .actions
            .iter()
            .map(|a| a.id.as_str())
            .eq(ids.iter().copied());
        if !(again && same) {
            i.progress.actions = ids
                .iter()
                .map(|id| Action {
                    id: id.to_string(),
                    ..Default::default()
                })
                .collect();
            i.log.clear();
        }
        i.progress.state = State::Running;
        drop(i);
        self.touch();
        true
    }

    /// Never shown in the log, whatever a command prints.
    pub fn hide(&self, secret: Zeroizing<String>) {
        self.lock().secrets.push(secret);
    }

    fn edit(&self, id: &str, f: impl FnOnce(&mut Action)) {
        if let Some(a) = self.lock().progress.actions.iter_mut().find(|a| a.id == id) {
            f(a);
        }
        self.touch();
    }

    pub fn is_done(&self, id: &str) -> bool {
        self.lock()
            .progress
            .actions
            .iter()
            .any(|a| a.id == id && a.state == State::Done)
    }

    pub fn start(&self, id: &str) {
        self.edit(id, |a| {
            *a = Action {
                id: a.id.clone(),
                state: State::Running,
                started: Some(now_ms()),
                ..Default::default()
            }
        });
    }

    pub fn end(&self, id: &str, result: Result<(), Problem>) {
        if let Err(e) = &result {
            self.log(id, &format!("error: {e}"));
        }
        self.edit(id, |a| {
            a.ended = Some(now_ms());
            a.state = if result.is_ok() {
                State::Done
            } else {
                State::Failed
            };
            a.error = result.err();
        });
    }

    pub fn note(&self, id: &str, p: Problem) {
        self.edit(id, |a| a.notes.push(p));
    }

    pub fn finish(&self, ok: bool) {
        let mut i = self.lock();
        i.progress.state = if ok { State::Done } else { State::Failed };
        i.secrets.clear();
        drop(i);
        self.touch();
    }

    pub fn log(&self, id: &str, raw: &str) {
        let mut text = clean(raw);
        if text.trim().is_empty() {
            return;
        }
        let mut i = self.lock();
        for s in i.secrets.iter().filter(|s| !s.is_empty()) {
            text = text.replace(s.as_str(), "***");
        }
        i.seq += 1;
        let line = Line {
            seq: i.seq,
            action: id.into(),
            text,
        };
        i.log.push_back(line);
        if i.log.len() > LINES {
            i.log.pop_front();
        }
        drop(i);
        self.touch();
    }

    async fn lines(&self, id: &str, from: impl AsyncRead + Unpin) -> Vec<String> {
        let (mut r, mut raw, mut tail) = (BufReader::new(from), vec![], VecDeque::new());
        while r.read_until(b'\n', &mut raw).await.is_ok_and(|n| n > 0) {
            let line = String::from_utf8_lossy(&raw);
            self.log(id, line.trim_end_matches('\n'));
            tail.push_back(clean(&line));
            if tail.len() > 60 {
                tail.pop_front();
            }
            raw.clear();
        }
        tail.into()
    }

    /// Runs a command and shows its output. The error names the likely cause.
    pub async fn command(&self, id: &str, mut c: Command) -> Result<(), Problem> {
        let name = c.as_std().get_program().to_string_lossy().into_owned();
        c.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let mut child = c.spawn().map_err(|e| {
            problem("command_failed", format!("{name}: {e}")).with("command", name.as_str())
        })?;
        let (out, err) = (
            child.stdout.take().expect("piped"),
            child.stderr.take().expect("piped"),
        );
        let (mut tail, more) = tokio::join!(self.lines(id, out), self.lines(id, err));
        tail.extend(more);
        let status = child
            .wait()
            .await
            .map_err(|e| problem("command_failed", format!("{name}: {e}")))?;
        if status.success() {
            Ok(())
        } else {
            Err(cause(&name, &tail))
        }
    }

    /// Runs a command that takes JSON on stdin and answers with one JSON
    /// object. The answer may hold secrets and is not logged.
    pub async fn ask(
        &self,
        id: &str,
        mut c: Command,
        input: Option<Zeroizing<Vec<u8>>>,
    ) -> Result<serde_json::Value, Problem> {
        let name = c.as_std().get_program().to_string_lossy().into_owned();
        c.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let failed = |e: std::io::Error| {
            problem("command_failed", format!("{name}: {e}")).with("command", name.as_str())
        };
        let mut child = c.spawn().map_err(failed)?;
        let (mut stdin, stdout) = (
            child.stdin.take().expect("piped"),
            child.stdout.take().expect("piped"),
        );
        let stderr = child.stderr.take().expect("piped");
        let write = async {
            // A command that fails early closes stdin; its answer says why.
            let _ = stdin
                .write_all(input.as_ref().map_or(&[][..], |i| i.as_slice()))
                .await;
            drop(stdin);
        };
        let mut answer = Zeroizing::new(Vec::with_capacity(1 << 16));
        let mut limited = stdout.take(1 << 24);
        let read = limited.read_to_end(&mut answer);
        let ((), read, tail) = tokio::join!(write, read, self.lines(id, stderr));
        read.map_err(failed)?;
        let status = child.wait().await.map_err(failed)?;
        let json = serde_json::from_slice::<serde_json::Value>(&answer).ok();
        if let Some(e) = json.as_ref().and_then(|j| j.get("error")) {
            // The field at fault says more than "invalid settings".
            let e = e["fields"]
                .as_object()
                .and_then(|f| f.values().next())
                .unwrap_or(e);
            return Err(serde_json::from_value(e.clone())
                .unwrap_or_else(|_| problem("command_failed", "unreadable error")));
        }
        match json {
            Some(j) if status.success() => Ok(j),
            _ => Err(cause(&name, &tail)),
        }
    }
}

/// A code for failures people can do something about.
fn cause(name: &str, tail: &[String]) -> Problem {
    let has = |any: &[&str]| {
        tail.iter()
            .rev()
            .find(|l| any.iter().any(|w| l.to_lowercase().contains(w)))
    };
    let known: [(&str, &[&str]); 5] = [
        (
            "disk_full",
            &["no space left on device", "disk quota exceeded"],
        ),
        (
            "docker_unreachable",
            &[
                "cannot connect to the docker daemon",
                "docker.sock: connect",
            ],
        ),
        (
            "port_in_use",
            &["address already in use", "port is already allocated"],
        ),
        (
            "network",
            &[
                "temporary failure in name resolution",
                "could not resolve",
                "no such host",
                "tls handshake timeout",
                "i/o timeout",
                "network is unreachable",
                "failed to resolve source metadata",
                "temporary failure resolving",
                "enotfound",
                "eai_again",
                "toomanyrequests",
                "connection timed out",
            ],
        ),
        ("mount_missing", &["bind source path does not exist"]),
    ];
    let last = tail
        .iter()
        .rev()
        .find(|l| !l.trim().is_empty())
        .cloned()
        .unwrap_or_else(|| "failed without a message".into());
    for (code, words) in known {
        if let Some(l) = has(words) {
            return problem(code, l.clone());
        }
    }
    problem("command_failed", last.clone())
        .with("command", name)
        .with("detail", last)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleans() {
        assert_eq!(clean("\u{1b}[31mred\u{1b}[0m x\ty"), "red x y");
        assert_eq!(clean("10%\r20%\r"), "20%");
    }

    #[test]
    fn interrupted() {
        let a = |id: &str, state| Action {
            id: id.into(),
            state,
            ..Default::default()
        };
        let r = Runner::new(Progress {
            state: State::Running,
            actions: vec![
                a("a", State::Done),
                a("b", State::Running),
                a("c", State::Waiting),
            ],
        });
        let p = r.progress();
        assert_eq!(
            (p.state, p.actions[1].state),
            (State::Failed, State::Failed)
        );
        assert_eq!(p.actions[1].error.as_ref().unwrap().code, "interrupted");
        assert!(r.begin(&["a", "b", "c"], true));
        assert!(r.is_done("a") && !r.begin(&["a"], true));
    }

    #[tokio::test]
    async fn commands() {
        let r = Runner::new(Progress::default());
        r.begin(&["x"], false);
        r.hide(Zeroizing::new("hunter2hunter2".into()));
        let sh = |s: &str| {
            let mut c = Command::new("sh");
            c.args(["-c", s]);
            c
        };
        r.command("x", sh("echo out; echo err hunter2hunter2 >&2"))
            .await
            .unwrap();
        let log: Vec<_> = r.log_after(0).into_iter().map(|l| l.text).collect();
        assert!(log.contains(&"out".into()) && log.contains(&"err ***".into()));
        assert_eq!(
            r.command("x", sh("echo write: No space left on device; exit 1"))
                .await
                .unwrap_err()
                .code,
            "disk_full"
        );
        assert_eq!(
            r.command("x", sh("echo odd >&2; exit 3"))
                .await
                .unwrap_err()
                .message,
            "odd"
        );
        let seen = r.log_after(0).len();
        let input = Some(Zeroizing::new(b"{\"a\":1}".to_vec()));
        assert_eq!(r.ask("x", sh("cat"), input).await.unwrap()["a"], 1);
        let e = r
            .ask(
                "x",
                sh("echo '{\"error\":{\"code\":\"already_set_up\",\"message\":\"m\"}}'; exit 1"),
                None,
            )
            .await
            .unwrap_err();
        assert_eq!(e.code, "already_set_up");
        assert_eq!(r.log_after(0).len(), seen, "answers are not logged");
    }
}

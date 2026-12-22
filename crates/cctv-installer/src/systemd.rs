//! The systemd installation; deploy/systemd/install.sh does the work.
use crate::{
    checks::Check,
    host::Host,
    problem::{Problem, problem},
    wizard::{Record, Wizard},
};

pub const ACTIONS: [&str; 6] = ["directories", "database", "config", "admin", "server", "health"];

pub async fn checks(_: &Host) -> Vec<Check> {
    vec![]
}

pub async fn act(_: &Wizard, id: &str, _: &Record) -> Result<(), Problem> {
    Err(problem("internal", format!("no action {id}")))
}

pub async fn remove_self() -> anyhow::Result<()> {
    Ok(())
}

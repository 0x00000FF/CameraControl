//! `cctv-server provision`: the first administrator and the storage
//! directory, for the installer. Works beside a running server, which picks
//! the settings up within seconds.
use crate::{
    api::session::check_new_password,
    auth::password,
    error::{ApiError, Fields, Problem, codes},
    run::devices::Devices,
    util, validate,
};
use cctv_core::config::BootConfig;
use cctv_store::{Error, NewAudit, Store};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{path::PathBuf, time::{Duration, Instant}};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    username: String,
    password: String,
    data_dir: PathBuf,
}

/// `error` as in the API, and the exit code.
pub type Failure = (Value, i32);

pub const FAILED: i32 = 1;
pub const ALREADY_SET_UP: i32 = 3;

pub fn failure(p: &Problem) -> Failure {
    (json!({ "error": p }), if p.code == codes::ALREADY_SET_UP.code { ALREADY_SET_UP } else { FAILED })
}

fn from_api(e: ApiError) -> Failure {
    failure(e.problem())
}

/// Opens the store, giving a database that is starting half a minute.
pub async fn open(boot: &BootConfig) -> Result<Store, ApiError> {
    let store = Store::open(boot).map_err(|e| ApiError::detail(codes::INVALID_CONFIG, e))?;
    let began = Instant::now();
    loop {
        match store.init().await {
            Ok(()) => return Ok(store),
            Err(Error::Unavailable(_)) if began.elapsed() < Duration::from_secs(30) => {
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
            Err(Error::Internal(e)) => return Err(ApiError::detail(codes::DATABASE_UNUSABLE, e)),
            Err(e) => return Err(e.into()),
        }
    }
}

pub async fn run(boot: &BootConfig, devices: &dyn Devices, input: &str) -> Result<Value, Failure> {
    // The parser's message may quote the input, password included.
    let i: Input = serde_json::from_str(input)
        .map_err(|e| from_api(ApiError::invalid(format!("the input, line {} column {}", e.line(), e.column()))))?;
    let username = util::name(&i.username, "username", 64).map_err(from_api)?;
    check_new_password(&i.password).map_err(from_api)?;
    let store = open(boot).await.map_err(from_api)?;
    if store.has_users().await.map_err(|e| from_api(e.into()))? {
        return Err(failure(&Problem::new(codes::ALREADY_SET_UP)));
    }
    let done = async {
        let (old, version) = store.settings().await?;
        let mut new = old.clone();
        new.storage.data_dir = Some(i.data_dir.clone());
        validate::fit_free_space(store.roots(), &mut new);
        let bad = validate::settings(devices, store.roots(), &old, &new);
        if !bad.is_empty() {
            return Err(ApiError::fields(bad));
        }
        store.use_directory(&i.data_dir).await.map_err(|e| {
            let p = ApiError::from(e).into_problem();
            ApiError::fields(Fields::from([("storage.data_dir".to_owned(), p)]))
        })?;
        if old != new {
            let detail = validate::changes(&old, &new).to_string();
            let audit = NewAudit { username: Some(username.clone()), action: "settings_update", detail, ip: None };
            store.save_settings(version, &new, audit).await?;
        }
        // Last: once it exists, everything is done.
        let hash = password::hash(i.password).await;
        store.create_first_user(&username, &hash).await?;
        store.audit(NewAudit { username: Some(username.clone()), action: "setup", detail: "installer".into(), ip: None }).await?;
        Ok(())
    };
    let done: Result<(), ApiError> = done.await;
    store.close().await;
    done.map_err(|e| {
        let (mut v, code) = failure(e.problem());
        if let Some(f) = e.field_problems() {
            v["error"]["fields"] = json!(f);
        }
        (v, code)
    })?;
    Ok(json!({"status": "ok", "username": username, "data_dir": i.data_dir}))
}

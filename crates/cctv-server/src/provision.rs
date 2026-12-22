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
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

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
    (
        json!({ "error": p }),
        if p.code == codes::ALREADY_SET_UP.code {
            ALREADY_SET_UP
        } else {
            FAILED
        },
    )
}

pub fn from_api(e: ApiError) -> Failure {
    let (mut v, code) = failure(e.problem());
    if let Some(f) = e.field_problems() {
        v["error"]["fields"] = json!(f);
    }
    (v, code)
}

/// The parser's own message may quote the input, secrets included.
pub fn bad_input(e: serde_json::Error) -> Failure {
    from_api(ApiError::invalid(format!(
        "the input, line {} column {}",
        e.line(),
        e.column()
    )))
}

pub fn from_store(e: Error) -> ApiError {
    match e {
        Error::Internal(e) if e.downcast_ref::<cctv_store::PathError>().is_none() => {
            ApiError::detail(codes::DATABASE_UNUSABLE, e)
        }
        e => e.into(),
    }
}

/// Gives a database that is starting half a minute.
pub async fn wait<T, F: Future<Output = cctv_store::Result<T>>>(
    mut f: impl FnMut() -> F,
) -> Result<T, ApiError> {
    let began = Instant::now();
    loop {
        match f().await {
            Err(Error::Unavailable(_)) if began.elapsed() < Duration::from_secs(30) => {
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
            r => return r.map_err(from_store),
        }
    }
}

pub async fn open(boot: &BootConfig) -> Result<Store, ApiError> {
    let store = Store::open(boot).map_err(|e| ApiError::detail(codes::INVALID_CONFIG, e))?;
    wait(|| store.init()).await?;
    Ok(store)
}

pub async fn run(boot: &BootConfig, devices: &dyn Devices, input: &str) -> Result<Value, Failure> {
    let i: Input = serde_json::from_str(input).map_err(bad_input)?;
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
            let audit = NewAudit {
                username: Some(username.clone()),
                action: "settings_update",
                detail,
                ip: None,
            };
            store.save_settings(version, &new, audit).await?;
        }
        // Footage of a lost database. The pause came with the directory.
        if store.hold().await?.is_some() {
            store.reconcile_recordings().await?;
        }
        // Last: once it exists, everything is done.
        let hash = password::hash(i.password).await;
        store.create_first_user(&username, &hash).await?;
        store
            .audit(NewAudit {
                username: Some(username.clone()),
                action: "setup",
                detail: "installer".into(),
                ip: None,
            })
            .await?;
        Ok(json!({
            "status": "ok",
            "username": username,
            "data_dir": i.data_dir,
            "recovery_key": *store.recovery_key().await?.text(),
        }))
    };
    let done: Result<Value, ApiError> = done.await;
    store.close().await;
    done.map_err(from_api)
}

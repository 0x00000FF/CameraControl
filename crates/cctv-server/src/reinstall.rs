//! `inspect`, `restore` and `adopt`, for the installer: reinstalling with the
//! data of an earlier system.
use crate::{
    api::session::check_new_password,
    auth::password,
    error::{ApiError, Fields, codes},
    provision::{Failure, bad_input, from_api, wait},
    run::devices::Devices,
    util::{self, rfc3339},
    validate,
};
use cctv_core::config::BootConfig;
use cctv_store::{
    Adoption, Encrypted, RecoveryKey, Store, Summary, Zeroizing, inspect_database,
    inspect_directory, list_backups, read_backup,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::PathBuf;

#[derive(Default)]
pub struct Subject {
    pub data_dir: Option<PathBuf>,
    pub backup: Option<PathBuf>,
    pub database: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct InspectInput {
    recovery_key: Option<Zeroizing<String>>,
    /// Instead of `--database`, which other users of the host can read.
    database: Option<String>,
}

fn key(text: Option<&str>) -> Result<Option<RecoveryKey>, ApiError> {
    let Some(text) = text.filter(|t| !t.trim().is_empty()) else {
        return Ok(None);
    };
    RecoveryKey::parse(text)
        .map(Some)
        .ok_or_else(|| codes::RECOVERY_KEY_INVALID.into())
}

fn time(t: Option<chrono::DateTime<chrono::Utc>>) -> Option<String> {
    t.map(rfc3339)
}

fn contents(s: &Summary, key: Option<&RecoveryKey>) -> Value {
    json!({
        "schema": s.schema,
        "newer": s.is_newer(),
        "encrypted": s.encrypted > 0,
        "recovery_key_ok": key.filter(|_| s.key_check.is_some()).map(|k| s.fits(k)),
        "administrators": s.administrators,
        "people": s.registered,
        "unregistered": s.unregistered,
        "passages": s.passages,
        "recordings": s.recordings,
        "oldest_at": time(s.from),
        "newest_at": time(s.to),
        "last_seen_at": time(s.last_seen_at),
        "markers": s.markers,
    })
}

/// Changes nothing, needs no configuration.
pub async fn inspect(s: Subject, input: &str) -> Result<Value, Failure> {
    let i: InspectInput = if input.trim().is_empty() {
        InspectInput::default()
    } else {
        serde_json::from_str(input).map_err(bad_input)?
    };
    let done = async {
        let key = key(i.recovery_key.as_ref().map(|k| k.as_str()))?;
        let mut out = json!({"marker": null, "recordings": null, "backups": [], "backup": null, "database": null});
        let entry = |b: &cctv_store::Backup| {
            let version = b.manifest.as_ref().map(|m| m.app_version.clone());
            json!({"name": b.name, "at": rfc3339(b.at), "bytes": b.bytes, "ok": b.ok, "app_version": version})
        };
        if let Some(dir) = s.data_dir {
            let looked = tokio::task::spawn_blocking(move || {
                let meta = std::fs::metadata(&dir).map_err(|_| codes::DIRECTORY_NOT_FOUND)?;
                if !meta.is_dir() {
                    return Err(ApiError::from(codes::NOT_A_DIRECTORY));
                }
                let unreadable = |e| ApiError::detail(codes::DIRECTORY_UNREADABLE, e);
                Ok((
                    inspect_directory(&dir).map_err(unreadable)?,
                    list_backups(&dir).map_err(unreadable)?,
                ))
            });
            let ((marker, f), backups) = looked.await.map_err(ApiError::internal)??;
            out["marker"] = json!(marker);
            out["recordings"] = json!({
                "count": f.count, "bytes": f.bytes, "oldest_at": time(f.oldest_at), "newest_at": time(f.newest_at),
            });
            out["backups"] = backups.iter().map(entry).collect();
        }
        if let Some(file) = s.backup {
            let b = tokio::task::spawn_blocking(move || read_backup(&file))
                .await
                .map_err(ApiError::internal)?;
            let b = b.map_err(|_| codes::BACKUP_NOT_FOUND)?;
            out["backup"] = entry(&b);
            if let Some(m) = b.manifest.filter(|_| b.ok) {
                out["database"] = contents(&m.summary, key.as_ref());
            }
        } else if let Some(url) = s.database.or(i.database) {
            let found = inspect_database(&url)
                .await
                .map_err(crate::provision::from_store)?;
            out["database"] = found.map(|s| contents(&s, key.as_ref())).into();
        }
        Ok(out)
    };
    done.await.map_err(from_api)
}

/// Fills an empty database from a backup.
pub async fn restore(boot: &BootConfig, backup: Option<PathBuf>) -> Result<Value, Failure> {
    let done = async {
        let file = backup.ok_or_else(|| ApiError::invalid("--backup <file> is missing"))?;
        let store = Store::open(boot).map_err(|e| ApiError::detail(codes::INVALID_CONFIG, e))?;
        wait(|| async { store.look().await.map(drop) }).await?;
        let new = match store.restore(&file).await {
            Ok(new) => new,
            Err(cctv_store::Error::Internal(e)) => {
                return Err(ApiError::detail(codes::RESTORE_FAILED, e));
            }
            Err(e) => return Err(e.into()),
        };
        store.close().await;
        Ok(json!({"status": "ok", "already_restored": !new}))
    };
    done.await.map_err(from_api)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    data_dir: PathBuf,
    recovery_key: Option<Zeroizing<String>>,
    #[serde(default)]
    drop_encrypted: bool,
    administrator: Administrator,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Administrator {
    username: String,
    password: String,
    #[serde(default)]
    reset: bool,
}

/// Makes an old database and the storage directory that belongs to it those
/// of this system. Everything that can be refused is, before anything
/// changes.
pub async fn adopt(
    boot: &BootConfig,
    devices: &dyn Devices,
    input: &str,
) -> Result<Value, Failure> {
    let i: Input = serde_json::from_str(input).map_err(bad_input)?;
    let done = async {
        let key = key(i.recovery_key.as_ref().map(|k| k.as_str()))?;
        let store = Store::open(boot).map_err(|e| ApiError::detail(codes::INVALID_CONFIG, e))?;
        let found = wait(|| store.look()).await?;
        if found.empty {
            // `provision` is for that.
            return Err(codes::DATABASE_EMPTY.into());
        }
        let admin = i.administrator;
        let user = store.look_up_user(admin.username.trim()).await?;
        let create = user.is_none() && !store.look_for_users().await?;
        let username = match (&user, create) {
            (Some((name, _)), _) => name.clone(),
            (None, true) => util::name(&admin.username, "username", 64)?,
            (None, false) if admin.reset => return Err(codes::UNKNOWN_USER.into()),
            (None, false) => return Err(codes::INVALID_CREDENTIALS.into()),
        };
        if create || admin.reset {
            check_new_password(&admin.password)?;
        } else if !password::verify(admin.password.clone(), user.map(|u| u.1)).await {
            return Err(codes::INVALID_CREDENTIALS.into());
        }

        let old = &found.settings;
        let mut new = old.clone();
        new.storage.data_dir = Some(i.data_dir.clone());
        validate::fit_free_space(store.roots(), &mut new);
        let bad = validate::settings(devices, store.roots(), old, &new);
        if bad.contains_key("storage.data_dir") {
            return Err(ApiError::fields(bad));
        }
        // What does not suit this host is for the admin screen to correct.
        let mut unfit = bad;
        unfit.extend(misfits(devices, &store, &new));

        let a = Adoption {
            data_dir: &i.data_dir,
            settings: &new,
            version: found.version,
            key: key.as_ref(),
            drop_encrypted: i.drop_encrypted,
        };
        let done = store.adopt(a).await.map_err(crate::provision::from_store)?;
        if create || admin.reset {
            let hash = password::hash(admin.password).await;
            if create {
                store.create_first_user(&username, &hash).await?;
            } else {
                Store::reset_auth(boot, &username, &hash).await?;
            }
        }
        let w = store.would_delete(chrono::Utc::now()).await?;
        let new_key = if done.new_key && key.is_none() {
            Some(store.recovery_key().await?.text().to_string())
        } else {
            None
        };
        store.close().await;
        Ok(json!({
            "status": "ok",
            "username": username,
            "data_dir": i.data_dir,
            // Only when it is one the administrator has not seen.
            "recovery_key": new_key,
            "encrypted": match done.encrypted {
                Encrypted::None => "none",
                Encrypted::Kept => "kept",
                Encrypted::Erased => "erased",
            },
            "damaged": done.damaged,
            "unfit": unfit,
            "would_delete": would_delete(&w),
        }))
    };
    done.await.map_err(from_api)
}

pub fn would_delete(w: &cctv_store::WouldDelete) -> Value {
    json!({"recordings": w.recordings, "passages": w.passages, "bytes": w.bytes, "oldest_at": time(w.oldest_at)})
}

/// The settings of the camera and the encoder, looked at as if new.
fn misfits(devices: &dyn Devices, store: &Store, new: &cctv_core::config::Settings) -> Fields {
    let mut blank = new.clone();
    blank.camera.device = None;
    blank.video.vaapi_device = PathBuf::new();
    blank.camera.controls.clear();
    let mut f = validate::settings(devices, store.roots(), &blank, new);
    f.retain(|k, _| k.starts_with("camera.") || k.starts_with("video."));
    f
}

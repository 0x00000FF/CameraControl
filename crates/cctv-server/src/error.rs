//! Errors as the API reports them, and extractors that report theirs so.
//! The API is language neutral: `code` and `params` are for the frontend to
//! word, `message` is English. ERRORS.md is generated from this table.
use axum::{
    Json,
    extract::{FromRequest, FromRequestParts, Request, rejection::JsonRejection},
    http::{HeaderValue, StatusCode, header, request::Parts},
    response::{IntoResponse, Response},
};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{borrow::Cow, collections::BTreeMap, fmt};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Code {
    pub code: &'static str,
    /// 0 when it only appears inside a response, never as its status.
    pub status: u16,
    pub params: &'static [&'static str],
    /// `{param}` is replaced.
    pub message: &'static str,
}

macro_rules! codes {
    ($($name:ident $status:literal $code:literal [$($param:literal),*] $message:literal;)*) => {
        pub mod codes {
            use super::Code;
            $(pub const $name: Code = Code { code: $code, status: $status, params: &[$($param),*], message: $message };)*
            pub const ALL: &[Code] = &[$($name),*];
        }
    };
}

codes! {
    // Requests.
    INVALID_REQUEST 400 "invalid_request" ["detail"] "The request is malformed: {detail}";
    INVALID_TEXT 400 "invalid_text" ["field", "min", "max"] "{field} must have {min} to {max} characters and no control characters.";
    INVALID_RANGE 400 "invalid_range" ["max_seconds"] "`from` must be before `to`, at most {max_seconds} seconds apart.";
    CONSENT_REQUIRED 400 "consent_required" [] "The person's consent must be confirmed.";
    UNAUTHORIZED 401 "unauthorized" [] "Sign in first.";
    BAD_ORIGIN 403 "bad_origin" [] "The request comes from an address that is not allowed; see server.public_url and allowed_origins.";
    NOT_FOUND 404 "not_found" [] "Not found.";
    METHOD_NOT_ALLOWED 405 "method_not_allowed" [] "This method is not supported here.";
    TOO_LARGE 413 "too_large" ["max_bytes"] "The request is larger than {max_bytes} bytes.";
    TOO_MANY_ATTEMPTS 429 "too_many_attempts" ["seconds"] "Too many attempts. Try again in {seconds} seconds.";
    INTERNAL 500 "internal" [] "Internal error; see the server log.";
    TIMEOUT 503 "timeout" [] "The server did not answer in time.";
    BUSY 503 "busy" [] "The server is busy. Try again.";
    DATABASE_UNAVAILABLE 503 "database_unavailable" [] "The database cannot be reached. Recording goes on.";
    STORAGE_UNAVAILABLE 503 "storage_unavailable" [] "The storage directory is not available. Is its disk mounted?";
    // Signing in and account security.
    INVALID_CREDENTIALS 401 "invalid_credentials" [] "Wrong user name or password.";
    WRONG_PASSWORD 403 "wrong_password" [] "Wrong password.";
    INVALID_CODE 401 "invalid_code" [] "The code is wrong or already used.";
    WRONG_CODE 403 "wrong_code" [] "The code is wrong or already used.";
    CODE_REQUIRED 403 "code_required" [] "A code of the second factor is needed as well.";
    PENDING_EXPIRED 401 "pending_expired" [] "Signing in took too long. Start again with the password.";
    REAUTH_REQUIRED 403 "reauth_required" [] "Confirm your identity again first.";
    INVALID_SETUP_TOKEN 403 "invalid_setup_token" [] "Wrong setup token; it is in the server log.";
    ALREADY_SET_UP 409 "already_set_up" [] "An administrator already exists.";
    WEAK_PASSWORD 400 "weak_password" ["min"] "The password needs at least {min} characters.";
    PASSWORD_TOO_LONG 400 "password_too_long" ["max"] "The password may have at most {max} characters.";
    TOTP_ALREADY_ENABLED 409 "totp_already_enabled" [] "The second factor is already on.";
    TOTP_NOT_ENABLED 409 "totp_not_enabled" [] "The second factor is off.";
    TOTP_NOT_BEGUN 409 "totp_not_begun" [] "Start setting up the second factor again.";
    PASSKEY_FAILED 403 "passkey_failed" [] "The passkey could not be verified.";
    UNKNOWN_PASSKEY 403 "unknown_passkey" [] "This passkey is not registered here.";
    CHALLENGE_EXPIRED 400 "challenge_expired" [] "The request has expired. Try again.";
    NO_PASSKEYS 409 "no_passkeys" [] "No passkey is registered.";
    PASSKEY_EXISTS 409 "passkey_exists" [] "This passkey is already registered.";
    PASSKEYS_NO_URL 409 "passkeys_no_url" [] "Passkeys need server.public_url to be set.";
    PASSKEYS_BAD_URL 409 "passkeys_bad_url" [] "server.public_url cannot be used for passkeys.";
    PASSKEYS_IP_ADDRESS 409 "passkeys_ip_address" [] "Passkeys need a host name; server.public_url is an IP address.";
    PASSKEYS_NO_HTTPS 409 "passkeys_no_https" [] "Passkeys need HTTPS.";
    // People, labels and passages.
    LABEL_EXISTS 409 "label_exists" [] "A label of this name already exists.";
    INVALID_COLOR 400 "invalid_color" [] "Unknown label colour.";
    UNKNOWN_LABEL 409 "unknown_label" [] "No such label.";
    UNKNOWN_PERSON 409 "unknown_person" [] "No such person, or their data has expired.";
    ALREADY_REGISTERED 409 "already_registered" [] "This person is already registered.";
    NOT_REGISTERED 409 "not_registered" [] "Only possible for registered people.";
    EXPIRED 409 "expired" [] "This visitor's face has been erased; they can no longer be registered.";
    SAME_PERSON 409 "same_person" [] "A person cannot be merged into themselves.";
    MERGE_INTO_UNREGISTERED 409 "merge_into_unregistered" [] "A registered person cannot be merged into an unregistered one.";
    INVALID_IMAGE 400 "invalid_image" [] "Not a readable JPEG, PNG or WebP picture, or too large.";
    NO_FACE 422 "no_face" [] "No usable face.";
    OLD_FACE_MODEL 409 "old_face_model" [] "This face was recorded with an earlier recognition model and cannot be learned from.";
    MULTIPLE_FACES 422 "multiple_faces" ["count"] "The picture shows {count} faces; one is needed.";
    LOW_QUALITY 422 "low_quality" ["quality", "min"] "The face is too blurred, dark, small or turned away ({quality}, at least {min} needed).";
    VISION_UNAVAILABLE 503 "vision_unavailable" [] "Face recognition is not available; its models are not loaded.";
    // Live video and recordings.
    NO_VIDEO 503 "no_video" [] "The camera delivers no picture at the moment.";
    NOT_HASHED_YET 409 "not_hashed_yet" [] "The recording's hash is still being computed.";
    TIMESTAMPING_OFF 409 "timestamping_off" [] "No timestamp service is enabled.";
    // Settings.
    VERSION_CONFLICT 409 "version_conflict" [] "The settings were changed elsewhere meanwhile.";
    INVALID_SETTINGS 422 "invalid_settings" [] "Some settings are not valid; see `fields`.";
    CAMERA_FAILED 422 "camera_failed" ["detail"] "The camera delivered no video with these settings; the old ones are back. {detail}";
    CONTROL_FAILED 422 "control_failed" ["detail"] "The camera refused the setting: {detail}";
    CAMERA_UNAVAILABLE 409 "camera_unavailable" ["detail"] "The camera cannot be reached: {detail}";
    UNKNOWN_CAMERA 409 "unknown_camera" [] "No such camera.";
    OUTSIDE_ROOTS 403 "outside_roots" [] "Outside the directories allowed for footage (storage_roots).";
    SYSTEM_DIRECTORY 403 "system_directory" [] "A system directory cannot hold footage.";
    DIRECTORY_NOT_FOUND 404 "directory_not_found" [] "No such directory.";
    NOT_A_DIRECTORY 409 "not_a_directory" [] "Not a directory.";
    NOT_WRITABLE 409 "not_writable" [] "The server may not write there.";
    DIRECTORY_EXISTS 409 "directory_exists" [] "The directory already exists.";
    INVALID_DIRECTORY_NAME 400 "invalid_directory_name" [] "Not a usable directory name.";
    INSIDE_STORAGE 409 "inside_storage" [] "This directory belongs to another storage directory.";
    COPIED_STORAGE 409 "copied_storage" [] "This is a copy of a storage directory already in use.";
    // In `error.fields`, besides those of directories and texts above.
    REQUIRED 0 "required" [] "A value is needed.";
    INVALID_VALUE 0 "invalid_value" ["detail"] "Not a possible value: {detail}";
    OUT_OF_RANGE 0 "out_of_range" ["min", "max"] "Must be between {min} and {max}.";
    UNSUPPORTED_SIZE 0 "unsupported_size" ["sizes"] "The camera does not offer this size. It offers: {sizes}.";
    UNSUPPORTED_FPS 0 "unsupported_fps" ["fps"] "The camera does not offer this rate at this size. It offers: {fps}.";
    UNKNOWN_CONTROL 0 "unknown_control" ["name"] "The camera has no control named {name}.";
    DISK_TOO_SMALL 0 "disk_too_small" ["total_gb"] "The disk has only {total_gb} GB.";
    UNKNOWN_DEVICE 0 "unknown_device" [] "No such render device.";
    ENCODER_UNAVAILABLE 0 "encoder_unavailable" ["detail"] "This encoder does not work here: {detail}";
    DUPLICATE_ID 0 "duplicate_id" ["id"] "The id {id} is used twice.";
    INVALID_URL 0 "invalid_url" [] "Must be an http or https address without credentials.";
    INVALID_CERTIFICATE 0 "invalid_certificate" [] "Not a PEM certificate.";
    INVALID_PRIVATE_KEY 0 "invalid_private_key" [] "Not an unencrypted PEM private key, or not the key of this certificate.";
    HTTPS_REQUIRED 0 "https_required" [] "A client certificate needs an https address.";
    // Subcommands for the installer.
    INVALID_CONFIG 0 "invalid_config" ["detail"] "The configuration file is not usable: {detail}";
    DATABASE_NEWER 409 "database_newer" [] "The database was written by a newer version of this program.";
    DATABASE_FOREIGN 409 "database_foreign" [] "The database belongs to another program.";
    DATABASE_NOT_EMPTY 409 "database_not_empty" [] "The database is not empty.";
    DATABASE_EMPTY 409 "database_empty" [] "The database is empty; there is nothing to take over.";
    BACKUP_NOT_FOUND 404 "backup_not_found" [] "No such backup.";
    BACKUP_DAMAGED 409 "backup_damaged" [] "The backup is incomplete or was changed.";
    BACKUP_FAILED 500 "backup_failed" ["detail"] "The database could not be backed up: {detail}";
    RESTORE_FAILED 0 "restore_failed" ["detail"] "The backup could not be restored: {detail}";
    DIRECTORY_UNREADABLE 0 "directory_unreadable" ["detail"] "The directory cannot be read: {detail}";
    STORAGE_MISMATCH 409 "storage_mismatch" [] "This directory is not one of those the database belongs to.";
    RECOVERY_KEY_INVALID 400 "recovery_key_invalid" [] "This is not a recovery key; a character is missing or mistyped.";
    RECOVERY_KEY_WRONG 409 "recovery_key_wrong" [] "The recovery key belongs to another system.";
    RECOVERY_KEY_REQUIRED 409 "recovery_key_required" [] "The database holds encrypted data; the recovery key is needed.";
    UNKNOWN_USER 404 "unknown_user" [] "No such user.";
    DATABASE_UNUSABLE 0 "database_unusable" ["detail"] "The database cannot be used: {detail}";
    // Inside other responses.
    STORAGE_MISSING 0 "storage_missing" ["path"] "The storage directory {path} is not available; nothing is recorded.";
    STORAGE_FAILED 0 "storage_failed" ["path", "detail"] "The storage directory {path} cannot be used; nothing is recorded: {detail}";
    STORAGE_FULL 0 "storage_full" ["path", "free_bytes", "resume_at_bytes"] "The disk holding {path} is full: {free_bytes} bytes are free. Nothing is recorded until there are {resume_at_bytes}.";
    CAPTURE_FAILED 0 "capture_failed" ["detail"] "Capture does not start: {detail}";
    STAMP_MISSING 0 "stamp_missing" [] "The service has not delivered a proof yet.";
}

/// `{code, params, message}`, on its own or as an error.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Problem {
    pub code: Cow<'static, str>,
    pub params: BTreeMap<Cow<'static, str>, Value>,
    pub message: String,
}

impl Problem {
    pub fn new(c: Code) -> Self {
        Self {
            code: c.code.into(),
            params: BTreeMap::new(),
            message: c.message.into(),
        }
    }
    pub fn with(mut self, name: &'static str, value: impl Into<Value>) -> Self {
        let v = value.into();
        let text = match &v {
            Value::String(s) => s.clone(),
            Value::Array(a) => a
                .iter()
                .map(|v| v.as_str().map_or_else(|| v.to_string(), str::to_owned))
                .collect::<Vec<_>>()
                .join(", "),
            v => v.to_string(),
        };
        self.message = self.message.replace(&format!("{{{name}}}"), &text);
        self.params.insert(name.into(), v);
        self
    }
    /// For reasons that exist only as text.
    pub fn detail(c: Code, e: impl fmt::Display) -> Self {
        Self::new(c).with("detail", format!("{e:#}"))
    }
}

/// Its codes are listed in ERRORS.md with `stamp_` before them, as some would
/// otherwise mean two things.
impl From<&cctv_attest::Reason> for Problem {
    fn from(r: &cctv_attest::Reason) -> Self {
        let v = json!(r);
        let params = v["params"].as_object().cloned().unwrap_or_default();
        Self {
            code: format!("stamp_{}", v["code"].as_str().unwrap_or_default()).into(),
            params: params.into_iter().map(|(k, v)| (k.into(), v)).collect(),
            message: r.to_string(),
        }
    }
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(&self.message)
    }
}

pub type Fields = BTreeMap<String, Problem>;

/// Boxed, since it travels in every `Result`.
#[derive(Debug)]
pub struct ApiError(Box<Failed>);

#[derive(Debug)]
struct Failed {
    status: StatusCode,
    problem: Problem,
    fields: Option<Fields>,
    retry_after: Option<u64>,
}
pub type ApiResult<T = Response> = Result<T, ApiError>;

impl From<Code> for ApiError {
    fn from(c: Code) -> Self {
        let status = StatusCode::from_u16(c.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        Self(Box::new(Failed {
            status,
            problem: Problem::new(c),
            fields: None,
            retry_after: None,
        }))
    }
}

impl ApiError {
    pub fn with(mut self, name: &'static str, value: impl Into<Value>) -> Self {
        self.0.problem = self.0.problem.with(name, value);
        self
    }
    pub fn detail(c: Code, e: impl fmt::Display) -> Self {
        Self::from(c).with("detail", format!("{e:#}"))
    }
    pub fn invalid(detail: impl fmt::Display) -> Self {
        Self::detail(codes::INVALID_REQUEST, detail)
    }
    pub fn not_found() -> Self {
        codes::NOT_FOUND.into()
    }
    pub fn throttled(seconds: u64) -> Self {
        let mut e = Self::from(codes::TOO_MANY_ATTEMPTS).with("seconds", seconds);
        e.0.retry_after = Some(seconds);
        e
    }
    pub fn internal(e: impl fmt::Display) -> Self {
        tracing::error!("request failed: {e:#}");
        codes::INTERNAL.into()
    }
    pub fn fields(f: Fields) -> Self {
        let mut e = Self::from(codes::INVALID_SETTINGS);
        e.0.fields = Some(f);
        e
    }
    pub fn field_problems(&self) -> Option<&Fields> {
        self.0.fields.as_ref()
    }
    pub fn problem(&self) -> &Problem {
        &self.0.problem
    }
    pub fn into_problem(self) -> Problem {
        self.0.problem
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let mut error = json!(self.0.problem);
        if let Some(f) = self.0.fields {
            error["fields"] = json!(f);
        }
        let mut r = (self.0.status, Json(json!({ "error": error }))).into_response();
        if let Some(s) = self.0.retry_after {
            r.headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from(s));
        }
        r
    }
}

impl From<cctv_store::PathError> for ApiError {
    fn from(e: cctv_store::PathError) -> Self {
        use cctv_store::PathError as E;
        match e {
            E::OutsideRoots => codes::OUTSIDE_ROOTS,
            E::System => codes::SYSTEM_DIRECTORY,
            E::NotFound => codes::DIRECTORY_NOT_FOUND,
            E::NotDirectory => codes::NOT_A_DIRECTORY,
            E::NotWritable => codes::NOT_WRITABLE,
            E::Exists => codes::DIRECTORY_EXISTS,
            E::InvalidName => codes::INVALID_DIRECTORY_NAME,
        }
        .into()
    }
}

impl From<cctv_store::Error> for ApiError {
    fn from(e: cctv_store::Error) -> Self {
        use cctv_store::Error as E;
        match e {
            E::NotFound => Self::not_found(),
            E::Unavailable(why) => {
                tracing::warn!("database unavailable: {why}");
                codes::DATABASE_UNAVAILABLE.into()
            }
            E::StorageUnavailable(why) => {
                tracing::warn!("storage unavailable: {why}");
                codes::STORAGE_UNAVAILABLE.into()
            }
            E::Conflict(code) => match codes::ALL.iter().find(|c| c.code == code) {
                Some(c) => (*c).into(),
                None => Self::internal(format!("unlisted conflict {code}")),
            },
            E::Internal(e) => match e.downcast::<cctv_store::PathError>() {
                Ok(e) => e.into(),
                Err(e) => Self::internal(e),
            },
        }
    }
}

/// JSON body.
pub struct Body<T>(pub T);
impl<T: DeserializeOwned, S: Send + Sync> FromRequest<S> for Body<T> {
    type Rejection = ApiError;
    async fn from_request(req: Request, state: &S) -> Result<Self, ApiError> {
        match Json::<T>::from_request(req, state).await {
            Ok(Json(v)) => Ok(Self(v)),
            Err(JsonRejection::BytesRejection(_)) => {
                Err(ApiError::from(codes::TOO_LARGE).with("max_bytes", crate::api::MAX_BODY))
            }
            // The text names fields and positions, never values.
            Err(e) => Err(ApiError::invalid(e.body_text())),
        }
    }
}

pub struct Query<T>(pub T);
impl<T: DeserializeOwned, S: Send + Sync> FromRequestParts<S> for Query<T> {
    type Rejection = ApiError;
    async fn from_request_parts(p: &mut Parts, s: &S) -> Result<Self, ApiError> {
        let q = axum::extract::Query::<T>::from_request_parts(p, s).await;
        q.map(|q| Self(q.0))
            .map_err(|e| ApiError::invalid(e.body_text()))
    }
}

pub struct Path<T>(pub T);
impl<T: DeserializeOwned + Send, S: Send + Sync> FromRequestParts<S> for Path<T> {
    type Rejection = ApiError;
    async fn from_request_parts(p: &mut Parts, s: &S) -> Result<Self, ApiError> {
        // A malformed id names nothing.
        axum::extract::Path::<T>::from_request_parts(p, s)
            .await
            .map(|v| Self(v.0))
            .map_err(|_| ApiError::not_found())
    }
}

/// ERRORS.md.
#[cfg(test)]
fn reference() -> String {
    let mut out = String::from(
        "# Error codes\n\n\
         Generated from the table in `src/error.rs`; `UPDATE_ERRORS=1 cargo test -p cctv-server errors_md` rewrites it.\n\n\
         Every `error`, `error.fields.*` and `reason` is `{code, params, message}`. A code without a status appears only \
         in `error.fields` or inside a successful response; those with one may appear there as well. `detail` is text from \
         the camera, encoder or an outside service, in English and not translatable.\n\n\
         | Code | Status | Params | English message |\n|---|---|---|---|\n",
    );
    for c in codes::ALL {
        let status = if c.status == 0 {
            "-".into()
        } else {
            c.status.to_string()
        };
        let params = c
            .params
            .iter()
            .map(|p| format!("`{p}`"))
            .collect::<Vec<_>>()
            .join(", ");
        out += &format!("| `{}` | {status} | {params} | {} |\n", c.code, c.message);
    }
    out += "\n## Timestamp services\n\nFrom cctv-attest, in `timestamps[].error`, `timestamps[].reason` and the test of a service.\n\n\
            | Code | Params | English message |\n|---|---|---|\n";
    let source = include_str!("../../cctv-attest/src/reason.rs");
    let list = source
        .split("pub enum Reason {")
        .nth(1)
        .and_then(|s| s.split("\n}").next())
        .unwrap_or_default();
    let mut message = "";
    // rustfmt may spread a variant's fields over several lines: join them.
    let mut joined = Vec::new();
    let mut open: Option<String> = None;
    for line in list.lines().map(str::trim) {
        match open.as_mut() {
            Some(v) => {
                v.push(' ');
                v.push_str(line);
                if line.starts_with('}') {
                    joined.push(open.take().unwrap_or_default().replace(", }", " }"));
                }
            }
            None if line.ends_with('{') && !line.starts_with("#[") => open = Some(line.to_owned()),
            None => joined.push(line.to_owned()),
        }
    }
    for line in joined.iter().map(String::as_str) {
        if let Some(m) = line.strip_prefix("#[error(\"") {
            message = m.trim_end_matches("\")]");
        } else if let Some(name) = line
            .split([' ', ','])
            .next()
            .filter(|n| n.starts_with(char::is_uppercase))
        {
            let code: String = name
                .chars()
                .map(|c| {
                    if c.is_uppercase() {
                        format!("_{}", c.to_lowercase())
                    } else {
                        c.into()
                    }
                })
                .collect();
            let fields = line
                .split_once('{')
                .map_or("", |f| f.1.trim_end_matches(['}', ',', ' ']));
            let params: Vec<String> = fields
                .split(", ")
                .filter_map(|f| Some(format!("`{}`", f.split_once(':')?.0.trim())))
                .collect();
            out += &format!(
                "| `stamp{code}` | {} | {} |\n",
                params.join(", "),
                message.replace("\\\"", "\"").replace(":?}", "}")
            );
        }
    }
    out += "\n# Audit actions\n\n`action` in `GET /api/audit`, and what `detail` holds: a JSON object as text unless said otherwise.\n\n\
            | Action | Detail |\n|---|---|\n";
    for (name, detail) in crate::audit::ACTIONS {
        out += &format!("| `{name}` | {detail} |\n");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_md() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/ERRORS.md");
        if std::env::var_os("UPDATE_ERRORS").is_some() {
            std::fs::write(path, reference()).unwrap();
        }
        assert_eq!(
            std::fs::read_to_string(path).unwrap(),
            reference(),
            "run with UPDATE_ERRORS=1"
        );
        let mut seen = std::collections::HashSet::new();
        for c in codes::ALL {
            assert!(seen.insert(c.code), "{} is listed twice", c.code);
            for p in c.params {
                assert!(c.message.contains(&format!("{{{p}}}")), "{}: {p}", c.code);
            }
            assert_eq!(c.message.matches('{').count(), c.params.len(), "{}", c.code);
        }
    }

    #[test]
    fn fills_in_params() {
        let p = Problem::new(codes::UNSUPPORTED_FPS).with("fps", vec![15, 30]);
        assert_eq!(
            p.message,
            "The camera does not offer this rate at this size. It offers: 15, 30."
        );
        assert_eq!(json!(p)["params"], json!({"fps": [15, 30]}));
    }
}

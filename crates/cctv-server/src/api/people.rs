use super::view;
use crate::{
    App,
    auth::User,
    error::{ApiError, ApiResult, Body, Path, codes},
    run::picture::normalize_upload,
    util::{self, Params},
};
use axum::{
    Json,
    extract::{FromRequest, Multipart, Request, State},
    http::StatusCode,
};
use cctv_core::FaceSample;
use cctv_store::{LABEL_COLORS, PeopleFilter};
use serde::Deserialize;
use serde_json::{Value, json};

/// Vision ignores faces below this as well.
pub const MIN_QUALITY: f32 = 0.35;

/// Visitors who turned out to be this person.
pub async fn audit_absorbed(app: &App, u: &User, into: Option<i64>, absorbed: &[i64]) {
    for id in absorbed {
        app.audit(
            u,
            "person_absorb",
            json!({"id": id, "into_id": into}).to_string(),
        )
        .await;
    }
}

pub async fn list(State(app): State<App>, _: User, q: Params) -> ApiResult<Json<Value>> {
    let f = PeopleFilter {
        registered: match q.get("registered") {
            None => None,
            Some("true") => Some(true),
            Some("false") => Some(false),
            Some(_) => return Err(ApiError::invalid("registered must be true or false")),
        },
        label_ids: q.ids("label_id")?,
        q: q.get("q").map(|s| s.trim().chars().take(100).collect()),
    };
    Ok(Json(
        app.store
            .people(f)
            .await?
            .iter()
            .map(view::person)
            .collect(),
    ))
}

pub async fn show(State(app): State<App>, _: User, Path(id): Path<i64>) -> ApiResult<Json<Value>> {
    Ok(Json(view::person(&app.store.person(id).await?)))
}

#[derive(Deserialize)]
pub struct New {
    name: String,
    #[serde(default)]
    note: String,
    #[serde(default)]
    consent: bool,
}
impl New {
    fn check(self) -> Result<(String, String), ApiError> {
        if !self.consent {
            return Err(codes::CONSENT_REQUIRED.into());
        }
        Ok((util::name(&self.name, "name", 60)?, util::note(&self.note)?))
    }
}

pub async fn create(State(app): State<App>, u: User, Body(b): Body<New>) -> ApiResult<Json<Value>> {
    let (name, note) = b.check()?;
    let p = app.store.create_person(&name, &note).await?;
    // Ids only: a name in the log would outlive the person's deletion.
    app.audit(&u, "person_create", json!({"id": p.id}).to_string())
        .await;
    Ok(Json(view::person(&p)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Patch {
    #[serde(default, deserialize_with = "util::nullable")]
    name: Option<Option<String>>,
    #[serde(default, deserialize_with = "util::nullable")]
    note: Option<Option<String>>,
}

pub async fn update(
    State(app): State<App>,
    u: User,
    Path(id): Path<i64>,
    Body(b): Body<Patch>,
) -> ApiResult<Json<Value>> {
    // Registered people have a name; null is refused like an empty one.
    let name = b
        .name
        .map(|n| util::name(&n.unwrap_or_default(), "name", 60))
        .transpose()?;
    let note = b
        .note
        .map(|n| util::note(&n.unwrap_or_default()))
        .transpose()?;
    let p = app
        .store
        .update_person(id, name.as_deref(), note.as_deref())
        .await?;
    let detail = json!({"id": id, "name": name.is_some(), "note": note.is_some()});
    app.audit(&u, "person_update", detail.to_string()).await;
    Ok(Json(view::person(&p)))
}

pub async fn remove(State(app): State<App>, u: User, Path(id): Path<i64>) -> ApiResult<StatusCode> {
    app.store.delete_person(id).await?;
    app.audit(&u, "person_delete", json!({"id": id}).to_string())
        .await;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn register(
    State(app): State<App>,
    u: User,
    Path(id): Path<i64>,
    Body(b): Body<New>,
) -> ApiResult<Json<Value>> {
    let (name, note) = b.check()?;
    let (p, absorbed) = app.store.register_person(id, &name, &note).await?;
    app.audit(&u, "person_register", json!({"id": id}).to_string())
        .await;
    audit_absorbed(&app, &u, Some(id), &absorbed).await;
    Ok(Json(view::person(&p)))
}

#[derive(Deserialize)]
pub struct Merge {
    into_id: i64,
}

pub async fn merge(
    State(app): State<App>,
    u: User,
    Path(id): Path<i64>,
    Body(b): Body<Merge>,
) -> ApiResult<Json<Value>> {
    let (p, absorbed) = app.store.merge_people(id, b.into_id).await?;
    app.audit(
        &u,
        "person_merge",
        json!({"id": id, "into_id": b.into_id}).to_string(),
    )
    .await;
    audit_absorbed(&app, &u, Some(b.into_id), &absorbed).await;
    Ok(Json(view::person(&p)))
}

#[derive(Deserialize)]
pub struct LabelIds {
    label_ids: Vec<i64>,
}

pub async fn set_labels(
    State(app): State<App>,
    u: User,
    Path(id): Path<i64>,
    Body(b): Body<LabelIds>,
) -> ApiResult<Json<Value>> {
    app.store.set_labels(id, &b.label_ids).await?;
    app.audit(
        &u,
        "person_labels",
        json!({"id": id, "label_ids": b.label_ids}).to_string(),
    )
    .await;
    Ok(Json(view::person(&app.store.person(id).await?)))
}

// ---- Faces

/// The picture in the field `image`.
pub struct Upload(Vec<u8>);
impl FromRequest<App> for Upload {
    type Rejection = ApiError;
    async fn from_request(req: Request, app: &App) -> Result<Self, ApiError> {
        let mut form = Multipart::from_request(req, app)
            .await
            .map_err(|e| ApiError::invalid(e.body_text()))?;
        let failed = |e: axum::extract::multipart::MultipartError| match e.status() {
            StatusCode::PAYLOAD_TOO_LARGE => {
                ApiError::from(codes::TOO_LARGE).with("max_bytes", super::MAX_UPLOAD)
            }
            _ => ApiError::invalid(e.body_text()),
        };
        while let Some(f) = form.next_field().await.map_err(failed)? {
            if f.name() == Some("image") {
                return Ok(Self(f.bytes().await.map_err(failed)?.to_vec()));
            }
        }
        Err(ApiError::invalid("the field `image` is missing"))
    }
}

/// The one usable face in a picture.
async fn face_in(app: &App, image: Vec<u8>) -> Result<FaceSample, ApiError> {
    let engine = app.supervisor.engine().ok_or(codes::VISION_UNAVAILABLE)?;
    let _permit = app.pictures.acquire().await.map_err(ApiError::internal)?;
    let found = tokio::task::spawn_blocking(move || {
        let image = normalize_upload(&image).map_err(|e| {
            tracing::info!("upload refused: {e:#}");
            ApiError::from(codes::INVALID_IMAGE)
        })?;
        engine.analyze_image(&image).map_err(ApiError::internal)
    });
    let mut faces = found.await.map_err(ApiError::internal)??;
    if faces.len() > 1 {
        return Err(ApiError::from(codes::MULTIPLE_FACES).with("count", faces.len()));
    }
    let f = faces.pop().ok_or(codes::NO_FACE)?;
    if f.quality < MIN_QUALITY {
        let round = |q: f32| (f64::from(q) * 100.0).round() / 100.0;
        return Err(ApiError::from(codes::LOW_QUALITY)
            .with("quality", round(f.quality))
            .with("min", round(MIN_QUALITY)));
    }
    Ok(f)
}

pub async fn faces(State(app): State<App>, _: User, Path(id): Path<i64>) -> ApiResult<Json<Value>> {
    Ok(Json(
        app.store.faces(id).await?.iter().map(view::face).collect(),
    ))
}

pub async fn add_face(
    State(app): State<App>,
    u: User,
    Path(id): Path<i64>,
    Upload(image): Upload,
) -> ApiResult<Json<Value>> {
    let face = face_in(&app, image).await?;
    let (row, absorbed) = app.store.add_face(id, face).await?;
    app.audit(
        &u,
        "face_add",
        json!({"person_id": id, "id": row.id}).to_string(),
    )
    .await;
    audit_absorbed(&app, &u, Some(id), &absorbed).await;
    Ok(Json(view::face(&row)))
}

pub async fn delete_face(
    State(app): State<App>,
    u: User,
    Path((id, face)): Path<(i64, i64)>,
) -> ApiResult<StatusCode> {
    app.store.delete_face(id, face).await?;
    app.audit(
        &u,
        "face_delete",
        json!({"person_id": id, "id": face}).to_string(),
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn face_image(State(app): State<App>, _: User, Path(file): Path<String>) -> ApiResult {
    Ok(super::jpeg(
        app.store.face_jpeg(super::file_id(&file, ".jpg")?).await?,
    ))
}

pub async fn search(
    State(app): State<App>,
    u: User,
    Upload(image): Upload,
) -> ApiResult<Json<Value>> {
    let face = face_in(&app, image).await?;
    // Somewhat below what identifies, as an operator judges the result.
    let at_least = app.settings.load().0.vision.match_threshold * 0.8;
    let found = app.store.search_face(&face.embedding, at_least, 20).await?;
    app.audit(&u, "face_search", json!({"found": found.len()}).to_string())
        .await;
    let items = found
        .iter()
        .map(|(p, s)| json!({"person": view::person(p), "similarity": crate::util::tidy(s)}));
    Ok(Json(items.collect()))
}

// ---- Labels

pub async fn labels(State(app): State<App>, _: User) -> ApiResult<Json<Value>> {
    let all = app.store.labels().await?;
    let show = |(l, n): &(cctv_store::Label, i64)| {
        let mut v = view::label(l);
        v["people_count"] = json!(n);
        v
    };
    Ok(Json(all.iter().map(show).collect()))
}

fn color(c: &str) -> Result<&str, ApiError> {
    if LABEL_COLORS.contains(&c) {
        Ok(c)
    } else {
        Err(codes::INVALID_COLOR.into())
    }
}

#[derive(Deserialize)]
pub struct NewLabel {
    name: String,
    color: String,
}

pub async fn create_label(
    State(app): State<App>,
    u: User,
    Body(b): Body<NewLabel>,
) -> ApiResult<Json<Value>> {
    let l = app
        .store
        .create_label(&util::name(&b.name, "name", 30)?, color(&b.color)?)
        .await?;
    app.audit(&u, "label_create", view::label(&l).to_string())
        .await;
    Ok(Json(view::label(&l)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LabelPatch {
    name: Option<String>,
    color: Option<String>,
}

pub async fn update_label(
    State(app): State<App>,
    u: User,
    Path(id): Path<i64>,
    Body(b): Body<LabelPatch>,
) -> ApiResult<Json<Value>> {
    let name = b
        .name
        .as_deref()
        .map(|n| util::name(n, "name", 30))
        .transpose()?;
    let c = b.color.as_deref().map(color).transpose()?;
    let l = app.store.update_label(id, name.as_deref(), c).await?;
    app.audit(&u, "label_update", view::label(&l).to_string())
        .await;
    Ok(Json(view::label(&l)))
}

pub async fn delete_label(
    State(app): State<App>,
    u: User,
    Path(id): Path<i64>,
) -> ApiResult<StatusCode> {
    app.store.delete_label(id).await?;
    app.audit(&u, "label_delete", json!({"id": id}).to_string())
        .await;
    Ok(StatusCode::NO_CONTENT)
}

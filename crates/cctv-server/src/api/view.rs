//! What the API shows of the store's rows. Shapes as in docs/API.md.
use crate::util::{rfc3339, tidy};
use cctv_store::{AuditEntry, FaceRow, Label, PasskeyRow, PassageRow, PersonRow, RecordingRow};
use serde_json::{Value, json};

pub fn label(l: &Label) -> Value {
    json!({"id": l.id, "name": l.name, "color": l.color})
}

fn labels(l: &[Label]) -> Vec<Value> {
    l.iter().map(label).collect()
}

pub fn passage(p: &PassageRow) -> Value {
    tidy(json!({
        "id": p.id,
        "started_at": rfc3339(p.started_at),
        "ended_at": rfc3339(p.ended_at),
        "direction": p.direction,
        "person": p.person.as_ref().map(|x| json!({
            "id": x.id, "name": x.name, "temp_no": x.temp_no, "registered": x.registered, "labels": labels(&x.labels),
        })),
        "similarity": p.similarity,
        "face_quality": p.face_quality,
        "face_url": p.has_face.then(|| format!("/api/passages/{}/face.jpg", p.id)),
        "snapshot_url": format!("/api/passages/{}/snapshot.jpg", p.id),
        "note": p.note,
    }))
}

pub fn person(p: &PersonRow) -> Value {
    json!({
        "id": p.id,
        "name": p.name,
        "temp_no": p.temp_no,
        "registered": p.registered,
        "labels": labels(&p.labels),
        "note": p.note,
        "consent_at": p.consent_at.map(rfc3339),
        "created_at": rfc3339(p.created_at),
        "last_seen_at": p.last_seen_at.map(rfc3339),
        "face_count": p.face_count,
        "passage_count": p.passage_count,
        "face_url": p.face_id.map(face_url),
        "expires_at": p.expires_at.map(rfc3339),
    })
}

fn face_url(id: i64) -> String {
    format!("/api/faces/{id}.jpg")
}

pub fn face(f: &FaceRow) -> Value {
    tidy(json!({"id": f.id, "quality": f.quality, "created_at": rfc3339(f.created_at), "url": face_url(f.id)}))
}

pub fn recording(r: &RecordingRow) -> Value {
    json!({
        "id": r.id,
        "started_at": rfc3339(r.started_at),
        "ended_at": rfc3339(r.ended_at),
        "bytes": r.bytes,
        "had_motion": r.had_motion,
    })
}

pub fn passkey(p: &PasskeyRow) -> Value {
    json!({
        "id": p.id,
        "name": p.name,
        "created_at": rfc3339(p.created_at),
        "last_used_at": p.last_used_at.map(rfc3339),
    })
}

pub fn audit(a: &AuditEntry) -> Value {
    json!({
        "id": a.id,
        "at": rfc3339(a.at),
        "username": a.username,
        "action": a.action,
        "detail": a.detail,
        "ip": a.ip,
    })
}

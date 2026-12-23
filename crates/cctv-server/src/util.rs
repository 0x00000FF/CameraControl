use crate::error::{ApiError, codes};
use chrono::{DateTime, SecondsFormat, Utc};
use serde::{Deserialize, Deserializer};
use sha2::{Digest, Sha256};

pub fn rfc3339(t: DateTime<Utc>) -> String {
    t.to_rfc3339_opts(SecondsFormat::Millis, true)
}

pub fn random<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    // Without randomness no secret can be made; there is no way to go on.
    getrandom::fill(&mut b).expect("system randomness");
    b
}

pub fn token() -> String {
    data_encoding::BASE64URL_NOPAD.encode(&random::<32>())
}

pub fn sha256(data: impl AsRef<[u8]>) -> [u8; 32] {
    Sha256::digest(data).into()
}

pub fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0, |d, (x, y)| d | (x ^ y)) == 0
}

/// A time in a query string, where an unescaped `+` arrives as a blank.
pub fn parse_time(s: &str) -> Result<DateTime<Utc>, ApiError> {
    DateTime::parse_from_rfc3339(&s.replace(' ', "+"))
        .map(|t| t.to_utc())
        .map_err(|_| ApiError::invalid("not an RFC 3339 time"))
}

/// Tells `null` (inner `None`) from an absent field (outer `None`).
pub fn nullable<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    d: D,
) -> Result<Option<Option<T>>, D::Error> {
    Option::deserialize(d).map(Some)
}

pub fn invalid_text(field: &str, min: usize, max: usize) -> ApiError {
    ApiError::from(codes::INVALID_TEXT)
        .with("field", field)
        .with("min", min)
        .with("max", max)
}

/// Trimmed text for one line, `1..=max` characters.
pub fn name(s: &str, what: &str, max: usize) -> Result<String, ApiError> {
    let s = s.trim();
    if s.is_empty() || s.chars().count() > max || s.chars().any(char::is_control) {
        return Err(invalid_text(what, 1, max));
    }
    Ok(s.to_owned())
}

pub fn note(s: &str) -> Result<String, ApiError> {
    if s.chars().count() > 1000 || s.chars().any(|c| c.is_control() && c != '\n') {
        return Err(invalid_text("note", 0, 1000));
    }
    Ok(s.trim().to_owned())
}

/// JSON in which an f32 of 0.4 reads 0.4 and not 0.4000000059604645.
pub fn tidy(v: impl serde::Serialize) -> serde_json::Value {
    use serde_json::Value;
    fn walk(v: &mut Value) {
        match v {
            Value::Number(n) if n.is_f64() => {
                if let Some(x) = n
                    .as_f64()
                    .and_then(|x| (x as f32).to_string().parse::<f64>().ok())
                {
                    *v = x.into();
                }
            }
            Value::Array(a) => a.iter_mut().for_each(walk),
            Value::Object(o) => o.values_mut().for_each(walk),
            _ => {}
        }
    }
    let mut v = serde_json::to_value(v).unwrap_or_default();
    walk(&mut v);
    v
}

/// Query strings with repeated names, which serde does not read.
pub struct Params(Vec<(String, String)>);
impl<S: Send + Sync> axum::extract::FromRequestParts<S> for Params {
    type Rejection = ApiError;
    async fn from_request_parts(
        p: &mut axum::http::request::Parts,
        _: &S,
    ) -> Result<Self, ApiError> {
        let q = p.uri.query().unwrap_or_default().as_bytes();
        Ok(Self(
            url::form_urlencoded::parse(q)
                .into_owned()
                .filter(|p| !p.1.is_empty())
                .collect(),
        ))
    }
}
impl Params {
    pub fn get(&self, name: &str) -> Option<&str> {
        self.0.iter().find(|p| p.0 == name).map(|p| p.1.as_str())
    }
    pub fn ids(&self, name: &str) -> Result<Vec<i64>, ApiError> {
        let all = self.0.iter().filter(|p| p.0 == name);
        all.map(|p| {
            p.1.parse()
                .map_err(|_| ApiError::invalid(format!("{name} is not a number")))
        })
        .collect()
    }
    pub fn number(&self, name: &str) -> Result<Option<i64>, ApiError> {
        Ok(self.ids(name)?.first().copied())
    }
    pub fn time(&self, name: &str) -> Result<Option<DateTime<Utc>>, ApiError> {
        self.get(name).map(parse_time).transpose()
    }
    pub fn flag(&self, name: &str) -> bool {
        matches!(self.get(name), Some("1" | "true"))
    }
    /// `from` and `to`, both needed.
    pub fn range(&self, max: chrono::Duration) -> Result<(DateTime<Utc>, DateTime<Utc>), ApiError> {
        match (self.time("from")?, self.time("to")?) {
            (Some(a), Some(b)) if a < b && b - a <= max => Ok((a, b)),
            _ => Err(ApiError::from(codes::INVALID_RANGE).with("max_seconds", max.num_seconds())),
        }
    }
    /// One of a fixed set of words.
    pub fn word<T: serde::de::DeserializeOwned>(&self, name: &str) -> Result<Option<T>, ApiError> {
        let read = |v: &str| {
            serde_json::from_value(v.into())
                .map_err(|_| ApiError::invalid(format!("{name} has an unknown value")))
        };
        self.get(name).map(read).transpose()
    }
}

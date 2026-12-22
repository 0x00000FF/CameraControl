//! Errors as codes: the wizard's pages word them, see docs/API.md.
use axum::{
    Json,
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Problem {
    pub code: String,
    #[serde(default)]
    pub params: Map<String, Value>,
    /// English, for logs and as the fallback for codes the pages do not know.
    pub message: String,
}

pub fn problem(code: &str, message: impl Into<String>) -> Problem {
    Problem {
        code: code.into(),
        params: Map::new(),
        message: message.into(),
    }
}

impl Problem {
    pub fn with(mut self, name: &str, value: impl Into<Value>) -> Self {
        self.params.insert(name.into(), value.into());
        self
    }
}

impl std::fmt::Display for Problem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl From<anyhow::Error> for Problem {
    fn from(e: anyhow::Error) -> Self {
        problem("internal", format!("{e:#}"))
    }
}

pub struct ApiError(pub StatusCode, pub Problem, pub Option<u64>);

impl From<Problem> for ApiError {
    fn from(p: Problem) -> Self {
        Self(StatusCode::UNPROCESSABLE_ENTITY, p, None)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let mut r = (self.0, Json(json!({ "error": self.1 }))).into_response();
        if let Some(s) = self.2 {
            r.headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from(s));
        }
        r
    }
}

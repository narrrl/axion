//! The response envelope.
//!
//! Every Proton response is a JSON object with a numeric `Code`. Success
//! bodies put their fields next to it; errors add `Error` (human readable)
//! and an optional `Details` object.

use serde::Serialize;

use crate::Code;

/// A success response: `{"Code": 1000, ...body}`.
#[derive(Debug, Serialize)]
pub struct Ok<T> {
    #[serde(rename = "Code")]
    pub code: Code,
    #[serde(flatten)]
    pub body: T,
}

impl<T> Ok<T> {
    pub fn new(body: T) -> Self {
        Self::with_code(Code::SUCCESS, body)
    }

    /// A success with another code, such as `1001` for per-item results.
    pub fn with_code(code: Code, body: T) -> Self {
        Self { code, body }
    }
}

/// A body with no fields beyond the code.
#[derive(Debug, Default, Serialize)]
pub struct Empty {}

/// An error response.
#[derive(Debug, Serialize)]
pub struct ErrorBody {
    #[serde(rename = "Code")]
    pub code: Code,
    #[serde(rename = "Error")]
    pub error: String,
    #[serde(rename = "Details", skip_serializing_if = "Option::is_none")]
    pub details: Option<serde_json::Value>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Serialize)]
    struct Body {
        #[serde(rename = "EventID")]
        event_id: &'static str,
    }

    #[test]
    fn success_flattens_body_next_to_code() {
        let json = serde_json::to_value(Ok::new(Body { event_id: "e1" })).unwrap();
        assert_eq!(json, serde_json::json!({"Code": 1000, "EventID": "e1"}));
    }

    #[test]
    fn error_omits_absent_details() {
        let json = serde_json::to_value(ErrorBody {
            code: Code::DOES_NOT_EXIST,
            error: "missing".into(),
            details: None,
        })
        .unwrap();
        assert_eq!(json, serde_json::json!({"Code": 2501, "Error": "missing"}));
    }
}

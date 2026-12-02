//! HTTP response building helpers
//!
//! Provides uniform HTTP response construction, handling serialization errors
//! and build failures.

use hyper::{Body, Response, StatusCode};
use log::error;
use serde::Serialize;

/// Builds a JSON response
///
/// # Parameters
/// - `status`: HTTP status code
/// - `data`: serializable data
///
/// # Error handling
/// - JSON serialization failure: returns a 500 error response
/// - Response build failure: returns a hardcoded error response
pub fn json_response<T: Serialize>(status: StatusCode, data: &T) -> Response<Body> {
    let json = match serde_json::to_string(data) {
        Ok(s) => s,
        Err(e) => {
            error!("common.http: http-helper.serialize.failed err=\"{e}\"");
            return fallback_error_response("serialization error");
        }
    };

    build_response(status, "application/json", json)
}

/// Builds a plain-text response
pub fn text_response(status: StatusCode, text: &str) -> Response<Body> {
    build_response(status, "text/plain", text.to_string())
}

/// Builds a JSON-formatted error response
pub fn json_error_response(status: StatusCode, message: &str) -> Response<Body> {
    let error_json = format!(r#"{{"error":"{}"}}"#, message);
    build_response(status, "application/json", error_json)
}

/// Internal function: builds an HTTP response
fn build_response(status: StatusCode, content_type: &str, body: String) -> Response<Body> {
    Response::builder()
        .status(status)
        .header("Content-Type", content_type)
        .body(Body::from(body))
        .unwrap_or_else(|e| {
            error!("common.http: http-helper.build.failed err=\"{e}\"");
            fallback_error_response("internal server error")
        })
}

/// Last-resort fallback error response (hardcoded, guaranteed not to fail)
fn fallback_error_response(message: &str) -> Response<Body> {
    let body = format!(r#"{{"error":"{}"}}"#, message);
    Response::builder()
        .status(StatusCode::INTERNAL_SERVER_ERROR)
        .header("Content-Type", "application/json")
        .body(Body::from(body))
        .expect("hardcoded error response must not fail")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Serialize;

    #[derive(Serialize)]
    struct TestData {
        message: String,
    }

    #[test]
    fn test_json_response() {
        let data = TestData {
            message: "success".to_string(),
        };
        let response = json_response(StatusCode::OK, &data);
        assert_eq!(response.status(), StatusCode::OK);
    }

    #[test]
    fn test_json_error_response() {
        let response = json_error_response(StatusCode::BAD_REQUEST, "invalid request");
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }

    #[test]
    fn test_text_response_success() {
        let response = text_response(StatusCode::OK, "Hello, World!");
        assert_eq!(response.status(), StatusCode::OK);

        // Test different status codes
        let response_created = text_response(StatusCode::CREATED, "Resource created");
        assert_eq!(response_created.status(), StatusCode::CREATED);
    }

    #[test]
    fn test_fallback_error_response() {
        // Test that the fallback error response never fails
        let response = fallback_error_response("test error");
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);

        // Test an error message containing special characters
        let response_special = fallback_error_response("error: serialization failed");
        assert_eq!(response_special.status(), StatusCode::INTERNAL_SERVER_ERROR);
    }

    /// Verifies that when JSON serialization fails,
    /// `json_response` returns the last-resort fallback error response (HTTP 500)
    #[test]
    fn test_json_response_returns_fallback_on_serialize_error() {
        use serde::ser::{Serialize, Serializer};

        /// Test type that always returns a serialization error
        ///
        /// Simulates a JSON serialization failure that exists in theory but
        /// rarely occurs in practice, to improve test coverage.
        struct AlwaysFail;

        impl Serialize for AlwaysFail {
            fn serialize<S>(&self, _: S) -> Result<S::Ok, S::Error>
            where
                S: Serializer,
            {
                Err(serde::ser::Error::custom("forced failure"))
            }
        }

        let resp = json_response(StatusCode::OK, &AlwaysFail);

        // Expect the last-resort fallback error response (HTTP 500)
        assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
    }

    /// Verifies that when HTTP Response construction fails,
    /// `build_response` falls back to the last-resort error response
    #[test]
    fn test_build_response_returns_fallback_on_invalid_header_value() {
        // A header value containing a newline is an invalid HTTP header value
        // and causes Response::builder() to return an error during construction.
        let resp = super::build_response(StatusCode::OK, "text/plain\nx", "hi".to_string());

        // Expect the last-resort fallback error response (HTTP 500)
        assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
    }
}

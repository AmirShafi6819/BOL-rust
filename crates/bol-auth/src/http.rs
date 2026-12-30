//! Minimal synchronous HTTP transport abstraction for Microsoft / Xbox Live
//! authentication requests.
//!
//! Tests inject an in-memory [`HttpTransport`]; the live client uses
//! [`UreqTransport`] over rustls (`webpki-roots`). Requests and responses hold
//! credentials, so their `Debug` implementations never print headers or bodies.

use crate::{AuthError, Result};
use std::fmt;
use std::time::Duration;
use zeroize::{Zeroize, Zeroizing};

/// HTTP method used by authentication requests.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HttpMethod {
    /// `POST` (all Microsoft / Xbox Live auth endpoints used here).
    Post,
}

impl HttpMethod {
    /// Returns the uppercase method token for the wire request line.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Post => "POST",
        }
    }
}

/// One outbound HTTP request. Header values and body may contain credentials
/// or tokens; the `Debug` impl redacts them.
#[derive(Clone)]
pub struct HttpRequest {
    /// HTTP method.
    pub method: HttpMethod,
    /// Absolute `https://` URL.
    pub url: String,
    /// Request headers in send order.
    pub headers: Vec<(String, String)>,
    /// Request body (zeroized on drop; may contain RPS tickets or XSTS tokens).
    pub body: Zeroizing<String>,
}

impl HttpRequest {
    /// Builds a `POST` request with a zeroizing body.
    #[must_use]
    pub fn post(
        url: impl Into<String>,
        headers: impl IntoIterator<Item = (String, String)>,
        body: impl Into<String>,
    ) -> Self {
        Self {
            method: HttpMethod::Post,
            url: url.into(),
            headers: headers.into_iter().collect(),
            body: Zeroizing::new(body.into()),
        }
    }

    /// Returns the first header value matching `name` case-insensitively.
    #[must_use]
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

impl fmt::Debug for HttpRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpRequest")
            .field("method", &self.method)
            .field("url", &self.url)
            .field("header_names", &self.header_names())
            .field("body_len", &self.body.len())
            .finish()
    }
}

impl HttpRequest {
    fn header_names(&self) -> Vec<&str> {
        self.headers.iter().map(|(name, _)| name.as_str()).collect()
    }
}

impl Drop for HttpRequest {
    fn drop(&mut self) {
        for (_, value) in &mut self.headers {
            value.zeroize();
        }
    }
}

/// One inbound HTTP response. Body may contain tokens; the `Debug` impl
/// redacts headers and body.
#[derive(Clone)]
pub struct HttpResponse {
    /// Numeric HTTP status code.
    pub status: u16,
    /// Response headers in receive order.
    pub headers: Vec<(String, String)>,
    /// Response body (zeroized on drop).
    pub body: Zeroizing<String>,
}

impl HttpResponse {
    /// Builds a response value (primarily for tests and custom transports).
    #[must_use]
    pub fn new(
        status: u16,
        headers: impl IntoIterator<Item = (String, String)>,
        body: impl Into<String>,
    ) -> Self {
        Self {
            status,
            headers: headers.into_iter().collect(),
            body: Zeroizing::new(body.into()),
        }
    }

    /// Returns the response body as a string slice.
    #[must_use]
    pub fn body_str(&self) -> &str {
        self.body.as_str()
    }

    /// Returns the first header value matching `name` case-insensitively.
    #[must_use]
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    /// Parses the body as JSON into `T`.
    pub fn json<T: serde::de::DeserializeOwned>(&self) -> Result<T> {
        serde_json::from_str(&self.body).map_err(|error| AuthError::Json(error.to_string()))
    }
}

impl fmt::Debug for HttpResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpResponse")
            .field("status", &self.status)
            .field(
                "header_names",
                &self
                    .headers
                    .iter()
                    .map(|(name, _)| name.as_str())
                    .collect::<Vec<_>>(),
            )
            .field("body_len", &self.body.len())
            .finish()
    }
}

impl Drop for HttpResponse {
    fn drop(&mut self) {
        for (_, value) in &mut self.headers {
            value.zeroize();
        }
    }
}

/// Injectable synchronous HTTP transport used by the Microsoft/Xbox auth flow.
pub trait HttpTransport: Send + Sync {
    /// Executes one request and returns its response. Non-2xx HTTP statuses
    /// are returned as normal [`HttpResponse`] values so callers can parse
    /// OAuth error JSON and `XErr` headers.
    fn execute(&self, request: HttpRequest) -> Result<HttpResponse>;
}

/// Production transport backed by `ureq` + rustls (`webpki-roots`).
pub struct UreqTransport {
    agent: ureq::Agent,
}

impl fmt::Debug for UreqTransport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UreqTransport").finish_non_exhaustive()
    }
}

impl Default for UreqTransport {
    fn default() -> Self {
        Self::new()
    }
}

impl UreqTransport {
    /// Creates an HTTPS-only client with redirects disabled (auth POST bodies
    /// must never be replayed to a redirect target) and bounded timeouts.
    #[must_use]
    pub fn new() -> Self {
        let agent = ureq::AgentBuilder::new()
            .redirects(0)
            .timeout_connect(Duration::from_secs(15))
            .timeout_read(Duration::from_secs(30))
            .timeout_write(Duration::from_secs(30))
            .user_agent("BOL-rust/0.1")
            .build();
        Self { agent }
    }
}

impl HttpTransport for UreqTransport {
    fn execute(&self, request: HttpRequest) -> Result<HttpResponse> {
        if !request.url.starts_with("https://") {
            return Err(AuthError::Http(
                "refusing to send authentication request over non-HTTPS URL".to_string(),
            ));
        }
        let mut builder = self.agent.request(request.method.as_str(), &request.url);
        for (name, value) in &request.headers {
            builder = builder.set(name, value);
        }
        let response = match builder.send_string(&request.body) {
            Ok(response) => response,
            Err(ureq::Error::Status(_, response)) => response,
            Err(ureq::Error::Transport(transport)) => {
                return Err(AuthError::Http(format!(
                    "{} {} transport error: {transport}",
                    request.method.as_str(),
                    request.url
                )));
            }
        };
        let status = response.status();
        let mut headers = Vec::new();
        for name in response.headers_names() {
            for value in response.all(&name) {
                headers.push((name.clone(), value.to_string()));
            }
        }
        let body = response.into_string().map_err(|error| {
            AuthError::Http(format!("failed reading HTTP response body: {error}"))
        })?;
        Ok(HttpResponse::new(status, headers, body))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_redacts_request_and_response_secrets() {
        let request = HttpRequest::post(
            "https://example.invalid/token",
            [(
                "Authorization".to_string(),
                "Bearer super-secret".to_string(),
            )],
            "refresh_token=super-secret",
        );
        let request_dbg = format!("{request:?}");
        assert!(request_dbg.contains("https://example.invalid/token"));
        assert!(!request_dbg.contains("super-secret"));

        let response = HttpResponse::new(
            200,
            [("Set-Cookie".to_string(), "session=super-secret".to_string())],
            r#"{"access_token":"super-secret"}"#,
        );
        let response_dbg = format!("{response:?}");
        assert!(response_dbg.contains("status: 200"));
        assert!(!response_dbg.contains("super-secret"));
        assert_eq!(response.header("set-cookie"), Some("session=super-secret"));
    }

    #[test]
    fn ureq_transport_rejects_plain_http() {
        let error = UreqTransport::new()
            .execute(HttpRequest::post("http://example.invalid/", [], ""))
            .unwrap_err();
        assert!(matches!(error, AuthError::Http(_)));
    }
}

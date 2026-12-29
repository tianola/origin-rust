//! Stremio account API (api.strem.io) — Phase 1.
//!
//! Shapes verified against stremio-core (see
//! notes/stremio-account-api-research.md): every call is
//! `POST https://api.strem.io/api/{method}` with a JSON body; success
//! is `{"result": …}`, failure is `{"error": {"message", "code"}}` and
//! commonly arrives with HTTP 200, so the envelope decides, not status.
//!
//! Secrets: the password exists only inside the login request; the
//! authKey is never logged, never in `Debug`, never in an error string.
//! Only the authKey is persisted (DPAPI, see session.rs).

use serde_json::{json, Value};

pub const API_BASE: &str = "https://api.strem.io";

#[derive(Clone)]
pub struct User {
    pub id: String,
    pub email: String,
    pub avatar: Option<String>,
}

impl std::fmt::Debug for User {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Email is personal data; keep it out of logs/debug output.
        write!(f, "User {{ id: {:?}, email: <redacted> }}", self.id)
    }
}

#[derive(Debug, Clone)]
pub enum ApiError {
    /// Server answered with an error envelope.
    Server { code: u64, message: String },
    /// No usable answer: offline, timeout, non-JSON, 5xx.
    Transport(String),
}

impl ApiError {
    /// Human message for the sign-in screen. Never contains secrets:
    /// server messages are shown, transport detail is summarised.
    pub fn user_message(&self) -> String {
        match self {
            ApiError::Server { code, message } => match code {
                3 => "Wrong password for this account. Check it and try again.".into(),
                2 => "No Stremio account with this email.".into(),
                33 => "This account was created with Facebook and has no password. \
                       Sign in on stremio.com to set one, then try here."
                    .into(),
                _ => format!("Stremio answered: {message}"),
            },
            ApiError::Transport(_) => {
                "Could not reach Stremio. Check your connection and try again.".into()
            }
        }
    }

    pub fn is_auth_failure(&self) -> bool {
        matches!(self, ApiError::Server { code: 2 | 3, .. })
    }
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ApiError::Server { code, message } => write!(f, "api error {code}: {message}"),
            ApiError::Transport(m) => write!(f, "transport: {m}"),
        }
    }
}

/// Transport seam: the real reqwest implementation and test mocks.
/// `post` returns the unwrapped `result` value.
pub trait ApiTransport {
    fn post(&self, method: &str, body: &Value) -> Result<Value, ApiError>;
}

pub struct ReqwestTransport {
    pub client: reqwest::blocking::Client,
}

impl ApiTransport for ReqwestTransport {
    fn post(&self, method: &str, body: &Value) -> Result<Value, ApiError> {
        let url = format!("{API_BASE}/api/{method}");
        let payload = serde_json::to_vec(body)
            .map_err(|_| ApiError::Transport("could not encode request".into()))?;
        let resp = self
            .client
            .post(&url)
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(payload)
            .timeout(std::time::Duration::from_secs(20))
            .send()
            .map_err(|e| ApiError::Transport(transport_kind(&e)))?;
        let status = resp.status();
        let text = resp
            .text()
            .map_err(|e| ApiError::Transport(transport_kind(&e)))?;
        parse_envelope(&text).map_err(|e| match e {
            ApiError::Transport(_) if !status.is_success() => {
                ApiError::Transport(format!("server answered {status}"))
            }
            other => other,
        })
    }
}

fn transport_kind(e: &reqwest::Error) -> String {
    if e.is_timeout() {
        "timed out".into()
    } else if e.is_connect() {
        "no connection".into()
    } else if let Some(s) = e.status() {
        format!("server answered {s}")
    } else {
        // Deliberately not e.to_string(): reqwest errors can embed the
        // request URL; account URLs must stay out of logs.
        "request failed".into()
    }
}

/// Unwrap `{"result": …}` / `{"error": {…}}`. Pure; unit-tested.
pub fn parse_envelope(text: &str) -> Result<Value, ApiError> {
    let v: Value = serde_json::from_str(text)
        .map_err(|_| ApiError::Transport("unreadable server answer".into()))?;
    if let Some(err) = v.get("error") {
        if !err.is_null() {
            let message = err
                .get("message")
                .and_then(|m| m.as_str())
                .unwrap_or("unknown error")
                .to_string();
            let code = err.get("code").and_then(|c| c.as_u64()).unwrap_or(0);
            return Err(ApiError::Server { code, message });
        }
    }
    match v.get("result") {
        Some(r) => Ok(r.clone()),
        None => Err(ApiError::Transport("server answer had no result".into())),
    }
}

pub fn login_body(email: &str, password: &str) -> Value {
    json!({"type": "Login", "email": email, "password": password, "facebook": false})
}

/// Parse a login result. Returns (authKey, user). The authKey is a
/// secret: callers must not log it.
pub fn parse_login_result(result: &Value) -> Result<(String, User), ApiError> {
    let auth_key = result
        .get("authKey")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ApiError::Transport("login answer had no session key".into()))?
        .to_string();
    let user = parse_user(result.get("user").unwrap_or(&Value::Null))?;
    Ok((auth_key, user))
}

/// Tolerant user parse: `getUser` returns the bare user as `result`,
/// login wraps it; accept both. Only id/email/avatar are modelled —
/// trakt tokens and other sensitive fields are dropped on the floor.
pub fn parse_user(v: &Value) -> Result<User, ApiError> {
    let inner = v.get("user").unwrap_or(v);
    let id = inner
        .get("_id")
        .and_then(|x| x.as_str())
        .unwrap_or_default()
        .to_string();
    let email = inner
        .get("email")
        .and_then(|x| x.as_str())
        .unwrap_or_default()
        .to_string();
    if id.is_empty() && email.is_empty() {
        return Err(ApiError::Transport("user answer was empty".into()));
    }
    let avatar = inner
        .get("avatar")
        .and_then(|x| x.as_str())
        .filter(|s| s.starts_with("http"))
        .map(|s| s.to_string());
    Ok(User { id, email, avatar })
}

pub fn login<T: ApiTransport>(
    transport: &T,
    email: &str,
    password: &str,
) -> Result<(String, User), ApiError> {
    let result = transport.post("login", &login_body(email, password))?;
    parse_login_result(&result)
}

pub fn get_user<T: ApiTransport>(transport: &T, auth_key: &str) -> Result<User, ApiError> {
    let result = transport.post("getUser", &json!({"type": "GetUser", "authKey": auth_key}))?;
    parse_user(&result)
}

pub fn logout<T: ApiTransport>(transport: &T, auth_key: &str) -> Result<(), ApiError> {
    transport.post("logout", &json!({"type": "Logout", "authKey": auth_key}))?;
    Ok(())
}

#[cfg(test)]
pub mod mock {
    use super::*;
    use std::cell::RefCell;

    /// Recording mock transport for sync-safety tests: queued answers
    /// per method, every call logged as (method, body-without-secrets).
    pub struct MockTransport {
        pub answers: RefCell<Vec<(String, Result<Value, ApiError>)>>,
        pub calls: RefCell<Vec<String>>,
    }

    impl MockTransport {
        pub fn new(answers: Vec<(&str, Result<Value, ApiError>)>) -> Self {
            MockTransport {
                answers: RefCell::new(
                    answers
                        .into_iter()
                        .map(|(m, r)| (m.to_string(), r))
                        .collect(),
                ),
                calls: RefCell::new(Vec::new()),
            }
        }
    }

    impl ApiTransport for MockTransport {
        fn post(&self, method: &str, _body: &Value) -> Result<Value, ApiError> {
            self.calls.borrow_mut().push(method.to_string());
            let mut answers = self.answers.borrow_mut();
            if let Some(pos) = answers.iter().position(|(m, _)| m == method) {
                answers.remove(pos).1
            } else {
                Err(ApiError::Transport(format!("no mock answer for {method}")))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn envelope_success_and_error_with_200() {
        let ok =
            parse_envelope(r#"{"result":{"authKey":"k","user":{"_id":"u1","email":"a@b.c"}}}"#)
                .unwrap();
        let (key, user) = parse_login_result(&ok).unwrap();
        assert_eq!(key, "k");
        assert_eq!(user.email, "a@b.c");
        let err =
            parse_envelope(r#"{"error":{"code":3,"message":"Wrong passphrase","wrongPass":true}}"#)
                .unwrap_err();
        assert!(err.is_auth_failure());
        assert!(err.user_message().contains("Wrong password"));
        assert!(parse_envelope("<html>502</html>").is_err());
        assert!(parse_envelope(r#"{"nope":1}"#).is_err());
    }

    #[test]
    fn user_parse_tolerant_and_redacted() {
        let bare = parse_user(&serde_json::json!({"_id":"u1","email":"a@b.c","avatar":"","trakt":{"access_token":"SECRET"}})).unwrap();
        assert!(bare.avatar.is_none());
        assert!(!format!("{bare:?}").contains("a@b.c"));
        let wrapped = parse_user(&serde_json::json!({"user":{"_id":"u2","email":"x@y.z","avatar":"https://a.example/p.png"}})).unwrap();
        assert_eq!(wrapped.id, "u2");
        assert!(wrapped.avatar.is_some());
    }

    #[test]
    fn login_body_shape() {
        let b = login_body("a@b.c", "pw");
        assert_eq!(b["type"], "Login");
        assert_eq!(b["facebook"], false);
    }
}

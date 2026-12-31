//! Legitimate Microsoft Live Connect -> Xbox Live -> Minecraft Bedrock (`766`)
//! authentication flow (`RES-004`).
//!
//! - OAuth2 device-code sign-in (or a cached refresh token in Linux Secret
//!   Service) obtains a Microsoft access token.
//! - A fresh ephemeral P-256 [`ProofKey`] signs Xbox Live device, user, title
//!   and XSTS requests.
//! - The XSTS token authorizes `multiplayer.minecraft.net/authentication`,
//!   which returns the Mojang-signed two-link identity chain bound to the
//!   session P-384 public key.
//! - [`MicrosoftAuthenticator::authenticate`] builds the final three-link
//!   chain and `clientData` through [`crate::build_online_login`].
//!
//! There is no silent fallback to offline mode: any failure returns
//! [`AuthError`] to the caller.

use crate::credential_store::{CREDENTIAL_SERVICE, SecretServiceStore};
use crate::http::{HttpRequest, HttpResponse, HttpTransport, UreqTransport};
use crate::jwt::{LEGACY_MOJANG_ROOT_KEY_B64, MOJANG_ROOT_KEY_B64};
use crate::online::{OnlineLoginRequest, build_online_login_with_roots};
use crate::proof_key::{ProofKey, ProofKeyJwk};
use crate::{AuthError, CredentialStore, Result, SessionKeyPair};
use bol_core::TargetVersion;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use uuid::Uuid;
use zeroize::Zeroizing;

/// Microsoft Live Connect OAuth2 device-code initiation endpoint.
pub const AUTH_ENDPOINT_LIVE_CONNECT: &str = "https://login.live.com/oauth20_connect.srf";
/// Microsoft Live Connect OAuth2 token / refresh endpoint.
pub const AUTH_ENDPOINT_LIVE_TOKEN: &str = "https://login.live.com/oauth20_token.srf";
/// Xbox Live User authentication endpoint.
pub const AUTH_ENDPOINT_XBL_USER: &str = "https://user.auth.xboxlive.com/user/authenticate";
/// Xbox Live Device authentication endpoint (requires P-256 ProofKey and HTTP Signature).
pub const AUTH_ENDPOINT_XBL_DEVICE: &str = "https://device.auth.xboxlive.com/device/authenticate";
/// Xbox Live Title authentication endpoint.
pub const AUTH_ENDPOINT_XBL_TITLE: &str = "https://title.auth.xboxlive.com/title/authenticate";
/// Xbox Live XSTS authorization endpoint (relying party `https://multiplayer.minecraft.net/`).
pub const AUTH_ENDPOINT_XSTS: &str = "https://xsts.auth.xboxlive.com/xsts/authorize";
/// Minecraft Bedrock legacy JWT chain endpoint (protocol `766`, `1.21.50` / `1.21.51`).
pub const AUTH_ENDPOINT_MC_BEDROCK: &str = "https://multiplayer.minecraft.net/authentication";
/// OAuth scope used for the Live Connect RPS ticket (`MBI_SSL`).
pub const AUTH_SCOPE: &str = "service::user.auth.xboxlive.com::MBI_SSL";

/// Explicit authentication mode selector (never silently falls back from Microsoft to Offline).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AuthMode {
    /// Offline self-signed username mode (`online-mode=false` servers ONLY).
    Offline,
    /// Legitimate Microsoft / Xbox Live authenticated mode.
    MicrosoftOnline,
}

/// Verified XSTS `XErr` error codes (`RES-004`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum XstsError {
    /// `2148916227`: Xbox account is banned.
    Banned,
    /// `2148916229`: guardian/account restrictions prevent online play.
    GuardianRestricted,
    /// `2148916233`: Microsoft account has no Xbox profile/Gamertag created yet.
    NoXboxProfile,
    /// `2148916234`: Xbox terms of service have not been accepted.
    TermsNotAccepted,
    /// `2148916235`: Xbox Live is unavailable in this country/region.
    RegionUnavailable,
    /// `2148916236`: proof of age is required.
    ProofOfAgeRequired,
    /// `2148916237`: account reached its playtime limit.
    PlaytimeLimitReached,
    /// `2148916238`: child/minor account must be added to a Microsoft Family group.
    ChildAccountNeedsFamily,
    /// Unrecognized `XErr` value.
    Other(u64),
}

impl XstsError {
    /// Maps a numeric Xbox XSTS `XErr` code to a typed error.
    #[must_use]
    pub const fn from_code(code: u64) -> Self {
        match code {
            2_148_916_227 => Self::Banned,
            2_148_916_229 => Self::GuardianRestricted,
            2_148_916_233 => Self::NoXboxProfile,
            2_148_916_234 => Self::TermsNotAccepted,
            2_148_916_235 => Self::RegionUnavailable,
            2_148_916_236 => Self::ProofOfAgeRequired,
            2_148_916_237 => Self::PlaytimeLimitReached,
            2_148_916_238 => Self::ChildAccountNeedsFamily,
            other => Self::Other(other),
        }
    }

    /// Returns the numeric Xbox `XErr` code.
    #[must_use]
    pub const fn code(self) -> u64 {
        match self {
            Self::Banned => 2_148_916_227,
            Self::GuardianRestricted => 2_148_916_229,
            Self::NoXboxProfile => 2_148_916_233,
            Self::TermsNotAccepted => 2_148_916_234,
            Self::RegionUnavailable => 2_148_916_235,
            Self::ProofOfAgeRequired => 2_148_916_236,
            Self::PlaytimeLimitReached => 2_148_916_237,
            Self::ChildAccountNeedsFamily => 2_148_916_238,
            Self::Other(code) => code,
        }
    }
}

impl fmt::Display for XstsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Banned => f.write_str(
                "your account is banned from Xbox Live and cannot be used for online play",
            ),
            Self::GuardianRestricted => f.write_str(
                "your account is restricted and your guardian has not granted online play permission",
            ),
            Self::NoXboxProfile => f.write_str(
                "your Microsoft account does not have an Xbox profile; create one first",
            ),
            Self::TermsNotAccepted => {
                f.write_str("your account has not accepted the Xbox terms of service")
            }
            Self::RegionUnavailable => {
                f.write_str("Xbox Live is not available in this account's region")
            }
            Self::ProofOfAgeRequired => {
                f.write_str("your account requires proof of age before signing in")
            }
            Self::PlaytimeLimitReached => {
                f.write_str("your account has reached its Xbox playtime limit")
            }
            Self::ChildAccountNeedsFamily => f.write_str(
                "your child account must be added to a Microsoft Family group by an adult",
            ),
            Self::Other(code) => write!(f, "unrecognized Xbox Live XErr {code}"),
        }
    }
}

/// Platform-specific Xbox Live title profile used for device-code and title auth.
///
/// `device_os` is the Bedrock `DeviceOS` enum value sent in `clientData` and
/// `title_id` is the protected `extraData.titleId` expected from the Bedrock
/// authentication chain; the two must stay consistent with `client_id`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AuthTitle {
    /// OAuth2 public client ID (Xbox `authTitle`).
    pub client_id: &'static str,
    /// Xbox Live `DeviceType` string.
    pub device_type: &'static str,
    /// Xbox Live device version string.
    pub device_version: &'static str,
    /// Bedrock `DeviceOS` enum value for `clientData`.
    pub device_os: i32,
    /// Xbox Live title ID expected in the Bedrock chain's `extraData.titleId`.
    pub title_id: &'static str,
}

impl AuthTitle {
    /// Nintendo Switch profile (default): `DeviceOS` 12, title `2047319603`.
    pub const NINTENDO_SWITCH: Self = Self {
        client_id: "00000000441cc96b",
        device_type: "Nintendo",
        device_version: "0.0.0",
        device_os: 12,
        title_id: "2047319603",
    };
    /// Android profile: `DeviceOS` 1, title `1739947436`.
    pub const ANDROID: Self = Self {
        client_id: "0000000048183522",
        device_type: "Android",
        device_version: "13",
        device_os: 1,
        title_id: "1739947436",
    };
    /// iOS profile: `DeviceOS` 2, title `1810924247`.
    pub const IOS: Self = Self {
        client_id: "000000004c17c01a",
        device_type: "iOS",
        device_version: "15.6.1",
        device_os: 2,
        title_id: "1810924247",
    };
    /// PlayStation profile: `DeviceOS` 11, title `2044456598`.
    pub const PLAYSTATION: Self = Self {
        client_id: "000000004827c78e",
        device_type: "PlayStation",
        device_version: "10.0.0",
        device_os: 11,
        title_id: "2044456598",
    };
}

impl Default for AuthTitle {
    fn default() -> Self {
        Self::NINTENDO_SWITCH
    }
}

/// Device-code prompt displayed to the user before polling begins.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceCodePrompt {
    /// Short code the user enters at `verification_uri`.
    pub user_code: String,
    /// Microsoft verification page URL.
    pub verification_uri: String,
    /// Optional instruction message returned by Live Connect.
    pub message: Option<String>,
    /// Lifetime of the device code in seconds.
    pub expires_in_secs: u64,
}

/// Clock, sleep, and cancellation abstraction for the authentication flow.
///
/// Production uses [`SystemEnvironment`]; tests inject deterministic clocks
/// and cancellation schedules.
pub trait AuthEnvironment: Send + Sync {
    /// Current Unix timestamp in seconds.
    fn now_unix_secs(&self) -> Result<i64>;
    /// Current Unix timestamp in milliseconds (defaults to `now_unix_secs * 1000`).
    fn now_unix_millis(&self) -> Result<i64> {
        self.now_unix_secs()?
            .checked_mul(1000)
            .ok_or(AuthError::InvalidResponse("system clock out of range"))
    }
    /// Sleeps for `duration`, returning early if cancelled.
    fn sleep(&self, duration: Duration);
    /// Returns `true` once the caller has requested cancellation.
    fn is_cancelled(&self) -> bool;
}

/// Production environment backed by the system clock and thread sleep, with
/// a shared cancellation flag for client shutdown.
#[derive(Debug, Clone, Default)]
pub struct SystemEnvironment {
    cancelled: Arc<AtomicBool>,
}

impl SystemEnvironment {
    /// Creates an uncancelled system environment.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates an environment sharing the supplied cancellation flag.
    #[must_use]
    pub fn with_cancellation_flag(cancelled: Arc<AtomicBool>) -> Self {
        Self { cancelled }
    }

    /// Requests cancellation of in-progress sign-in polling.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }
}

impl AuthEnvironment for SystemEnvironment {
    fn now_unix_secs(&self) -> Result<i64> {
        let duration = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| AuthError::InvalidResponse("system clock is before the Unix epoch"))?;
        i64::try_from(duration.as_secs())
            .map_err(|_| AuthError::InvalidResponse("system clock out of range"))
    }

    fn now_unix_millis(&self) -> Result<i64> {
        let duration = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| AuthError::InvalidResponse("system clock is before the Unix epoch"))?;
        i64::try_from(duration.as_millis())
            .map_err(|_| AuthError::InvalidResponse("system clock out of range"))
    }

    fn sleep(&self, duration: Duration) {
        let Some(deadline) = Instant::now().checked_add(duration) else {
            while !self.is_cancelled() {
                std::thread::sleep(Duration::from_millis(100));
            }
            return;
        };
        while !self.is_cancelled() {
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            let remaining = deadline.saturating_duration_since(now);
            std::thread::sleep(remaining.min(Duration::from_millis(100)));
        }
    }

    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }
}

/// Per-login parameters needed to build the final online `clientData` and chain.
#[derive(Debug, Clone, Copy)]
pub struct MicrosoftAuthContext<'a> {
    /// Target Bedrock version (`1.21.51` or `1.21.50`).
    pub version: TargetVersion,
    /// Target server address string (`host:port`) for `clientData.ServerAddress`.
    pub server_address: &'a str,
    /// Language code (e.g. `"en_US"`).
    pub language_code: &'a str,
    /// Stable client/device UUID.
    pub device_id: Uuid,
    /// Random per-session ID.
    pub client_random_id: i64,
}

/// Redacted container holding live Bedrock auth chain material in memory.
#[derive(Clone)]
pub struct MicrosoftAuthCredentials {
    /// Auth mode that produced these credentials.
    pub mode: AuthMode,
    /// Mojang-signed or self-signed JSON chain (`{"chain":[...]}`).
    pub chain_json: Zeroizing<String>,
    /// Compact `clientData` JWT.
    pub client_data_jwt: Zeroizing<String>,
}

impl MicrosoftAuthCredentials {
    /// Builds a credentials container from raw chain material.
    ///
    /// Production code should use [`MicrosoftAuthenticator::authenticate`],
    /// which validates signatures and the pinned Mojang chain root before
    /// constructing credentials.
    #[must_use]
    pub fn new(
        mode: AuthMode,
        chain_json: impl Into<String>,
        client_data_jwt: impl Into<String>,
    ) -> Self {
        Self {
            mode,
            chain_json: Zeroizing::new(chain_json.into()),
            client_data_jwt: Zeroizing::new(client_data_jwt.into()),
        }
    }
}

impl fmt::Debug for MicrosoftAuthCredentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MicrosoftAuthCredentials")
            .field("mode", &self.mode)
            .finish_non_exhaustive()
    }
}

struct OAuthTokens {
    access_token: Zeroizing<String>,
    refresh_token: Zeroizing<String>,
}

#[derive(Deserialize, Default)]
struct OAuthResponse {
    #[serde(default)]
    access_token: Option<String>,
    #[serde(default)]
    refresh_token: Option<String>,
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    error_description: Option<String>,
}

#[derive(Deserialize)]
struct DeviceCodeResponse {
    device_code: String,
    user_code: String,
    verification_uri: String,
    expires_in: u64,
    interval: u64,
    #[serde(default)]
    message: Option<String>,
}

/// Production Microsoft/Xbox Live authenticator.
///
/// Wrap transactions in a single call to [`Self::authenticate`]; the flow is
/// synchronous and intended to run on a background worker so device-code
/// prompts can be forwarded to the UI without blocking the event loop.
pub struct MicrosoftAuthenticator {
    title: AuthTitle,
    transport: Arc<dyn HttpTransport>,
    store: Arc<dyn CredentialStore>,
    environment: Arc<dyn AuthEnvironment>,
    trusted_roots: Vec<String>,
}

impl fmt::Debug for MicrosoftAuthenticator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MicrosoftAuthenticator")
            .field("title", &self.title)
            .finish_non_exhaustive()
    }
}

impl MicrosoftAuthenticator {
    /// Creates an authenticator with injected transport, credential store,
    /// environment, and the default Nintendo Switch title profile.
    #[must_use]
    pub fn new(
        title: AuthTitle,
        transport: Arc<dyn HttpTransport>,
        store: Arc<dyn CredentialStore>,
        environment: Arc<dyn AuthEnvironment>,
    ) -> Self {
        Self {
            title,
            transport,
            store,
            environment,
            trusted_roots: vec![
                MOJANG_ROOT_KEY_B64.to_owned(),
                LEGACY_MOJANG_ROOT_KEY_B64.to_owned(),
            ],
        }
    }

    /// Creates the production authenticator using HTTPS (`ureq` + rustls),
    /// Linux Secret Service storage, and the system clock.
    #[must_use]
    pub fn with_production(title: AuthTitle) -> Self {
        Self::new(
            title,
            Arc::new(UreqTransport::new()),
            Arc::new(SecretServiceStore::new()),
            Arc::new(SystemEnvironment::new()),
        )
    }

    /// Returns the configured title profile.
    #[must_use]
    pub const fn title(&self) -> AuthTitle {
        self.title
    }

    /// Runs the complete sign-in flow and returns credentials for a Bedrock
    /// login packet.
    ///
    /// A cached refresh token is used when present; otherwise a device code is
    /// requested and `on_prompt` is called with the code and verification URL.
    /// The function never falls back to offline credentials.
    pub fn authenticate<F>(
        &self,
        context: &MicrosoftAuthContext<'_>,
        keypair: &SessionKeyPair,
        mut on_prompt: F,
    ) -> Result<MicrosoftAuthCredentials>
    where
        F: FnMut(&DeviceCodePrompt),
    {
        self.ensure_not_cancelled()?;
        let mut tokens = self.acquire_msa_tokens(&mut on_prompt)?;
        let mut last_error = None;

        // Match vanilla/prismarine resilience: retry the Xbox/Bedrock chain
        // step up to two more times with a forced MSA refresh.
        for attempt in 0..=2 {
            self.ensure_not_cancelled()?;
            match self.authenticate_with_access_token(context, keypair, &tokens.access_token) {
                Ok(credentials) => return Ok(credentials),
                Err(AuthError::Cancelled) => return Err(AuthError::Cancelled),
                Err(error) => {
                    last_error = Some(error);
                    if attempt == 2 {
                        break;
                    }
                    self.ensure_not_cancelled()?;
                    tokens = self.refresh_tokens(tokens.refresh_token.as_str())?;
                }
            }
        }

        Err(last_error.unwrap_or(AuthError::InvalidResponse("authentication failed")))
    }

    fn authenticate_with_access_token(
        &self,
        context: &MicrosoftAuthContext<'_>,
        keypair: &SessionKeyPair,
        access_token: &str,
    ) -> Result<MicrosoftAuthCredentials> {
        let chain_json = self.request_bedrock_chain(access_token, keypair)?;
        let now_unix_secs = self.environment.now_unix_secs()?;
        let roots: Vec<&str> = self.trusted_roots.iter().map(String::as_str).collect();
        let bundle = build_online_login_with_roots(
            keypair,
            &OnlineLoginRequest {
                chain_json: chain_json.as_str(),
                version: context.version,
                server_address: context.server_address,
                language_code: context.language_code,
                device_id: context.device_id,
                client_random_id: context.client_random_id,
                device_os: self.title.device_os,
                expected_title_id: Some(self.title.title_id),
                now_unix_secs,
            },
            &roots,
        )?;
        Ok(MicrosoftAuthCredentials {
            mode: AuthMode::MicrosoftOnline,
            chain_json: Zeroizing::new(bundle.chain_json),
            client_data_jwt: Zeroizing::new(bundle.client_data_jwt),
        })
    }

    fn ensure_not_cancelled(&self) -> Result<()> {
        if self.environment.is_cancelled() {
            Err(AuthError::Cancelled)
        } else {
            Ok(())
        }
    }

    fn acquire_msa_tokens<F>(&self, on_prompt: &mut F) -> Result<OAuthTokens>
    where
        F: FnMut(&DeviceCodePrompt),
    {
        if let Some(cached_refresh) = self.store.load(CREDENTIAL_SERVICE, self.title.client_id)? {
            match self.refresh_tokens(cached_refresh.as_str()) {
                Ok(tokens) => return Ok(tokens),
                Err(AuthError::OAuth { code, .. }) if is_invalid_grant(&code) => {
                    self.store
                        .delete(CREDENTIAL_SERVICE, self.title.client_id)?;
                }
                Err(error) => return Err(error),
            }
        }
        self.device_code_oauth(on_prompt)
    }

    fn refresh_tokens(&self, refresh_token: &str) -> Result<OAuthTokens> {
        self.ensure_not_cancelled()?;
        let body = form_body(&[
            ("scope", AUTH_SCOPE),
            ("client_id", self.title.client_id),
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh_token),
        ]);
        let request = HttpRequest::post(
            AUTH_ENDPOINT_LIVE_TOKEN,
            [(
                "Content-Type".to_owned(),
                "application/x-www-form-urlencoded".to_owned(),
            )],
            body.as_str(),
        );
        let response = self.transport.execute(request)?;
        if !is_success(response.status) {
            return Err(oauth_status_error(&response, "token refresh"));
        }
        let tokens = parse_oauth_tokens(&response, "malformed token refresh response")?;
        self.store.store(
            CREDENTIAL_SERVICE,
            self.title.client_id,
            tokens.refresh_token.as_str(),
        )?;
        Ok(tokens)
    }

    fn device_code_oauth<F>(&self, on_prompt: &mut F) -> Result<OAuthTokens>
    where
        F: FnMut(&DeviceCodePrompt),
    {
        self.ensure_not_cancelled()?;
        let start_body = form_body(&[
            ("scope", AUTH_SCOPE),
            ("client_id", self.title.client_id),
            ("response_type", "device_code"),
        ]);
        let start_request = HttpRequest::post(
            AUTH_ENDPOINT_LIVE_CONNECT,
            [(
                "Content-Type".to_owned(),
                "application/x-www-form-urlencoded".to_owned(),
            )],
            start_body.as_str(),
        );
        let start_response = self.transport.execute(start_request)?;
        if !is_success(start_response.status) {
            return Err(oauth_status_error(&start_response, "device-code start"));
        }
        let cookie = start_response
            .header("set-cookie")
            .and_then(|raw| raw.split(';').next())
            .map(str::trim)
            .filter(|pair| !pair.is_empty())
            .map(|pair| Zeroizing::new(pair.to_owned()));
        let started_ms = self.environment.now_unix_millis()?;

        let details: DeviceCodeResponse = serde_json::from_str(start_response.body_str())
            .map_err(|_| AuthError::InvalidResponse("malformed device-code response"))?;
        if details.device_code.is_empty()
            || details.user_code.is_empty()
            || details.verification_uri.is_empty()
            || details.expires_in == 0
            || details.interval == 0
        {
            return Err(AuthError::InvalidResponse("malformed device-code response"));
        }
        let DeviceCodeResponse {
            device_code,
            user_code,
            verification_uri,
            expires_in,
            interval,
            message,
        } = details;

        let prompt = DeviceCodePrompt {
            user_code,
            verification_uri,
            message,
            expires_in_secs: expires_in,
        };
        on_prompt(&prompt);
        self.ensure_not_cancelled()?;

        let expires_ms = expires_in
            .checked_mul(1000)
            .and_then(|ms| i64::try_from(ms).ok())
            .ok_or(AuthError::InvalidResponse(
                "device-code lifetime out of range",
            ))?;
        let deadline_ms = started_ms
            .checked_add(expires_ms)
            .and_then(|deadline| deadline.checked_sub(100))
            .ok_or(AuthError::InvalidResponse(
                "device-code lifetime out of range",
            ))?;
        let mut interval_ms = interval
            .checked_mul(1000)
            .ok_or(AuthError::InvalidResponse(
                "device-code interval out of range",
            ))?;

        loop {
            self.ensure_not_cancelled()?;
            let now_ms = self.environment.now_unix_millis()?;
            if now_ms >= deadline_ms {
                return Err(AuthError::DeviceCodeExpired);
            }
            let lifetime_ms = u64::try_from(deadline_ms.saturating_add(100).saturating_sub(now_ms))
                .unwrap_or(u64::MAX);
            self.environment
                .sleep(Duration::from_millis(interval_ms.min(lifetime_ms)));
            self.ensure_not_cancelled()?;
            if self.environment.now_unix_millis()? >= deadline_ms {
                return Err(AuthError::DeviceCodeExpired);
            }

            let poll_url = format!(
                "{}?client_id={}",
                AUTH_ENDPOINT_LIVE_TOKEN, self.title.client_id
            );
            let mut headers = vec![(
                "Content-Type".to_owned(),
                "application/x-www-form-urlencoded".to_owned(),
            )];
            if let Some(pair) = &cookie {
                headers.push(("Cookie".to_owned(), pair.to_string()));
            }
            let poll_body = form_body(&[
                ("client_id", self.title.client_id),
                ("device_code", &device_code),
                ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
            ]);
            let poll_request = HttpRequest::post(poll_url, headers, poll_body.as_str());
            let poll_response = self.transport.execute(poll_request)?;
            let parsed: Option<OAuthResponse> = serde_json::from_str(poll_response.body_str()).ok();

            if is_success(poll_response.status) {
                let mut parsed = parsed.ok_or(AuthError::InvalidResponse(
                    "malformed device-code token response",
                ))?;
                if let Some(error) = parsed.error.take().filter(|code| !code.is_empty()) {
                    if error == "expired_token" {
                        return Err(AuthError::DeviceCodeExpired);
                    }
                    return Err(AuthError::OAuth {
                        code: error,
                        description: parsed.error_description.unwrap_or_default(),
                    });
                }
                let tokens = oauth_into_tokens(parsed)?;
                self.store.store(
                    CREDENTIAL_SERVICE,
                    self.title.client_id,
                    tokens.refresh_token.as_str(),
                )?;
                return Ok(tokens);
            }

            let parsed = parsed.unwrap_or_default();
            match parsed.error.as_deref() {
                Some("authorization_pending") => continue,
                Some("slow_down") => {
                    interval_ms = interval_ms.saturating_add(5000);
                    continue;
                }
                Some("expired_token") => return Err(AuthError::DeviceCodeExpired),
                Some(code) if !code.is_empty() => {
                    return Err(AuthError::OAuth {
                        code: code.to_owned(),
                        description: parsed.error_description.unwrap_or_default(),
                    });
                }
                _ => {
                    return Err(AuthError::HttpStatus {
                        step: "device-code poll",
                        status: poll_response.status,
                    });
                }
            }
        }
    }
}

fn form_body(fields: &[(&str, &str)]) -> Zeroizing<String> {
    let mut body = Zeroizing::new(String::new());
    for (index, (key, value)) in fields.iter().enumerate() {
        if index > 0 {
            body.push('&');
        }
        for byte in form_urlencoded::byte_serialize(key.as_bytes()) {
            body.push_str(byte);
        }
        body.push('=');
        for byte in form_urlencoded::byte_serialize(value.as_bytes()) {
            body.push_str(byte);
        }
    }
    body
}

fn is_success(status: u16) -> bool {
    (200..300).contains(&status)
}

fn is_invalid_grant(code: &str) -> bool {
    matches!(code, "invalid_grant" | "invalid_token" | "expired_token")
}

fn oauth_status_error(response: &HttpResponse, step: &'static str) -> AuthError {
    if let Ok(parsed) = serde_json::from_str::<OAuthResponse>(response.body_str())
        && let Some(code) = parsed.error.filter(|code| !code.is_empty())
    {
        return AuthError::OAuth {
            code,
            description: parsed.error_description.unwrap_or_default(),
        };
    }
    AuthError::HttpStatus {
        step,
        status: response.status,
    }
}

fn parse_oauth_tokens(response: &HttpResponse, invalid: &'static str) -> Result<OAuthTokens> {
    let parsed: OAuthResponse = serde_json::from_str(response.body_str())
        .map_err(|_| AuthError::InvalidResponse(invalid))?;
    oauth_into_tokens(parsed)
}

fn oauth_into_tokens(parsed: OAuthResponse) -> Result<OAuthTokens> {
    if let Some(code) = parsed.error.filter(|code| !code.is_empty()) {
        return Err(AuthError::OAuth {
            code,
            description: parsed.error_description.unwrap_or_default(),
        });
    }
    let access_token = parsed
        .access_token
        .filter(|value| !value.is_empty())
        .ok_or(AuthError::InvalidResponse(
            "OAuth token response missing access_token or refresh_token",
        ))?;
    let refresh_token = parsed
        .refresh_token
        .filter(|value| !value.is_empty())
        .ok_or(AuthError::InvalidResponse(
            "OAuth token response missing access_token or refresh_token",
        ))?;
    Ok(OAuthTokens {
        access_token: Zeroizing::new(access_token),
        refresh_token: Zeroizing::new(refresh_token),
    })
}

#[derive(Serialize)]
struct XboxDeviceProperties<'a> {
    #[serde(rename = "AuthMethod")]
    auth_method: &'static str,
    #[serde(rename = "Id")]
    id: &'a str,
    #[serde(rename = "DeviceType")]
    device_type: &'a str,
    #[serde(rename = "SerialNumber")]
    serial_number: &'a str,
    #[serde(rename = "Version")]
    version: &'a str,
    #[serde(rename = "ProofKey")]
    proof_key: &'a ProofKeyJwk,
}

#[derive(Serialize)]
struct XboxDeviceRequest<'a> {
    #[serde(rename = "Properties")]
    properties: XboxDeviceProperties<'a>,
    #[serde(rename = "RelyingParty")]
    relying_party: &'static str,
    #[serde(rename = "TokenType")]
    token_type: &'static str,
}

#[derive(Serialize)]
struct XboxUserProperties<'a> {
    #[serde(rename = "AuthMethod")]
    auth_method: &'static str,
    #[serde(rename = "SiteName")]
    site_name: &'static str,
    #[serde(rename = "RpsTicket")]
    rps_ticket: &'a str,
}

#[derive(Serialize)]
struct XboxUserRequest<'a> {
    #[serde(rename = "RelyingParty")]
    relying_party: &'static str,
    #[serde(rename = "TokenType")]
    token_type: &'static str,
    #[serde(rename = "Properties")]
    properties: XboxUserProperties<'a>,
}

#[derive(Serialize)]
struct XboxTitleProperties<'a> {
    #[serde(rename = "AuthMethod")]
    auth_method: &'static str,
    #[serde(rename = "DeviceToken")]
    device_token: &'a str,
    #[serde(rename = "RpsTicket")]
    rps_ticket: &'a str,
    #[serde(rename = "SiteName")]
    site_name: &'static str,
    #[serde(rename = "ProofKey")]
    proof_key: &'a ProofKeyJwk,
}

#[derive(Serialize)]
struct XboxTitleRequest<'a> {
    #[serde(rename = "Properties")]
    properties: XboxTitleProperties<'a>,
    #[serde(rename = "RelyingParty")]
    relying_party: &'static str,
    #[serde(rename = "TokenType")]
    token_type: &'static str,
}

#[derive(Serialize)]
struct XboxXstsProperties<'a> {
    #[serde(rename = "UserTokens")]
    user_tokens: [&'a str; 1],
    #[serde(rename = "DeviceToken")]
    device_token: &'a str,
    #[serde(rename = "TitleToken")]
    title_token: &'a str,
    #[serde(rename = "ProofKey")]
    proof_key: &'a ProofKeyJwk,
    #[serde(rename = "SandboxId")]
    sandbox_id: &'static str,
}

#[derive(Serialize)]
struct XboxXstsRequest<'a> {
    #[serde(rename = "RelyingParty")]
    relying_party: &'static str,
    #[serde(rename = "TokenType")]
    token_type: &'static str,
    #[serde(rename = "Properties")]
    properties: XboxXstsProperties<'a>,
}

#[derive(Deserialize)]
struct XboxTokenResponse {
    #[serde(rename = "Token")]
    token: String,
}

#[derive(Deserialize)]
struct XstsXui {
    uhs: String,
}

#[derive(Deserialize)]
struct XstsDisplayClaims {
    xui: Vec<XstsXui>,
}

#[derive(Deserialize)]
struct XstsResponse {
    #[serde(rename = "Token")]
    token: String,
    #[serde(rename = "DisplayClaims")]
    display_claims: XstsDisplayClaims,
}

struct XstsAuthority {
    token: Zeroizing<String>,
    user_hash: Zeroizing<String>,
}

#[derive(Serialize)]
struct ChainAuthRequest<'a> {
    #[serde(rename = "identityPublicKey")]
    identity_public_key: &'a str,
}

#[derive(Deserialize, Serialize)]
struct BedrockChainResponse {
    chain: Vec<String>,
}

fn serialize_zeroizing<T: Serialize>(value: &T) -> Result<Zeroizing<String>> {
    serde_json::to_string(value)
        .map(Zeroizing::new)
        .map_err(|error| AuthError::Json(error.to_string()))
}

fn extract_xerr(response: &HttpResponse) -> Option<XstsError> {
    if let Some(raw) = response.header("x-err")
        && let Ok(code) = raw.trim().parse::<u64>()
    {
        return Some(XstsError::from_code(code));
    }
    let body: Value = serde_json::from_str(response.body_str()).ok()?;
    let value = body.get("XErr")?;
    let code = match value {
        Value::Number(number) => number.as_u64()?,
        Value::String(text) => text.trim().parse::<u64>().ok()?,
        _ => return None,
    };
    Some(XstsError::from_code(code))
}

impl MicrosoftAuthenticator {
    fn signed_xbox_request(
        &self,
        url: &'static str,
        path: &'static str,
        body: &str,
        proof_key: &ProofKey,
        user_headers: bool,
    ) -> Result<HttpRequest> {
        let timestamp = self.environment.now_unix_secs()?;
        let signature = proof_key.sign_request("POST", path, "", body, timestamp)?;
        let contract_version = if user_headers { "2" } else { "1" };
        let mut headers = vec![
            (
                "Cache-Control".to_owned(),
                "no-store, must-revalidate, no-cache".to_owned(),
            ),
            (
                "x-xbl-contract-version".to_owned(),
                contract_version.to_owned(),
            ),
            ("Content-Type".to_owned(), "application/json".to_owned()),
        ];
        if user_headers {
            headers.push(("accept".to_owned(), "application/json".to_owned()));
        }
        headers.push(("Signature".to_owned(), signature));
        Ok(HttpRequest::post(url, headers, body))
    }

    fn execute_xbox_token(
        &self,
        step: &'static str,
        url: &'static str,
        path: &'static str,
        body: &str,
        proof_key: &ProofKey,
        user_headers: bool,
    ) -> Result<Zeroizing<String>> {
        let request = self.signed_xbox_request(url, path, body, proof_key, user_headers)?;
        let response = self.transport.execute(request)?;
        if !is_success(response.status) {
            return Err(AuthError::XboxLive {
                step,
                status: response.status,
                xerr: extract_xerr(&response),
            });
        }
        let parsed: XboxTokenResponse = serde_json::from_str(response.body_str())
            .map_err(|_| AuthError::InvalidResponse("malformed Xbox Live token response"))?;
        if parsed.token.is_empty() {
            return Err(AuthError::InvalidResponse(
                "Xbox Live token response is empty",
            ));
        }
        Ok(Zeroizing::new(parsed.token))
    }

    fn execute_xsts(&self, body: &str, proof_key: &ProofKey) -> Result<XstsAuthority> {
        let request = self.signed_xbox_request(
            AUTH_ENDPOINT_XSTS,
            "/xsts/authorize",
            body,
            proof_key,
            false,
        )?;
        let response = self.transport.execute(request)?;
        if !is_success(response.status) {
            return Err(AuthError::XboxLive {
                step: "xsts/authorize",
                status: response.status,
                xerr: extract_xerr(&response),
            });
        }
        let parsed: XstsResponse = serde_json::from_str(response.body_str())
            .map_err(|_| AuthError::InvalidResponse("malformed XSTS response"))?;
        if parsed.token.is_empty() {
            return Err(AuthError::InvalidResponse("XSTS response missing token"));
        }
        let user_hash = parsed
            .display_claims
            .xui
            .into_iter()
            .next()
            .map(|entry| entry.uhs)
            .filter(|uhs| !uhs.is_empty())
            .ok_or(AuthError::InvalidResponse(
                "XSTS response missing user hash",
            ))?;
        Ok(XstsAuthority {
            token: Zeroizing::new(parsed.token),
            user_hash: Zeroizing::new(user_hash),
        })
    }

    fn request_bedrock_chain(
        &self,
        access_token: &str,
        keypair: &SessionKeyPair,
    ) -> Result<Zeroizing<String>> {
        self.ensure_not_cancelled()?;
        let proof_key = ProofKey::generate()?;
        let jwk = proof_key.jwk();

        let device_id = format!("{{{}}}", Uuid::new_v4());
        let serial_number = format!("{{{}}}", Uuid::new_v4());
        let device_payload = XboxDeviceRequest {
            properties: XboxDeviceProperties {
                auth_method: "ProofOfPossession",
                id: &device_id,
                device_type: self.title.device_type,
                serial_number: &serial_number,
                version: self.title.device_version,
                proof_key: &jwk,
            },
            relying_party: "http://auth.xboxlive.com",
            token_type: "JWT",
        };
        let device_body = serialize_zeroizing(&device_payload)?;
        let device_token = self.execute_xbox_token(
            "device/authenticate",
            AUTH_ENDPOINT_XBL_DEVICE,
            "/device/authenticate",
            device_body.as_str(),
            &proof_key,
            false,
        )?;

        let user_ticket = Zeroizing::new(format!("t={access_token}"));
        let user_payload = XboxUserRequest {
            relying_party: "http://auth.xboxlive.com",
            token_type: "JWT",
            properties: XboxUserProperties {
                auth_method: "RPS",
                site_name: "user.auth.xboxlive.com",
                rps_ticket: user_ticket.as_str(),
            },
        };
        let user_body = serialize_zeroizing(&user_payload)?;
        let user_token = self.execute_xbox_token(
            "user/authenticate",
            AUTH_ENDPOINT_XBL_USER,
            "/user/authenticate",
            user_body.as_str(),
            &proof_key,
            true,
        )?;

        let title_payload = XboxTitleRequest {
            properties: XboxTitleProperties {
                auth_method: "RPS",
                device_token: device_token.as_str(),
                rps_ticket: user_ticket.as_str(),
                site_name: "user.auth.xboxlive.com",
                proof_key: &jwk,
            },
            relying_party: "http://auth.xboxlive.com",
            token_type: "JWT",
        };
        let title_body = serialize_zeroizing(&title_payload)?;
        let title_token = self.execute_xbox_token(
            "title/authenticate",
            AUTH_ENDPOINT_XBL_TITLE,
            "/title/authenticate",
            title_body.as_str(),
            &proof_key,
            false,
        )?;

        let xsts_payload = XboxXstsRequest {
            relying_party: "https://multiplayer.minecraft.net/",
            token_type: "JWT",
            properties: XboxXstsProperties {
                user_tokens: [user_token.as_str()],
                device_token: device_token.as_str(),
                title_token: title_token.as_str(),
                proof_key: &jwk,
                sandbox_id: "RETAIL",
            },
        };
        let xsts_body = serialize_zeroizing(&xsts_payload)?;
        let xsts = self.execute_xsts(xsts_body.as_str(), &proof_key)?;

        self.ensure_not_cancelled()?;
        let identity_public_key = keypair.public_key_spki_b64()?;
        let chain_body = serialize_zeroizing(&ChainAuthRequest {
            identity_public_key: &identity_public_key,
        })?;
        let authorization = Zeroizing::new(format!(
            "XBL3.0 x={};{}",
            xsts.user_hash.as_str(),
            xsts.token.as_str()
        ));
        let headers = vec![
            ("Content-Type".to_owned(), "application/json".to_owned()),
            ("Authorization".to_owned(), authorization.to_string()),
            ("User-Agent".to_owned(), "MCPE/UWP".to_owned()),
        ];
        let request = HttpRequest::post(AUTH_ENDPOINT_MC_BEDROCK, headers, chain_body.as_str());
        let response = self.transport.execute(request)?;
        if !is_success(response.status) {
            return Err(AuthError::HttpStatus {
                step: "minecraft/authentication",
                status: response.status,
            });
        }
        let parsed: BedrockChainResponse = serde_json::from_str(response.body_str())
            .map_err(|_| AuthError::InvalidResponse("malformed Bedrock auth chain response"))?;
        if parsed.chain.len() != 2 || parsed.chain.iter().any(String::is_empty) {
            return Err(AuthError::InvalidResponse(
                "Bedrock auth chain must contain exactly 2 non-empty tokens",
            ));
        }
        serialize_zeroizing(&parsed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MemoryCredentialStore;
    use crate::jwt::{sign_es384_jwt, verify_es384_jwt};
    use base64::Engine;
    use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
    use p256::ecdsa::signature::Verifier;
    use p256::ecdsa::{Signature, VerifyingKey};
    use serde_json::{Value, json};
    use std::collections::VecDeque;
    use std::sync::Mutex;

    const BASE_NOW_SECS: i64 = 1_700_000_000;

    #[derive(Clone, Debug)]
    struct RecordedRequest {
        url: String,
        headers: Vec<(String, String)>,
        body: String,
    }

    struct FakeTransport {
        queue: Mutex<VecDeque<HttpResponse>>,
        requests: Mutex<Vec<RecordedRequest>>,
    }

    impl FakeTransport {
        fn new(responses: Vec<HttpResponse>) -> Self {
            Self {
                queue: Mutex::new(responses.into()),
                requests: Mutex::new(Vec::new()),
            }
        }

        fn take_requests(&self) -> Vec<RecordedRequest> {
            std::mem::take(&mut *self.requests.lock().unwrap())
        }
    }

    impl HttpTransport for FakeTransport {
        fn execute(&self, request: HttpRequest) -> Result<HttpResponse> {
            self.requests.lock().unwrap().push(RecordedRequest {
                url: request.url.clone(),
                headers: request.headers.clone(),
                body: request.body.to_string(),
            });
            self.queue
                .lock()
                .unwrap()
                .pop_front()
                .ok_or_else(|| AuthError::Http("fake transport queue exhausted".to_owned()))
        }
    }

    struct FakeEnv {
        now_ms: Mutex<i64>,
        sleeps: Mutex<Vec<u64>>,
        cancelled: AtomicBool,
    }

    impl FakeEnv {
        fn new(now_secs: i64) -> Self {
            Self {
                now_ms: Mutex::new(now_secs * 1000),
                sleeps: Mutex::new(Vec::new()),
                cancelled: AtomicBool::new(false),
            }
        }

        fn cancel(&self) {
            self.cancelled.store(true, Ordering::SeqCst);
        }

        fn now_secs(&self) -> i64 {
            *self.now_ms.lock().unwrap() / 1000
        }

        fn sleeps(&self) -> Vec<u64> {
            self.sleeps.lock().unwrap().clone()
        }
    }

    impl AuthEnvironment for FakeEnv {
        fn now_unix_secs(&self) -> Result<i64> {
            Ok(self.now_secs())
        }

        fn now_unix_millis(&self) -> Result<i64> {
            Ok(*self.now_ms.lock().unwrap())
        }

        fn sleep(&self, duration: Duration) {
            self.sleeps
                .lock()
                .unwrap()
                .push(u64::try_from(duration.as_millis()).unwrap());
            *self.now_ms.lock().unwrap() += i64::try_from(duration.as_millis()).unwrap();
        }

        fn is_cancelled(&self) -> bool {
            self.cancelled.load(Ordering::SeqCst)
        }
    }

    struct SyntheticChain {
        chain_json: String,
        root_spki: String,
        client_spki: String,
    }

    fn synthetic_chain(client: &SessionKeyPair, title_id: &str) -> SyntheticChain {
        let root = SessionKeyPair::generate().unwrap();
        let intermediate = SessionKeyPair::generate().unwrap();
        let root_spki = root.public_key_spki_b64().unwrap();
        let intermediate_spki = intermediate.public_key_spki_b64().unwrap();
        let client_spki = client.public_key_spki_b64().unwrap();
        let link0 = sign_es384_jwt(
            &root,
            &json!({
                "certificateAuthority": true,
                "identityPublicKey": intermediate_spki,
                "nbf": BASE_NOW_SECS - 60,
                "exp": BASE_NOW_SECS + 3600,
                "iss": "Mojang"
            }),
        )
        .unwrap();
        let link1 = sign_es384_jwt(
            &intermediate,
            &json!({
                "certificateAuthority": true,
                "identityPublicKey": client_spki,
                "extraData": {
                    "displayName": "OnlinePlayer",
                    "identity": "11111111-2222-4333-8444-555555555555",
                    "XUID": "2535427801234567",
                    "titleId": title_id
                },
                "nbf": BASE_NOW_SECS - 60,
                "exp": BASE_NOW_SECS + 3600,
                "iss": "Mojang"
            }),
        )
        .unwrap();
        SyntheticChain {
            chain_json: serde_json::to_string(&json!({ "chain": [link0, link1] })).unwrap(),
            root_spki,
            client_spki,
        }
    }

    fn response(status: u16, body: impl Into<String>) -> HttpResponse {
        HttpResponse::new(status, Vec::new(), body)
    }

    fn response_with(
        headers: &[(&str, &str)],
        status: u16,
        body: impl Into<String>,
    ) -> HttpResponse {
        HttpResponse::new(
            status,
            headers
                .iter()
                .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
                .collect::<Vec<_>>(),
            body,
        )
    }

    fn device_start_response() -> HttpResponse {
        response_with(
            &[("Set-Cookie", "MSPRequ=cookie123; path=/; HttpOnly")],
            200,
            json!({
                "device_code": "DEV-CODE-SECRET",
                "user_code": "ABCD-EFGH",
                "verification_uri": "https://microsoft.com/link",
                "expires_in": 900,
                "interval": 1,
                "message": "Open the link and enter the code"
            })
            .to_string(),
        )
    }

    fn oauth_token_response(access: &str, refresh: &str) -> HttpResponse {
        response(
            200,
            json!({
                "access_token": access,
                "refresh_token": refresh,
                "expires_in": 3600
            })
            .to_string(),
        )
    }

    fn xbox_token_response(token: &str) -> HttpResponse {
        response(200, json!({ "Token": token }).to_string())
    }

    fn xsts_response(token: &str, uhs: &str) -> HttpResponse {
        response(
            200,
            json!({
                "Token": token,
                "DisplayClaims": {"xui": [{"uhs": uhs, "xid": "2535427801234567"}]}
            })
            .to_string(),
        )
    }

    fn chain_success_responses(chain_json: &str) -> Vec<HttpResponse> {
        vec![
            xbox_token_response("device-token-secret"),
            xbox_token_response("user-token-secret"),
            xbox_token_response("title-token-secret"),
            xsts_response("xsts-token-secret", "user-hash-secret"),
            response(200, chain_json),
        ]
    }

    fn full_success_responses(chain_json: &str) -> Vec<HttpResponse> {
        let mut responses = vec![
            device_start_response(),
            response(
                400,
                json!({
                    "error": "authorization_pending",
                    "error_description": "still waiting"
                })
                .to_string(),
            ),
            oauth_token_response("ms-access-secret", "ms-refresh-secret"),
        ];
        responses.extend(chain_success_responses(chain_json));
        responses
    }

    fn parse_form(body: &str) -> Vec<(String, String)> {
        form_urlencoded::parse(body.as_bytes())
            .map(|(key, value)| (key.into_owned(), value.into_owned()))
            .collect()
    }

    fn form_value(body: &str, key: &str) -> Option<String> {
        parse_form(body)
            .into_iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value)
    }

    fn recorded_header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
        headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    fn verify_xbl_signature(
        jwk: &Value,
        headers: &[(String, String)],
        path: &str,
        body: &str,
        expected_unix_secs: i64,
    ) {
        let header = recorded_header(headers, "Signature").expect("missing Signature header");
        let raw = STANDARD.decode(header).unwrap();
        assert_eq!(raw.len(), 76);
        assert_eq!(u32::from_be_bytes(raw[..4].try_into().unwrap()), 1);
        let timestamp = u64::from_be_bytes(raw[4..12].try_into().unwrap());
        assert_eq!(
            timestamp,
            (u64::try_from(expected_unix_secs).unwrap() + 11_644_473_600) * 10_000_000
        );
        let mut signed = Vec::new();
        signed.extend_from_slice(&1_u32.to_be_bytes());
        signed.push(0);
        signed.extend_from_slice(&timestamp.to_be_bytes());
        signed.push(0);
        signed.extend_from_slice(b"POST\0");
        signed.extend_from_slice(path.as_bytes());
        signed.push(0);
        signed.push(0); // empty authorization token
        signed.extend_from_slice(body.as_bytes());
        signed.push(0);

        let x: Vec<u8> = URL_SAFE_NO_PAD.decode(jwk["x"].as_str().unwrap()).unwrap();
        let y: Vec<u8> = URL_SAFE_NO_PAD.decode(jwk["y"].as_str().unwrap()).unwrap();
        let mut point = vec![0x04];
        point.extend_from_slice(&x);
        point.extend_from_slice(&y);
        let verifying = VerifyingKey::from_sec1_bytes(&point).unwrap();
        let signature = Signature::from_slice(&raw[12..]).unwrap();
        verifying.verify(&signed, &signature).unwrap();
    }

    fn build_authenticator(
        title: AuthTitle,
        responses: Vec<HttpResponse>,
        trusted_root: String,
        store: Arc<MemoryCredentialStore>,
        env: Arc<FakeEnv>,
    ) -> (MicrosoftAuthenticator, Arc<FakeTransport>) {
        let transport = Arc::new(FakeTransport::new(responses));
        let mut authenticator = MicrosoftAuthenticator::new(
            title,
            transport.clone() as Arc<dyn HttpTransport>,
            store as Arc<dyn CredentialStore>,
            env as Arc<dyn AuthEnvironment>,
        );
        authenticator.trusted_roots = vec![trusted_root];
        (authenticator, transport)
    }

    #[test]
    fn xsts_error_codes_map_accurately() {
        let cases = [
            (2_148_916_227, XstsError::Banned),
            (2_148_916_229, XstsError::GuardianRestricted),
            (2_148_916_233, XstsError::NoXboxProfile),
            (2_148_916_234, XstsError::TermsNotAccepted),
            (2_148_916_235, XstsError::RegionUnavailable),
            (2_148_916_236, XstsError::ProofOfAgeRequired),
            (2_148_916_237, XstsError::PlaytimeLimitReached),
            (2_148_916_238, XstsError::ChildAccountNeedsFamily),
            (12_345, XstsError::Other(12_345)),
        ];
        for (code, expected) in cases {
            let mapped = XstsError::from_code(code);
            assert_eq!(mapped, expected);
            assert_eq!(mapped.code(), code);
            assert!(!mapped.to_string().is_empty());
        }
    }

    #[test]
    fn auth_title_profiles_match_platform_device_os() {
        assert_eq!(AuthTitle::default(), AuthTitle::NINTENDO_SWITCH);
        assert_eq!(AuthTitle::NINTENDO_SWITCH.client_id, "00000000441cc96b");
        assert_eq!(AuthTitle::NINTENDO_SWITCH.device_os, 12);
        assert_eq!(AuthTitle::NINTENDO_SWITCH.title_id, "2047319603");
        assert_eq!(AuthTitle::NINTENDO_SWITCH.device_type, "Nintendo");
        assert_eq!(AuthTitle::NINTENDO_SWITCH.device_version, "0.0.0");

        assert_eq!(AuthTitle::ANDROID.client_id, "0000000048183522");
        assert_eq!(AuthTitle::ANDROID.device_os, 1);
        assert_eq!(AuthTitle::ANDROID.title_id, "1739947436");
        assert_eq!(AuthTitle::ANDROID.device_type, "Android");
        assert_eq!(AuthTitle::ANDROID.device_version, "13");

        assert_eq!(AuthTitle::IOS.client_id, "000000004c17c01a");
        assert_eq!(AuthTitle::IOS.device_os, 2);
        assert_eq!(AuthTitle::IOS.title_id, "1810924247");
        assert_eq!(AuthTitle::IOS.device_type, "iOS");
        assert_eq!(AuthTitle::IOS.device_version, "15.6.1");

        assert_eq!(AuthTitle::PLAYSTATION.client_id, "000000004827c78e");
        assert_eq!(AuthTitle::PLAYSTATION.device_os, 11);
        assert_eq!(AuthTitle::PLAYSTATION.title_id, "2044456598");
        assert_eq!(AuthTitle::PLAYSTATION.device_type, "PlayStation");
        assert_eq!(AuthTitle::PLAYSTATION.device_version, "10.0.0");
    }

    #[test]
    fn system_environment_reports_clock_and_honours_cancellation() {
        let env = SystemEnvironment::new();
        assert!(!env.is_cancelled());
        assert!(env.now_unix_secs().unwrap() > 1_600_000_000);
        assert!(env.now_unix_millis().unwrap() >= env.now_unix_secs().unwrap() * 1000);
        env.cancel();
        assert!(env.is_cancelled());
        let start = Instant::now();
        env.sleep(Duration::from_secs(30));
        assert!(start.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn device_code_full_flow_authenticates_and_builds_online_credentials() {
        let keypair = SessionKeyPair::generate().unwrap();
        let fixture = synthetic_chain(&keypair, "2047319603");
        let store = Arc::new(MemoryCredentialStore::new());
        let env = Arc::new(FakeEnv::new(BASE_NOW_SECS));
        let (authenticator, transport) = build_authenticator(
            AuthTitle::NINTENDO_SWITCH,
            full_success_responses(&fixture.chain_json),
            fixture.root_spki.clone(),
            store.clone(),
            env.clone(),
        );
        let context = MicrosoftAuthContext {
            version: TargetVersion::V1_21_51,
            server_address: "127.0.0.1:19132",
            language_code: "en_US",
            device_id: Uuid::parse_str("11111111-1111-4111-8111-111111111111").unwrap(),
            client_random_id: 42,
        };
        let mut prompts = Vec::new();
        let credentials = authenticator
            .authenticate(&context, &keypair, |prompt| prompts.push(prompt.clone()))
            .unwrap();

        assert_eq!(credentials.mode, AuthMode::MicrosoftOnline);
        assert_eq!(
            prompts,
            vec![DeviceCodePrompt {
                user_code: "ABCD-EFGH".to_owned(),
                verification_uri: "https://microsoft.com/link".to_owned(),
                message: Some("Open the link and enter the code".to_owned()),
                expires_in_secs: 900,
            }]
        );
        assert_eq!(
            store
                .load(CREDENTIAL_SERVICE, AuthTitle::NINTENDO_SWITCH.client_id)
                .unwrap()
                .unwrap()
                .as_str(),
            "ms-refresh-secret"
        );
        assert_eq!(env.sleeps(), vec![1000, 1000]);

        let rendered = format!("{credentials:?}");
        assert!(rendered.contains("MicrosoftOnline"));
        assert!(!rendered.contains("ms-access-secret"));
        assert!(!rendered.contains("xsts-token-secret"));
        assert!(!rendered.contains(credentials.client_data_jwt.as_str()));
        let rendered_auth = format!("{authenticator:?}");
        assert!(!rendered_auth.contains("ms-refresh-secret"));

        let chain_json: Value = serde_json::from_str(credentials.chain_json.as_str()).unwrap();
        let chain = chain_json["chain"].as_array().unwrap();
        assert_eq!(chain.len(), 3);
        let client_link = chain[0].as_str().unwrap();
        let (client_header, client_payload) =
            verify_es384_jwt(client_link, Some(&fixture.client_spki)).unwrap();
        assert_eq!(client_header.x5u, fixture.client_spki);
        let client_claims: Value = serde_json::from_slice(&client_payload).unwrap();
        assert_eq!(client_claims["identityPublicKey"], fixture.root_spki);
        assert_eq!(client_claims["certificateAuthority"], true);
        assert_eq!(client_claims["nbf"], BASE_NOW_SECS + 2 - 6 * 3600);
        assert_eq!(client_claims["exp"], BASE_NOW_SECS + 2 + 6 * 3600);

        let (data_header, data_payload) = verify_es384_jwt(
            credentials.client_data_jwt.as_str(),
            Some(&fixture.client_spki),
        )
        .unwrap();
        assert_eq!(data_header.x5u, fixture.client_spki);
        let client_data: Value = serde_json::from_slice(&data_payload).unwrap();
        assert_eq!(client_data["DeviceOS"], 12);
        assert_eq!(client_data["GameVersion"], "1.21.51");
        assert_eq!(client_data["ThirdPartyName"], "OnlinePlayer");
        assert_eq!(client_data["ServerAddress"], "127.0.0.1:19132");
        assert_eq!(
            client_data["DeviceId"],
            context.device_id.simple().to_string()
        );
        assert_eq!(client_data["ClientRandomId"], 42);

        let requests = transport.take_requests();
        assert_eq!(requests.len(), 8);

        // 0: device-code start.
        assert_eq!(requests[0].url, AUTH_ENDPOINT_LIVE_CONNECT);
        assert_eq!(
            recorded_header(&requests[0].headers, "Content-Type"),
            Some("application/x-www-form-urlencoded")
        );
        assert_eq!(
            form_value(&requests[0].body, "scope").as_deref(),
            Some(AUTH_SCOPE)
        );
        assert_eq!(
            form_value(&requests[0].body, "client_id").as_deref(),
            Some("00000000441cc96b")
        );
        assert_eq!(
            form_value(&requests[0].body, "response_type").as_deref(),
            Some("device_code")
        );

        // 1-2: token polling with cookie and device code.
        let poll_url = format!(
            "{}?client_id={}",
            AUTH_ENDPOINT_LIVE_TOKEN,
            AuthTitle::NINTENDO_SWITCH.client_id
        );
        for index in [1usize, 2] {
            assert_eq!(requests[index].url, poll_url);
            assert_eq!(
                recorded_header(&requests[index].headers, "Content-Type"),
                Some("application/x-www-form-urlencoded")
            );
            assert_eq!(
                recorded_header(&requests[index].headers, "Cookie"),
                Some("MSPRequ=cookie123")
            );
            assert_eq!(
                form_value(&requests[index].body, "client_id").as_deref(),
                Some("00000000441cc96b")
            );
            assert_eq!(
                form_value(&requests[index].body, "device_code").as_deref(),
                Some("DEV-CODE-SECRET")
            );
            assert_eq!(
                form_value(&requests[index].body, "grant_type").as_deref(),
                Some("urn:ietf:params:oauth:grant-type:device_code")
            );
        }

        // 3: Xbox Live device token signed with P-256 ProofKey.
        assert_eq!(requests[3].url, AUTH_ENDPOINT_XBL_DEVICE);
        assert_eq!(
            recorded_header(&requests[3].headers, "Cache-Control"),
            Some("no-store, must-revalidate, no-cache")
        );
        assert_eq!(
            recorded_header(&requests[3].headers, "x-xbl-contract-version"),
            Some("1")
        );
        assert_eq!(
            recorded_header(&requests[3].headers, "Content-Type"),
            Some("application/json")
        );
        assert!(recorded_header(&requests[3].headers, "accept").is_none());
        let device_body: Value = serde_json::from_str(&requests[3].body).unwrap();
        let jwk = device_body["Properties"]["ProofKey"].clone();
        assert_eq!(jwk["kty"], "EC");
        assert_eq!(jwk["crv"], "P-256");
        assert_eq!(jwk["alg"], "ES256");
        assert_eq!(jwk["use"], "sig");
        assert_eq!(device_body["Properties"]["AuthMethod"], "ProofOfPossession");
        assert_eq!(device_body["Properties"]["DeviceType"], "Nintendo");
        assert_eq!(device_body["Properties"]["Version"], "0.0.0");
        assert_eq!(device_body["RelyingParty"], "http://auth.xboxlive.com");
        assert_eq!(device_body["TokenType"], "JWT");
        let device_id = device_body["Properties"]["Id"].as_str().unwrap();
        let serial_number = device_body["Properties"]["SerialNumber"].as_str().unwrap();
        assert!(device_id.starts_with('{') && device_id.ends_with('}'));
        assert!(serial_number.starts_with('{') && serial_number.ends_with('}'));
        assert_ne!(device_id, serial_number);
        verify_xbl_signature(
            &jwk,
            &requests[3].headers,
            "/device/authenticate",
            &requests[3].body,
            BASE_NOW_SECS + 2,
        );

        // 4: Xbox Live user token (contract version 2 + accept JSON).
        assert_eq!(requests[4].url, AUTH_ENDPOINT_XBL_USER);
        assert_eq!(
            recorded_header(&requests[4].headers, "x-xbl-contract-version"),
            Some("2")
        );
        assert_eq!(
            recorded_header(&requests[4].headers, "accept"),
            Some("application/json")
        );
        assert_eq!(
            recorded_header(&requests[4].headers, "Content-Type"),
            Some("application/json")
        );
        let user_body: Value = serde_json::from_str(&requests[4].body).unwrap();
        assert_eq!(user_body["Properties"]["AuthMethod"], "RPS");
        assert_eq!(user_body["Properties"]["RpsTicket"], "t=ms-access-secret");
        assert_eq!(
            user_body["Properties"]["SiteName"],
            "user.auth.xboxlive.com"
        );
        verify_xbl_signature(
            &jwk,
            &requests[4].headers,
            "/user/authenticate",
            &requests[4].body,
            BASE_NOW_SECS + 2,
        );

        // 5: Xbox Live title token bound to the device token and ProofKey.
        assert_eq!(requests[5].url, AUTH_ENDPOINT_XBL_TITLE);
        assert_eq!(
            recorded_header(&requests[5].headers, "x-xbl-contract-version"),
            Some("1")
        );
        let title_body: Value = serde_json::from_str(&requests[5].body).unwrap();
        assert_eq!(
            title_body["Properties"]["DeviceToken"],
            "device-token-secret"
        );
        assert_eq!(title_body["Properties"]["RpsTicket"], "t=ms-access-secret");
        assert_eq!(title_body["Properties"]["ProofKey"], jwk);
        verify_xbl_signature(
            &jwk,
            &requests[5].headers,
            "/title/authenticate",
            &requests[5].body,
            BASE_NOW_SECS + 2,
        );

        // 6: XSTS authorize for the Bedrock relying party.
        assert_eq!(requests[6].url, AUTH_ENDPOINT_XSTS);
        let xsts_body: Value = serde_json::from_str(&requests[6].body).unwrap();
        assert_eq!(
            xsts_body["RelyingParty"],
            "https://multiplayer.minecraft.net/"
        );
        assert_eq!(xsts_body["TokenType"], "JWT");
        assert_eq!(
            xsts_body["Properties"]["UserTokens"],
            json!(["user-token-secret"])
        );
        assert_eq!(
            xsts_body["Properties"]["DeviceToken"],
            "device-token-secret"
        );
        assert_eq!(xsts_body["Properties"]["TitleToken"], "title-token-secret");
        assert_eq!(xsts_body["Properties"]["ProofKey"], jwk);
        assert_eq!(xsts_body["Properties"]["SandboxId"], "RETAIL");
        assert!(
            xsts_body["Properties"]
                .get("OptionalDisplayClaims")
                .is_none()
        );
        verify_xbl_signature(
            &jwk,
            &requests[6].headers,
            "/xsts/authorize",
            &requests[6].body,
            BASE_NOW_SECS + 2,
        );

        // 7: legacy Bedrock chain fetch using the XSTS authorization header.
        assert_eq!(requests[7].url, AUTH_ENDPOINT_MC_BEDROCK);
        assert_eq!(
            recorded_header(&requests[7].headers, "Content-Type"),
            Some("application/json")
        );
        assert_eq!(
            recorded_header(&requests[7].headers, "Authorization"),
            Some("XBL3.0 x=user-hash-secret;xsts-token-secret")
        );
        assert_eq!(
            recorded_header(&requests[7].headers, "User-Agent"),
            Some("MCPE/UWP")
        );
        assert!(recorded_header(&requests[7].headers, "Signature").is_none());
        let chain_request: Value = serde_json::from_str(&requests[7].body).unwrap();
        assert_eq!(chain_request["identityPublicKey"], fixture.client_spki);
    }

    #[test]
    fn cached_refresh_token_skips_device_code_and_updates_store() {
        let keypair = SessionKeyPair::generate().unwrap();
        let fixture = synthetic_chain(&keypair, "2047319603");
        let store = Arc::new(MemoryCredentialStore::new());
        store
            .store(
                CREDENTIAL_SERVICE,
                AuthTitle::NINTENDO_SWITCH.client_id,
                "old-refresh-secret",
            )
            .unwrap();
        let env = Arc::new(FakeEnv::new(BASE_NOW_SECS));
        let mut responses = vec![oauth_token_response(
            "cached-access-secret",
            "new-refresh-secret",
        )];
        responses.extend(chain_success_responses(&fixture.chain_json));
        let (authenticator, transport) = build_authenticator(
            AuthTitle::NINTENDO_SWITCH,
            responses,
            fixture.root_spki.clone(),
            store.clone(),
            env.clone(),
        );
        let context = MicrosoftAuthContext {
            version: TargetVersion::V1_21_51,
            server_address: "127.0.0.1:19132",
            language_code: "en_US",
            device_id: Uuid::new_v4(),
            client_random_id: 7,
        };
        let mut prompt_count = 0;
        let credentials = authenticator
            .authenticate(&context, &keypair, |_| prompt_count += 1)
            .unwrap();
        assert_eq!(prompt_count, 0);
        assert_eq!(credentials.mode, AuthMode::MicrosoftOnline);
        assert_eq!(
            store
                .load(CREDENTIAL_SERVICE, AuthTitle::NINTENDO_SWITCH.client_id)
                .unwrap()
                .unwrap()
                .as_str(),
            "new-refresh-secret"
        );
        assert!(env.sleeps().is_empty());

        let requests = transport.take_requests();
        assert_eq!(requests.len(), 6);
        assert_eq!(requests[0].url, AUTH_ENDPOINT_LIVE_TOKEN);
        assert_eq!(
            form_value(&requests[0].body, "scope").as_deref(),
            Some(AUTH_SCOPE)
        );
        assert_eq!(
            form_value(&requests[0].body, "client_id").as_deref(),
            Some("00000000441cc96b")
        );
        assert_eq!(
            form_value(&requests[0].body, "grant_type").as_deref(),
            Some("refresh_token")
        );
        assert_eq!(
            form_value(&requests[0].body, "refresh_token").as_deref(),
            Some("old-refresh-secret")
        );
        let user_body: Value = serde_json::from_str(&requests[2].body).unwrap();
        assert_eq!(
            user_body["Properties"]["RpsTicket"],
            "t=cached-access-secret"
        );
    }

    #[test]
    fn revoked_cached_refresh_falls_back_to_device_code() {
        let keypair = SessionKeyPair::generate().unwrap();
        let fixture = synthetic_chain(&keypair, "2047319603");
        let store = Arc::new(MemoryCredentialStore::new());
        store
            .store(
                CREDENTIAL_SERVICE,
                AuthTitle::NINTENDO_SWITCH.client_id,
                "revoked-refresh",
            )
            .unwrap();
        let env = Arc::new(FakeEnv::new(BASE_NOW_SECS));
        let mut responses = vec![
            response(
                400,
                json!({"error": "invalid_grant", "error_description": "revoked"}).to_string(),
            ),
            device_start_response(),
            oauth_token_response("fresh-access", "fresh-refresh"),
        ];
        responses.extend(chain_success_responses(&fixture.chain_json));
        let (authenticator, transport) = build_authenticator(
            AuthTitle::NINTENDO_SWITCH,
            responses,
            fixture.root_spki.clone(),
            store.clone(),
            env,
        );
        let context = MicrosoftAuthContext {
            version: TargetVersion::V1_21_51,
            server_address: "127.0.0.1:19132",
            language_code: "en_US",
            device_id: Uuid::new_v4(),
            client_random_id: 9,
        };
        let mut prompts = 0;
        authenticator
            .authenticate(&context, &keypair, |_| prompts += 1)
            .unwrap();
        assert_eq!(prompts, 1);
        assert_eq!(
            store
                .load(CREDENTIAL_SERVICE, AuthTitle::NINTENDO_SWITCH.client_id)
                .unwrap()
                .unwrap()
                .as_str(),
            "fresh-refresh"
        );
        let requests = transport.take_requests();
        assert_eq!(requests.len(), 8);
        assert_eq!(requests[0].url, AUTH_ENDPOINT_LIVE_TOKEN);
        assert_eq!(
            form_value(&requests[0].body, "grant_type").as_deref(),
            Some("refresh_token")
        );
        assert_eq!(requests[1].url, AUTH_ENDPOINT_LIVE_CONNECT);
    }

    #[test]
    fn device_code_pending_then_declined_returns_oauth_error() {
        let env = Arc::new(FakeEnv::new(BASE_NOW_SECS));
        let store = Arc::new(MemoryCredentialStore::new());
        let responses = vec![
            device_start_response(),
            response(
                400,
                json!({
                    "error": "authorization_pending",
                    "error_description": "still waiting"
                })
                .to_string(),
            ),
            response(
                400,
                json!({
                    "error": "authorization_declined",
                    "error_description": "user denied"
                })
                .to_string(),
            ),
        ];
        let (authenticator, transport) = build_authenticator(
            AuthTitle::NINTENDO_SWITCH,
            responses,
            "unused-root".to_owned(),
            store.clone(),
            env.clone(),
        );
        let keypair = SessionKeyPair::generate().unwrap();
        let context = MicrosoftAuthContext {
            version: TargetVersion::V1_21_51,
            server_address: "127.0.0.1:19132",
            language_code: "en_US",
            device_id: Uuid::new_v4(),
            client_random_id: 1,
        };
        let mut prompts = 0;
        let error = authenticator
            .authenticate(&context, &keypair, |_| prompts += 1)
            .unwrap_err();
        assert_eq!(
            error,
            AuthError::OAuth {
                code: "authorization_declined".to_owned(),
                description: "user denied".to_owned(),
            }
        );
        assert_eq!(prompts, 1);
        assert_eq!(transport.take_requests().len(), 3);
        assert_eq!(env.sleeps(), vec![1000, 1000]);
        assert_eq!(
            store
                .load(CREDENTIAL_SERVICE, AuthTitle::NINTENDO_SWITCH.client_id)
                .unwrap(),
            None
        );
    }

    #[test]
    fn huge_device_code_interval_is_capped_to_remaining_lifetime() {
        let env = Arc::new(FakeEnv::new(BASE_NOW_SECS));
        let start = response_with(
            &[],
            200,
            json!({
                "device_code": "DEV-CODE-SECRET",
                "user_code": "ABCD-EFGH",
                "verification_uri": "https://microsoft.com/link",
                "expires_in": 1,
                "interval": 1_000_000_000_000_000_u64
            })
            .to_string(),
        );
        let (auth, transport) = build_authenticator(
            AuthTitle::NINTENDO_SWITCH,
            vec![start],
            "root".to_owned(),
            Arc::new(MemoryCredentialStore::new()),
            env.clone(),
        );
        let keypair = SessionKeyPair::generate().unwrap();
        let context = MicrosoftAuthContext {
            version: TargetVersion::V1_21_51,
            server_address: "127.0.0.1:19132",
            language_code: "en_US",
            device_id: Uuid::new_v4(),
            client_random_id: 1,
        };
        assert_eq!(
            auth.authenticate(&context, &keypair, |_| {}).unwrap_err(),
            AuthError::DeviceCodeExpired
        );
        assert_eq!(env.sleeps(), vec![1000]);
        assert_eq!(transport.take_requests().len(), 1);
    }

    #[test]
    fn device_code_timeout_and_expired_response_return_device_code_expired() {
        let env = Arc::new(FakeEnv::new(BASE_NOW_SECS));
        let store = Arc::new(MemoryCredentialStore::new());
        let short_code = response(
            200,
            json!({
                "device_code": "DEV-CODE-SECRET",
                "user_code": "ABCD-EFGH",
                "verification_uri": "https://microsoft.com/link",
                "expires_in": 1,
                "interval": 1
            })
            .to_string(),
        );
        let (authenticator, transport) = build_authenticator(
            AuthTitle::NINTENDO_SWITCH,
            vec![short_code],
            "unused-root".to_owned(),
            store.clone(),
            env.clone(),
        );
        let keypair = SessionKeyPair::generate().unwrap();
        let context = MicrosoftAuthContext {
            version: TargetVersion::V1_21_51,
            server_address: "127.0.0.1:19132",
            language_code: "en_US",
            device_id: Uuid::new_v4(),
            client_random_id: 1,
        };
        let mut prompts = 0;
        let error = authenticator
            .authenticate(&context, &keypair, |_| prompts += 1)
            .unwrap_err();
        assert_eq!(error, AuthError::DeviceCodeExpired);
        assert_eq!(prompts, 1);
        assert_eq!(transport.take_requests().len(), 1);
        assert_eq!(env.sleeps(), vec![1000]);

        let env = Arc::new(FakeEnv::new(BASE_NOW_SECS));
        let (authenticator, transport) = build_authenticator(
            AuthTitle::NINTENDO_SWITCH,
            vec![
                device_start_response(),
                response(
                    400,
                    json!({"error": "expired_token", "error_description": "code expired"})
                        .to_string(),
                ),
            ],
            "unused-root".to_owned(),
            Arc::new(MemoryCredentialStore::new()),
            env,
        );
        let error = authenticator
            .authenticate(&context, &keypair, |_| {})
            .unwrap_err();
        assert_eq!(error, AuthError::DeviceCodeExpired);
        assert_eq!(transport.take_requests().len(), 2);
    }

    #[test]
    fn cancelled_device_code_flow_returns_cancelled_without_requests() {
        let env = Arc::new(FakeEnv::new(BASE_NOW_SECS));
        env.cancel();
        let (authenticator, transport) = build_authenticator(
            AuthTitle::NINTENDO_SWITCH,
            Vec::new(),
            "unused-root".to_owned(),
            Arc::new(MemoryCredentialStore::new()),
            env,
        );
        let keypair = SessionKeyPair::generate().unwrap();
        let context = MicrosoftAuthContext {
            version: TargetVersion::V1_21_51,
            server_address: "127.0.0.1:19132",
            language_code: "en_US",
            device_id: Uuid::new_v4(),
            client_random_id: 1,
        };
        let mut prompts = 0;
        let error = authenticator
            .authenticate(&context, &keypair, |_| prompts += 1)
            .unwrap_err();
        assert_eq!(error, AuthError::Cancelled);
        assert_eq!(prompts, 0);
        assert!(transport.take_requests().is_empty());
    }

    #[test]
    fn device_code_start_errors_and_malformed_responses_are_typed() {
        let env = Arc::new(FakeEnv::new(BASE_NOW_SECS));
        let keypair = SessionKeyPair::generate().unwrap();
        let context = MicrosoftAuthContext {
            version: TargetVersion::V1_21_51,
            server_address: "127.0.0.1:19132",
            language_code: "en_US",
            device_id: Uuid::new_v4(),
            client_random_id: 1,
        };

        let (authenticator, _) = build_authenticator(
            AuthTitle::NINTENDO_SWITCH,
            vec![response(
                400,
                json!({"error": "invalid_client", "error_description": "bad client"}).to_string(),
            )],
            "unused-root".to_owned(),
            Arc::new(MemoryCredentialStore::new()),
            env.clone(),
        );
        assert_eq!(
            authenticator
                .authenticate(&context, &keypair, |_| {})
                .unwrap_err(),
            AuthError::OAuth {
                code: "invalid_client".to_owned(),
                description: "bad client".to_owned(),
            }
        );

        let (authenticator, _) = build_authenticator(
            AuthTitle::NINTENDO_SWITCH,
            vec![response(503, "service unavailable")],
            "unused-root".to_owned(),
            Arc::new(MemoryCredentialStore::new()),
            env.clone(),
        );
        assert_eq!(
            authenticator
                .authenticate(&context, &keypair, |_| {})
                .unwrap_err(),
            AuthError::HttpStatus {
                step: "device-code start",
                status: 503,
            }
        );

        let (authenticator, _) = build_authenticator(
            AuthTitle::NINTENDO_SWITCH,
            vec![response(200, "not-json")],
            "unused-root".to_owned(),
            Arc::new(MemoryCredentialStore::new()),
            env,
        );
        let mut prompts = 0;
        assert_eq!(
            authenticator
                .authenticate(&context, &keypair, |_| prompts += 1)
                .unwrap_err(),
            AuthError::InvalidResponse("malformed device-code response")
        );
        assert_eq!(prompts, 0);
    }

    #[test]
    fn xerr_header_takes_priority_and_body_fallback() {
        let header_wins = response_with(
            &[("x-err", "2148916233")],
            401,
            json!({"XErr": 2148916227u32}).to_string(),
        );
        assert_eq!(extract_xerr(&header_wins), Some(XstsError::NoXboxProfile));

        let body_numeric = response(401, json!({"XErr": 2148916229u32}).to_string());
        assert_eq!(
            extract_xerr(&body_numeric),
            Some(XstsError::GuardianRestricted)
        );

        let body_string = response(401, json!({"XErr": "2148916238"}).to_string());
        assert_eq!(
            extract_xerr(&body_string),
            Some(XstsError::ChildAccountNeedsFamily)
        );

        let bad_header_falls_back = response_with(
            &[("x-err", "not-a-number")],
            401,
            json!({"XErr": 2148916234u32}).to_string(),
        );
        assert_eq!(
            extract_xerr(&bad_header_falls_back),
            Some(XstsError::TermsNotAccepted)
        );

        let no_xerr = response(500, "plain error");
        assert_eq!(extract_xerr(&no_xerr), None);
    }

    #[test]
    fn request_bedrock_chain_maps_xbl_and_chain_http_errors() {
        let keypair = SessionKeyPair::generate().unwrap();
        let env = Arc::new(FakeEnv::new(BASE_NOW_SECS));

        let (authenticator, transport) = build_authenticator(
            AuthTitle::NINTENDO_SWITCH,
            vec![response_with(&[("x-err", "2148916235")], 429, "{}")],
            "unused-root".to_owned(),
            Arc::new(MemoryCredentialStore::new()),
            env.clone(),
        );
        let error = authenticator
            .request_bedrock_chain("ms-access-secret", &keypair)
            .unwrap_err();
        assert_eq!(
            error,
            AuthError::XboxLive {
                step: "device/authenticate",
                status: 429,
                xerr: Some(XstsError::RegionUnavailable),
            }
        );
        assert!(!error.to_string().contains("ms-access-secret"));
        let requests = transport.take_requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].url, AUTH_ENDPOINT_XBL_DEVICE);

        let (authenticator, transport) = build_authenticator(
            AuthTitle::NINTENDO_SWITCH,
            vec![
                xbox_token_response("device-token"),
                xbox_token_response("user-token"),
                xbox_token_response("title-token"),
                xsts_response("xsts-token", "user-hash"),
                response(403, "forbidden"),
            ],
            "unused-root".to_owned(),
            Arc::new(MemoryCredentialStore::new()),
            env.clone(),
        );
        let error = authenticator
            .request_bedrock_chain("ms-access-secret", &keypair)
            .unwrap_err();
        assert_eq!(
            error,
            AuthError::HttpStatus {
                step: "minecraft/authentication",
                status: 403,
            }
        );
        let requests = transport.take_requests();
        assert_eq!(requests.len(), 5);
        assert_eq!(
            recorded_header(&requests[4].headers, "Authorization"),
            Some("XBL3.0 x=user-hash;xsts-token")
        );

        for (body, expected) in [
            (
                "not-json".to_owned(),
                AuthError::InvalidResponse("malformed Bedrock auth chain response"),
            ),
            (
                json!({"chain": ["only-one"]}).to_string(),
                AuthError::InvalidResponse(
                    "Bedrock auth chain must contain exactly 2 non-empty tokens",
                ),
            ),
        ] {
            let mut responses = vec![
                xbox_token_response("device-token"),
                xbox_token_response("user-token"),
                xbox_token_response("title-token"),
                xsts_response("xsts-token", "user-hash"),
            ];
            responses.push(response(200, body));
            let (authenticator, _) = build_authenticator(
                AuthTitle::NINTENDO_SWITCH,
                responses,
                "unused-root".to_owned(),
                Arc::new(MemoryCredentialStore::new()),
                env.clone(),
            );
            assert_eq!(
                authenticator
                    .request_bedrock_chain("ms-access-secret", &keypair)
                    .unwrap_err(),
                expected
            );
        }

        let (authenticator, _) = build_authenticator(
            AuthTitle::NINTENDO_SWITCH,
            vec![
                xbox_token_response("device-token"),
                xbox_token_response("user-token"),
                xbox_token_response("title-token"),
                response(
                    200,
                    json!({"Token": "xsts-token", "DisplayClaims": {"xui": []}}).to_string(),
                ),
            ],
            "unused-root".to_owned(),
            Arc::new(MemoryCredentialStore::new()),
            env,
        );
        assert_eq!(
            authenticator
                .request_bedrock_chain("ms-access-secret", &keypair)
                .unwrap_err(),
            AuthError::InvalidResponse("XSTS response missing user hash")
        );
    }

    #[test]
    fn failed_chain_step_retries_twice_with_forced_msa_refresh() {
        let keypair = SessionKeyPair::generate().unwrap();
        let fixture = synthetic_chain(&keypair, "2047319603");
        let store = Arc::new(MemoryCredentialStore::new());
        store
            .store(
                CREDENTIAL_SERVICE,
                AuthTitle::NINTENDO_SWITCH.client_id,
                "refresh-1",
            )
            .unwrap();
        let env = Arc::new(FakeEnv::new(BASE_NOW_SECS));
        let responses = vec![
            oauth_token_response("access-1", "refresh-2"),
            response_with(&[("x-err", "2148916233")], 401, "{}"),
            oauth_token_response("access-2", "refresh-3"),
            xbox_token_response("device-token"),
            xbox_token_response("user-token"),
            xbox_token_response("title-token"),
            xsts_response("xsts-token", "user-hash"),
            response(200, fixture.chain_json.clone()),
        ];
        let (authenticator, transport) = build_authenticator(
            AuthTitle::NINTENDO_SWITCH,
            responses,
            fixture.root_spki.clone(),
            store.clone(),
            env,
        );
        let context = MicrosoftAuthContext {
            version: TargetVersion::V1_21_51,
            server_address: "127.0.0.1:19132",
            language_code: "en_US",
            device_id: Uuid::new_v4(),
            client_random_id: 5,
        };
        let mut prompts = 0;
        let credentials = authenticator
            .authenticate(&context, &keypair, |_| prompts += 1)
            .unwrap();
        assert_eq!(prompts, 0);
        assert_eq!(credentials.mode, AuthMode::MicrosoftOnline);
        assert_eq!(
            store
                .load(CREDENTIAL_SERVICE, AuthTitle::NINTENDO_SWITCH.client_id)
                .unwrap()
                .unwrap()
                .as_str(),
            "refresh-3"
        );

        let requests = transport.take_requests();
        assert_eq!(requests.len(), 8);
        assert_eq!(
            form_value(&requests[0].body, "refresh_token").as_deref(),
            Some("refresh-1")
        );
        assert_eq!(requests[1].url, AUTH_ENDPOINT_XBL_DEVICE);
        assert_eq!(
            form_value(&requests[2].body, "refresh_token").as_deref(),
            Some("refresh-2")
        );
        assert_eq!(requests[3].url, AUTH_ENDPOINT_XBL_DEVICE);
        let user_body: Value = serde_json::from_str(&requests[4].body).unwrap();
        assert_eq!(user_body["Properties"]["RpsTicket"], "t=access-2");
    }

    #[test]
    fn permanently_failing_chain_step_stops_after_two_retries() {
        let keypair = SessionKeyPair::generate().unwrap();
        let store = Arc::new(MemoryCredentialStore::new());
        store
            .store(
                CREDENTIAL_SERVICE,
                AuthTitle::NINTENDO_SWITCH.client_id,
                "refresh-1",
            )
            .unwrap();
        let env = Arc::new(FakeEnv::new(BASE_NOW_SECS));
        let responses = vec![
            oauth_token_response("access-1", "refresh-2"),
            response(401, "{}"),
            oauth_token_response("access-2", "refresh-3"),
            response(401, "{}"),
            oauth_token_response("access-3", "refresh-4"),
            response(401, "{}"),
        ];
        let (authenticator, transport) = build_authenticator(
            AuthTitle::NINTENDO_SWITCH,
            responses,
            "unused-root".to_owned(),
            store.clone(),
            env,
        );
        let context = MicrosoftAuthContext {
            version: TargetVersion::V1_21_51,
            server_address: "127.0.0.1:19132",
            language_code: "en_US",
            device_id: Uuid::new_v4(),
            client_random_id: 5,
        };
        let error = authenticator
            .authenticate(&context, &keypair, |_| {})
            .unwrap_err();
        assert_eq!(
            error,
            AuthError::XboxLive {
                step: "device/authenticate",
                status: 401,
                xerr: None,
            }
        );
        let requests = transport.take_requests();
        assert_eq!(requests.len(), 6);
        let device_requests = requests
            .iter()
            .filter(|request| request.url == AUTH_ENDPOINT_XBL_DEVICE)
            .count();
        assert_eq!(device_requests, 3);
    }

    #[test]
    fn production_builder_cannot_accept_synthetic_chain_without_pinned_root() {
        let keypair = SessionKeyPair::generate().unwrap();
        let fixture = synthetic_chain(&keypair, "2047319603");
        let store = Arc::new(MemoryCredentialStore::new());
        let env = Arc::new(FakeEnv::new(BASE_NOW_SECS));
        let transport = Arc::new(FakeTransport::new(full_success_responses(
            &fixture.chain_json,
        )));
        let authenticator = MicrosoftAuthenticator::new(
            AuthTitle::NINTENDO_SWITCH,
            transport as Arc<dyn HttpTransport>,
            store as Arc<dyn CredentialStore>,
            env as Arc<dyn AuthEnvironment>,
        );
        let context = MicrosoftAuthContext {
            version: TargetVersion::V1_21_51,
            server_address: "127.0.0.1:19132",
            language_code: "en_US",
            device_id: Uuid::new_v4(),
            client_random_id: 5,
        };
        assert!(
            authenticator
                .authenticate(&context, &keypair, |_| {})
                .is_err()
        );
    }
}

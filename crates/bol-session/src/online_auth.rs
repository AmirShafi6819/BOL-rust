//! Production/reusable Microsoft/Xbox Live authentication coordinator.
//!
//! This wrapper keeps the auth transport and credential-store wiring in the
//! session layer so the client crate depends only on `bol-session`. The
//! production constructor uses HTTPS (`ureq` + rustls), Linux Secret Service,
//! and a caller-supplied cancellation flag so a background client worker can
//! stop device-code polling promptly on shutdown.

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{SystemTime, UNIX_EPOCH};

use bol_auth::{
    AuthEnvironment, AuthError, AuthTitle, CredentialStore, DeviceCodePrompt, HttpTransport,
    MicrosoftAuthContext, MicrosoftAuthCredentials, MicrosoftAuthenticator, SecretServiceStore,
    SessionKeyPair, SystemEnvironment, UreqTransport,
};
use bol_core::TargetVersion;
use uuid::Uuid;

/// Result of an online sign-in: the session P-384 keypair, the device UUID, and
/// the verified credentials bound to that keypair.
#[derive(Debug)]
pub struct OnlineAuthMaterial {
    /// Fresh P-384 session keypair used for the login chain and later ECDH.
    pub keypair: SessionKeyPair,
    /// Device UUID embedded in `clientData`.
    pub device_id: Uuid,
    /// Verified Microsoft/Xbox Live credentials (`mode == MicrosoftOnline`).
    pub credentials: MicrosoftAuthCredentials,
}

/// Wrapper around [`MicrosoftAuthenticator`] used to prepare an online session.
pub struct OnlineAuthenticator {
    authenticator: MicrosoftAuthenticator,
}

impl fmt::Debug for OnlineAuthenticator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OnlineAuthenticator")
            .field("title", &self.authenticator.title())
            .finish_non_exhaustive()
    }
}

impl OnlineAuthenticator {
    /// Builds the production authenticator for `title` using HTTPS, Linux
    /// Secret Service credential persistence, and `cancelled` for interrupting
    /// device-code polling.
    #[must_use]
    pub fn with_production(title: AuthTitle, cancelled: Arc<AtomicBool>) -> Self {
        let environment = Arc::new(SystemEnvironment::with_cancellation_flag(cancelled));
        Self::with_components(
            title,
            Arc::new(UreqTransport::new()),
            Arc::new(SecretServiceStore::new()),
            environment,
        )
    }

    /// Builds an authenticator with injected transport, credential store, and
    /// environment (used by deterministic tests and custom environments).
    #[must_use]
    pub fn with_components(
        title: AuthTitle,
        transport: Arc<dyn HttpTransport>,
        store: Arc<dyn CredentialStore>,
        environment: Arc<dyn AuthEnvironment>,
    ) -> Self {
        Self {
            authenticator: MicrosoftAuthenticator::new(title, transport, store, environment),
        }
    }

    /// Returns the configured platform title profile.
    #[must_use]
    pub const fn title(&self) -> AuthTitle {
        self.authenticator.title()
    }

    /// Authenticates a new session against Microsoft/Xbox Live and builds the
    /// verified three-link Bedrock login chain plus `clientData`.
    ///
    /// Generates a fresh P-384 session keypair and device UUID, invokes
    /// `on_prompt` if a device-code prompt is required, and never falls back to
    /// offline mode.
    ///
    /// # Errors
    ///
    /// Returns any [`AuthError`] from OAuth, Xbox Live, chain validation, or
    /// cancellation.
    pub fn sign_in<F>(
        &self,
        server_address: &str,
        version: TargetVersion,
        language_code: &str,
        mut on_prompt: F,
    ) -> Result<OnlineAuthMaterial, AuthError>
    where
        F: FnMut(&DeviceCodePrompt),
    {
        let keypair = SessionKeyPair::generate()?;
        let device_id = Uuid::new_v4();
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()
            .and_then(|duration| i64::try_from(duration.as_millis()).ok())
            .unwrap_or(0);
        let context = MicrosoftAuthContext {
            version,
            server_address,
            language_code,
            device_id,
            client_random_id: now_ms,
        };
        let credentials = self
            .authenticator
            .authenticate(&context, &keypair, &mut on_prompt)?;
        Ok(OnlineAuthMaterial {
            keypair,
            device_id,
            credentials,
        })
    }
}

//! The wire form of the authorization server's errors (design §8.10.12, RFC 6749 §5.2): every
//! kind has its code and status, and the constructors carry the kind and description they name.

use http::StatusCode;
use litellm_app::oauth::{OAuthError, OAuthErrorKind};

#[test]
fn every_oauth_error_kind_has_its_rfc_code_and_status() {
    let cases = [
        (
            OAuthErrorKind::InvalidRequest,
            "invalid_request",
            StatusCode::BAD_REQUEST,
        ),
        (
            OAuthErrorKind::InvalidClient,
            "invalid_client",
            StatusCode::UNAUTHORIZED,
        ),
        (
            OAuthErrorKind::InvalidGrant,
            "invalid_grant",
            StatusCode::BAD_REQUEST,
        ),
        (
            OAuthErrorKind::UnauthorizedClient,
            "unauthorized_client",
            StatusCode::BAD_REQUEST,
        ),
        (
            OAuthErrorKind::UnsupportedGrantType,
            "unsupported_grant_type",
            StatusCode::BAD_REQUEST,
        ),
        (
            OAuthErrorKind::InvalidScope,
            "invalid_scope",
            StatusCode::BAD_REQUEST,
        ),
        (
            OAuthErrorKind::InvalidTarget,
            "invalid_target",
            StatusCode::BAD_REQUEST,
        ),
        (
            OAuthErrorKind::InvalidClientMetadata,
            "invalid_client_metadata",
            StatusCode::BAD_REQUEST,
        ),
        (
            OAuthErrorKind::InvalidRedirectUri,
            "invalid_redirect_uri",
            StatusCode::BAD_REQUEST,
        ),
        (
            OAuthErrorKind::AccessDenied,
            "access_denied",
            StatusCode::FORBIDDEN,
        ),
        (
            OAuthErrorKind::AuthorizationPending,
            "authorization_pending",
            StatusCode::BAD_REQUEST,
        ),
        (
            OAuthErrorKind::SlowDown,
            "slow_down",
            StatusCode::BAD_REQUEST,
        ),
        (
            OAuthErrorKind::ExpiredToken,
            "expired_token",
            StatusCode::BAD_REQUEST,
        ),
        (
            OAuthErrorKind::TemporarilyUnavailable,
            "temporarily_unavailable",
            StatusCode::SERVICE_UNAVAILABLE,
        ),
        (
            OAuthErrorKind::ServerError,
            "server_error",
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    ];
    for (kind, code, status) in cases {
        assert_eq!(kind.code(), code, "{kind:?}");
        assert_eq!(kind.status(), status, "{kind:?}");
    }
}

#[test]
fn oauth_error_constructors_carry_their_kind_and_description() {
    let cases = [
        (
            OAuthError::invalid_request("missing code"),
            OAuthErrorKind::InvalidRequest,
            "missing code",
        ),
        (
            OAuthError::invalid_grant("expired code"),
            OAuthErrorKind::InvalidGrant,
            "expired code",
        ),
        (
            OAuthError::invalid_client("unknown client"),
            OAuthErrorKind::InvalidClient,
            "unknown client",
        ),
        (
            OAuthError::access_denied("not yours"),
            OAuthErrorKind::AccessDenied,
            "not yours",
        ),
        (
            OAuthError::server_error(),
            OAuthErrorKind::ServerError,
            "the request could not be served",
        ),
        (
            OAuthError::from_cause(&"the flow store refused the connection"),
            OAuthErrorKind::TemporarilyUnavailable,
            "the service is temporarily unavailable",
        ),
    ];
    for (error, kind, description) in cases {
        assert_eq!(error.kind, kind);
        assert_eq!(error.description, description);
        assert_eq!(error.to_string(), format!("{}: {description}", kind.code()));
    }
}

//! Conventions of the management API that every resource shares (design §8.11; plan P10 Task 4):
//! the error envelope and the status of every failure, the quoted `ETag`, `If-Match` forms,
//! opaque cursors and the page window.

use std::collections::BTreeSet;

use axum::extract::FromRequestParts;
use axum::response::IntoResponse;
use http::header::{CACHE_CONTROL, CONTENT_TYPE, ETAG, RETRY_AFTER};
use http::{Request, StatusCode};
use litellm_api_http::admin::error::AdminError;
use litellm_api_http::admin::etag::{etag_value, with_etag};
use litellm_api_http::admin::extract::{IfMatch, Page};
use litellm_api_http::admin::paging::{decode_cursor, encode_cursor, paged};
use litellm_app::admin::failure::{AdminFailure, FieldError};
use serde_json::{Value, json};

/// How many variants `AdminFailure` has; [`documented`] numbers each of them below this.
const FAILURE_VARIANTS: usize = 23;

/// The ordinal, status and code plan P10 D2 (and the design §8.11 table) gives each failure. The
/// match names every variant, so a new one does not compile until its answer is stated here.
fn documented(failure: &AdminFailure) -> (usize, StatusCode, &'static str) {
    match failure {
        AdminFailure::NotFound => (0, StatusCode::NOT_FOUND, "not_found"),
        AdminFailure::Forbidden => (1, StatusCode::FORBIDDEN, "forbidden"),
        AdminFailure::VersionConflict => (2, StatusCode::CONFLICT, "version_conflict"),
        AdminFailure::Conflict => (3, StatusCode::CONFLICT, "conflict"),
        AdminFailure::PreconditionRequired => (
            4,
            StatusCode::PRECONDITION_REQUIRED,
            "precondition_required",
        ),
        AdminFailure::IdempotencyMismatch => {
            (5, StatusCode::UNPROCESSABLE_ENTITY, "idempotency_mismatch")
        }
        AdminFailure::IdempotencyKeyRequired => {
            (6, StatusCode::BAD_REQUEST, "idempotency_key_required")
        }
        AdminFailure::SecretAlreadyIssued { .. } => {
            (7, StatusCode::CONFLICT, "secret_already_issued")
        }
        AdminFailure::CascadeConflict { .. } => (8, StatusCode::CONFLICT, "cascade_conflict"),
        AdminFailure::ResourceBindings { .. } => (9, StatusCode::CONFLICT, "cascade_conflict"),
        AdminFailure::Validation { .. } => {
            (10, StatusCode::UNPROCESSABLE_ENTITY, "validation_failed")
        }
        AdminFailure::InvalidRequest { .. } => (11, StatusCode::BAD_REQUEST, "invalid_request"),
        AdminFailure::LicenseRequired { .. } => (12, StatusCode::FORBIDDEN, "license_required"),
        AdminFailure::IdempotencyInProgress => {
            (13, StatusCode::CONFLICT, "idempotency_in_progress")
        }
        AdminFailure::PayloadTooLarge => (14, StatusCode::PAYLOAD_TOO_LARGE, "payload_too_large"),
        AdminFailure::UnsupportedMediaType => (
            15,
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "unsupported_media_type",
        ),
        AdminFailure::RateLimited { .. } => (16, StatusCode::TOO_MANY_REQUESTS, "rate_limited"),
        AdminFailure::Lockout { .. } => (17, StatusCode::CONFLICT, "lockout_warning"),
        AdminFailure::Persistence => (
            18,
            StatusCode::SERVICE_UNAVAILABLE,
            "persistence_unavailable",
        ),
        AdminFailure::StateConflict { .. } => (19, StatusCode::CONFLICT, "state_conflict"),
        AdminFailure::QueryTimeout => (20, StatusCode::SERVICE_UNAVAILABLE, "query_timeout"),
        AdminFailure::KekRotating => (21, StatusCode::SERVICE_UNAVAILABLE, "kek_rotating"),
        AdminFailure::UpstreamUnavailable => (22, StatusCode::BAD_GATEWAY, "upstream_unavailable"),
    }
}

/// One failure of every variant, with the fields a client is told about.
fn every_failure() -> Vec<AdminFailure> {
    vec![
        AdminFailure::NotFound,
        AdminFailure::Forbidden,
        AdminFailure::VersionConflict,
        AdminFailure::Conflict,
        AdminFailure::PreconditionRequired,
        AdminFailure::IdempotencyMismatch,
        AdminFailure::IdempotencyKeyRequired,
        AdminFailure::SecretAlreadyIssued {
            key: "key-01".to_owned(),
        },
        AdminFailure::CascadeConflict {
            kind: "api_keys".to_owned(),
            count: 3,
        },
        AdminFailure::ResourceBindings {
            count: 2,
            kinds: vec!["vector_store".to_owned()],
        },
        AdminFailure::Validation {
            fields: vec![FieldError {
                path: "model_aliases.fast".to_owned(),
                reason: "names no model group".to_owned(),
            }],
        },
        AdminFailure::InvalidRequest {
            reason: "`state` is `deleted` or absent".to_owned(),
        },
        AdminFailure::LicenseRequired {
            feature: "projects".to_owned(),
        },
        AdminFailure::IdempotencyInProgress,
        AdminFailure::PayloadTooLarge,
        AdminFailure::UnsupportedMediaType,
        AdminFailure::RateLimited { retry_after: 7 },
        AdminFailure::Lockout {
            client_ip: "203.0.113.9".to_owned(),
            allowlist: vec!["198.51.100.0/24".to_owned()],
        },
        AdminFailure::Persistence,
        AdminFailure::StateConflict {
            reason: "the import is already resolved",
        },
        AdminFailure::QueryTimeout,
        AdminFailure::KekRotating,
        AdminFailure::UpstreamUnavailable,
    ]
}

/// The response of `failure` as the management API sends it: status, headers and JSON body.
async fn answer(failure: AdminFailure) -> (StatusCode, http::HeaderMap, Value) {
    let response = AdminError::from(failure).into_response();
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, headers, serde_json::from_slice(&bytes).unwrap())
}

#[tokio::test]
async fn every_admin_failure_maps_to_the_documented_status_and_code() {
    let failures = every_failure();
    let ordinals: BTreeSet<usize> = failures.iter().map(|f| documented(f).0).collect();
    assert_eq!(
        ordinals,
        (0..FAILURE_VARIANTS).collect::<BTreeSet<_>>(),
        "the table holds one failure of every variant"
    );
    for failure in failures {
        let (_, status, code) = documented(&failure);
        let (sent, headers, body) = answer(failure.clone()).await;
        assert_eq!(sent, status, "{failure:?}");
        assert_eq!(body["error"]["code"], json!(code), "{failure:?}");
        let details = &body["error"]["details"];
        match &failure {
            AdminFailure::Validation { .. } => assert_eq!(
                *details,
                json!({"fields": [{"path": "model_aliases.fast", "reason": "names no model group"}]})
            ),
            AdminFailure::SecretAlreadyIssued { .. } => {
                assert_eq!(*details, json!({"key_id": "key-01"}));
            }
            AdminFailure::CascadeConflict { .. } => {
                assert_eq!(*details, json!({"kind": "api_keys", "count": 3}));
            }
            AdminFailure::ResourceBindings { .. } => assert_eq!(
                *details,
                json!({"kind": "ResourceBindings", "count": 2, "resource_kinds": ["vector_store"]})
            ),
            AdminFailure::LicenseRequired { .. } => {
                assert_eq!(*details, json!({"feature_id": "projects"}));
            }
            AdminFailure::Lockout { .. } => assert_eq!(
                *details,
                json!({"client_ip": "203.0.113.9", "allowlist": ["198.51.100.0/24"]})
            ),
            _ => assert_eq!(*details, Value::Null, "{failure:?} carries no details"),
        }
        let retry_after = headers.get(RETRY_AFTER).map(|v| v.to_str().unwrap());
        match failure {
            AdminFailure::RateLimited { .. } => assert_eq!(retry_after, Some("7")),
            other => assert_eq!(retry_after, None, "{other:?}"),
        }
    }
}

#[tokio::test]
async fn not_found_and_forbidden_bodies_carry_no_row_details() {
    // D3: a hidden or missing row reads as 404 and a write to one as 403, both with a fixed text
    // and no details; the variants carry nothing a row could leak through.
    let (status, _, body) = answer(AdminFailure::NotFound).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(
        body,
        json!({"error": {"code": "not_found", "message": "not found", "details": null}})
    );
    let (status, _, body) = answer(AdminFailure::Forbidden).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(
        body,
        json!({"error": {"code": "forbidden", "message": "not permitted", "details": null}})
    );
}

#[tokio::test]
async fn envelope_is_the_p6_admin_envelope() {
    for failure in every_failure() {
        let (_, headers, body) = answer(failure.clone()).await;
        assert_eq!(
            headers.get(CONTENT_TYPE).unwrap(),
            "application/json",
            "{failure:?}"
        );
        assert_eq!(
            headers.get(CACHE_CONTROL).unwrap(),
            "no-store",
            "{failure:?}"
        );
        let top: Vec<&str> = body
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(top, ["error"], "{failure:?}");
        let members: BTreeSet<&str> = body["error"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            members,
            BTreeSet::from(["code", "details", "message"]),
            "{failure:?}"
        );
        assert!(body["error"]["code"].is_string(), "{failure:?}");
        let message = body["error"]["message"].as_str().unwrap();
        assert!(!message.is_empty(), "{failure:?}");
    }
}

async fn if_match(header: Option<&str>) -> Result<IfMatch, AdminError> {
    let mut builder = Request::builder().uri("/admin/v1/x");
    if let Some(value) = header {
        builder = builder.header("if-match", value);
    }
    let (mut parts, _) = builder.body(()).unwrap().into_parts();
    IfMatch::from_request_parts(&mut parts, &()).await
}

async fn page(query: &str) -> Result<Page, AdminError> {
    let (mut parts, _) = Request::builder()
        .uri(format!("/admin/v1/x?{query}"))
        .body(())
        .unwrap()
        .into_parts();
    Page::from_request_parts(&mut parts, &()).await
}

#[test]
fn etag_is_the_quoted_version_and_replaces_an_existing_tag() {
    assert_eq!(etag_value(7), "\"7\"");
    let response = with_etag(
        with_etag(axum::response::Response::new(axum::body::Body::empty()), 3),
        4,
    );
    assert_eq!(response.headers().get(ETAG).unwrap(), "\"4\"");
}

#[tokio::test]
async fn if_match_takes_a_quoted_or_bare_version_and_nothing_else() {
    assert_eq!(if_match(Some("\"12\"")).await.unwrap(), IfMatch(Some(12)));
    assert_eq!(if_match(Some("12")).await.unwrap(), IfMatch(Some(12)));
    assert_eq!(if_match(None).await.unwrap(), IfMatch(None));
    for refused in ["W/\"12\"", "*", "latest", "\"-1\"", ""] {
        let error = if_match(Some(refused)).await.unwrap_err();
        assert_eq!(error.status(), StatusCode::BAD_REQUEST, "{refused:?}");
        assert_eq!(error.code(), "invalid_request", "{refused:?}");
    }
}

#[tokio::test]
async fn a_write_without_if_match_is_precondition_required() {
    let error = if_match(None).await.unwrap().require().unwrap_err();
    assert_eq!(error.status(), StatusCode::PRECONDITION_REQUIRED);
    assert_eq!(error.code(), "precondition_required");
}

#[tokio::test]
async fn a_limit_above_the_cap_or_zero_is_refused_never_clamped() {
    assert_eq!(page("limit=200").await.unwrap().limit, 200);
    for above in ["limit=201", "limit=100000"] {
        let error = page(above).await.unwrap_err();
        assert_eq!(error.status(), StatusCode::BAD_REQUEST, "{above}");
        assert_eq!(error.code(), "invalid_request", "{above}");
    }
    assert_eq!(page("").await.unwrap().limit, 50);
    assert_eq!(page("limit=0").await.unwrap_err().code(), "invalid_request");
}

#[test]
fn cursor_is_opaque_and_round_trips() {
    let cursor = encode_cursor(&"alpha team", "01JXYZ");
    assert!(
        cursor
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'),
        "url-safe, not readable text: {cursor}"
    );
    assert!(!cursor.contains("alpha"));
    let (key, id): (String, String) = decode_cursor(&cursor).unwrap();
    assert_eq!((key.as_str(), id.as_str()), ("alpha team", "01JXYZ"));
}

#[test]
fn malformed_cursors_are_bad_requests() {
    for bad in ["", "not base64 !!", "e30", "WzFd"] {
        let error = decode_cursor::<String>(bad).unwrap_err();
        assert_eq!(error.status(), StatusCode::BAD_REQUEST, "{bad:?}");
    }
}

#[test]
fn the_extra_row_only_says_there_is_a_next_page() {
    let (rows, next) = paged(vec![1, 2, 3], 2, |n| format!("c{n}"));
    assert_eq!((rows, next), (vec![1, 2], Some("c2".to_owned())));
    let (rows, next) = paged(vec![1, 2], 2, |n| format!("c{n}"));
    assert_eq!((rows, next), (vec![1, 2], None));
}

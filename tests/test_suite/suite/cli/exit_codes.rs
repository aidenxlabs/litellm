use std::time::Duration;

use litellm_cli::exit::{CliExit, exit_for};
use litellm_client::{ApiError, ClientError};

fn api(status: u16) -> ApiError {
    ApiError {
        status,
        code: "c".into(),
        message: "m".into(),
        request_id: None,
    }
}

#[test]
fn each_client_error_maps_to_its_documented_exit_code() {
    let cases: Vec<(ClientError, CliExit, u8)> = vec![
        (
            ClientError::Unauthenticated(api(401)),
            CliExit::NotLoggedIn,
            3,
        ),
        (ClientError::Forbidden(api(403)), CliExit::Forbidden, 4),
        (ClientError::NotFound(api(404)), CliExit::NotFound, 5),
        (ClientError::VersionConflict(api(409)), CliExit::Conflict, 6),
        (
            ClientError::PreconditionFailed(api(412)),
            CliExit::Conflict,
            6,
        ),
        (ClientError::Api(api(409)), CliExit::Conflict, 6),
        (ClientError::Api(api(428)), CliExit::Conflict, 6),
        (
            ClientError::RateLimited {
                retry_after: Some(Duration::from_secs(1)),
            },
            CliExit::Unavailable,
            7,
        ),
        (ClientError::Server { status: 503 }, CliExit::Unavailable, 7),
        (ClientError::Transport("x".into()), CliExit::Unavailable, 7),
        (
            ClientError::InsecureTransport { host: "h".into() },
            CliExit::Usage,
            2,
        ),
        (ClientError::InvalidPath("p".into()), CliExit::Usage, 2),
        (ClientError::Api(api(422)), CliExit::Other, 1),
        (ClientError::Decode { path: "a".into() }, CliExit::Other, 1),
    ];
    for (error, exit, code) in cases {
        assert_eq!(exit_for(&error), exit, "{error:?}");
        assert_eq!(exit as u8, code);
    }
    assert_eq!(CliExit::Ok as u8, 0);
}

#[test]
fn login_and_io_failures_map_to_exit_codes() {
    use litellm_cli::exit::CliError;
    use litellm_cli::oauth::AuthError;

    let from_gateway = CliError::from(AuthError::Client(ClientError::Forbidden(api(403))));
    assert_eq!(from_gateway.exit, CliExit::Forbidden);
    assert_eq!(from_gateway.message, "forbidden: 403 (c): m");

    let denied = CliError::from(AuthError::Denied);
    assert_eq!(denied.exit, CliExit::Other);
    assert_eq!(denied.message, "the login was denied");

    let not_logged_in = CliError::from(AuthError::NotLoggedIn);
    assert_eq!(not_logged_in.exit, CliExit::NotLoggedIn);

    let io = CliError::from(std::io::Error::from(std::io::ErrorKind::BrokenPipe));
    assert_eq!(io.exit, CliExit::Other);
    assert_eq!(io.message, "io error: broken pipe");
    assert_eq!(io.child_code, None);
}

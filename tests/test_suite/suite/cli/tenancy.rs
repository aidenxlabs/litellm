//! `litellm orgs`, `teams` and `users` against a real management API: create, list, get, update
//! with the version that was read, and delete.

use std::process::Output;

use serde_json::{Value, json};

use super::login_e2e::Gateway;
use super::{Home, run_cli_with_key, stderr, stdout};
use crate::client::fixture::{Reply, Script};
use crate::server::p6_wiring::MASTER;

struct Cli<'a> {
    home: &'a Home,
    base: &'a str,
}

impl Cli<'_> {
    async fn run(&self, stdin: Option<&Value>, args: &[&str]) -> Output {
        let stdin = stdin.map(Value::to_string);
        run_cli_with_key(self.home, self.base, MASTER, &[], stdin.as_deref(), args).await
    }

    /// Runs a command that must succeed and returns what it printed.
    async fn json(&self, stdin: Option<&Value>, args: &[&str]) -> Value {
        let output = self.run(stdin, args).await;
        assert!(output.status.success(), "{args:?}: {}", stderr(&output));
        serde_json::from_str(&stdout(&output)).unwrap()
    }

    async fn ids(&self, resource: &str) -> Vec<String> {
        self.json(None, &[resource, "list"])
            .await
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|row| row["id"].as_str().map(str::to_owned))
            .collect()
    }
}

fn id(created: &Value) -> String {
    created["id"].as_str().unwrap().to_owned()
}

#[tokio::test(flavor = "multi_thread")]
async fn org_team_user_crud_roundtrip() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    let gateway = Gateway::with_master_key("cli_tenancy_crud").await;
    gateway.bootstrap().await;
    let home = Home::new("cli_tenancy_crud_home");
    let cli = Cli {
        home: &home,
        base: gateway.base.as_str(),
    };

    let org = cli
        .json(Some(&json!({"name": "cli-org"})), &["orgs", "create", "-"])
        .await;
    let org_id = id(&org);
    assert!(cli.ids("orgs").await.contains(&org_id));
    assert_eq!(
        cli.json(None, &["orgs", "get", &org_id]).await["name"],
        "cli-org"
    );
    cli.json(
        Some(&json!({"name": "cli-org-renamed"})),
        &["orgs", "update", &org_id, "-"],
    )
    .await;
    assert_eq!(
        cli.json(None, &["orgs", "get", &org_id]).await["name"],
        "cli-org-renamed"
    );

    let team = cli
        .json(
            Some(&json!({"org_id": org_id, "name": "cli-team"})),
            &["teams", "create", "-"],
        )
        .await;
    let team_id = id(&team);
    assert!(cli.ids("teams").await.contains(&team_id));
    assert_eq!(
        cli.json(None, &["teams", "get", &team_id]).await["name"],
        "cli-team"
    );
    cli.json(
        Some(&json!({"name": "cli-team-renamed"})),
        &["teams", "update", &team_id, "-"],
    )
    .await;
    assert_eq!(
        cli.json(None, &["teams", "get", &team_id]).await["name"],
        "cli-team-renamed"
    );

    let user = cli
        .json(
            Some(&json!({"email": "cli-user@example.test"})),
            &["users", "create", "-"],
        )
        .await;
    let user_id = id(&user);
    assert!(cli.ids("users").await.contains(&user_id));
    assert_eq!(
        cli.json(None, &["users", "get", &user_id]).await["email"],
        "cli-user@example.test"
    );
    cli.json(
        Some(&json!({"display_name": "CLI User"})),
        &["users", "update", &user_id, "-"],
    )
    .await;
    assert_eq!(
        cli.json(None, &["users", "get", &user_id]).await["display_name"],
        "CLI User"
    );

    for (resource, id) in [("users", &user_id), ("teams", &team_id), ("orgs", &org_id)] {
        let deleted = cli.run(None, &[resource, "delete", id]).await;
        assert!(deleted.status.success(), "{resource}: {}", stderr(&deleted));
        assert!(!cli.ids(resource).await.contains(id), "{resource} {id}");
        let gone = cli.run(None, &[resource, "get", id]).await;
        assert_eq!(gone.status.code(), Some(5), "{resource}: {}", stderr(&gone));
    }
}

const FIRST_SECRET: &str = "first-upstream-secret-1";
const ROTATED_SECRET: &str = "rotated-upstream-secret-2";

#[tokio::test]
async fn credentials_update_reads_the_secret_from_a_file_and_sends_if_match() {
    let script = Script::start(|seen| {
        if seen.method == "GET" {
            Reply::json(
                200,
                r#"{"id":"c1","name":"c","kind":"api_key","version":4}"#,
            )
            .with("etag", "\"4\"")
        } else {
            Reply::json(200, r#"{"version":5}"#).with("etag", "\"5\"")
        }
    })
    .await;
    let home = Home::new("cli_credentials_update_file");
    let document = home.root.join("credential.json");
    std::fs::write(
        &document,
        json!({"payload": {"api_key": ROTATED_SECRET}}).to_string(),
    )
    .unwrap();
    let output = run_cli_with_key(
        &home,
        script.url().as_str(),
        "admin-key",
        &[],
        None,
        &[
            "credentials",
            "update",
            "c1",
            "--from-file",
            document.to_str().unwrap(),
        ],
    )
    .await;
    assert!(output.status.success(), "{}", stderr(&output));
    let seen = script.seen();
    let patches: Vec<_> = seen.iter().filter(|s| s.method == "PATCH").collect();
    assert_eq!(patches.len(), 1, "{seen:?}");
    assert_eq!(patches[0].target, "/admin/v1/credentials/c1");
    assert_eq!(patches[0].headers["if-match"], "\"4\"");
    assert!(
        !patches[0].headers.contains_key("idempotency-key"),
        "an update is conditional on the version, not keyed"
    );
    let body: Value = serde_json::from_slice(&patches[0].body).unwrap();
    assert_eq!(body, json!({"payload": {"api_key": ROTATED_SECRET}}));
    for text in [stdout(&output), stderr(&output)] {
        assert!(!text.contains(ROTATED_SECRET), "{text}");
    }
}

#[tokio::test]
async fn credentials_update_without_a_document_source_is_a_usage_error_and_sends_nothing() {
    let script = Script::start(|_| Reply::json(200, "{}")).await;
    let home = Home::new("cli_credentials_update_usage");
    let secret_document = json!({"payload": {"api_key": ROTATED_SECRET}}).to_string();
    for args in [
        vec!["credentials", "update", "c1"],
        vec!["credentials", "update", "c1", secret_document.as_str()],
        vec![
            "credentials",
            "update",
            "c1",
            "--from-stdin",
            "--from-file",
            "/dev/null",
        ],
    ] {
        let output =
            run_cli_with_key(&home, script.url().as_str(), "admin-key", &[], None, &args).await;
        assert_eq!(
            output.status.code(),
            Some(2),
            "{args:?}: {}",
            stderr(&output)
        );
        assert!(!stdout(&output).contains(ROTATED_SECRET));
    }
    assert!(script.seen().is_empty(), "a refused update sends nothing");
}

#[tokio::test(flavor = "multi_thread")]
async fn credentials_crud_roundtrip_updates_the_payload_and_the_name_with_the_read_version() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    let gateway = Gateway::with_master_key("cli_credentials_crud").await;
    gateway.bootstrap().await;
    let home = Home::new("cli_credentials_crud_home");
    let cli = Cli {
        home: &home,
        base: gateway.base.as_str(),
    };

    let created = cli
        .json(
            Some(&json!({"name": "cli-cred", "kind": "api_key", "payload": {"api_key": FIRST_SECRET}})),
            &["credentials", "create", "--from-stdin"],
        )
        .await;
    let credential_id = id(&created);
    let before = cli
        .json(None, &["credentials", "get", &credential_id])
        .await;

    let document = home.root.join("rotated.json");
    std::fs::write(
        &document,
        json!({"payload": {"api_key": ROTATED_SECRET}}).to_string(),
    )
    .unwrap();
    let rotated = cli
        .run(
            None,
            &[
                "credentials",
                "update",
                &credential_id,
                "--from-file",
                document.to_str().unwrap(),
            ],
        )
        .await;
    assert!(rotated.status.success(), "{}", stderr(&rotated));
    let after = cli
        .json(None, &["credentials", "get", &credential_id])
        .await;
    assert!(
        after["version"].as_u64() > before["version"].as_u64(),
        "{before} -> {after}"
    );
    assert_eq!(after["name"], "cli-cred");

    cli.json(
        Some(&json!({"name": "cli-cred-renamed"})),
        &["credentials", "update", &credential_id, "--from-stdin"],
    )
    .await;
    let renamed = cli
        .json(None, &["credentials", "get", &credential_id])
        .await;
    assert_eq!(renamed["name"], "cli-cred-renamed");
    assert!(renamed["version"].as_u64() > after["version"].as_u64());
    let listed = cli.run(None, &["credentials", "list"]).await;
    for output in [&rotated, &listed] {
        for text in [stdout(output), stderr(output)] {
            assert!(
                !text.contains(FIRST_SECRET) && !text.contains(ROTATED_SECRET),
                "a credential payload is never printed: {text}"
            );
        }
    }
    for shown in [&created, &before, &after, &renamed] {
        let text = shown.to_string();
        assert!(!text.contains(FIRST_SECRET) && !text.contains(ROTATED_SECRET));
    }

    let deleted = cli
        .run(None, &["credentials", "delete", &credential_id])
        .await;
    assert!(deleted.status.success(), "{}", stderr(&deleted));
    let gone = cli.run(None, &["credentials", "get", &credential_id]).await;
    assert_eq!(gone.status.code(), Some(5), "{}", stderr(&gone));
}

//! The `litellm_skills` plugin beyond its main path: the skill source over the real skill service
//! (archive reading, content selection, file mounting, refusals) and the request shapes the
//! plugin leaves alone, refuses or rewrites at their edges.
//!
//! D2 exception: the caller resolver is a typed stand-in that answers the rig's principal for its
//! own team; the plugin cases reuse the stand-in source and runner of `skills_injection`.

use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use futures_util::future::BoxFuture;
use litellm_app::auth::Principal;
use litellm_app::platform::skills::{
    CallerResolver, SKILL_ID_PREFIX, SKILLS_PLUGIN_ID, ServiceSkills, Skill, SkillBundle,
    SkillSource, SkillSourceError, SkillUpload,
};
use litellm_app::secrets::TeamSealer;
use litellm_domain::ids::{ApiKeyId, SkillId, TeamId};
use litellm_domain::sandbox::harness_wire::CodeExecFile;
use litellm_infra_documents::ZipInspector;
use litellm_infra_postgres::blobs::PgBlobStore;
use litellm_infra_postgres::team_deks::PgTeamDekRepo;
use litellm_infra_secrets::KeyRing;
use litellm_ports::blob::BlobStore;
use litellm_ports::plugin::{HookSet, Plugin, PluginAction, PrincipalSummary, ResponseView};
use litellm_ports::provider::Protocol;
use litellm_ports::secrets::KekId;
use litellm_util::secret::SecretValue;
use rand::RngCore;
use rand::rngs::OsRng;
use serde_json::{Value, json};
use ulid::Ulid;

use super::skills::{Env, Svc, archive_with_skill_md, env, upload};
use super::skills_injection::{MINE, request, rig, view};
use crate::app::inference::rig::Rig;
use crate::infra_documents::zip::plain_zip;
use crate::support::bounded;

/// Answers the rig's principal for a summary of its team and nobody for any other team.
struct Callers(Arc<Principal>);

impl CallerResolver for Callers {
    fn resolve<'a>(&'a self, who: &'a PrincipalSummary) -> BoxFuture<'a, Option<Arc<Principal>>> {
        Box::pin(async move { (who.team_id == Some(self.0.team)).then(|| Arc::clone(&self.0)) })
    }
}

struct Loaded {
    rig: Rig,
    svc: Arc<Svc>,
    owner: Arc<Principal>,
    source: ServiceSkills<
        litellm_infra_postgres::skills::PgSkillRepo,
        PgBlobStore<super::skills::Sealer>,
        ZipInspector,
        super::skills::Embed,
        litellm_infra_postgres::agents::PgSearchModels,
        litellm_app::UlidGen,
        Callers,
    >,
}

async fn loaded(case: &str) -> Loaded {
    let Env {
        rig, svc, owner, ..
    } = env(case).await;
    let svc = Arc::new(svc);
    let source = ServiceSkills::new(
        Arc::clone(&svc),
        Arc::new(ZipInspector),
        Callers(Arc::clone(&owner)),
    );
    Loaded {
        rig,
        svc,
        owner,
        source,
    }
}

fn summary_of(team: TeamId) -> PrincipalSummary {
    PrincipalSummary {
        key_id: ApiKeyId::new(Ulid::new()),
        team_id: Some(team),
        org_id: None,
    }
}

fn text_id(skill: &Skill) -> String {
    format!("{SKILL_ID_PREFIX}{}", skill.id)
}

fn file(path: &str, data: &[u8]) -> CodeExecFile {
    CodeExecFile {
        path: path.to_owned(),
        content_b64: STANDARD.encode(data),
    }
}

async fn stored(env: &Loaded, upload: SkillUpload<'static>) -> (Skill, String) {
    let skill = env.svc.create(&env.owner, upload).await.unwrap();
    let id = text_id(&skill);
    (skill, id)
}

async fn load(env: &Loaded, id: &str) -> Result<Option<SkillBundle>, SkillSourceError> {
    env.source.load(&summary_of(env.owner.team), id).await
}

#[tokio::test]
async fn a_stored_skill_loads_with_its_skill_md_as_content_and_its_files_below_the_skill_folder() {
    bounded(async {
        let env = loaded("skill_source_skill_md").await;
        let archive = plain_zip(&[
            ("plotter/SKILL.md", b"use plot()"),
            ("plotter/lib/plot.py", b"print(1)"),
        ]);
        let (_, id) = stored(
            &env,
            SkillUpload {
                display_title: Some("Plotter".to_owned()),
                ..upload("plotter", archive)
            },
        )
        .await;
        let bundle = load(&env, &id).await.unwrap().unwrap();
        assert_eq!(
            bundle,
            SkillBundle {
                id: id.clone(),
                title: "Plotter".to_owned(),
                description: Some("plotter description".to_owned()),
                content: Some("## Skill: Plotter\n\nuse plot()".to_owned()),
                files: vec![
                    file("SKILL.md", b"use plot()"),
                    file("lib/plot.py", b"print(1)"),
                ],
            }
        );
        env.rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn skill_content_falls_back_to_readme_then_any_markdown_then_the_instructions() {
    bounded(async {
        let env = loaded("skill_source_fallbacks").await;
        let (_, readme) = stored(
            &env,
            upload("readme", plain_zip(&[("README.md", b"read me")])),
        )
        .await;
        let bundle = load(&env, &readme).await.unwrap().unwrap();
        assert_eq!(
            bundle.title, readme,
            "no display title: the id is the title"
        );
        assert_eq!(
            bundle.content,
            Some(format!("## Skill: {readme}\n\nread me"))
        );
        assert_eq!(bundle.files, vec![file("README.md", b"read me")]);

        let (_, guide) = stored(
            &env,
            SkillUpload {
                instructions: Some("do it".to_owned()),
                ..upload("guide", plain_zip(&[("docs/guide.md", b"the guide")]))
            },
        )
        .await;
        let bundle = load(&env, &guide).await.unwrap().unwrap();
        assert_eq!(
            bundle.content,
            Some(format!("## Skill: {guide}\n\nthe guide")),
            "a markdown file wins over the instructions"
        );
        assert_eq!(bundle.files, vec![file("guide.md", b"the guide")]);

        let (_, plain) = stored(
            &env,
            SkillUpload {
                instructions: Some("steps".to_owned()),
                ..upload("plain", plain_zip(&[("notes.txt", b"n")]))
            },
        )
        .await;
        let bundle = load(&env, &plain).await.unwrap().unwrap();
        assert_eq!(bundle.content.as_deref(), Some("steps"));
        assert_eq!(bundle.files, vec![file("notes.txt", b"n")]);

        let (_, empty) = stored(
            &env,
            SkillUpload {
                instructions: Some("fallback".to_owned()),
                ..upload("empty", plain_zip(&[("SKILL.md", b"")]))
            },
        )
        .await;
        let bundle = load(&env, &empty).await.unwrap().unwrap();
        assert_eq!(
            bundle.content.as_deref(),
            Some("fallback"),
            "an empty SKILL.md keeps the instructions"
        );
        env.rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn ids_that_are_not_a_stored_skill_of_the_caller_load_nothing() {
    bounded(async {
        let env = loaded("skill_source_misses").await;
        let (_, mine) = stored(&env, upload("mine", archive_with_skill_md())).await;
        let unknown = format!("{SKILL_ID_PREFIX}{}", SkillId::new(Ulid::new()));
        for id in ["pptx", "litellm_skill_not-a-ulid", unknown.as_str()] {
            assert_eq!(load(&env, id).await, Ok(None), "{id}");
        }
        let stranger = summary_of(TeamId::new(Ulid::new()));
        assert_eq!(
            env.source.load(&stranger, &mine).await,
            Ok(None),
            "a caller the resolver does not know loads nothing"
        );
        assert!(load(&env, &mine).await.unwrap().is_some());
        env.rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_skill_whose_archive_is_gone_is_unavailable_not_missing() {
    bounded(async {
        let env = loaded("skill_source_blob_gone").await;
        let (skill, id) = stored(&env, upload("gone", archive_with_skill_md())).await;
        let mut material = [0u8; 32];
        OsRng.fill_bytes(&mut material);
        let ring = KeyRing::from_material(
            KekId("responses-kek".to_owned()),
            SecretValue::new(STANDARD.encode(material)),
        )
        .unwrap();
        let blobs = PgBlobStore::new(
            env.rig.pools(),
            TeamSealer::new(
                ring,
                PgTeamDekRepo::new(env.rig.pools()),
                env.rig.services().snapshot.clone(),
                Duration::from_secs(60),
                16,
            ),
        );
        let archive = skill.archive.as_ref().unwrap();
        blobs
            .delete(skill.team.unwrap(), archive.blob)
            .await
            .unwrap();
        assert_eq!(load(&env, &id).await, Err(SkillSourceError::Unavailable));
        env.rig.close().await;
    })
    .await;
}

#[test]
fn the_plugin_subscribes_to_pre_and_post_call_only() {
    let rig = rig();
    assert_eq!(rig.plugin.id(), SKILLS_PLUGIN_ID);
    assert_eq!(
        rig.plugin.hooks(),
        HookSet {
            pre_call: true,
            post_call: true,
            ..HookSet::default()
        }
    );
}

#[tokio::test]
async fn a_streamed_request_naming_skills_is_refused_with_400() {
    let rig = rig();
    let mut body = request(&[MINE]);
    body["stream"] = json!(true);
    let mut ctx = view(rig.team, body);
    let outcome = rig.plugin.pre_call(&mut ctx).await.unwrap();
    assert!(matches!(
        outcome.action,
        PluginAction::Reject { status: 400, ref code, .. } if code == "skills_stream_unsupported"
    ));
    assert!(ctx.request.get("tools").is_none(), "nothing was injected");
}

#[tokio::test]
async fn a_responses_request_naming_skills_is_left_to_the_provider() {
    let rig = rig();
    let body = json!({ "model": "claude", "input": "hi",
        "container": { "skills": [{ "skill_id": MINE }] } });
    let mut ctx = view(rig.team, body.clone());
    ctx.protocol = Protocol::Responses;
    let outcome = rig.plugin.pre_call(&mut ctx).await.unwrap();
    assert_eq!(outcome.action, PluginAction::Continue);
    assert_eq!(ctx.request, body);
}

#[tokio::test]
async fn a_request_naming_only_provider_skills_is_untouched() {
    let rig = rig();
    let body = request(&["pptx", "xlsx"]);
    let mut ctx = view(rig.team, body.clone());
    let outcome = rig.plugin.pre_call(&mut ctx).await.unwrap();
    assert_eq!(outcome.action, PluginAction::Continue);
    assert_eq!(ctx.request, body);
}

#[tokio::test]
async fn a_skills_entry_without_a_skill_id_is_dropped_and_the_provider_skills_stay() {
    let rig = rig();
    let mut body = request(&["pptx"]);
    body["container"]["skills"]
        .as_array_mut()
        .unwrap()
        .insert(0, json!({ "type": "anthropic" }));
    let mut ctx = view(rig.team, body);
    let outcome = rig.plugin.pre_call(&mut ctx).await.unwrap();
    assert_eq!(outcome.action, PluginAction::Modify);
    assert_eq!(
        ctx.request["container"]["skills"],
        json!([{ "skill_id": "pptx" }])
    );
    assert!(ctx.request.get("tools").is_none());
    assert_eq!(ctx.request["system"], "You are helpful.");
}

#[tokio::test]
async fn skill_tools_are_appended_after_the_tools_the_request_already_has() {
    let rig = rig();
    let mut body = request(&[MINE]);
    body["tools"] = json!([{ "name": "calc", "input_schema": {} }]);
    let mut ctx = view(rig.team, body);
    rig.plugin.pre_call(&mut ctx).await.unwrap();
    let names: Vec<&str> = ctx.request["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["calc", MINE, "litellm_code_execution"]);
}

async fn system_after_injection(system: Option<Value>) -> Value {
    let rig = rig();
    let mut body = request(&[MINE]);
    let map = body.as_object_mut().unwrap();
    map.remove("system");
    if let Some(system) = system {
        map.insert("system".to_owned(), system);
    }
    let mut ctx = view(rig.team, body);
    rig.plugin.pre_call(&mut ctx).await.unwrap();
    assert_eq!(ctx.request["tools"][0]["name"], MINE);
    ctx.request["system"].clone()
}

#[tokio::test]
async fn skill_text_becomes_the_system_prompt_or_a_block_appended_to_it() {
    let skill = "## Skill: Plotter\n\nUse plot() from lib.";
    assert_eq!(system_after_injection(None).await, json!(skill));
    assert_eq!(
        system_after_injection(Some(Value::Null)).await,
        json!(skill)
    );
    assert_eq!(
        system_after_injection(Some(json!([{ "type": "text", "text": "rules" }]))).await,
        json!([{ "type": "text", "text": "rules" }, { "type": "text", "text": skill }])
    );
    assert_eq!(
        system_after_injection(Some(json!(7))).await,
        json!(7),
        "a system field that is neither text nor blocks is kept as sent"
    );
}

#[tokio::test]
async fn a_response_without_code_calls_is_returned_unchanged() {
    let rig = rig();
    let mut ctx = view(rig.team, request(&[MINE]));
    rig.plugin.pre_call(&mut ctx).await.unwrap();
    let body = json!({ "content": [{ "type": "text", "text": "no code needed" }] });
    let mut out = ResponseView {
        status: 200,
        body: body.clone(),
    };
    let outcome = rig.plugin.post_call(&ctx, &mut out).await.unwrap();
    assert_eq!(outcome.action, PluginAction::Continue);
    assert_eq!(out.body, body);
    assert!(rig.executions.lock().unwrap().is_empty());
}

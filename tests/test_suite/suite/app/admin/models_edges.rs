//! The registry-backed provider directory of the management API: canonical names through the
//! registry and its aliases, the provider list with each one's aliases, and the batch limit and
//! video support of a deployment whose adapter has neither or does not exist.

use std::collections::BTreeMap;
use std::sync::Arc;

use litellm_app::admin::models::{DeploymentRow, ProviderEntry, RegistryDirectory};
use litellm_domain::credential::CredentialKind;
use litellm_domain::ids::{DeploymentId, ModelGroupId};
use litellm_domain::router::policy::{DeploymentParams, Endpoint};
use litellm_ports::admin::ProviderDirectory;
use litellm_ports::provider::{
    CallerCredential, CredentialOffer, ProviderId, ProviderRegion, ProviderRegistry, Retirement,
};
use ulid::Ulid;
use url::Url;

use crate::infra_providers::p5_services::{BASE, adapter};

/// The directory over one chat-only adapter (`mistral`), an alias of it and an alias whose target
/// has no adapter.
fn directory() -> RegistryDirectory {
    let registry = ProviderRegistry::new([adapter(BASE).ports()]).unwrap();
    let aliases = BTreeMap::from([
        ("mistral_alt".to_owned(), ProviderId("mistral".to_owned())),
        ("ghost_alt".to_owned(), ProviderId("ghost".to_owned())),
    ]);
    RegistryDirectory::new(Arc::new(registry), aliases)
}

fn deployment(provider: &str) -> DeploymentRow {
    DeploymentRow {
        id: DeploymentId::new(Ulid::new()),
        model_group_id: ModelGroupId::new(Ulid::new()),
        owner_org: None,
        provider: provider.to_owned(),
        endpoint: Endpoint::Url {
            base_url: Url::parse("https://upstream.example/v1").unwrap(),
        },
        upstream_model: "m".to_owned(),
        protocol: Some("chat".to_owned()),
        weight: 1,
        region: None,
        tags: Vec::new(),
        params: DeploymentParams::default(),
        credential_id: None,
        enabled: true,
        version: 1,
        rpm: None,
        tpm: None,
        ptu_count: None,
        cost_per_ptu_per_hour: None,
        subscription_account: None,
        lar1_type: None,
    }
}

#[test]
fn registry_directory_resolves_ids_and_live_aliases_only() {
    let directory = directory();
    assert_eq!(directory.canonical("mistral").as_deref(), Some("mistral"));
    assert_eq!(
        directory.canonical("mistral_alt").as_deref(),
        Some("mistral")
    );
    assert_eq!(
        directory.canonical("ghost_alt"),
        None,
        "an alias of a provider without an adapter names nothing"
    );
    assert_eq!(directory.canonical("nobody"), None);
}

#[test]
fn registry_directory_lists_each_provider_with_its_own_aliases() {
    let listed: Vec<(String, Vec<String>)> = directory()
        .providers()
        .into_iter()
        .map(|ProviderEntry { id, aliases, .. }| (id, aliases))
        .collect();
    assert_eq!(
        listed,
        [("mistral".to_owned(), vec!["mistral_alt".to_owned()])]
    );
}

/// What a form offers of a provider is what its adapter says of it.
#[test]
fn registry_directory_lists_what_each_adapter_offers() {
    let spec = BASE.replace(
        "id = \"mistral\"",
        "id = \"mistral\"\ndisplay_name = \"Mistral AI\"",
    ) + "\n[[endpoint.regions]]\nid = \"eu\"\nname = \"Europe\"\nbase_url = \"https://api.acme.test/v1\"\n\
         \n[retirement]\nkind = \"announced\"\ndate = \"2026-07-30\"\n";
    let registry = ProviderRegistry::new([adapter(&spec).ports()]).unwrap();
    let listed = RegistryDirectory::new(Arc::new(registry), BTreeMap::new()).providers();
    assert_eq!(
        listed,
        [ProviderEntry {
            id: "mistral".to_owned(),
            display_name: "Mistral AI".to_owned(),
            base_url: Some("https://api.acme.test/v1".to_owned()),
            aliases: Vec::new(),
            credentials: vec![CredentialOffer::of(CredentialKind::ApiKey)],
            deployment_fields: Vec::new(),
            caller_credential: CallerCredential::Deployment,
            regions: vec![ProviderRegion {
                id: "eu".to_owned(),
                name: "Europe".to_owned(),
                base_url: "https://api.acme.test/v1".to_owned(),
            }],
            retirement: Some(Retirement::Announced {
                on: Some(jiff::civil::date(2026, 7, 30)),
            }),
        }]
    );
}

#[test]
fn registry_directory_gives_no_batch_limit_or_video_to_a_chat_only_or_unknown_adapter() {
    let directory = directory();
    for provider in ["mistral", "nobody"] {
        let row = deployment(provider);
        assert_eq!(directory.adapter_max_batch(&row), None, "{provider}");
        assert!(!directory.serves_video(&row), "{provider}");
    }
}

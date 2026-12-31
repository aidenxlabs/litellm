//! The hosts of an Azure resource: the one decision of where a gateway-issued Azure AD token may be
//! sent, and where the routes of a resource begin.

use url::Url;

pub const COGNITIVE_SERVICES_SCOPE: &str = "https://cognitiveservices.azure.com/.default";

/// The host suffix of a Foundry resource, the only one with project endpoints.
pub const FOUNDRY_SUFFIX: &str = ".services.ai.azure.com";
/// The path of a Foundry project endpoint before the project's name.
pub const PROJECT_ROUTE: &str = "/api/projects/";
const RESOURCE_HOST_SUFFIXES: [&str; 3] = [
    FOUNDRY_SUFFIX,
    ".openai.azure.com",
    ".cognitiveservices.azure.com",
];

/// Whether the host of `url` ends in one of `suffixes`.
pub fn host_has_suffix(url: &Url, suffixes: &[&str]) -> bool {
    url.host_str().is_some_and(|host| {
        let host = host.to_ascii_lowercase();
        suffixes.iter().any(|suffix| host.ends_with(suffix))
    })
}

/// Whether a gateway-issued Azure AD token may be sent to `url`: an Azure AI or Azure OpenAI
/// resource host over https, never an arbitrary host a deployment names.
pub fn ad_host_allowed(url: &Url) -> bool {
    url.scheme() == "https" && host_has_suffix(url, &RESOURCE_HOST_SUFFIXES)
}

/// The root of the Azure AI or Azure OpenAI resource that `url` is an address of, whatever its
/// scheme: the routes of a resource begin at its host, so the path, the query and the fragment say
/// nothing more of where it is. `None` on any other host, whose path may be part of where it is.
pub fn resource_root(url: &Url) -> Option<Url> {
    if !host_has_suffix(url, &RESOURCE_HOST_SUFFIXES) {
        return None;
    }
    let mut root = url.clone();
    root.set_path("");
    root.set_query(None);
    root.set_fragment(None);
    Some(root)
}

/// Where the `/openai/v1` routes of `url` begin: at the project that a Foundry project endpoint
/// names, which serves them itself and holds data of its own
/// (https://learn.microsoft.com/en-us/azure/foundry/how-to/develop/sdk-overview, read 2026-12-31),
/// else at [`resource_root`].
pub fn openai_v1_root(url: &Url) -> Option<Url> {
    let mut root = resource_root(url)?;
    let project = url
        .path()
        .strip_prefix(PROJECT_ROUTE)
        .map(|rest| rest.split_once('/').map_or(rest, |(project, _)| project))
        .filter(|project| !project.is_empty());
    if let Some(project) = project
        && host_has_suffix(url, &[FOUNDRY_SUFFIX])
    {
        root.set_path(&format!("{PROJECT_ROUTE}{project}"));
    }
    Some(root)
}

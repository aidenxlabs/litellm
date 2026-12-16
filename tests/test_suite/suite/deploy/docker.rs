use std::process::{Command, Stdio};

use super::{
    IMAGE_PDF_WORKER, at, image_pdf_worker_line, memory_mib, read_text, read_yaml, repo_path,
    require_live, required_memory_mib,
};

const SERVER: &str = "deploy/docker/Dockerfile";
const CLI: &str = "deploy/docker/Dockerfile.cli";
const SERVER_RUNTIME: &str = "docker.io/library/ubuntu:26.04@";
/// The only packages the server image adds to its base image (design 8.27.4).
const SERVER_RUNTIME_PACKAGES: [&str; 2] = ["ca-certificates", "tzdata"];
const CLI_RUNTIME: &str = "gcr.io/distroless/static-debian12:nonroot@";

#[derive(Debug, Clone)]
struct Instruction {
    keyword: String,
    args: String,
}

fn instructions(rel: &str) -> Vec<Instruction> {
    let mut joined: Vec<String> = Vec::new();
    let mut open = false;
    for line in read_text(rel).lines() {
        let trimmed = line.trim();
        if !open && (trimmed.is_empty() || trimmed.starts_with('#')) {
            continue;
        }
        let continues = trimmed.ends_with('\\');
        let piece = trimmed.trim_end_matches('\\').trim();
        if open {
            if let Some(last) = joined.last_mut() {
                last.push(' ');
                last.push_str(piece);
            }
        } else {
            joined.push(piece.to_owned());
        }
        open = continues;
    }
    joined
        .into_iter()
        .map(|line| {
            let (keyword, args) = line
                .split_once(char::is_whitespace)
                .unwrap_or((line.as_str(), ""));
            Instruction {
                keyword: keyword.to_uppercase(),
                args: args.trim().to_owned(),
            }
        })
        .collect()
}

fn final_stage(all: &[Instruction]) -> &[Instruction] {
    let last_from = all
        .iter()
        .rposition(|i| i.keyword == "FROM")
        .expect("Dockerfile has a FROM");
    &all[last_from..]
}

fn exec_form(args: &str) -> Vec<String> {
    serde_json::from_str(args).unwrap_or_else(|e| panic!("`{args}` is not exec form: {e}"))
}

fn assert_final_user_is_nonroot(stage: &[Instruction]) {
    let user = stage
        .iter()
        .rfind(|i| i.keyword == "USER")
        .expect("final stage sets USER");
    let uid = user.args.split(':').next().unwrap();
    let uid: u32 = uid
        .parse()
        .unwrap_or_else(|_| panic!("USER `{}` is not numeric", user.args));
    assert_ne!(uid, 0, "final stage runs as root");
}

/// The package names of the `apt-get install` command in `run`, its options left out.
fn installed_packages(run: &str) -> Vec<&str> {
    let install = run
        .split("&&")
        .map(str::trim)
        .find(|command| command.starts_with("apt-get install"))
        .unwrap_or_else(|| panic!("`{run}` installs nothing with apt-get"));
    install
        .split_whitespace()
        .skip(2)
        .filter(|word| !word.starts_with('-'))
        .collect()
}

#[test]
fn final_stage_is_nonroot_ubuntu_that_adds_only_ca_certificates_and_tzdata() {
    let all = instructions(SERVER);
    let stage = final_stage(&all);
    assert!(
        stage[0].args.starts_with(SERVER_RUNTIME),
        "final stage is `{}`",
        stage[0].args
    );
    assert!(
        stage.iter().all(|i| i.keyword != "SHELL"),
        "the final stage sets a shell"
    );
    let runs: Vec<&Instruction> = stage.iter().filter(|i| i.keyword == "RUN").collect();
    assert_eq!(runs.len(), 1, "the final stage runs more than the install");
    assert_eq!(installed_packages(&runs[0].args), SERVER_RUNTIME_PACKAGES);
    assert_final_user_is_nonroot(stage);
}

fn declared_args_without_default(all: &[Instruction]) -> Vec<String> {
    all.iter()
        .take_while(|i| i.keyword != "FROM")
        .filter(|i| i.keyword == "ARG" && !i.args.contains('='))
        .map(|i| i.args.clone())
        .collect()
}

fn is_sha256(reference: &str) -> bool {
    reference.strip_prefix("sha256:").is_some_and(|hex| {
        hex.len() == 64 && hex.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f'))
    })
}

#[test]
fn every_base_image_is_pinned_by_digest_or_required_arg() {
    for file in [SERVER, CLI] {
        let all = instructions(file);
        let required = declared_args_without_default(&all);
        let froms: Vec<&Instruction> = all.iter().filter(|i| i.keyword == "FROM").collect();
        assert!(froms.len() >= 2, "{file} is not multi-stage");
        for from in froms {
            let image = from.args.split_whitespace().next().unwrap();
            let (_, pin) = image
                .split_once('@')
                .unwrap_or_else(|| panic!("{file}: `{image}` has no digest"));
            let by_arg = pin
                .strip_prefix("${")
                .and_then(|rest| rest.strip_suffix('}'))
                .is_some_and(|arg| required.iter().any(|name| name == arg));
            assert!(
                by_arg || is_sha256(pin),
                "{file}: `{image}` is not pinned by a digest or a required ARG"
            );
        }
    }
}

#[test]
fn entrypoint_and_healthcheck_use_exec_form() {
    let all = instructions(SERVER);
    let entrypoint = all.iter().find(|i| i.keyword == "ENTRYPOINT").unwrap();
    assert_eq!(exec_form(&entrypoint.args), ["/litellm-server"]);
    let cmd = all.iter().find(|i| i.keyword == "CMD").unwrap();
    exec_form(&cmd.args);
    let health = all.iter().find(|i| i.keyword == "HEALTHCHECK").unwrap();
    let command = health
        .args
        .split_once(" CMD ")
        .unwrap_or_else(|| panic!("HEALTHCHECK `{}` has no CMD", health.args))
        .1;
    let argv = exec_form(command);
    assert_eq!(argv.first().map(String::as_str), Some("/litellm-server"));
    assert!(argv.iter().any(|a| a == "healthcheck"));
    assert!(argv.iter().any(|a| a == "--config"));
}

/// The final stage copies the server and the PDF worker the deploy bootstraps name in
/// `rag.pdf_worker_path` ([协调方按推荐裁定 2026-12-07：ruling 154]), both from the builder, and
/// nothing else.
#[test]
fn final_stage_copies_only_the_server_and_the_pdf_worker_binaries() {
    let all = instructions(SERVER);
    let stage = final_stage(&all);
    assert!(stage.iter().all(|i| i.keyword != "ADD"));
    let targets: Vec<&str> = stage
        .iter()
        .filter(|i| i.keyword == "COPY")
        .map(|copy| {
            let words: Vec<&str> = copy.args.split_whitespace().collect();
            assert!(words.contains(&"--from=builder"), "COPY {}", copy.args);
            *words.last().unwrap()
        })
        .collect();
    assert_eq!(targets, ["/litellm-server", IMAGE_PDF_WORKER]);
    let build = &cargo_build_lines(SERVER)[0];
    for bin in ["--bin litellm-server", "--bin litellm-pdf-worker"] {
        assert!(build.contains(bin), "the server image build lacks `{bin}`");
    }
}

/// Each deploy bootstrap that runs the gateway image, as TOML text.
fn deploy_bootstraps() -> Vec<(&'static str, String)> {
    let compose = read_yaml("deploy/compose/compose.yaml");
    let helm = read_yaml("deploy/helm/litellm/values.yaml");
    vec![
        (
            "deploy/compose/compose.yaml",
            compose["configs"]["litellm.toml"]["content"]
                .as_str()
                .expect("the compose bootstrap is an inline config")
                .to_owned(),
        ),
        (
            "deploy/compose/production/config/litellm.toml",
            read_text("deploy/compose/production/config/litellm.toml"),
        ),
        (
            "deploy/helm/litellm/values.yaml",
            at(&helm, "config.bootstrap")
                .as_str()
                .expect("the chart bootstrap is a string")
                .to_owned(),
        ),
    ]
}

/// Every bootstrap of the gateway image names the worker the image ships and none accepts
/// in-process PDF parsing ([协调方按推荐裁定 2026-12-07：ruling 154], ruling 147 C4-04).
#[test]
fn every_deploy_bootstrap_names_the_image_pdf_worker_and_never_parses_in_process() {
    for (file, bootstrap) in deploy_bootstraps() {
        let table: toml::Table =
            toml::from_str(&bootstrap).unwrap_or_else(|e| panic!("{file}: {e}"));
        let rag = table
            .get("rag")
            .and_then(toml::Value::as_table)
            .unwrap_or_else(|| panic!("{file} has no [rag] section"));
        assert_eq!(
            rag.get("pdf_worker_path").and_then(toml::Value::as_str),
            Some(IMAGE_PDF_WORKER),
            "{file}"
        );
        assert!(
            !rag.contains_key("pdf_in_process"),
            "{file} parses PDFs in process"
        );
    }
    // The Terraform modules build their bootstrap from HCL strings, one line each.
    let line = format!("\"{}\"", image_pdf_worker_line().replace('"', "\\\""));
    for file in [
        "deploy/terraform/aws/main.tf",
        "deploy/terraform/gcp/main.tf",
    ] {
        let text = read_text(file);
        assert!(
            text.contains(&line),
            "{file} does not name {IMAGE_PDF_WORKER}"
        );
        assert!(
            !text.contains("pdf_in_process"),
            "{file} parses PDFs in process"
        );
    }
}

/// The PDF workers share the gateway container's memory limit, so each limit a deploy sets
/// covers the gateway baseline plus `pdf_max_concurrent` workers of `pdf_worker_memory_mib`
/// ([协调方按推荐裁定 2026-12-07：ruling 168]). The local trial compose sets no limit; the AWS task
/// memory is checked in `deploy::terraform_modules`.
#[test]
fn every_gateway_memory_limit_covers_the_baseline_and_the_pdf_workers() {
    let rag_of = |file: &str| {
        let (_, bootstrap) = deploy_bootstraps()
            .into_iter()
            .find(|(name, _)| *name == file)
            .unwrap();
        let table: toml::Table = toml::from_str(&bootstrap).unwrap();
        table.get("rag").and_then(toml::Value::as_table).cloned()
    };
    let production = read_yaml("deploy/compose/production/compose.yaml");
    let required =
        required_memory_mib(rag_of("deploy/compose/production/config/litellm.toml").as_ref());
    for gateway in ["gateway-1", "gateway-2"] {
        let limit = at(&production, &format!("services.{gateway}.mem_limit"))
            .as_str()
            .unwrap_or_else(|| panic!("{gateway} sets no mem_limit"));
        assert!(
            memory_mib(limit) >= required,
            "{gateway}: mem_limit {limit} is below {required} MiB"
        );
    }
    let helm = read_yaml("deploy/helm/litellm/values.yaml");
    let required = required_memory_mib(rag_of("deploy/helm/litellm/values.yaml").as_ref());
    for kind in ["requests", "limits"] {
        let quantity = at(&helm, &format!("resources.{kind}.memory"))
            .as_str()
            .unwrap_or_else(|| panic!("resources.{kind}.memory is not set"));
        assert!(
            memory_mib(quantity) >= required,
            "helm resources.{kind}.memory {quantity} is below {required} MiB"
        );
    }
}

fn cargo_build_lines(file: &str) -> Vec<String> {
    instructions(file)
        .into_iter()
        .filter(|i| i.keyword == "RUN" && i.args.contains("cargo build"))
        .map(|i| i.args)
        .collect()
}

#[test]
fn build_uses_locked_and_the_release_profile() {
    for file in [SERVER, CLI] {
        let builds = cargo_build_lines(file);
        assert_eq!(builds.len(), 1, "{file} has {} cargo builds", builds.len());
        let build = &builds[0];
        assert!(build.contains("--locked"), "{file} builds without --locked");
        assert!(
            build.split_whitespace().any(|word| word == "--release"),
            "{file} builds without --release"
        );
        assert!(!build.contains("--profile"), "{file} overrides the profile");
    }
    assert!(cargo_build_lines(SERVER)[0].contains("-p litellm-server"));
}

#[test]
fn cli_image_is_nonroot_and_static() {
    let all = instructions(CLI);
    let stage = final_stage(&all);
    assert!(
        stage[0].args.starts_with(CLI_RUNTIME),
        "CLI image is `{}`",
        stage[0].args
    );
    assert!(stage.iter().all(|i| i.keyword != "RUN"));
    assert_final_user_is_nonroot(stage);
    let entrypoint = stage.iter().find(|i| i.keyword == "ENTRYPOINT").unwrap();
    assert_eq!(exec_form(&entrypoint.args), ["/litellm"]);
    let build = &cargo_build_lines(CLI)[0];
    assert!(
        build.contains("-unknown-linux-musl"),
        "CLI is not built for musl"
    );
    assert!(build.contains("-p litellm-cli"));
}

fn run_docker(args: &[&str]) -> std::process::Output {
    Command::new("docker")
        .args(args)
        .current_dir(repo_path("."))
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

#[test]
fn real_image_build_and_run_is_skipped_without_docker() {
    let test = "deploy::docker::real_image_build_and_run_is_skipped_without_docker";
    if !require_live(test, &["docker"], false) {
        return;
    }
    let Some(vars) = litellm_test_suite::live::require(
        test,
        &["LITELLM_TEST_BASE_DIGEST", "LITELLM_TEST_RUNTIME_DIGEST"],
    )
    .unwrap() else {
        return;
    };
    let tag = "litellm-server-test:deploy-docker";
    let base = format!("BASE_DIGEST={}", vars["LITELLM_TEST_BASE_DIGEST"]);
    let runtime = format!("RUNTIME_DIGEST={}", vars["LITELLM_TEST_RUNTIME_DIGEST"]);
    let build = run_docker(&[
        "build",
        "--file",
        SERVER,
        "--build-arg",
        &base,
        "--build-arg",
        &runtime,
        "--tag",
        tag,
        ".",
    ]);
    assert!(
        build.status.success(),
        "docker build failed: {}",
        String::from_utf8_lossy(&build.stderr)
    );
    let user = run_docker(&["image", "inspect", "--format", "{{.Config.User}}", tag]);
    let release = run_docker(&[
        "run",
        "--rm",
        "--entrypoint",
        "/bin/sh",
        tag,
        "-c",
        ". /etc/os-release && printf %s \"$VERSION_ID\"",
    ]);
    // The worker enters its landlock sandbox under the runtime's default seccomp profile, as a
    // parse does; a sandbox the kernel or the profile refuses exits non-zero (required mode).
    let sandbox = run_docker(&[
        "run",
        "--rm",
        "--read-only",
        "--tmpfs",
        "/tmp",
        "--cap-drop",
        "ALL",
        "--security-opt",
        "no-new-privileges:true",
        "--entrypoint",
        IMAGE_PDF_WORKER,
        tag,
        "--check-sandbox",
    ]);
    run_docker(&["image", "rm", "--force", tag]);
    assert_eq!(String::from_utf8_lossy(&user.stdout).trim(), "65532:65532");
    assert_eq!(String::from_utf8_lossy(&release.stdout).trim(), "26.04");
    assert!(
        sandbox.status.success(),
        "the PDF worker refuses its sandbox in the image: {}",
        String::from_utf8_lossy(&sandbox.stdout)
    );
    let report: serde_json::Value = serde_json::from_slice(&sandbox.stdout).unwrap();
    assert_ne!(report["enforcement"], "none", "{report}");
    assert_eq!(report["read_denied"], true, "{report}");
    assert_eq!(report["write_denied"], true, "{report}");
}

#[test]
fn hadolint_passes() {
    if !require_live("deploy::docker::hadolint_passes", &["hadolint"], false) {
        return;
    }
    for file in [SERVER, CLI] {
        let out = Command::new("hadolint")
            .arg(repo_path(file))
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "hadolint {file}\n{}",
            String::from_utf8_lossy(&out.stdout)
        );
    }
}

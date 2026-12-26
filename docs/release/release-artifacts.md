# Release artifacts runbook

Design §8.27.4 "发布" lists what a release publishes: the CLI as static binaries (Linux musl, macOS, Windows), the server image, the Helm chart in an OCI registry, the VS Code `.vsix` and the Terraform provider signed for the Terraform Registry. Ruling 219 (2026-12-08) decides how they are made: by hand, with `xtask release-artifacts` and this runbook. There is no CI release workflow, and none is added until the user names a CI platform (OD-3, U1; see `ci-jobs.md`). Nothing in this runbook publishes on its own: every upload is a separate command a maintainer runs after the checks pass.

## 0. Before the first step

1. The workspace version is the release version (P12 Task 39b bumps it to `1.0.0` before the RC freeze). `xtask release-artifacts` refuses a `0.y.z` client: the client major must equal the `/admin/v<N>` major (design §2.2, ruling 138).
2. `cargo run --release -p xtask -- release-check versions --tag v<version>` passes: workspace, chart `appVersion`, extension and client versions agree, and the tag is `v<version>`.
3. The changelog section exists: generate it with git-cliff, then `cargo run --release -p xtask -- release-check changelog --version <version> --file <generated changelog>`.
4. The tag `v<version>` is on the release commit, and each host below works in a clean checkout of that tag. Every `release-artifacts` step checks this again (clean tree, the tag on HEAD, the versions above) and stops otherwise.
5. Pick one output directory per host, for example `dist/release-artifacts/<version>`. `dist/` is ignored by git, so it does not make the tree dirty. Use a fresh directory for each release.

Every cargo command uses `--release`; the CLI is built with `--locked`.

## 1. CLI on Linux (musl)

On an x86_64 Linux host with `musl-tools` and, for arm64, an `aarch64-linux-musl` cross linker configured in `.cargo/config.toml` of the build user (not in the repository):

```
rustup target add x86_64-unknown-linux-musl aarch64-unknown-linux-musl
cargo run --release -p xtask -- release-artifacts cli --target x86_64-unknown-linux-musl --tag v<version> --out dist/release-artifacts/<version>
cargo run --release -p xtask -- release-artifacts cli --target aarch64-unknown-linux-musl --tag v<version> --out dist/release-artifacts/<version>
```

Each run builds `cargo build --release --locked -p litellm-cli --target <triple>` and writes `litellm-<version>-<triple>.tar.gz`. The archive holds one member, `litellm`, mode 0755, owner 0:0, with the commit time of the tag as its time, so two runs on the same commit and toolchain give the same bytes.

## 2. CLI on macOS

On a macOS host:

```
rustup target add aarch64-apple-darwin x86_64-apple-darwin
cargo run --release -p xtask -- release-artifacts cli --target aarch64-apple-darwin --tag v<version> --out dist/release-artifacts/<version>
cargo run --release -p xtask -- release-artifacts cli --target x86_64-apple-darwin --tag v<version> --out dist/release-artifacts/<version>
```

Code signing and notarization of the macOS binaries need an Apple developer account, which the project does not have yet; until then the binaries are unsigned and the Homebrew formula installs them as they are.

## 3. CLI on Windows

`release-artifacts cli` does not build Windows. On a Windows host, in a clean checkout of the tag:

```
cargo build --release --locked -p litellm-cli --target x86_64-pc-windows-msvc
Compress-Archive -Path target\x86_64-pc-windows-msvc\release\litellm.exe -DestinationPath litellm-<version>-x86_64-pc-windows-msvc.zip
```

Copy the zip into the release directory. On Windows the CLI has no file credential store and refuses `--api-key-file` (no file modes); users log in with the system credential manager or give a key with `--api-key-stdin` (design §8.27.1).

## 4. Helm chart and VS Code extension

On a host with `helm` and Node (versions pinned by `clients/vscode/package-lock.json`):

```
cargo run --release -p xtask -- release-artifacts chart --tag v<version> --out dist/release-artifacts/<version>
cargo run --release -p xtask -- release-artifacts vsix --tag v<version> --out dist/release-artifacts/<version>
```

`chart` runs `helm package deploy/helm/litellm` and checks that `litellm-<chart version>.tgz` was written. `vsix` runs `clients/vscode/scripts/package.sh` (install from the lock file without scripts, build, `vsce package`) and checks that `litellm-vscode-<version>.vsix` was written.

## 5. Checksums and the Homebrew formula

Copy every asset into one directory on one host. It must hold exactly:

- `litellm-<version>-aarch64-apple-darwin.tar.gz`, `litellm-<version>-x86_64-apple-darwin.tar.gz`, `litellm-<version>-aarch64-unknown-linux-musl.tar.gz`, `litellm-<version>-x86_64-unknown-linux-musl.tar.gz`;
- `litellm-<version>-x86_64-pc-windows-msvc.zip`;
- `litellm-<chart version>.tgz`;
- `litellm-vscode-<version>.vsix`.

Then:

```
cargo run --release -p xtask -- release-artifacts finish --tag v<version> --out dist/release-artifacts/<version>
cargo run --release -p xtask -- release-check formula --version <version> --checksums dist/release-artifacts/<version>/SHA256SUMS --verify dist/release-artifacts/<version>/litellm.rb
```

`finish` refuses a directory that lacks one of these files, holds any other file, or holds a subdirectory. It writes `SHA256SUMS` (sha256sum format, sorted by name) and `litellm.rb`, the formula rendered from `deploy/homebrew/litellm.rb` with the digests of `SHA256SUMS`, and checks the formula against that file before writing either.

## 6. Server and CLI images

```
docker buildx build --platform linux/amd64,linux/arm64 -f deploy/docker/Dockerfile --build-arg RUNTIME_DIGEST=<ubuntu:26.04 digest> -t <registry>/litellm-server:<version> --push .
docker buildx build --platform linux/amd64,linux/arm64 -f deploy/docker/Dockerfile.cli --build-arg BASE_DIGEST=<ubuntu:26.04 digest> --build-arg RUNTIME_DIGEST=<distroless digest> -t <registry>/litellm-cli:<version> --push .
```

Before pushing, save each image as a tar (`docker save`) and run `cargo run --release -p xtask -- zero-python --image <tar>` on it; the same tars are the `--images` input of `release-gate --profile cutover` (ruling 164). Record the pushed digests in the release notes. The registry is chosen by the maintainer (U1).

## 7. Publishing

Each command below is run by a maintainer, once the steps above passed.

1. GitHub Release: `gh release create v<version> --draft --verify-tag --notes-file <changelog section> dist/release-artifacts/<version>/*`, leaving out `litellm.rb`. Check the draft's assets against `SHA256SUMS`, then publish the draft.
2. Homebrew tap: commit `litellm.rb` to the tap repository. It downloads from the published release, so publish the release first.
3. Helm chart: `helm push dist/release-artifacts/<version>/litellm-<chart version>.tgz oci://<registry>/charts`.
4. VS Code extension: `vsce publish --packagePath dist/release-artifacts/<version>/litellm-vscode-<version>.vsix` with the publisher's token.
5. Terraform provider: in `clients/terraform-provider-litellm`, `goreleaser release --clean` with the maintainer's GPG key (OD-9; `.goreleaser.yaml` signs the checksum file with `GPG_FINGERPRINT`, goreleaser's own input), then publish through the Terraform Registry account. The provider version comes from the tag (design §8.27.3, ruling 103).

## What the command does not do

It does not push, upload, sign or tag. It does not build Windows, images or the provider. These stay manual steps above, with their own credentials, so that nothing is published unattended.

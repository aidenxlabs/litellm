ARG RUNTIME_DIGEST

FROM docker.io/library/ubuntu:26.04@${RUNTIME_DIGEST} AS builder
ARG TARGETARCH
ARG DEBIAN_FRONTEND=noninteractive
ARG RUSTUP_VERSION=1.29.4
ARG RUSTUP_SHA256_AMD64=dd881cd289f588cae10e098b675fe77e2dc66cba7246a2ef2381f33a0f363c13
ARG RUSTUP_SHA256_ARM64=62688ed6e38d7331725d3d7d6029811188350be85d74f07f6edf22929a8a9125
ARG NODE_VERSION=26.10.0
ARG NODE_SHA256_AMD64=cb5c9ce9c80d7b8821e3a258543c71b939138cf17c74d5cc44bbe85d6dbc5ad8
ARG NODE_SHA256_ARM64=423a41bff8e2a2fa15e702fefe2919ef95823b2378744daccb8439302534b44f
ENV RUSTUP_HOME=/usr/local/rustup CARGO_HOME=/usr/local/cargo PATH=/usr/local/cargo/bin:$PATH
ENV CARGO_INCREMENTAL=0 SQLX_OFFLINE=true
RUN apt-get update \
    && apt-get install --yes --no-install-recommends build-essential ca-certificates curl rsync \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /src
# rustup installs the toolchain that rust-toolchain.toml pins.
RUN set -eux; \
    case "${TARGETARCH}" in \
        amd64) rustup_target=x86_64-unknown-linux-gnu; sha256="${RUSTUP_SHA256_AMD64}" ;; \
        arm64) rustup_target=aarch64-unknown-linux-gnu; sha256="${RUSTUP_SHA256_ARM64}" ;; \
        *) echo "unsupported architecture: ${TARGETARCH}" >&2; exit 1 ;; \
    esac; \
    curl --fail --silent --show-error --location --output /tmp/rustup-init \
        "https://static.rust-lang.org/rustup/archive/${RUSTUP_VERSION}/${rustup_target}/rustup-init"; \
    echo "${sha256}  /tmp/rustup-init" | sha256sum --check --strict; \
    chmod 0755 /tmp/rustup-init; \
    /tmp/rustup-init -y --no-modify-path --profile minimal --default-toolchain none; \
    rm /tmp/rustup-init
COPY rust-toolchain.toml ./
RUN rustup toolchain install --no-self-update
# Node builds the console, which the server embeds at compile time. It stays in this stage.
RUN set -eux; \
    case "${TARGETARCH}" in \
        amd64) node_arch=x64; sha256="${NODE_SHA256_AMD64}" ;; \
        arm64) node_arch=arm64; sha256="${NODE_SHA256_ARM64}" ;; \
        *) echo "unsupported architecture: ${TARGETARCH}" >&2; exit 1 ;; \
    esac; \
    curl --fail --silent --show-error --location --output /tmp/node.tar.gz \
        "https://nodejs.org/dist/v${NODE_VERSION}/node-v${NODE_VERSION}-linux-${node_arch}.tar.gz"; \
    echo "${sha256}  /tmp/node.tar.gz" | sha256sum --check --strict; \
    tar --extract --gzip --file /tmp/node.tar.gz --strip-components=1 --no-same-owner --directory /usr/local; \
    rm /tmp/node.tar.gz; \
    node --version; \
    npm --version
COPY . .
RUN npm --prefix console ci --ignore-scripts --no-audit --no-fund \
    && npm --prefix console run build
# Cargo takes a file as changed when it is newer than the last build, and a checkout made while a
# build runs breaks that. rsync compares contents, so only changed files get a new time in /build.
# A server built without the console compiles and answers 503 on /ui, so the grep fails the build.
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,id=litellm-server-build,target=/build,sharing=locked \
    set -eux; \
    rsync --recursive --links --perms --checksum --delete \
        --exclude=/target --exclude=/console/node_modules ./ /build/; \
    cargo build --manifest-path /build/Cargo.toml --release --locked --all-features \
        -p litellm-server -p litellm-infra-documents --bin litellm-server --bin litellm-pdf-worker; \
    grep --quiet --text --fixed-strings '<title>LiteLLM Console</title>' /build/target/release/litellm-server; \
    install -D --target-directory=/out /build/target/release/litellm-server /build/target/release/litellm-pdf-worker

FROM docker.io/library/ubuntu:26.04@${RUNTIME_DIGEST}
ARG DEBIAN_FRONTEND=noninteractive
RUN apt-get update \
    && apt-get install --yes --no-install-recommends ca-certificates tzdata \
    && rm -rf /var/lib/apt/lists/*
COPY --from=builder /out/litellm-server /litellm-server
COPY --from=builder /out/litellm-pdf-worker /litellm-pdf-worker
USER 65532:65532
EXPOSE 4000
ENTRYPOINT ["/litellm-server"]
CMD ["--config", "/etc/litellm/litellm.toml"]
HEALTHCHECK --interval=10s --timeout=3s --start-period=30s --retries=3 CMD ["/litellm-server", "--config", "/etc/litellm/litellm.toml", "healthcheck"]

ARG BASE_DIGEST
ARG RUNTIME_DIGEST

FROM docker.io/library/rust:1.98.0-bookworm@${BASE_DIGEST} AS builder
ARG TARGETARCH
ARG NODE_VERSION=26.10.0
ARG NODE_SHA256_AMD64=cb5c9ce9c80d7b8821e3a258543c71b939138cf17c74d5cc44bbe85d6dbc5ad8
ARG NODE_SHA256_ARM64=423a41bff8e2a2fa15e702fefe2919ef95823b2378744daccb8439302534b44f
ENV CARGO_INCREMENTAL=0 SQLX_OFFLINE=true
WORKDIR /src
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
RUN cargo build --release --locked --all-features -p litellm-server -p litellm-infra-documents \
    --bin litellm-server --bin litellm-pdf-worker

FROM docker.io/library/ubuntu:26.04@${RUNTIME_DIGEST}
ARG DEBIAN_FRONTEND=noninteractive
RUN apt-get update \
    && apt-get install --yes --no-install-recommends ca-certificates tzdata \
    && rm -rf /var/lib/apt/lists/*
COPY --from=builder /src/target/release/litellm-server /litellm-server
COPY --from=builder /src/target/release/litellm-pdf-worker /litellm-pdf-worker
USER 65532:65532
EXPOSE 4000
ENTRYPOINT ["/litellm-server"]
CMD ["--config", "/etc/litellm/litellm.toml"]
HEALTHCHECK --interval=10s --timeout=3s --start-period=30s --retries=3 CMD ["/litellm-server", "--config", "/etc/litellm/litellm.toml", "healthcheck"]

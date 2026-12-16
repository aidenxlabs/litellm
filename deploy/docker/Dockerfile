ARG BASE_DIGEST
ARG RUNTIME_DIGEST

FROM docker.io/library/rust:1.98.0-bookworm@${BASE_DIGEST} AS builder
ENV CARGO_INCREMENTAL=0 SQLX_OFFLINE=true
WORKDIR /src
COPY . .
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

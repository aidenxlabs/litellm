ARG UBUNTU_DIGEST

FROM docker.io/library/ubuntu:26.04@${UBUNTU_DIGEST} AS fetch
ARG DEBIAN_FRONTEND=noninteractive
ARG TARGETARCH
ARG PROMETHEUS_VERSION=3.16.0
ARG PROMETHEUS_SHA256_AMD64=68727009472a2c02e1ff7f062fd5b3e637285bffc8fc2d340c76fb449d6e0f34
ARG PROMETHEUS_SHA256_ARM64=fd8571b8162f4020232d886f17340bcf92e1722985ae3b4c1d096157826c0fbe
RUN set -eux; \
    apt-get update; \
    apt-get install --yes --no-install-recommends ca-certificates curl; \
    rm -rf /var/lib/apt/lists/*; \
    case "${TARGETARCH}" in \
        amd64) sha256="${PROMETHEUS_SHA256_AMD64}" ;; \
        arm64) sha256="${PROMETHEUS_SHA256_ARM64}" ;; \
        *) echo "unsupported architecture: ${TARGETARCH}" >&2; exit 1 ;; \
    esac; \
    curl --fail --silent --show-error --location --output /tmp/prometheus.tar.gz \
        "https://github.com/prometheus/prometheus/releases/download/v${PROMETHEUS_VERSION}/prometheus-${PROMETHEUS_VERSION}.linux-${TARGETARCH}.tar.gz"; \
    echo "${sha256}  /tmp/prometheus.tar.gz" | sha256sum --check --strict; \
    mkdir /opt/prometheus; \
    tar --extract --gzip --file /tmp/prometheus.tar.gz --strip-components=1 --directory /opt/prometheus

FROM docker.io/library/ubuntu:26.04@${UBUNTU_DIGEST}
COPY --from=fetch /opt/prometheus/prometheus /opt/prometheus/promtool /usr/local/bin/
RUN install -d -o 65534 -g 65534 -m 0700 /prometheus
USER 65534:65534
WORKDIR /prometheus
VOLUME /prometheus
EXPOSE 9090
ENTRYPOINT ["prometheus"]

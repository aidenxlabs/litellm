ARG UBUNTU_DIGEST

FROM docker.io/library/ubuntu:26.04@${UBUNTU_DIGEST} AS builder
ARG DEBIAN_FRONTEND=noninteractive
ARG REDIS_VERSION=8.10.4
ARG REDIS_SHA256=a75e62d460ab2ffadd228574ac9b917fd7bdd5ad7b793f72fe55d527eac6c00f
RUN set -eux; \
    apt-get update; \
    apt-get install --yes --no-install-recommends build-essential ca-certificates curl pkg-config; \
    rm -rf /var/lib/apt/lists/*
WORKDIR /src
RUN set -eux; \
    curl --fail --silent --show-error --location --output redis.tar.gz \
        "https://download.redis.io/releases/redis-${REDIS_VERSION}.tar.gz"; \
    echo "${REDIS_SHA256}  redis.tar.gz" | sha256sum --check --strict; \
    tar --extract --gzip --file redis.tar.gz --strip-components=1; \
    make build core --jobs="$(nproc)" MALLOC=jemalloc BUILD_TLS=no; \
    make PREFIX=/opt/redis install

FROM docker.io/library/ubuntu:26.04@${UBUNTU_DIGEST}
RUN set -eux; \
    groupadd --system --gid 999 redis; \
    useradd --system --gid redis --uid 999 --home-dir /data --shell /usr/sbin/nologin redis; \
    install -d -o redis -g redis -m 0700 /data
COPY --from=builder /opt/redis/bin/ /usr/local/bin/
USER redis
WORKDIR /data
VOLUME /data
EXPOSE 6379
CMD ["redis-server", "/usr/local/etc/redis/redis.conf"]

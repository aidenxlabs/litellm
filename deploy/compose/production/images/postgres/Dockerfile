ARG UBUNTU_DIGEST

FROM docker.io/library/ubuntu:26.04@${UBUNTU_DIGEST}
ARG DEBIAN_FRONTEND=noninteractive
ENV LANG=en_US.UTF-8 \
    PGDATA=/var/lib/postgresql/19/docker \
    PATH=/usr/lib/postgresql/19/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
RUN set -eux; \
    groupadd --system --gid 999 postgres; \
    useradd --system --gid postgres --uid 999 --home-dir /var/lib/postgresql --shell /bin/bash postgres; \
    apt-get update; \
    apt-get install --yes --no-install-recommends ca-certificates curl locales tzdata; \
    locale-gen en_US.UTF-8; \
    install -d /usr/share/postgresql-common/pgdg; \
    curl --fail --silent --show-error --location \
        --output /usr/share/postgresql-common/pgdg/apt.postgresql.org.asc \
        https://www.postgresql.org/media/keys/ACCC4CF8.asc; \
    echo "deb [signed-by=/usr/share/postgresql-common/pgdg/apt.postgresql.org.asc] https://apt.postgresql.org/pub/repos/apt resolute-pgdg main" \
        > /etc/apt/sources.list.d/pgdg.list; \
    apt-get update; \
    apt-get install --yes --no-install-recommends postgresql-common; \
    sed -ri 's/#(create_main_cluster) .*$/\1 = false/' /etc/postgresql-common/createcluster.conf; \
    apt-get install --yes --no-install-recommends postgresql-19; \
    apt-get purge --yes curl; \
    apt-get autoremove --yes; \
    rm -rf /var/lib/apt/lists/*; \
    install -d -o postgres -g postgres -m 0700 /var/lib/postgresql; \
    install -d -o postgres -g postgres -m 3777 /run/postgresql; \
    postgres --version
COPY --chmod=0755 primary-entrypoint.sh standby-entrypoint.sh /usr/local/bin/
USER postgres
VOLUME /var/lib/postgresql
STOPSIGNAL SIGINT
EXPOSE 5432

ARG UBUNTU_DIGEST

FROM docker.io/library/ubuntu:26.04@${UBUNTU_DIGEST}
ARG DEBIAN_FRONTEND=noninteractive
ARG NGINX_VERSION=1.30.8-1~resolute
RUN set -eux; \
    apt-get update; \
    apt-get install --yes --no-install-recommends ca-certificates curl; \
    curl --fail --silent --show-error --location \
        --output /usr/share/keyrings/nginx-archive-keyring.asc \
        https://nginx.org/keys/nginx_signing.key; \
    echo "deb [signed-by=/usr/share/keyrings/nginx-archive-keyring.asc] https://nginx.org/packages/ubuntu resolute nginx" \
        > /etc/apt/sources.list.d/nginx.list; \
    apt-get update; \
    apt-get install --yes --no-install-recommends "nginx=${NGINX_VERSION}"; \
    apt-get purge --yes curl; \
    apt-get autoremove --yes; \
    rm -rf /var/lib/apt/lists/*; \
    ln -sf /dev/stdout /var/log/nginx/access.log; \
    ln -sf /dev/stderr /var/log/nginx/error.log; \
    nginx -v
STOPSIGNAL SIGQUIT
EXPOSE 80 443
CMD ["nginx", "-g", "daemon off;"]

FROM ubuntu:26.04
ARG TARGETARCH

COPY runtime-packages.txt /tmp/runtime-packages.txt
RUN apt-get update && DEBIAN_FRONTEND=noninteractive \
    xargs -r apt-get install -y --no-install-recommends < /tmp/runtime-packages.txt \
    && rm -rf /var/lib/apt/lists/* /tmp/runtime-packages.txt

COPY ${TARGETARCH}/bin/ /usr/local/bin/
COPY ${TARGETARCH}/licenses/ /usr/share/doc/php-rs/
RUN php-rs -n -r 'foreach (["mysqli", "pdo_mysql", "pdo_sqlite", "mbstring", "openssl", "dom", "fileinfo", "tokenizer", "xml", "mongodb"] as $module) { if (!extension_loaded($module)) { fwrite(STDERR, "Missing extension: $module\n"); exit(1); } }' \
    && php-fpm -v

WORKDIR /app
ENTRYPOINT ["/usr/local/bin/php-rs"]
CMD ["-v"]

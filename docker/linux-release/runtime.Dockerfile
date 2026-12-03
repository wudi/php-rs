FROM debian:12-slim
ARG TARGETARCH

RUN apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
    ca-certificates libcurl4 libffi8 libpcre2-8-0 zlib1g \
    && rm -rf /var/lib/apt/lists/*

COPY ${TARGETARCH}/bin/ /usr/local/bin/
COPY ${TARGETARCH}/licenses/ /usr/share/doc/php-rs/
RUN php-rs -n -r 'exit(array_sum([1, 2, 3]) === 6 ? 0 : 1);' && php-fpm -v

WORKDIR /app
ENTRYPOINT ["/usr/local/bin/php-rs"]
CMD ["-v"]

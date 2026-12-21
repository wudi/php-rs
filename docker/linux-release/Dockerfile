# Release toolchain. Unlike docker/linux-test, never use link or database stubs.
FROM rust:1-slim-trixie AS rust
FROM ubuntu:26.04 AS toolchain

ENV RUSTUP_HOME=/usr/local/rustup CARGO_HOME=/usr/local/cargo \
    PATH=/usr/local/cargo/bin:$PATH
COPY --from=rust /usr/local/rustup/ /usr/local/rustup/
COPY --from=rust /usr/local/cargo/ /usr/local/cargo/

RUN apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
    build-essential ca-certificates curl git pkg-config libclang-dev libcurl4-openssl-dev \
    libffi-dev libpcre2-dev libssl-dev zlib1g-dev libbz2-dev libxml2-dev \
    libxslt1-dev libicu-dev libzip-dev libtidy-dev libsqlite3-dev libargon2-dev \
    libgd-dev freetds-dev libpq-dev libldap-dev libsasl2-dev libmysqlclient-dev \
    libonig-dev libedit-dev libsnmp-dev unixodbc-dev libmongoc-dev \
    && rm -rf /var/lib/apt/lists/*

# libbz2-dev does not ship pkg-config metadata. Use its stdio-enabled library.
RUN set -eu; \
    multiarch="$(gcc -dumpmachine)"; \
    mkdir -p "/usr/lib/${multiarch}/pkgconfig"; \
    printf 'prefix=/usr\nlibdir=/usr/lib/%s\nincludedir=/usr/include\n\nName: bzip2\nDescription: bzip2 compression library\nVersion: 1.0.8\nLibs: -L${libdir} -lbz2\nCflags: -I${includedir}\n' \
        "${multiarch}" > "/usr/lib/${multiarch}/pkgconfig/bzip2.pc"

# Ubuntu tar uses filesystem calls missing under amd64 emulation on Apple Silicon.
COPY --from=rust /usr/bin/tar /usr/local/bin/tar

# Ubuntu's libsodium 1.0.18 predates the AEGIS API used by the engine.
# Link the real implementation statically so the archives need no extra .so.
# GCC on arm64 needs lax conversions for sodium 1.0.21 ipcrypt NEON vectors.
RUN set -eu; \
    curl -fsSL --retry 3 --connect-timeout 15 --max-time 90 \
        https://github.com/jedisct1/libsodium/releases/download/1.0.21-RELEASE/libsodium-1.0.21.tar.gz \
        -o /tmp/libsodium.tar.gz; \
    echo '9e4285c7a419e82dedb0be63a72eea357d6943bc3e28e6735bf600dd4883feaf  /tmp/libsodium.tar.gz' | sha256sum -c -; \
    tar -xzf /tmp/libsodium.tar.gz -C /tmp; \
    cd /tmp/libsodium-1.0.21; \
    if [ "$(uname -m)" = aarch64 ]; then export CFLAGS="-O2 -flax-vector-conversions"; fi; \
    ./configure --prefix=/opt/php-rs-sodium --disable-shared --enable-static --with-pic; \
    make -j"$(nproc)"; \
    make install; \
    install -D -m 644 LICENSE /opt/php-rs-sodium/LICENSE; \
    rm -rf /tmp/libsodium*
ENV SODIUM_STATIC_LIB_DIR=/opt/php-rs-sodium/lib

# Build an unreleased revision using the same toolchain as the release jobs.
FROM toolchain AS source
ARG PHP_RS_REVISION
WORKDIR /src
RUN git init -q && git fetch --depth=1 https://github.com/wudi/php-rs.git "$PHP_RS_REVISION" \
    && git checkout -q --detach FETCH_HEAD && test "$(git rev-parse HEAD)" = "$PHP_RS_REVISION"
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    RUSTFLAGS=-Dwarnings cargo build --release --locked -p php-cli --all-features \
    && cp target/release/php-rs target/release/php-fpm /usr/local/bin/

# Reuse the published Ubuntu libraries and licenses, replacing both binaries.
FROM ghcr.io/wudi/php-rs:v0.1.0-exp.5 AS runtime
COPY --from=source /usr/local/bin/php-rs /usr/local/bin/php-fpm /usr/local/bin/
RUN php-rs -v && php-fpm -v

# The default build still produces the Linux release toolchain.
FROM toolchain AS release

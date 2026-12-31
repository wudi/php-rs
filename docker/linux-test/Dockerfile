# Builder/test image for running php-rs against php-src's PHPT suites on Linux.
# See docs/linux-testing.md. Mount the repo at /src and php-src at /php-src:
#
#   docker build -t php-rs-linux-builder docker/linux-test
#   docker run -d --name php-rs-linux \
#     -v "$PWD:/src" -v "/path/to/php-src:/php-src" \
#     -v php-rs-linux-target:/build/target \
#     -w /src php-rs-linux-builder sleep infinity
#
# The image is deliberately close to Debian bookworm's packages, so the
# engine links the same libraries the reference does on the tested macOS
# machine. A few of them are older than the reference build; the shims below
# exist only to let the test binary link.
FROM rust:1-slim-bookworm

RUN rustup component add clippy rustfmt

RUN apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
    build-essential pkg-config cmake perl clang python3 \
    libssl-dev zlib1g-dev libbz2-dev libffi-dev \
    libxml2-dev libxslt1-dev libicu-dev \
    libcurl4-openssl-dev libzip-dev libtidy-dev libsqlite3-dev \
    libsodium-dev libargon2-dev libgd-dev \
    freetds-dev libpq-dev libldap2-dev libsasl2-dev \
    default-libmysqlclient-dev libonig-dev libedit-dev libsnmp-dev unixodbc-dev libmongoc-dev \
    libenchant-2-dev \
    && rm -rf /var/lib/apt/lists/*

# libbz2-dev ships no bzip2.pc, so bzip2-sys would compile its vendored
# libbz2 with BZ_NO_STDIO and the link would miss BZ2_bzread. A .pc file makes
# it use the system library, which has the stdio API.
RUN set -eux; \
    multiarch="$(gcc -dumpmachine)"; \
    mkdir -p "/usr/lib/${multiarch}/pkgconfig"; \
    printf 'prefix=/usr\nlibdir=/usr/lib/%s\nincludedir=/usr/include\n\nName: bzip2\nDescription: bzip2 compression library\nVersion: 1.0.8\nLibs: -L${libdir} -lbz2\nCflags: -I${includedir}\n' \
        "${multiarch}" > "/usr/lib/${multiarch}/pkgconfig/bzip2.pc"

# Symbols the engine references that bookworm's system libraries predate. The
# cc shim appends them to link commands only; compiles pass straight through.
COPY cc-link-stub /opt/linkstub/bin/cc
COPY link_stubs.c /opt/linkstub/link_stubs.c
RUN cc -O2 -c /opt/linkstub/link_stubs.c -o /opt/linkstub/link_stubs.o \
    && chmod +x /opt/linkstub/bin/cc

# pdo_mysql: bookworm's MariaDB client is missing the API the reference's
# mysqlnd shim compiles against, so the build uses a no-op stand-in instead of
# third_party/pdo_mysql/mysql_shim.c (PHPRS_MYSQL_SHIM_STUB in build.rs).
COPY mysql-fake /opt/mysql-fake

# imagick: bookworm ships ImageMagick 6. Clippy only needs the extension to
# compile, so build.rs generates no-op stand-ins for the MagickWand symbols.

ENV PATH=/opt/linkstub/bin:$PATH \
    CARGO_TARGET_DIR=/build/target \
    MYSQL_INCLUDE_DIR=/opt/mysql-fake \
    PHPRS_MYSQL_SHIM_STUB=/opt/mysql-fake/mysql_shim_stub.c \
    PHPRS_IMAGICK_STUB=1

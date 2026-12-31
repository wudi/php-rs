# Linux reference PHP: the pinned php-src CLI built with the extension set the
# engine implements. It supplies the C header values in stub_consts_linux.rs
# and is a usable REF_PHP for differential runs on Linux.
#
#   docker build -t php-rs-linux-ref -f docker/linux-test/reference.Dockerfile docker/linux-test
#   docker run --rm -v "$PWD:/src" -w /src php-rs-linux-ref \
#     /opt/php-reference/bin/php scripts/gen_stub_constants.php \
#     /opt/php-reference/bin/php crates/php-engine/src/builtins/stub_consts_linux.rs
#
# See docs/linux-testing.md.
FROM php-rs-linux-builder

# The builder image puts the test cc link shim on PATH; PHP's own build must use
# the real compiler. Only the build steps below override PATH, so the resulting
# image still works as a normal php-rs build/test container.
ARG PHP_SRC_REV=50207d1f5ad6c3e291ac413c86315190f30d8541
ARG TOOLCHAIN_PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin

# Only the reference CLI needs libzip and Oniguruma for zip and mbregex.
RUN apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
    autoconf bison re2c git \
    libtidy-dev libgmp-dev libsnmp-dev unixodbc-dev libffi-dev \
    libgdbm-dev liblmdb-dev \
    libpng-dev libjpeg62-turbo-dev libfreetype-dev libwebp-dev \
    libreadline-dev libbz2-dev libzip-dev libonig-dev \
    && rm -rf /var/lib/apt/lists/*

RUN git init -q /opt/php-src \
    && cd /opt/php-src \
    && git remote add origin https://github.com/php/php-src.git \
    && git fetch -q --depth 1 origin "$PHP_SRC_REV" \
    && git checkout -q --detach FETCH_HEAD

# Use the same system libraries as the engine build so the reference resolves
# the constant manifest with the platform's header values.
RUN export PATH="$TOOLCHAIN_PATH" \
    && cd /opt/php-src \
    && ./buildconf --force \
    && ./configure \
        --prefix=/opt/php-reference \
        --with-config-file-path=/opt/php-reference/etc \
        --with-config-file-scan-dir=/opt/php-reference/etc/conf.d \
        --disable-cgi --disable-phpdbg --without-pear \
        --enable-intl --with-zip --enable-gd --with-jpeg --with-freetype --with-webp \
        --with-ldap --with-gmp --with-snmp --with-tidy --with-ffi \
        --enable-dba --with-gdbm --with-lmdb \
        --with-unixODBC --with-pdo-odbc=unixODBC --with-pdo-dblib \
        --with-pdo-pgsql --with-pgsql --with-mysqli --with-pdo-mysql \
        --with-sodium --with-curl --with-openssl --with-zlib --with-bz2 \
        --enable-bcmath --enable-calendar --enable-exif --enable-ftp \
        --enable-mbstring --enable-pcntl --enable-shmop --enable-soap \
        --enable-sockets --enable-sysvmsg --enable-sysvsem --enable-sysvshm \
        --with-xsl --with-gettext --with-iconv --with-readline \
        --with-sqlite3 --with-pdo-sqlite --with-mhash \
    && make -j"$(nproc)" \
    && mkdir -p /opt/php-reference/bin \
    && cp sapi/cli/php /opt/php-reference/bin/php \
    && cd / && rm -rf /opt/php-src

ENV REF_PHP=/opt/php-reference/bin/php

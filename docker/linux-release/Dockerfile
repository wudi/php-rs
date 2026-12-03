# Build the reduced Linux release against Debian 12 system libraries.
FROM rust:1-slim-bookworm

RUN apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
    build-essential git pkg-config libcurl4-openssl-dev libffi-dev libpcre2-dev \
    libssl-dev zlib1g-dev \
    && rm -rf /var/lib/apt/lists/*

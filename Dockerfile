# syntax=docker/dockerfile:1
#
# kunlun build and runtime image (used by docker-compose.dev.yml)
#
# - cargo-about: install cargo-about, which writes the license texts of the crates the binaries are built from
# - builder: compile release binaries for every service and command-line tool with the official Rust image, then
#   write licenses/THIRD_PARTY_LICENSES.html with cargo-about (scripts/dev/third-party-licenses.sh)
# - runtime: place the binaries in /opt/kunlun/bin on Debian slim and run as the non-root kunlun user;
#   LICENSE, NOTICE and THIRD_PARTY_LICENSES.html are in /opt/kunlun/licenses
#
# Standalone build:
#   docker build -t kunlun:dev .
#   docker build --build-arg RUST_VERSION=1.95 -t kunlun:dev .
#
# The minimum Rust version is determined by dependency rust-version values in Cargo.lock (currently 1.94).
# The cargo-about stage does not depend on the sources: BuildKit builds it while the builder compiles, and its
# layer stays cached until RUST_VERSION or CARGO_ABOUT_VERSION changes.

ARG RUST_VERSION=1.94
ARG DEBIAN_RELEASE=bookworm

# ---------------------------------------------------------------- cargo-about
FROM rust:${RUST_VERSION}-${DEBIAN_RELEASE} AS cargo-about

ARG CARGO_ABOUT_VERSION=0.8.2
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    cargo install --locked cargo-about --version "${CARGO_ABOUT_VERSION}"

# ---------------------------------------------------------------- builder
FROM rust:${RUST_VERSION}-${DEBIAN_RELEASE} AS builder

WORKDIR /src
COPY . .

# Cache the registry and target directories with BuildKit so repeat builds compile only changed crates.
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked --workspace --bins --exclude kunlun-trading-app \
        --exclude kunlun-chan \
    && mkdir -p /out/bin \
    && for b in kunlun-gateway kunlun-dispatch kunlun-account kunlun-order kunlun-reply kunlun-system \
                kunlun-data kunlun-position kunlun-quote kunlun-cli kunlun-secret risk-wal; do \
           cp "target/release/$b" /out/bin/; \
       done

# License texts of the crates in the binaries, read from the crates in the registry cache (cargo metadata
# downloads the ones the build did not need, such as those of other platforms).
COPY --from=cargo-about /usr/local/cargo/bin/cargo-about /usr/local/cargo/bin/cargo-about
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    bash scripts/dev/third-party-licenses.sh --out-dir /out/licenses \
    && cp LICENSE NOTICE /out/licenses/

# ---------------------------------------------------------------- runtime
FROM debian:${DEBIAN_RELEASE}-slim AS runtime

RUN groupadd --system kunlun \
    && useradd --system --gid kunlun --home-dir /opt/kunlun --shell /usr/sbin/nologin kunlun \
    && mkdir -p /opt/kunlun/bin /opt/kunlun/configs /opt/kunlun/data /opt/kunlun/logs \
    && chown kunlun:kunlun /opt/kunlun/data /opt/kunlun/logs

COPY --from=builder /out/bin/ /opt/kunlun/bin/
COPY --from=builder /out/licenses/ /opt/kunlun/licenses/

ENV PATH=/opt/kunlun/bin:${PATH}
WORKDIR /opt/kunlun
USER kunlun

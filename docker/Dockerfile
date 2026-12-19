# vocal-server image (docs/spec/08-deployment.md). Build from the repository root:
#   docker build -f docker/Dockerfile -t vocal-server:dev .

# Same Rust version as rust-toolchain.toml.
ARG RUST_VERSION=1.100.1

FROM rust:${RUST_VERSION}-trixie AS build
# Release tag that /source links to; empty for local builds (links to the repository).
ARG VOCAL_SOURCE_REF=
WORKDIR /src
COPY . .
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked -p vocal-server \
    && cp target/release/vocal-server /usr/local/bin/vocal-server

FROM debian:trixie-slim
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd --system --gid 10001 vocal \
    && useradd --system --uid 10001 --gid 10001 --home-dir /data --no-create-home \
        --shell /usr/sbin/nologin vocal \
    && mkdir /data \
    && chown 10001:10001 /data
COPY --from=build /usr/local/bin/vocal-server /usr/local/bin/vocal-server
USER 10001:10001
VOLUME ["/data"]
EXPOSE 4433/udp
ENTRYPOINT ["vocal-server", "--config", "/data/config.toml"]

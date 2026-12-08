####################################################################################################
## Builder Stage - caches external dependencies and compiles the release binary
####################################################################################################
# La versión del toolchain está clavada y coincide con rust-toolchain.toml:
# `rust:bookworm` resolvería a la última stable y una release nueva podría romper
# el deploy sin que ningún commit haya cambiado.
FROM rust:1.98.1-bookworm AS builder
WORKDIR /app

# Install LLD linker and cmake (used by aws-lc-sys on non-prebuilt targets)
RUN update-ca-certificates && \
    apt-get update && \
    apt-get install -y --no-install-recommends lld clang cmake && \
    rm -rf /var/lib/apt/lists/*

ENV RUSTFLAGS="-C link-arg=-fuse-ld=lld"
ENV CARGO_HTTP_MULTIPLEXING=false
ENV CARGO_REGISTRIES_CRATES_IO_PROTOCOL=sparse

# Dependency cache layer: compiles only external crates from manifests + dummy sources
COPY Cargo.toml Cargo.lock ./
COPY engine/Cargo.toml engine/Cargo.toml
COPY service/Cargo.toml service/Cargo.toml
RUN mkdir -p engine/src service/src && \
    : > engine/src/lib.rs && \
    printf 'fn main() {}\n' > service/src/main.rs && \
    cargo build --release -p service && \
    rm -rf engine/src service/src \
      target/release/service \
      target/release/deps/libengine* \
      target/release/deps/service* \
      target/release/.fingerprint/engine-* \
      target/release/.fingerprint/service-*

# Source build layer
COPY engine/src engine/src
COPY service/src service/src
RUN cargo build --release -p service

####################################################################################################
## Final image Stage
####################################################################################################
FROM gcr.io/distroless/cc-debian12
WORKDIR /app

COPY --from=builder --chown=10001:10001 --chmod=755 /app/target/release/service ./service

USER 10001:10001

CMD ["/app/service"]

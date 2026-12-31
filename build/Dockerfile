# Builder stage: caches external dependencies and compiles the release binary
# Sigue la última versión `stable` publicada, en línea con rust-toolchain.toml.
FROM rust:bookworm AS builder
WORKDIR /app

# Install LLD linker and cmake (used by aws-lc-sys on non-prebuilt targets)
RUN update-ca-certificates && \
    apt-get update && \
    apt-get install -y --no-install-recommends lld clang cmake && \
    rm -rf /var/lib/apt/lists/*

ENV RUSTFLAGS="-C link-arg=-fuse-ld=lld"
ENV CARGO_HTTP_MULTIPLEXING=false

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
# `COPY` conserva la fecha original de los archivos. Sin `touch`, cargo da por vigentes los
# artefactos de las fuentes vacías de la capa anterior y no compila el código real.
RUN find engine/src service/src -name '*.rs' -exec touch {} + && \
    cargo build --release -p service

# Final image stage
FROM gcr.io/distroless/cc-debian12
WORKDIR /app

COPY --from=builder --chown=10001:10001 --chmod=755 /app/target/release/service ./service

USER 10001:10001

CMD ["/app/service"]

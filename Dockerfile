# syntax=docker/dockerfile:1

# ==========================================
# Stage 1: Build Vue 3 + Vite Singlefile Frontend (native on build host)
# ==========================================
FROM --platform=$BUILDPLATFORM node:22-alpine AS frontend-builder
ARG APP_VERSION=""
ARG GIT_SHA=""
ARG GIT_BRANCH=""
ARG REPO_URL=""
ENV APP_VERSION=${APP_VERSION} \
    GIT_SHA=${GIT_SHA} \
    GIT_BRANCH=${GIT_BRANCH} \
    REPO_URL=${REPO_URL}
WORKDIR /app/frontend

COPY frontend/package.json frontend/package-lock.json ./
RUN npm ci

COPY frontend/ ./
RUN npm run build

# ==========================================
# Stage 2: Cross-Compile Rust Backend (native on build host, avoid QEMU)
# ==========================================
FROM --platform=$BUILDPLATFORM rust:1-bookworm AS rust-builder
ARG BUILDARCH
ARG TARGETARCH
WORKDIR /app

ENV CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=aarch64-linux-gnu-gcc \
    CC_aarch64_unknown_linux_gnu=aarch64-linux-gnu-gcc \
    AR_aarch64_unknown_linux_gnu=aarch64-linux-gnu-ar \
    CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER=x86_64-linux-gnu-gcc \
    CC_x86_64_unknown_linux_gnu=x86_64-linux-gnu-gcc \
    AR_x86_64_unknown_linux_gnu=x86_64-linux-gnu-ar

RUN if [ "$BUILDARCH" != "$TARGETARCH" ]; then \
      if [ "$TARGETARCH" = "arm64" ]; then \
        apt-get update && \
        apt-get install -y --no-install-recommends gcc-aarch64-linux-gnu libc6-dev-arm64-cross && \
        rm -rf /var/lib/apt/lists/* && \
        rustup target add aarch64-unknown-linux-gnu; \
      elif [ "$TARGETARCH" = "amd64" ]; then \
        apt-get update && \
        apt-get install -y --no-install-recommends gcc-x86-64-linux-gnu libc6-dev-amd64-cross && \
        rm -rf /var/lib/apt/lists/* && \
        rustup target add x86_64-unknown-linux-gnu; \
      fi; \
    fi

# 预编译第三方依赖层（仅当 Cargo.toml / Cargo.lock 变化时重编，配合 GHA 缓存）
COPY Cargo.toml Cargo.lock ./
RUN case "$TARGETARCH" in \
      amd64) RUST_TARGET="x86_64-unknown-linux-gnu" ;; \
      arm64) RUST_TARGET="aarch64-unknown-linux-gnu" ;; \
      *) echo "Unsupported TARGETARCH: $TARGETARCH" && exit 1 ;; \
    esac && \
    mkdir -p src && \
    printf 'pub fn noop() {}\n' > src/lib.rs && \
    printf 'fn main() {}\n' > src/main.rs && \
    cargo build --release --locked --target "$RUST_TARGET" && \
    rm -rf src "target/${RUST_TARGET}/release/.fingerprint/rx-amane-"* "target/${RUST_TARGET}/release/librx_amane"* "target/${RUST_TARGET}/release/rx-amane"*

# 复制实际源码、迁移脚本与前端单文件产物（增量编译本 crate）
COPY migrations ./migrations
COPY src ./src
COPY --from=frontend-builder /app/web_ui ./web_ui

RUN case "$TARGETARCH" in \
      amd64) RUST_TARGET="x86_64-unknown-linux-gnu" ;; \
      arm64) RUST_TARGET="aarch64-unknown-linux-gnu" ;; \
      *) echo "Unsupported TARGETARCH: $TARGETARCH" && exit 1 ;; \
    esac && \
    touch src/lib.rs src/main.rs && \
    cargo build --release --locked --target "$RUST_TARGET" && \
    cp "target/${RUST_TARGET}/release/rx-amane" /app/rx-amane

# ==========================================
# Stage 3: Minimal Runtime Image
# ==========================================
FROM debian:bookworm-slim AS runtime
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates ffmpeg tzdata \
    && rm -rf /var/lib/apt/lists/*
COPY --from=rust-builder /app/rx-amane /usr/local/bin/rx-amane
WORKDIR /data
ENV TZ=Asia/Shanghai \
    MALLOC_ARENA_MAX=2 \
    MALLOC_MMAP_THRESHOLD_=131072 \
    RX_AMANE_LISTEN=0.0.0.0:18096
EXPOSE 18096
CMD ["rx-amane"]

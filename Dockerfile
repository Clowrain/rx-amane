# syntax=docker/dockerfile:1

FROM node:22-alpine AS frontend-builder
WORKDIR /app/frontend
COPY frontend/package.json frontend/package-lock.json ./
RUN npm ci
COPY frontend/ ./
RUN npm run build

FROM rust:1-bookworm AS rust-builder
WORKDIR /app
COPY Cargo.toml Cargo.lock ./
COPY migrations ./migrations
COPY src ./src
COPY --from=frontend-builder /app/web_ui ./web_ui
RUN cargo build --release --locked

FROM debian:bookworm-slim AS runtime
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates ffmpeg tzdata \
    && rm -rf /var/lib/apt/lists/*
COPY --from=rust-builder /app/target/release/rx-amane /usr/local/bin/rx-amane
WORKDIR /data
ENV RX_AMANE_LISTEN=0.0.0.0:18096
EXPOSE 18096
CMD ["rx-amane"]

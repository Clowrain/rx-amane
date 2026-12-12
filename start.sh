#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cd "$ROOT_DIR"

MODE="release"
if [[ "${1:-}" == "--dev" ]]; then
  MODE="dev"
fi

if [[ ! -f .env ]]; then
  echo "缺少 .env，请先参考 .env.example 创建并填写配置。" >&2
  exit 1
fi

set -a
# shellcheck disable=SC1091
source .env
set +a

DB_HOST="${RX_AMANE_DB_HOST:-127.0.0.1}"
DB_PORT="${RX_AMANE_DB_PORT:-15432}"

# 若指向本地 Docker Postgres 端口且尚未监听，则自动拉起数据库容器
if command -v nc >/dev/null 2>&1 && ! nc -z "$DB_HOST" "$DB_PORT" >/dev/null 2>&1; then
  if [[ "$DB_PORT" == "15432" ]] && command -v docker >/dev/null 2>&1; then
    echo "正在启动本地 PostgreSQL 容器 (${DB_HOST}:${DB_PORT})..."
    docker compose --env-file .env -p rx-amane -f deploy/postgres.yml up -d
    for _ in $(seq 1 30); do
      if nc -z "$DB_HOST" "$DB_PORT" >/dev/null 2>&1; then
        break
      fi
      sleep 0.5
    done
  else
    echo "警告: 无法连接数据库 ${DB_HOST}:${DB_PORT}，请确认 PostgreSQL 已启动。" >&2
  fi
fi

if [[ "$MODE" == "dev" ]]; then
  echo "以 debug 模式启动 rx-amane..."
  exec cargo run --locked
else
  echo "以 release 模式编译并启动 rx-amane..."
  # 规避部分 macOS ld 对无调试信息 proc-macro dylib 报 LINKEDIT 对齐错误
  export CARGO_PROFILE_RELEASE_DEBUG="${CARGO_PROFILE_RELEASE_DEBUG:-true}"
  cargo build --release --locked
  exec "$ROOT_DIR/target/release/rx-amane"
fi

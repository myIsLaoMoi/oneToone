#!/usr/bin/env bash
# 在指定发行版基础镜像内编译服务端，产出放到宿主机 $OUT_DIR/one-to-one-server
# 用法: bash build-in-distro.sh <docker-image> <out-dir>
set -euo pipefail
IMAGE="$1"
OUT_DIR="$2"
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
mkdir -p "$OUT_DIR"
OUT_ABS="$(cd "$OUT_DIR" && pwd)"

docker run --rm \
  -v "$ROOT/server-rs-rust:/src" \
  -v "$OUT_ABS:/out" \
  -w /src \
  "$IMAGE" \
  bash -c '
    set -euo pipefail
    if command -v apt-get >/dev/null 2>&1; then
      export DEBIAN_FRONTEND=noninteractive
      if grep -q '^ID=debian' /etc/os-release 2>/dev/null && [ "$(. /etc/os-release; echo "${VERSION_CODENAME:-}")" = "bullseye" ]; then
        # Debian 11 已归档，在线 security 源里的包会 404，直接改用 archive.debian.org
        rm -rf /var/lib/apt/lists/*
        printf 'deb http://archive.debian.org/debian bullseye main\ndeb http://archive.debian.org/debian-security bullseye-security main\n' > /etc/apt/sources.list
        apt-get -o Acquire::Check-Valid-Until=false update -qq
      else
        apt-get update -qq
      fi
      apt-get install -y -qq --no-install-recommends curl ca-certificates build-essential > /dev/null
    else
      # CentOS 7 已 EOL，官方 mirrorlist 失效，切到 vault.centos.org
      sed -i "s/mirrorlist/#mirrorlist/g" /etc/yum.repos.d/CentOS-Base.repo
      sed -i "s|#baseurl=http://mirror.centos.org|baseurl=http://vault.centos.org|g" /etc/yum.repos.d/CentOS-Base.repo
      yum install -y curl ca-certificates gcc gcc-c++ make > /dev/null
    fi
    curl --proto "=https" --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain stable > /dev/null
    . "$HOME/.cargo/env"
    cargo build --release --locked
    strip target/release/one-to-one-server
    cp target/release/one-to-one-server /out/one-to-one-server
  '

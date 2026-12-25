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
      if ! apt-get update -qq; then
        # 旧版 Debian（如 11）的 security / -updates 源可能已下线，去掉后重试；
        # 还不行就把主源切到 archive.debian.org 并忽略过期校验
        sed -i "/security.debian.org/d; /-updates/d" /etc/apt/sources.list
        if ! apt-get update -qq; then
          sed -i "s|deb.debian.org|archive.debian.org|g" /etc/apt/sources.list
          apt-get -o Acquire::Check-Valid-Until=false update -qq
        fi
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

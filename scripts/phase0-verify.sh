#!/usr/bin/env bash
# Phase 0 验证流水线 —— 串行执行（沙箱仅 2 核，并行会互相拖慢）
set -uo pipefail

export PATH=/root/.cargo/bin:$PATH
export CARGO_HOME=/root/.cargo
export RUSTUP_HOME=/workspace/.rustup
export CARGO_TARGET_DIR=/root/agorahub-target
export CARGO_TERM_COLOR=never
# 全局离线模式：证明提交的 .sqlx/ 元数据足以离线编译
export SQLX_OFFLINE=true
cd /workspace/AgoraHub
echo "CARGO_HOME      = $CARGO_HOME"
echo "CARGO_TARGET_DIR= $CARGO_TARGET_DIR"

step() { echo; echo "════════ $* ════════"; }
FAILED=0
record() { if [ "$1" -ne 0 ]; then FAILED=1; echo "❌ $2 失败 (rc=$1)"; else echo "✅ $2 通过"; fi; }

step "1/8 cargo fmt --check"
cargo fmt --all -- --check 2>&1 | tail -20
record $? "cargo fmt"

step "2/8 cargo build --all-targets"
cargo build --all-targets 2>&1 | tail -40
record $? "cargo build --all-targets"

step "3/8 cargo test"
cargo test --locked 2>&1 | tail -60
record $? "cargo test"

step "4/8 cargo clippy -D warnings"
cargo clippy --all-targets --all-features --locked -- -D warnings 2>&1 | tail -40
record $? "cargo clippy"

step "5/8 cargo build --release + 体积预算"
cargo build --release --locked 2>&1 | tail -20
record $? "cargo build --release"
BIN="$CARGO_TARGET_DIR/release/agorahub"
if [ -f "$BIN" ]; then
  SIZE=$(stat -c%s "$BIN")
  echo "release 产物：$((SIZE / 1024 / 1024)) MB ($SIZE 字节)   预算 20MB"
  if [ "$SIZE" -gt $((20 * 1024 * 1024)) ]; then echo "❌ 超过 20MB 预算"; FAILED=1; else echo "✅ 体积达标"; fi
else
  echo "❌ 未产出 release 二进制"; FAILED=1
fi

step "6/8 安装 sqlx-cli 0.9.1"
if cargo install sqlx-cli --version 0.9.1 --no-default-features --features sqlite --locked 2>&1 | tail -15; then
  echo "✅ sqlx-cli 安装成功"
else
  echo "⚠️  首次安装失败，回退到默认 features 重试"
  cargo install sqlx-cli --version 0.9.1 --locked 2>&1 | tail -15
  record $? "sqlx-cli 安装"
fi

step "7/8 生成 sqlx 离线元数据"
mkdir -p "$CARGO_TARGET_DIR"
export DATABASE_URL="sqlite://$CARGO_TARGET_DIR/sqlx-verify.db"
export SQLX_OFFLINE=false
rm -f "$CARGO_TARGET_DIR/sqlx-verify.db"
cargo sqlx database create 2>&1 | tail -3
cargo sqlx migrate run 2>&1 | tail -5
cargo sqlx prepare 2>&1 | tail -25
record $? "cargo sqlx prepare"
if ls .sqlx/*.json >/dev/null 2>&1; then
  echo ".sqlx/ 已生成：$(ls .sqlx/*.json | wc -l) 个查询元数据文件"
else
  echo "❌ .sqlx/ 未生成"; FAILED=1
fi

step "8/8 cargo sqlx prepare --check（CI 门禁自检）"
rm -f "$CARGO_TARGET_DIR/sqlx-verify.db"
cargo sqlx database create 2>&1 | tail -3
cargo sqlx migrate run 2>&1 | tail -5
cargo sqlx prepare --check -- --all-targets --all-features 2>&1 | tail -25
record $? "cargo sqlx prepare --check"

echo
echo "════════ 汇总 ════════"
if [ "$FAILED" -eq 0 ]; then echo "🎉 全部通过"; else echo "⚠️  存在失败项"; fi
exit $FAILED

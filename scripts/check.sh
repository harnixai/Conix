#!/usr/bin/env bash
# 一批改动做完跑一次：格式、clippy、全部测试。
set -euo pipefail
cd "$(dirname "$0")/.."
# 不带 --all：--all 连 agix 子模块也格式化。流程库（crates/flow）自己的 rustfmt.toml 关掉了格式化。
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
# 普通回归应覆盖离线路径，也避免开发机的模型凭据让测试意外计费。
unset ANTHROPIC_API_KEY ANTHROPIC_AUTH_TOKEN ANTHROPIC_BASE_URL ANTHROPIC_MODEL
cargo test --workspace

#!/usr/bin/env bash
# LIVE 测试（testing.md §8）：真实的实例进程、真实的 Agix 与模型，经 TUI 那条接入路径测 Conix
# 自己的功能。默认读取 ~/.deepseek，仅用 Flash（CONIX_LIVE_ENV 可指定别的文件）。
#
#   scripts/live.sh                    全部 live 用例
#   CONIX_LIVE_FROM_ENV=1 scripts/live.sh  仅使用进程的 ANTHROPIC_* 模型配置
#   scripts/live.sh local              不调用模型的真实实例测试，不读取 .env
#   scripts/live.sh live_jobs          只跑一个文件（live_instance / live_attach / live_sessions / live_turns / live_jobs / live_tools / live_flows / live_models / live_tui …）
#   scripts/live.sh live_jobs catch_up 再按用例名过滤
#   scripts/live.sh tty                只跑真终端那一组（live_tty*.rs：伪终端里起真的 conix，键盘进、屏幕出），可再跟用例名过滤
#   scripts/live.sh snaps [用例]       列出拍过的快照（§8.2）；LIVE_FROM=<用例>/<快照> 从那一处续跑，LIVE_SNAPS=0 不拍
#
# 同时起的实例数用 LIVE_THREADS 控制（缺省 4），太多会撞上模型服务的限流。
set -euo pipefail
cd "$(dirname "$0")/.."
threads="${LIVE_THREADS:-4}"
case "${1:-}" in
    doctor|daily|full|scenario|stress|report|l0|l1|l2|l3|l4)
        exec python3 scripts/live/run.py "$@" ;;
esac
# 避免调用者的其他模型配置覆盖用例选择，尤其是继承的 API key。
if [[ ${CONIX_LIVE_FROM_ENV:-0} != 1 || ${1:-} == local ]]; then
    unset ANTHROPIC_AUTH_TOKEN ANTHROPIC_API_KEY ANTHROPIC_BASE_URL ANTHROPIC_MODEL
    unset ANTHROPIC_DEFAULT_OPUS_MODEL ANTHROPIC_DEFAULT_SONNET_MODEL ANTHROPIC_DEFAULT_HAIKU_MODEL ANTHROPIC_SMALL_FAST_MODEL
    unset DEEPSEEK_API_KEY OPENAI_API_KEY CONIX_MODEL
fi
if [[ ${1:-} == local ]]; then
    # 仅挑不发起模型轮次的用例。真实实例、Agix、socket 和项目布局与完整 LIVE 共用。
    export CONIX_LIVE_LOCAL_ONLY=1
    unset ANTHROPIC_API_KEY ANTHROPIC_AUTH_TOKEN
    cargo test -p conix --no-fail-fast --test live_instance --test live_cli --test live_diagnostics \
        --test live_attach -- --ignored --test-threads="$threads" --skip what_happened_while_detached || failed=1
    cargo test -p conix --no-fail-fast --test live_flows --test live_sessions --test live_plugins \
        --test live_jobs --test live_xreport --test live_tty -- --ignored --test-threads="$threads" \
        the_example_flow_put_in_the_project_is_offered flows_live_in_the_project_and_the_global_library \
        installing_and_updating_a_bundle flow_commands_are_wired a_plugin_from_the_package_dirs \
        the_terminal_starts_an_instance jobs_are_saved_listed_toggled_and_deleted with_commands_off_the_collect_step || failed=1
    exit "${failed:-0}"
fi
if [[ ${1:-} == snaps ]]; then
    dir=target/tmp/live-snap/${2:-}
    [[ -d $dir ]] || { echo "没有快照：$dir"; exit 0; }
    find "$dir" -name '*.json' | sort | while read -r m; do
        case=$(basename "$(dirname "$m")"); name=$(basename "$m" .json)
        printf '%s/%s  %s\n' "$case" "$name" "$(grep -oE '"(conix|elapsed_s)": [^,]*' "$m" | tr '\n' ' ')"
    done
    exit 0
fi
if [[ ${1:-} == tty ]]; then
    shift
    files=()
    for f in crates/conix/tests/live_tty*.rs; do
        files+=(--test "$(basename "$f" .rs)")
    done
    exec cargo test -p conix --no-fail-fast "${files[@]}" -- --ignored --test-threads="$threads" "$@"
fi
if [[ $# -ge 1 ]]; then
    file=$1; shift
    exec cargo test -p conix --test "$file" -- --ignored --test-threads="$threads" "$@"
fi
files=()
for f in crates/conix/tests/live_*.rs; do
    files+=(--test "$(basename "$f" .rs)")
done
# --no-fail-fast：一个文件挂了，后面的文件照样跑，一次看全。
cargo test -p conix --no-fail-fast "${files[@]}" -- --ignored --test-threads="$threads" --skip conformance || failed=1
# 流程的一致性套件自己就要跑十几轮模型，挤在并发里会撞上它的单轮超时：最后单独跑。
cargo test -p conix --test live_flows -- --ignored --test-threads=1 conformance || failed=1
exit "${failed:-0}"

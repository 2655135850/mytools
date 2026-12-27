#!/usr/bin/env bash
# Ubuntu 研发入口。仅让工程目录可写，GUI、Cargo 和编译器临时文件都留在 target 下。
set -euo pipefail
umask 077
root=/home/pan/Pan_Work/PanTools
cd -P "$root"
[[ $(pwd -P) == "$root" && $(id -un) == pan && $(hostname) == pan-virtual-machine ]] || {
    echo '研发主机、用户或目录不匹配，已停止。' >&2
    exit 1
}
for dir in linux target target/tmp target/home target/run target/build target/cargo-home target/received target/data target/ocr; do
    [[ ! -L $dir && $(realpath -m "$dir") == "$root/$dir" ]] || {
        echo "目录校验失败：$dir" >&2
        exit 1
    }
done

toolchain="$HOME/.rustup/toolchains/stable-x86_64-unknown-linux-gnu/bin"
if [[ -x $toolchain/rustc ]]; then export PATH="$toolchain:$PATH"; fi
# 切换运行目录后，仍通过桌面会话原有的显示服务打开窗口。
if [[ -n ${WAYLAND_DISPLAY:-} && $WAYLAND_DISPLAY != /* && -n ${XDG_RUNTIME_DIR:-} ]]; then
    export WAYLAND_DISPLAY="$XDG_RUNTIME_DIR/$WAYLAND_DISPLAY"
fi
if [[ -z ${DBUS_SESSION_BUS_ADDRESS:-} && -n ${XDG_RUNTIME_DIR:-} && -S $XDG_RUNTIME_DIR/bus ]]; then
    export DBUS_SESSION_BUS_ADDRESS="unix:path=$XDG_RUNTIME_DIR/bus"
fi
if [[ -z ${XAUTHORITY:-} && -f $HOME/.Xauthority ]]; then export XAUTHORITY="$HOME/.Xauthority"; fi
export HOME="$root/target/home" TMPDIR="$root/target/tmp" TMP="$root/target/tmp" TEMP="$root/target/tmp"
export PANTOOLS_DEV_ROOT="$root"
export CARGO_HOME="$root/target/cargo-home" CARGO_TARGET_DIR="$root/target/build" CARGO_BUILD_BUILD_DIR="$root/target/build"
export XDG_CACHE_HOME="$HOME/.cache" XDG_CONFIG_HOME="$HOME/.config" XDG_DATA_HOME="$HOME/.local/share"
export XDG_STATE_HOME="$HOME/.local/state" XDG_RUNTIME_DIR="$root/target/run"
export GSETTINGS_BACKEND=memory GTK_USE_PORTAL=0 NO_AT_BRIDGE=1

exec bwrap --die-with-parent --ro-bind / / --dev /dev --bind "$root" "$root" --chdir "$root" \
    /bin/bash --noprofile --norc -euo pipefail -c '
    mkdir -p "$HOME" "$TMPDIR" "$XDG_RUNTIME_DIR" "$CARGO_HOME" "$CARGO_TARGET_DIR"
    mode=${1:-run}
    if (( $# )); then shift; fi
    if [[ $mode == run ]]; then
        exec "$CARGO_TARGET_DIR/debug/PanTools" "$@"
    fi
    opts=(--locked --manifest-path linux/Cargo.toml)
    cargo metadata "${opts[@]}" --no-deps --format-version 1 | python3 -B -c "
import json, os, sys
m = json.load(sys.stdin)
expected = os.environ[\"CARGO_TARGET_DIR\"]
if any(os.path.realpath(m[k]) != expected for k in (\"build_directory\", \"target_directory\")):
    sys.exit(\"Cargo 输出路径不在指定目录\")
"
    case "$mode" in
        build|test|check) exec cargo "$mode" "${opts[@]}" ;;
        portal-test)
            export GDK_BACKEND=wayland GIO_USE_VFS=local
            if ! /usr/bin/gst-inspect-1.0 pipewiresrc >/dev/null; then
                echo "无法加载 GStreamer 的 PipeWire 视频源，请检查 gst-inspect-1.0 和 pipewiresrc。" >&2
                exit 1
            fi
            cargo test "${opts[@]}" wayland_portal_negotiation -- --ignored
            cargo test "${opts[@]}" gstreamer_single_frame -- --ignored
            ;;
        key-test)
            export GDK_BACKEND=wayland GIO_USE_VFS=local
            exec cargo test "${opts[@]}" wayland_application_shortcut -- --ignored
            ;;
        ui-test|ocr-test)
            export GDK_BACKEND=broadway BROADWAY_DISPLAY=:63
            socket="$XDG_RUNTIME_DIR/gtk-test-$$.sock"
            broadwayd -u "$socket" :63 &
            server=$!
            cleanup() {
                kill "$server" 2>/dev/null || true
                wait "$server" 2>/dev/null || true
                if [[ -S $socket ]]; then unlink "$socket"; fi
            }
            trap cleanup EXIT
            for i in {1..50}; do
                kill -0 "$server"
                if [[ -S $socket ]]; then break; fi
                sleep 0.1
            done
            if [[ $mode == ocr-test ]]; then
                cargo test "${opts[@]}" local_ocr_chinese_and_english -- --ignored
                exit
            fi
            cargo test "${opts[@]}" desktop_send_receive_and_shutdown -- --ignored
            cargo test "${opts[@]}" desktop_toolbox_workflow -- --ignored
            ;;
        *) echo "用法：bash linux/dev.sh [check|test|build|ui-test|key-test|portal-test|ocr-test|run [参数…]]" >&2; exit 2 ;;
    esac
' -- "$@"

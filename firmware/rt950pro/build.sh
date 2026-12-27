#!/bin/bash
# Build sp5wwp's M17 firmware for the Radtel RT-950 Pro. It does not flash it.
# Needs x86_64 Linux with git, curl, cmake, tar and xz. Everything else is
# downloaded into this folder: about 2 GB, and nothing is installed system-wide.
set -euo pipefail
cd "$(dirname "$0")"
HERE=$PWD TOOLS=$PWD/.tools
UV_VERSION=0.14.0 SDK_VERSION=0.16.9

fetch() { # URL SHA256
    local file=$TOOLS/dl/${1##*/}
    [ -f "$file" ] || { curl -fSL --progress-bar -o "$file.part" "$1"; mv "$file.part" "$file"; }
    echo "$2  $file" | sha256sum -c --quiet
}

git submodule update --init --checkout OpenRTX
mkdir -p "$TOOLS/dl"

if [ ! -f "$TOOLS/ready" ]; then
    uv_url=https://github.com/astral-sh/uv/releases/download/$UV_VERSION
    sdk_url=https://github.com/zephyrproject-rtos/sdk-ng/releases/download/v$SDK_VERSION
    fetch $uv_url/uv-x86_64-unknown-linux-gnu.tar.gz \
        5ef099434875a9c9178db4c6d058b829f9b0619aaf9258ee38dec848acc216b9
    fetch $sdk_url/zephyr-sdk-${SDK_VERSION}_linux-x86_64_minimal.tar.xz \
        b433f19b334cd15f4d7696a958dda214a7737cf41432900d076adce4253782a5
    fetch $sdk_url/toolchain_linux-x86_64_arm-zephyr-eabi.tar.xz \
        81162a8326e3cb82fcc53f20528aa7abec29a0bf8376fa009e0c887ba864aaf8
    rm -rf "$TOOLS/sdk" "$TOOLS/venv"
    mkdir "$TOOLS/sdk"
    tar xzf "$TOOLS/dl/uv-x86_64-unknown-linux-gnu.tar.gz" -C "$TOOLS" --strip-components=1
    tar xJf "$TOOLS/dl/zephyr-sdk-${SDK_VERSION}_linux-x86_64_minimal.tar.xz" -C "$TOOLS/sdk" --strip-components=1
    tar xJf "$TOOLS/dl/toolchain_linux-x86_64_arm-zephyr-eabi.tar.xz" -C "$TOOLS/sdk"
fi

export UV_CACHE_DIR=$TOOLS/uv-cache UV_PYTHON_INSTALL_DIR=$TOOLS/python VIRTUAL_ENV=$TOOLS/venv
export PATH=$TOOLS/venv/bin:$TOOLS:$PATH
export ZEPHYR_SDK_INSTALL_DIR=$TOOLS/sdk ZEPHYR_TOOLCHAIN_VARIANT=zephyr ZEPHYR_BASE=$HERE/zephyr-artery

if [ ! -f "$TOOLS/ready" ]; then
    uv venv -q --python 3.11 "$TOOLS/venv"
    uv pip install -q -r OpenRTX/requirements.txt pyelftools pyserial west
fi

# OpenRTX's west.yml pins Zephyr and the chip libraries; its wrap file pins Codec2.
[ -d .west ] || west init --local --manifest-file west.yml OpenRTX
west update --narrow -o=--depth=1 --group-filter +artery
uv pip install -q -r zephyr-artery/scripts/requirements-base.txt
(cd OpenRTX && meson subprojects download codec2-mod)
touch "$TOOLS/ready"

(cd OpenRTX && west build -p always -b rt950pro -d "$HERE/build" .)
sha256sum build/openrtx_rt950pro.BTF

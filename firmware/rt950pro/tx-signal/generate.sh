#!/bin/bash
# Regenerate the RT-950 Pro test signal from the firmware's own transmit code.
# Needs g++ and python3. Usage: generate.sh OUTPUT.s16 [VOICE_FRAMES]
set -euo pipefail
OUT=$(realpath "$1") FRAMES=${2:-20}
cd "$(dirname "$0")"
git submodule update --init --checkout ../OpenRTX
RTX=../OpenRTX M17=../OpenRTX/openrtx/src/protocols/M17
TMP=$(mktemp -d); trap 'rm -rf "$TMP"' EXIT
# -fpermissive: the firmware keeps a buffer address in 32 bits, unused here.
g++ -std=c++17 -O2 -fpermissive -w -DCONFIG_M17 -Istubs -I$RTX -I$RTX/openrtx/include \
    -I$RTX/platform/drivers -I$RTX/platform/targets/linux harness.cpp \
    $M17/{FrameEncoder,Golay,Callsign,LinkSetupFrame,Modulator,DSP}.cpp \
    $RTX/openrtx/src/core/crc.c -o "$TMP/harness"
"$TMP/harness" "$TMP/gain.f32" "$FRAMES"
python3 -I deviation.py "$TMP/gain.f32" "$OUT"

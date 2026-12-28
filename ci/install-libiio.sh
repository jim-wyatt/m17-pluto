#!/bin/sh
# For GitHub's runners: installs ADI's libiio 1.0, as Ubuntu has only 0.26, and
# the libclang that bindgen loads.
set -eu
deb=libiio-1.0.0.g9a92966-Linux-Ubuntu-26.04.deb
sha256=83609b2439cd1b5168b04f69dba5c6f1f4c323e8cbebe6e1d642a725ca211135

cd "$(mktemp -d)"
curl --proto '=https' -sSfLO "https://github.com/analogdevicesinc/libiio/releases/download/v1.0.0/$deb"
echo "$sha256  $deb" | sha256sum -c
sudo apt-get update -q
sudo apt-get install -qy libclang-dev "./$deb"

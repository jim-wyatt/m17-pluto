#!/bin/sh
# For GitHub's runners: installs Ubuntu packages, or package files. The runner's
# lists of packages are only brought up to date if it does not work without.
#
# usage: install-packages.sh PACKAGE...
set -eu
install() { sudo apt-get install -qy --no-install-recommends "$@"; }
install "$@" || {
    sudo apt-get update -q
    install "$@"
}

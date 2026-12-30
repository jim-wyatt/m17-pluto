#!/bin/sh
# A simulated reflector on this computer, module W, and the tunnel that links a Pluto to
# it, for as long as this runs. The Pluto needs `host = "127.0.0.1"` and `module = "W"`
# under [reflector]. Do not run m17-tunnel to a real reflector meanwhile.
#
# For something to see, in another terminal:
#   cargo run --release -p m17-net --example link -- \
#       127.0.0.1:17000 W N0CALL --send @ALL 250 --seconds 14
set -eu
cd "$(dirname "$0")/.."
cargo build --release --locked -p m17-net --example reflector --bin m17-tunnel
built=${CARGO_TARGET_DIR:-target}/release
"$built/examples/reflector" 127.0.0.1:17000 W &
trap 'kill $!' EXIT
trap 'exit 1' INT TERM
while :; do
    "$built/m17-tunnel" 127.0.0.1:17000 -- tools/pluto-ssh.sh -S none \
        root@192.168.2.1 /tmp/hotspot.run/m17-tunnel --board || true
    sleep 10
done

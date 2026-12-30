#!/bin/sh
# The Pluto's status page on http://127.0.0.1:8017/, for as long as this runs. It needs
# `listen = "127.0.0.1:8017"` under [web] on the Pluto.
here=$(dirname "$0")
while :; do
    "$here/pluto-ssh.sh" -S none -o ServerAliveInterval=10 -o ExitOnForwardFailure=yes \
        -N -L 127.0.0.1:8017:127.0.0.1:8017 root@192.168.2.1
    sleep 10
done

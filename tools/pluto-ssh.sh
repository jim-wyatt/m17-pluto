#!/bin/sh
# pluto-ssh.sh HOST [COMMAND]: ssh to a Pluto whose key is known, without typing the
# password. device/install-hotspot.sh takes it as SSH=.
conf=$HOME/.config/m17-pluto
export SSH_ASKPASS="$conf/ask.sh" SSH_ASKPASS_REQUIRE=force
exec ssh -o StrictHostKeyChecking=yes -o UserKnownHostsFile="$conf/known_hosts" \
    -o ConnectTimeout=8 -o NumberOfPasswordPrompts=1 -o ServerAliveInterval=5 \
    -o ControlMaster=auto -o ControlPath="$conf/ssh-%C" -o ControlPersist=120 "$@"

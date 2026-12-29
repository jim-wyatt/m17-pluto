#!/bin/sh
# In place of fw_printenv and fw_setenv, which read and write the board's flash. The
# start-up scripts ask for their settings here, and get them from the card.
#
# usage: fw_printenv [-n] [NAME]

file=${SETTINGS:-/mnt/jffs2/settings.txt} # the tests have another

case $0 in
*fw_setenv)
    echo "not done: the settings of this board are in settings.txt on the memory card" >&2
    exit 1
    ;;
esac

only=
[ "$1" != -n ] || { only=1; shift; }
found=1
[ -r "$file" ] || exit 1
while IFS= read -r line || [ -n "$line" ]; do
    line=$(echo "$line" | tr -d '\r')
    case $line in '#'*) continue ;; *=*) ;; *) continue ;; esac
    name=$(echo "${line%%=*}" | tr -d ' \t')
    value=$(echo "${line#*=}" | sed 's/^[ \t]*//; s/[ \t]*$//')
    [ -n "$value" ] || continue
    if [ -z "$1" ]; then
        echo "$name=$value"
        found=0
    elif [ "$1" = "$name" ]; then
        [ -n "$only" ] && echo "$value" || echo "$name=$value"
        exit 0
    fi
done <"$file"
exit $found

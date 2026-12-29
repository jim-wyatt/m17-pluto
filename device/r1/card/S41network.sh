#!/bin/sh
# In place of the maker's: without its web server, which nothing here needs.

[ "$1" = start ] || exit 0
start-stop-daemon -S -q -p /var/run/udhcpd.pid -x /usr/sbin/udhcpd -- /etc/udhcpd.conf

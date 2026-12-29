#!/bin/sh
# In place of programs that write to the board's flash. One of them would fetch the
# firmware of the ADALM-Pluto, which can leave this board unable to start.
echo "$(basename "$0"): not on this board, it would write to the internal flash" >&2
exit 1

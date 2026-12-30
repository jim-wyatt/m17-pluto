#!/bin/bash
# open-pr.sh NAME "commit text": commits the worktree NAME of branch fix-NAME, pushes it
# and opens a pull request. The title is the first line of ~/.config/m17-pluto/notes/pr-NAME.md, without
# its "# ", and the description is what follows.
set -eu -o pipefail
name=$1
text=$2
scratch=${M17_SCRATCH:-$HOME/.cache/m17-scratch}
notes=$HOME/.config/m17-pluto/notes/pr-$name.md
cd "${M17_WORK:-$HOME/Projects/m17-pluto-work}/$name"
export PATH="$HOME/.local/bin:$HOME/.cargo/bin:$PATH"
export CARGO_TARGET_DIR="$scratch/target-$name"
title=$(head -1 "$notes" | sed 's/^# //')
words=$HOME/.config/m17-pluto/private-words
[ -s "$words" ] || { echo "no private words in $words"; exit 1; }
if { git diff HEAD; git ls-files -o --exclude-standard -z | xargs -0 -r cat
    cat "$notes"; echo "$text"; } | grep -a -n -i -E -f "$words"; then
    echo "not committed: these are private"
    exit 1
fi
git add -A
log=$scratch/commit-$name.log
printf '%s\n\n%s\n\nCo-Authored-By: %s\n' "$title" "$text" \
    "${M17_COAUTHOR:-Claude Opus 5.6 <noreply@anthropic.com>}" |
    git commit -q -F - >"$log" 2>&1 || { tail -20 "$log"; exit 1; }
git log -1 --format='%h <%ae> %s'
git push -q -u origin "fix-$name"
sed 1,2d "$notes" | gh pr create --head "fix-$name" --base main --title "$title" --body-file -

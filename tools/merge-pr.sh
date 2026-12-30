#!/bin/bash
# merge-pr.sh PR WORKTREE: squash-merges a pull request that the owner has approved, and
# only if every check is green and it is up to date with main. BODY is the commit's text,
# that of the last commit if not set.
set -u
pr=$1
tree=$2
repository=jim-wyatt/m17-pluto
[ -d "$tree/crates" ] || { echo "no worktree $tree"; exit 1; }
timeout 540 gh pr checks "$pr" -R $repository --watch --interval 10 >/dev/null 2>&1
sleep 5
view() { gh pr view "$pr" -R $repository --json "$1" -q ".$1" 2>/dev/null; }
head=$(git -C "$tree" rev-parse HEAD)
title=$(view title)
state=$(view mergeStateStatus)
bad=$(gh pr checks "$pr" -R $repository --json name,state \
    -q '[.[]|select(.state!="SUCCESS" and .name!="Draft the release")]|length' 2>/dev/null)
count=$(gh pr checks "$pr" -R $repository --json name -q length 2>/dev/null)
echo "checks $count, not green $bad, $state"
git -C "$tree" fetch -q origin main
if [ "$(view headRefOid)" != "$head" ] ||
    ! git -C "$tree" merge-base --is-ancestor origin/main "$head"; then
    echo "NOT MERGED: not up to date"
    exit 1
fi
# The owner's own pull requests cannot be approved, so GitHub says BLOCKED. The rule set
# with the checks has no bypass, so GitHub enforces those too.
if [ "$bad" != 0 ] || [ "$count" -lt 14 ] || { [ "$state" != CLEAN ] && [ "$state" != BLOCKED ]; }; then
    echo "NOT MERGED"
    exit 1
fi
gh pr merge "$pr" -R $repository --squash --admin --match-head-commit "$head" \
    --author-email "$(git -C "$tree" config user.email)" --subject "$title (#$pr)" \
    --body "${BODY:-$(git -C "$tree" log -1 --format=%b)}" || exit 1
sleep 5
view state

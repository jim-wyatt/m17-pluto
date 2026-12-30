#!/bin/sh
# Makes the draft of a release on GitHub, for .github/workflows/release.yml. It needs
# `gh`, and GH_REPO and GH_TOKEN in the environment.
#
# usage: draft.sh TAG FOLDER    the files that release.sh made, and the signatures
set -eu
tag=${1:?usage: draft.sh TAG FOLDER}
folder=${2:?usage: draft.sh TAG FOLDER}

# GitHub allows two drafts for one tag, and a failed upload leaves half of one.
# The list has drafts too, for a token that may write.
known=$(gh api --paginate "repos/$GH_REPO/releases" --jq '.[].tag_name')
if printf '%s\n' "$known" | grep -qxF -e "$tag"; then
    echo "::error::$tag has a draft or a release already. Delete the draft, then run this job again"
    exit 1
fi

# A version with a hyphen is a preview. GitHub never shows a pre-release as the latest.
preview=false
case $tag in *-*) preview=true ;; esac
gh release create "$tag" --draft --prerelease="$preview" --verify-tag --title "$tag" \
    --notes-file "$folder/notes.md" "$folder/SHA256SUMS" "$folder"/m17-hotspot-*

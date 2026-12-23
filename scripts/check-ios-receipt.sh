#!/usr/bin/env bash
set -euo pipefail

sha=${1:?Supply the pull request head commit}
[[ "$sha" =~ ^[0-9a-f]{40}$ ]] || exit 1
tag="youdo-ios/$sha"
directory=$(mktemp -d)
trap 'rm -f "$directory/signers" "$directory/tag"; rmdir "$directory"' EXIT
printf '%s\n' "${IOS_SIGNERS:?Configure the approved SSH public keys}" > "$directory/signers"

# Fetch the exact receipt without executing or checking out the tested commit.
if ! git fetch --quiet --no-tags --depth=1 origin "refs/tags/$tag"; then
    echo "Missing receipt. Run node scripts/verify-ios.mjs on a trusted Mac and rerun the failed job."
    exit 1
fi

receipt=$(git rev-parse FETCH_HEAD)
git cat-file tag "$receipt" > "$directory/tag"
grep -qx -- '-----BEGIN SSH SIGNATURE-----' "$directory/tag"
git -c gpg.ssh.allowedSignersFile="$directory/signers" -c gpg.minTrustLevel=fully verify-tag "$receipt"

# Bind the signed target, tag name and success report to the PR head.
awk -v sha="$sha" -v tag="$tag" '
    NR == 1 && $0 != "object " sha { exit 1 }
    NR == 2 && $0 != "type commit" { exit 1 }
    NR == 3 && $0 != "tag " tag { exit 1 }
    NR == 4 && !/^tagger / { exit 1 }
    NR == 5 && $0 != "" { exit 1 }
    NR == 6 && $0 != "YouDo iOS verification v1" { exit 1 }
    NR == 7 && !/^Xcode [0-9.]+$/ { exit 1 }
    NR == 8 && !/^.+, iOS [0-9.]+$/ { exit 1 }
    NR == 9 && !/^Unit tests: [1-9][0-9]* passed$/ { exit 1 }
    NR == 10 && !/^UI tests: [1-9][0-9]* passed$/ { exit 1 }
    NR == 11 && $0 != "Executable line coverage: 100%" { exit 1 }
    NR == 12 && $0 != "-----BEGIN SSH SIGNATURE-----" { exit 1 }
    END { if (NR < 12) { exit 1 } }
' "$directory/tag"
sed -n '6,11p' "$directory/tag"

#!/usr/bin/env bash
# Accept only a single release tag suitable for a file name and workflow output.
set -euo pipefail
export LC_ALL=C
tag=${1:?missing release tag}
changelog=${2:?missing changelog}
if [[ ! $tag =~ ^v[0-9]+\.[0-9]+\.[0-9]+(-[a-zA-Z0-9]+([.-][a-zA-Z0-9]+)*)?$ ]]; then
    echo 'Invalid release tag' >&2
    exit 1
fi
version=${tag#v}
if ! awk -v prefix="## $version" '
    index($0, prefix) == 1 {
        rest = substr($0, length(prefix) + 1)
        if (rest == "" || rest ~ /^[ (]/) found = 1
    }
    END { exit !found }
' "$changelog"; then
    echo "Missing changelog heading for $tag" >&2
    exit 1
fi
source_only=false
if [[ $version == *-dev* ]]; then
    source_only=true
fi
printf 'tag=%s\nversion=%s\nsource_only=%s\n' "$tag" "$version" "$source_only"

#!/usr/bin/env bash
# Local inputs only. Exercise both development and packaging branches.
set -euo pipefail
cd "$(dirname "$0")"
receipt() {
    printf '%s\n' '## 1.2.3-dev.4 (preview)' '## 1.2.3-rc.1' '## 1.2.3' \
        '## 1.2.30' 'See ## 1.2.4 (draft)' | bash release-tag.sh "$1" -
}
[[ $(receipt v1.2.3-dev.4) == $'tag=v1.2.3-dev.4\nversion=1.2.3-dev.4\nsource_only=true' ]]
[[ $(receipt v1.2.3-rc.1) == $'tag=v1.2.3-rc.1\nversion=1.2.3-rc.1\nsource_only=false' ]]
[[ $(receipt v1.2.3) == $'tag=v1.2.3\nversion=1.2.3\nsource_only=false' ]]
for tag in v1.2.3-dev v1.2.4 v1.2.3-dev.40 v1.2.3/other v1.2.3. $'v1.2.3\nmore' 1.2.3; do
    if output=$(receipt "$tag" 2>/dev/null) || [[ -n $output ]]; then
        echo 'Invalid or unlisted tag accepted' >&2
        exit 1
    fi
done

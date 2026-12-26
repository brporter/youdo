#!/usr/bin/env bash
set -euo pipefail

app=${1:?Expected a device app bundle}
if [[ ! -f "$app/Frameworks/MSAL.framework/MSAL" ]]; then
    echo "Missing MSAL in $app/Frameworks" >&2
    exit 1
fi

# A simulator can load MSAL from the Mac's build directory. A phone cannot.
paths=$(xcrun otool -l "$app/YouDo" | awk '/cmd LC_RPATH/ { getline; getline; print $2 }')
if ! grep -Fxq '@executable_path/Frameworks' <<< "$paths"; then
    echo "$app/YouDo cannot locate embedded frameworks" >&2
    exit 1
fi

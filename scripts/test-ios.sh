#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
# Xcode can stall downloading the MSAL binary. Populate SwiftPM's cache
# with the archive and checksum from the pinned package manifest.
cache="$HOME/Library/Caches/org.swift.swiftpm/artifacts"
url=https://github.com/AzureAD/microsoft-authentication-library-for-objc/releases/download/2.19.2/MSAL.zip
checksum=d60a7dd234042a96fe29da3a604bb98e79585a19f072fc3ee266fcafac437010
artifact="$cache/${url//[^a-zA-Z0-9]/_}"
if [[ ! -f "$artifact" ]]; then
    mkdir -p "$cache"
    archive=$(mktemp "$cache/youdo-msal.XXXXXX")
    curl --fail --silent --show-error --location --max-time 90 --retry 2 "$url" -o "$archive"
    printf '%s  %s\n' "$checksum" "$archive" | shasum -a 256 --check
    mv -n "$archive" "$artifact"
fi

device=${1:-$(xcrun simctl list devices available --json | python3 -c '
import json, sys
devices = json.load(sys.stdin)["devices"]
print(next(d["udid"] for runtime in sorted(devices, reverse=True)
           if ".iOS-" in runtime for d in devices[runtime] if d["name"].startswith("iPhone")))')}
directory=${YOUDO_IOS_RESULTS:-$(mktemp -d)}

# Check device packaging without requiring a connected phone or signing identity.
for configuration in Debug Release; do
    xcodebuild build -project ios/YouDo.xcodeproj -scheme YouDo \
      -destination 'generic/platform=iOS' -configuration "$configuration" \
      CODE_SIGNING_ALLOWED=NO SYMROOT="$directory/products"
    bash scripts/check-ios-frameworks.sh "$directory/products/$configuration-iphoneos/YouDo.app"
done

results="$directory/YouDo.xcresult"
xcodebuild test -project ios/YouDo.xcodeproj -scheme YouDo \
  -destination "platform=iOS Simulator,id=$device" -only-testing:YouDoTests \
  -enableCodeCoverage YES -parallel-testing-enabled NO -resultBundlePath "$results"
archive="$(dirname "$results")/lines.json"
xcrun xccov view --archive --json "$results" > "$archive"
xcrun xccov view --report --json "$results" | python3 scripts/check-ios-coverage.py "$archive"

# Launch the app separately to keep UI automation out of unit coverage.
xcodebuild test -project ios/YouDo.xcodeproj -scheme YouDo \
  -destination "platform=iOS Simulator,id=$device" -only-testing:YouDoUITests \
  -parallel-testing-enabled NO -resultBundlePath "$directory/YouDoUI.xcresult"

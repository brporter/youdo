#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
device=${1:-$(xcrun simctl list devices available --json | python3 -c '
import json, sys
devices = json.load(sys.stdin)["devices"]
print(next(d["udid"] for runtime in sorted(devices, reverse=True)
           if ".iOS-" in runtime for d in devices[runtime] if d["name"].startswith("iPhone")))')}
results=$(mktemp -d)/YouDo.xcresult
xcodebuild test -project ios/YouDo.xcodeproj -scheme YouDo \
  -destination "platform=iOS Simulator,id=$device" -only-testing:YouDoTests \
  -enableCodeCoverage YES -parallel-testing-enabled NO -resultBundlePath "$results"
xcrun xccov view --report --json "$results" | python3 scripts/check-ios-coverage.py

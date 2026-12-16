"""Require every app source file in the simulator unit test coverage report."""
from pathlib import Path
import json
import sys

root = Path(__file__).resolve().parents[1] / "ios" / "YouDo"
sources = {p.resolve() for p in root.rglob("*.swift")}
app, = (t for t in json.load(sys.stdin)["targets"] if t["name"] == "YouDo.app")
files = {Path(f["path"]).resolve(): f for f in app["files"]}
archive = json.loads(Path(sys.argv[1]).read_text()) if len(sys.argv) > 1 else {}
missed = False
for path in sorted(sources):
    if path not in files:
        print(f"{path.name} is missing from the coverage report")
        missed = True
        continue
    counts = files[path]
    print(f"{path.name} {counts['coveredLines']}/{counts['executableLines']}")
    if counts["coveredLines"] != counts["executableLines"]:
        missed = True
        lines = [row["line"] for row in archive.get(str(path), [])
                 if row["isExecutable"] and row["executionCount"] == 0]
        for function in counts.get("functions", []):
            if function["coveredLines"] < function["executableLines"]:
                print("Partial function", path.name, function["lineNumber"], function["name"])
        if lines:
            print("Uncovered lines", path.name, *lines)
if not sources or not app["executableLines"] or missed or app["coveredLines"] != app["executableLines"]:
    sys.exit("YouDo requires 100% executable line coverage")

#!/usr/bin/env python3
"""Fail when the hand-written guides fall behind the source tree.

Checks what can drift without breaking a link or an example:
  1. every public rustuya-tokio API is named, as code, in a guide
     (or is listed in REFERENCE_ONLY below);
  2. stated Rust versions match `rust-version` in Cargo.toml;
  3. nothing pins a release that would need a manual bump.

It cannot tell whether the prose about an API is still correct.
Usage: check-doc-drift.py [repository root]
"""
from pathlib import Path
import re
import sys

# Public items deliberately left to the API reference on docs.rs. Add an entry
# only when a guide mention would not help a reader.
REFERENCE_ONLY = {
    "ConnectLimiter::available",
    "ConnectLimiter::limit",
    "DeviceBuilder",
    "DeviceBuilder::auto_reconnect",
    "DeviceBuilder::backoff",
    "DeviceBuilder::dev_type",
    "DeviceBuilder::port",
    "Discovered",
    "Discovery::discover_for",
    "DiscoveryBuilder",
    "DiscoveryBuilder::active",
    "DiscoveryBuilder::build",
    "DiscoveryBuilder::cache_ttl",
    "DiscoveryBuilder::capacity",
    "DiscoveryBuilder::probe_cadence",
    "Listener",
    "MultiListener::contains",
    "MultiListener::is_empty",
    "MultiListener::len",
    "MultiListener::remove",
    "SubDevice",
    "SubDevice::cid",
    "TuyaError",
}
# Design records, not user guides.
NOT_GUIDES = {"DESIGN.md", "MILESTONES.md"}

root = Path(sys.argv[1] if len(sys.argv) > 1 else Path(__file__).parents[2]).resolve()
guides = [p for p in sorted((root / "docs").glob("*.md")) if p.name not in NOT_GUIDES]
errors = []


def error(path, line, message):
    errors.append(f"::error file={path.relative_to(root)},line={line}::{message}")


# 1. Public API coverage.
code = []
for guide in guides:
    text = guide.read_text()
    code += re.findall(r"^```.*?^```", text, re.M | re.S)
    code += re.findall(r"`([^`\n]+)`", re.sub(r"^```.*?^```", "", text, flags=re.M | re.S))
documented = set(re.findall(r"\w+", "\n".join(code)))

api = {}
for source in sorted((root / "rustuya-tokio/src").glob("*.rs")):
    owner = None
    for number, line in enumerate(source.read_text().splitlines(), 1):
        if match := re.match(r"impl(?:<.*?>)? (\w+)(?:<.*>)? \{", line):
            owner = match[1]
        elif line == "}":
            owner = None
        elif match := re.match(r"pub (?:(?:async |const )*fn|struct|enum|trait|type) (\w+)", line):
            api[match[1]] = (source, number)
        elif owner and (match := re.match(r"    pub (?:async |const )*fn (\w+)", line)):
            api[f"{owner}::{match[1]}"] = (source, number)
if not api:
    sys.exit("No public API found: the source layout changed; update this script.")

for item, (source, number) in api.items():
    if item not in REFERENCE_ONLY and item.split("::")[-1] not in documented:
        error(source, number, f"`{item}` is public but no guide in docs/ names it. "
              "Document it, or add it to REFERENCE_ONLY in .github/scripts/check-doc-drift.py.")
for item in sorted(REFERENCE_ONLY - api.keys()):
    errors.append(f"::error::REFERENCE_ONLY lists `{item}`, which is no longer public API.")

# 2 and 3. Stated versions.
msrv = re.search(r'^rust-version = "(\d+\.\d+)', (root / "Cargo.toml").read_text(), re.M)[1]
rust_version = re.compile(r"(?:Rust|MSRV) (\d+\.\d+)")
pinned = re.compile(
    r"docs\.rs/(?:crate/)?rustuya[\w-]*/\d"
    r"|github\.com/3735943886/rustuya/(?:blob|tree|releases/tag)/v\d"
    r"|current[\w ]* version:?\W*\d+\.\d+\.\d+", re.I)
for path in [root / "README.md", *sorted((root / "docs").glob("*.md"))]:
    for number, line in enumerate(path.read_text().splitlines(), 1):
        for stated in rust_version.findall(line):
            if stated != msrv:
                error(path, number, f"States Rust {stated}; Cargo.toml requires {msrv}.")
        if match := pinned.search(line):
            error(path, number, f"`{match[0]}` pins a release; use a `latest` link.")
workflow = root / ".github/workflows/ci.yml"
for number, line in enumerate(workflow.read_text().splitlines(), 1):
    if (match := re.search(r"toolchain: '(\d+\.\d+)", line)) and match[1] != msrv:
        error(workflow, number, f"The MSRV job uses Rust {match[1]}; Cargo.toml requires {msrv}.")

if errors:
    print("\n".join(errors))
    sys.exit(1)
print(f"Guides cover {len(api)} public items; stated versions match Rust {msrv}.")

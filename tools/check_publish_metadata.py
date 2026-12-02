"""Report what each workspace crate still lacks before it can be published to crates.io.

Read-only: it never edits a manifest. Exits 1 when any crate that is meant to be
published has a problem, so it can gate a release once the manifests are fixed.

    python tools/check_publish_metadata.py            # table of problems, exit 1 if any
    python tools/check_publish_metadata.py --order    # also print the dependency-ordered publish list
    python tools/check_publish_metadata.py --json     # machine-readable
"""

import argparse
import json
from pathlib import Path
import re
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]
# Shipped as prebuilt binaries on GitHub Releases, never to crates.io.
BINARY_ONLY = {"crucible-cli", "crucible-lsp"}
MAX_KEYWORDS = 5
MAX_CATEGORIES = 5
# A link or image target that is neither absolute nor an anchor, written as an
# inline Markdown link, a reference definition, or an HTML href/src attribute.
NOT_ABSOLUTE = r"(?!https?://|mailto:|#)"
RELATIVE_LINK = re.compile(
    # Markdown allows `<...>` around either destination; `(?!<)` keeps `<?`
    # from backtracking past the bracket of an absolute URL.
    rf"\]\(<?(?!<){NOT_ABSOLUTE}([^)\s>]+)"
    rf"|^ {{0,3}}\[[^\]]+\]:[ \t]*<?(?!<){NOT_ABSOLUTE}([^\s>]+)"
    rf"""|\b(?:href|src)\s*=\s*["']{NOT_ABSOLUTE}([^"']+)["']""",
    re.MULTILINE)


def workspace_packages(root):
    out = subprocess.run(
        ["cargo", "metadata", "--format-version", "1", "--no-deps", "--locked"],
        cwd=root, check=True, capture_output=True, text=True,
    ).stdout
    metadata = json.loads(out)
    members = set(metadata["workspace_members"])
    return [p for p in metadata["packages"] if p["id"] in members and p["name"] not in BINARY_ONLY]


def publishable(package):
    # `publish = false` is `[]` in cargo metadata; null means "any registry".
    return package["publish"] is None or bool(package["publish"])


def problems(package, members):
    """List the reasons `package` cannot be published as-is."""
    found = []
    if not publishable(package):
        found.append("publish = false (workspace or crate manifest)")
    if not package.get("description"):
        found.append("missing description")
    if not (package.get("license") or package.get("license_file")):
        found.append("missing license (SPDX expression) or license-file")
    if not package.get("repository"):
        found.append("missing repository")
    readme = package.get("readme")
    if not readme:
        found.append("missing readme")
    elif not (Path(package["manifest_path"]).parent / readme).is_file():
        found.append(f"readme file not found: {readme}")
    else:
        # crates.io resolves relative links against the crate directory, where
        # a workspace README's links do not exist.
        text = (Path(package["manifest_path"]).parent / readme).read_text(encoding="utf-8")
        targets = {next(group for group in match if group) for match in RELATIVE_LINK.findall(text)}
        for target in sorted(targets):
            found.append(f"readme has a relative link: {target}")
    keywords = package.get("keywords") or []
    if not keywords:
        found.append("missing keywords")
    elif len(keywords) > MAX_KEYWORDS:
        found.append(f"more than {MAX_KEYWORDS} keywords")
    categories = package.get("categories") or []
    if not categories:
        found.append("missing categories")
    elif len(categories) > MAX_CATEGORIES:
        found.append(f"more than {MAX_CATEGORIES} categories")
    for dep in package["dependencies"]:
        # Cargo drops a dev-dependency that has a path but no version when packaging.
        if dep.get("path") is None or dep.get("kind") == "dev":
            continue
        # A path dependency is published as a registry dependency, which needs a version.
        if dep["req"] == "*":
            found.append(f"path dependency {dep['name']} has no version requirement")
        if dep["name"] not in members:
            found.append(f"path dependency {dep['name']} is outside the workspace")
        elif not members[dep["name"]]:
            found.append(f"depends on unpublishable workspace crate {dep['name']}")
    return found


def notice_problems(package, notice):
    """Check the canonical NOTICE is present in Cargo's package file list."""
    manifest = Path(package["manifest_path"])
    copy = manifest.parent / "NOTICE"
    if not copy.is_file():
        return ["missing NOTICE"]
    if copy.read_bytes() != notice:
        return ["NOTICE differs from the repository NOTICE"]
    result = subprocess.run(
        ["cargo", "package", "--list", "--allow-dirty", "--manifest-path", str(manifest)],
        capture_output=True, text=True,
    )
    if result.returncode:
        return [f"cargo package --list failed: {result.stderr.strip()}"]
    if "NOTICE" not in result.stdout.splitlines():
        return ["NOTICE is excluded from the Cargo package"]
    return []


def publish_order(packages, priority=()):
    """Dependencies first, with optional priority for eligible crates.

    Dev-dependency cycles do not constrain publishing (cargo strips the version
    from a dev-dependency that has a path), so only normal and build edges count.
    """
    names = {p["name"] for p in packages}
    deps = {
        p["name"]: {
            d["name"] for d in p["dependencies"]
            if d["name"] in names and d.get("kind") != "dev"
        }
        for p in packages
    }
    rank = {name: index for index, name in enumerate(priority)}
    order, done = [], set()
    while len(done) < len(deps):
        ready = sorted(n for n, d in deps.items() if n not in done and d <= done)
        if not ready:
            cycle = sorted(set(deps) - done)
            raise ValueError(f"dependency cycle among: {', '.join(cycle)}")
        preferred = min(ready, key=lambda name: rank.get(name, len(rank)))
        layer = [preferred] if preferred in rank else ready
        order.extend(layer)
        done.update(layer)
    return order


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("--order", action="store_true", help="print the dependency-ordered publish list")
    parser.add_argument("--json", action="store_true", help="emit JSON instead of text")
    parser.add_argument("--root", type=Path, default=ROOT)
    args = parser.parse_args(argv)

    packages = workspace_packages(args.root)
    members = {p["name"]: publishable(p) for p in packages}
    report = {p["name"]: problems(p, members) for p in sorted(packages, key=lambda p: p["name"])}
    notice = args.root / "NOTICE"
    if notice.is_file():
        canonical_notice = notice.read_bytes()
        for p in packages:
            if publishable(p):
                report[p["name"]].extend(notice_problems(p, canonical_notice))
    else:
        report["<workspace>"] = ["missing repository NOTICE"]
    try:
        order = publish_order(packages)
    except ValueError as error:
        order = None
        report.setdefault("<workspace>", []).append(str(error))

    if args.json:
        print(json.dumps({"problems": report, "order": order}, indent=2))
    else:
        bad = {name: items for name, items in report.items() if items}
        for name, items in bad.items():
            print(f"{name}")
            for item in items:
                print(f"  - {item}")
        print(f"\n{len(bad)} of {len(report)} crates need changes before publishing")
        if args.order and order:
            print("\nPublish order:")
            for index, name in enumerate(order, 1):
                print(f"{index:3}. {name}")
    return 1 if any(report.values()) else 0


if __name__ == "__main__":
    sys.exit(main())

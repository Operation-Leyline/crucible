"""Publish Crucible workspace libraries to crates.io in dependency order."""

import argparse
from datetime import datetime, timezone
from email.utils import parsedate_to_datetime
import json
import math
import re
import subprocess
import time
from urllib.error import HTTPError
from urllib.request import Request, urlopen

if __package__:
    from .check_publish_metadata import ROOT, publish_order, publishable, workspace_packages
else:
    from check_publish_metadata import ROOT, publish_order, publishable, workspace_packages


FIRST = ("crucible-wire", "crucible-client-runtime-rust")
COOLDOWN_SECONDS = 600


def index_url(name):
    name = name.lower()
    prefix = {1: "1", 2: "2", 3: f"3/{name[0]}"}.get(len(name), f"{name[:2]}/{name[2:4]}")
    return f"https://index.crates.io/{prefix}/{name}"


def is_published(name, version, wait=False):
    request = Request(index_url(name), headers={"Cache-Control": "no-cache"})
    while True:
        try:
            with urlopen(request, timeout=30) as response:
                return any(json.loads(line)["vers"] == version for line in response)
        except HTTPError as error:
            if error.code == 404:
                return False
            if error.code != 429 or not wait:
                raise
            delay = retry_after(error.headers.get("Retry-After"))
        time.sleep(delay)


def build_plan(packages, only=None, published=None):
    by_name = {
        p["name"]: p for p in packages
        if publishable(p) and (p["publish"] is None or "crates-io" in p["publish"])
    }
    if only is not None and only - by_name.keys():
        raise ValueError(f"Unknown or unpublished crates: {', '.join(sorted(only - by_name.keys()))}")
    order = publish_order(by_name.values(), priority=FIRST)
    plan = []
    for name in order:
        if only is not None and name not in only:
            continue
        package = by_name[name]
        if published and published(name, package["version"]):
            continue
        plan.append(package)
    return plan


def retry_after(value, now=None):
    if value:
        value = value.strip()
        if re.fullmatch(r"[0-9]{1,9}", value):
            return max(1, int(value))
        try:
            deadline = parsedate_to_datetime(value)
            if deadline.tzinfo is None:
                deadline = deadline.replace(tzinfo=timezone.utc)
            return max(1, math.ceil((deadline - (now or datetime.now(timezone.utc))).total_seconds()))
        except (ValueError, OverflowError):
            pass
    return COOLDOWN_SECONDS


def publish_cooldown(output, now=None):
    # Anchor the status to Cargo's publish error. A build error or registry
    # index failure can also contain the number 429.
    if not re.search(r"(?m)^error: failed to publish\b", output):
        return None
    if not re.search(r"(?m)^\s*(?:the remote server responded with an error \(status 429\b"
                     r"|failed to get a 200 OK response from https://crates\.io/api/v1/crates/new[^\n]*429\b"
                     r"|api errors? \(status 429\b)", output):
        return None
    header = re.search(r"(?im)^\s*retry-after:\s*([^\r\n]+)", output)
    if header:
        return retry_after(header[1], now)
    # Cargo typically shows the deadline in the response body, with GMT
    # sometimes wrapped onto the next line.
    deadline = re.search(r"try again after\s+([A-Za-z]{3},\s+[^\r\n]+?\s+GMT)\b",
                         output, re.IGNORECASE)
    if deadline:
        return retry_after(deadline[1], now)
    return COOLDOWN_SECONDS


def run_cargo(args):
    return subprocess.run(["cargo", *args], cwd=ROOT, capture_output=True, text=True,
                          errors="replace")


def execute(plan, dry_run, wait):
    for package in plan:
        name, version = package["name"], package["version"]
        print(f"{name} {version}", flush=True)
        if dry_run:
            result = run_cargo(["package", "--list", "--allow-dirty", "--locked", "-p", name])
            if result.returncode:
                raise ValueError(f"cargo package --list failed for {name} (exit {result.returncode})")
            continue

        while True:
            result = run_cargo(["publish", "--locked", "--registry", "crates-io", "-p", name,
                                "--color", "never"])
            if not result.returncode:
                break
            delay = publish_cooldown(result.stderr) if wait else None
            if delay is None:
                # Cargo and credential providers can emit sensitive diagnostics.
                raise ValueError(f"cargo publish failed for {name} (exit {result.returncode})")
            print(f"crates.io rate limit for {name}; retrying in {delay}s", flush=True)
            time.sleep(delay)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--dry-run", action="store_true", help="list packages without publishing")
    parser.add_argument("--only", help="comma-separated crate names; dependencies must already be available")
    parser.add_argument("--skip-published", action="store_true", help="skip exact versions in the sparse index")
    parser.add_argument("--wait-on-rate-limit", action="store_true", help="wait and retry crates.io HTTP 429 responses")
    args = parser.parse_args(argv)
    only = None if args.only is None else {name.strip() for name in args.only.split(",")}

    def published(name, version):
        return is_published(name, version, args.wait_on_rate_limit)

    try:
        plan = build_plan(workspace_packages(ROOT), only, published if args.skip_published else None)
        print(f"{'Dry run' if args.dry_run else 'Publishing'}: {len(plan)} crates", flush=True)
        execute(plan, args.dry_run, args.wait_on_rate_limit)
    except ValueError as error:
        parser.exit(1, f"{error}\n")
    except (OSError, subprocess.SubprocessError, KeyError):
        parser.exit(1, "Could not read Cargo metadata, run Cargo, or query the crates.io index.\n")


if __name__ == "__main__":
    main()

#!/usr/bin/env python3
"""Emit the immutable Voile pin for an Obelisk build, never the upstream feed."""
import base64
import json
import os
from pathlib import Path
import re
import subprocess
import sys
from urllib.parse import quote

REPO = "Dreeam-qwq/Voile"
BRANCH = "dev/dreeam"
WORKFLOW = ".github/workflows/dev-build.yml"


def api(path, *, allow_missing=False):
    # GitHub-hosted runners share the anonymous rate limit. Keep credentials
    # off the command line (including CalledProcessError) and out of the pin.
    token = os.environ.get("VOILE_TOKEN")
    command = ["curl", "-sS", "--retry", "2", "--max-time", "30", "--write-out", "\n%{http_code}"]
    if token:
        command += ["--header", "@-"]
    command.append(f"https://api.github.com/repos/{REPO}/{path}")
    result = subprocess.check_output(command, text=True,
                                     input=f"Authorization: Bearer {token}\n" if token else None)
    body, status = result.rsplit("\n", 1)
    if allow_missing and status == "404":
        return None
    if status != "200":
        try:
            message = json.loads(body)["message"]
        except (ValueError, KeyError, TypeError):
            message = "Unexpected GitHub response"
        raise ValueError(f"GitHub API {path}: HTTP {status}: {message}")
    return json.loads(body)


def latest():
    # Query repository runs: the dev workflow need not exist on the default branch.
    branch = quote(BRANCH, safe="")
    page = 1
    while True:
        runs = api(f"actions/runs?branch={branch}&status=success&per_page=100&page={page}")["workflow_runs"]
        for run in runs:
            if (run["path"] == WORKFLOW and run["head_branch"] == BRANCH
                    and run["event"] in ("push", "workflow_dispatch")
                    and run["conclusion"] == "success" and run["head_repository"]["full_name"] == REPO):
                return run
        if len(runs) < 100:
            raise ValueError(f"No successful {REPO}:{BRANCH} runtime build. Run {WORKFLOW} first.")
        page += 1


def pin(contract):
    run = latest()
    commit = run["head_sha"]
    suffix = f"{run['id']}-{run['run_attempt']}"
    tag = f"dreeam-{suffix}"
    ref = api(f"git/ref/tags/{tag}", allow_missing=True)
    if ref is None:
        # The same workflow previously published fx- tags. Never select an older run.
        tag = f"fx-{suffix}"
        ref = api(f"git/ref/tags/{tag}")
    if ref["object"]["sha"] != commit:
        raise ValueError(f"{tag} does not point to {commit}")
    if int(base64.b64decode(api(f"contents/CONTRACT?ref={commit}")["content"])) != contract:
        raise ValueError("The fork runtime contract does not match Obelisk")
    release = api(f"releases/tags/{tag}")
    assets = [a for a in release["assets"] if a["name"].endswith(".tar.xz")]
    if release["draft"] or release["tag_name"] != tag or len(assets) != 1:
        raise ValueError(f"Expected one published runtime in {tag}")
    asset = assets[0]
    version = re.fullmatch(r"voile-(v[0-9]+\.[0-9]+\.[0-9]+-[0-9]+)\.tar\.xz", asset["name"])
    digest = re.fullmatch("sha256:([0-9a-f]{64})", asset.get("digest") or "")
    url = f"https://github.com/{REPO}/releases/download/{tag}/{asset['name']}"
    if not (version and digest and asset["size"] > 0 and asset["browser_download_url"] == url):
        raise ValueError(f"Invalid runtime asset or missing GitHub SHA-256 in {tag}")
    return dict(contract=contract, version=version[1], url=url, size=asset["size"],
                sha256=digest[1], fx_commit=commit)


if __name__ == "__main__":
    metadata = Path(__file__).resolve().parents[1] / "crates/game-runtime/voile-release.json"
    try:
        print(json.dumps(pin(json.loads(metadata.read_text())["contract"])))
    except (ValueError, KeyError, subprocess.CalledProcessError) as exc:
        sys.exit(f"Cannot pin the Voile development runtime: {exc}")

#!/usr/bin/env python3
"""Build the final P1 remediation evidence manifest with SHA256 hashes.

Covers:
  - branch/HEAD/git status (raw leading spaces preserved)
  - all repository source files used by the build/tests (crates, scripts, docs, assets, Cargo files)
  - the 4 new remediation reports
  - release binaries
  - every file under the evidence directory except `_`-prefixed scratch folders and manifest.json
"""
import argparse
import hashlib
import json
import os
import platform
import subprocess
import sys
import time

import psutil

REPORTS = [
    "docs/P1_REVIEW_FINDINGS_REMEDIATION_REPORT.md",
    "docs/P1_FINAL_HOOK_LATENCY_REPORT.md",
    "docs/P1_FINAL_VISUAL_PRESENTATION_REPORT.md",
    "docs/P1_FINAL_RESOURCE_BUDGET_REPORT.md",
]

BINARIES = [
    ("lumendockd.exe", "target/release/lumendockd.exe"),
    ("lumen_hook.dll", "target/release/lumen_hook.dll"),
    ("lumen-uia-helper.exe", "target/release/lumen-uia-helper.exe"),
    ("lumen-test-app.exe", "target/release/lumen-test-app.exe"),
    ("lumen-launch.exe", "target/release/lumen-launch.exe"),
]


def sha256(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1024 * 1024), b""):
            h.update(chunk)
    return h.hexdigest()


def file_entry(root, rel):
    p = os.path.join(root, rel)
    st = os.stat(p)
    return {
        "path": rel.replace("\\", "/"),
        "size": st.st_size,
        "mtime": time.strftime("%Y-%m-%dT%H:%M:%S%z", time.localtime(st.st_mtime)),
        "sha256": sha256(p),
    }


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--root", default=r"G:\Github-Warehouse\Lumen Dock")
    ap.add_argument("--evidence-dir", default=r"target\p1_final_remediation_evidence")
    args = ap.parse_args()
    root = os.path.abspath(args.root)
    ev_dir = os.path.abspath(os.path.join(root, args.evidence_dir))
    if not os.path.isdir(ev_dir):
        print("missing evidence dir", ev_dir)
        return 2

    branch = subprocess.check_output(["git", "branch", "--show-current"], cwd=root, text=True).strip()
    head = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=root, text=True).strip()
    gs = subprocess.check_output(["git", "status", "--porcelain"], cwd=root, text=True)
    git_status_lines = gs.splitlines()

    # Source file coverage
    source_paths = []
    for base in ("crates", "scripts", "docs", "assets"):
        b = os.path.join(root, base)
        if not os.path.isdir(b):
            continue
        for dirpath, dirnames, filenames in os.walk(b):
            dirnames[:] = sorted(d for d in dirnames if not d.startswith("_") and d != "target")
            for fn in sorted(filenames):
                if fn.endswith((".pyc",)):
                    continue
                rel = os.path.relpath(os.path.join(dirpath, fn), root)
                source_paths.append(rel)
    for top in ("Cargo.toml", "Cargo.lock", "rust-toolchain", "rust-toolchain.toml", "README.md"):
        p = os.path.join(root, top)
        if os.path.isfile(p):
            source_paths.append(top)
    for dirpath, dirnames, filenames in os.walk(root):
        # include workspace-level Cargo configs if present
        rel_dir = os.path.relpath(dirpath, root)
        if rel_dir.startswith(".cargo") or rel_dir.startswith("installer"):
            dirnames[:] = [d for d in dirnames if d not in ("target", ".git", "node_modules", "output")]
            for fn in sorted(filenames):
                rel = os.path.relpath(os.path.join(dirpath, fn), root)
                if rel not in source_paths and not fn.endswith((".exe", ".msi", ".log", ".tmp")):
                    source_paths.append(rel)
            continue
        if rel_dir == ".":
            dirnames[:] = [d for d in dirnames if d not in (".git", "target", "crates", "scripts", "docs", "assets")]

    source_entries = []
    for rel in sorted(set(source_paths)):
        p = os.path.join(root, rel)
        if os.path.isfile(p):
            source_entries.append(file_entry(root, rel))

    report_entries = []
    for rel in REPORTS:
        p = os.path.join(root, rel)
        if os.path.isfile(p):
            report_entries.append(file_entry(root, rel))
        else:
            report_entries.append({"path": rel, "missing": True})

    binary_entries = []
    for name, rel in BINARIES:
        p = os.path.join(root, rel)
        if os.path.isfile(p):
            e = file_entry(root, rel)
            e["name"] = name
            binary_entries.append(e)
        else:
            binary_entries.append({"name": name, "path": rel, "missing": True})

    evidence_entries = []
    skipped_scratch_dirs = []
    for dirpath, dirnames, filenames in os.walk(ev_dir):
        rel_dir = os.path.relpath(dirpath, ev_dir)
        if rel_dir == ".":
            for d in list(dirnames):
                if d.startswith("_"):
                    skipped_scratch_dirs.append(d)
                    dirnames.remove(d)
        dirnames.sort()
        for fn in sorted(filenames):
            if rel_dir == "." and fn == "manifest.json":
                continue
            full = os.path.join(dirpath, fn)
            rel = os.path.relpath(full, root)
            evidence_entries.append(file_entry(root, rel))

    try:
        mem = psutil.virtual_memory()
        cpu = platform.processor()
    except Exception:
        mem = None
        cpu = ""
    env_info = {
        "platform": platform.platform(),
        "system": platform.system(),
        "release": platform.release(),
        "version": platform.version(),
        "python": sys.version,
        "psutil": psutil.__version__,
        "cpu": cpu,
        "cpu_count": psutil.cpu_count(),
        "ram_total_gb": round(mem.total / 1073741824.0, 2) if mem else None,
        "generated_at": time.strftime("%Y-%m-%dT%H:%M:%S%z"),
    }

    manifest = {
        "schema": "lumen-dock-p1-remediation-evidence-manifest-v1",
        "generated_at": time.strftime("%Y-%m-%dT%H:%M:%S%z"),
        "repo_root": root,
        "branch": branch,
        "head": head,
        "git_status": git_status_lines,
        "git_status_raw": gs,
        "reports": report_entries,
        "source_files": source_entries,
        "binaries": binary_entries,
        "evidence_dir": args.evidence_dir.replace("\\", "/"),
        "evidence_excluded_scratch_prefix": "_",
        "evidence_skipped_scratch_dirs": sorted(skipped_scratch_dirs),
        "evidence_files": evidence_entries,
        "evidence_count": len(evidence_entries),
        "env_info": env_info,
    }
    out_path = os.path.join(ev_dir, "manifest.json")
    with open(out_path, "w", encoding="utf-8") as f:
        json.dump(manifest, f, ensure_ascii=False, indent=2)
    print(json.dumps({
        "manifest": out_path,
        "reports": len(report_entries),
        "source_files": len(source_entries),
        "binaries": len(binary_entries),
        "evidence_files": len(evidence_entries),
        "skipped_scratch": sorted(skipped_scratch_dirs),
    }, ensure_ascii=False))
    return 0


if __name__ == "__main__":
    sys.exit(main())

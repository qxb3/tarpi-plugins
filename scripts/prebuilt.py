#!/usr/bin/env python3
"""Packaging and release metadata helpers for tarpi prebuilt plugins.

Subcommands:
  validate-tag    Validate a release tag against the repository/member manifest
                  and emit the build matrix for GitHub Actions.
  find-binary     Locate the built cdylib for a target/crate.
  package         Build a deterministic .tar.gz archive + metadata fragment.
  collect         Merge per-target metadata fragments into one prebuilt.json.
  verify-archive  Strictly inspect/verify a packaged archive locally.
"""

from __future__ import annotations

import argparse
import fnmatch
import gzip
import hashlib
import io
import json
import os
import re
import sys
import tarfile
import tomllib
from pathlib import Path

PREBUILT_SCHEMA = 1
ALLOWED_TOP_FILES = {"manifest.json", "build.json", "plugin.so", "plugin.dylib", "plugin.dll"}
MAX_ARCHIVE_ENTRIES = 10_000
MAX_ARCHIVE_BYTES = 2 * 1024 * 1024 * 1024

# Mirror tarpi's release binary matrix (.github/workflows/release.yml in tarpi).
TARGETS = {
    "x86_64-unknown-linux-gnu": {
        "triple": "x86_64-unknown-linux-gnu",
        "os": "ubuntu-latest",
        "kind": "linux",
        "apt": "",
        "linker": "",
        "arm_arch": "",
    },
    "aarch64-unknown-linux-gnu": {
        "triple": "aarch64-unknown-linux-gnu",
        "os": "ubuntu-latest",
        "kind": "linux",
        "apt": "gcc-aarch64-linux-gnu g++-aarch64-linux-gnu",
        "linker": "aarch64-linux-gnu-gcc",
        "arm_arch": "",
    },
    "armv7-unknown-linux-gnueabihf": {
        "triple": "armv7-unknown-linux-gnueabihf",
        "os": "ubuntu-latest",
        "kind": "linux",
        "apt": "gcc-arm-linux-gnueabihf",
        "linker": "arm-linux-gnueabihf-gcc",
        "arm_arch": "",
    },
    "x86_64-pc-windows-gnu": {
        "triple": "x86_64-pc-windows-gnu",
        "os": "ubuntu-latest",
        "kind": "windows",
        "apt": "gcc-mingw-w64-x86-64",
        "linker": "x86_64-w64-mingw32-gcc",
        "arm_arch": "",
    },
    "aarch64-linux-android": {
        "triple": "aarch64-linux-android",
        "os": "ubuntu-latest",
        "kind": "android",
        "apt": "",
        "linker": "",
        "arm_arch": "aarch64",
    },
    "armv7-linux-androideabi": {
        "triple": "armv7-linux-androideabi",
        "os": "ubuntu-latest",
        "kind": "android",
        "apt": "",
        "linker": "",
        "arm_arch": "armv7",
    },
    "x86_64-linux-android": {
        "triple": "x86_64-linux-android",
        "os": "ubuntu-latest",
        "kind": "android",
        "apt": "",
        "linker": "",
        "arm_arch": "x86_64",
    },
}

ALL_TARGETS = list(TARGETS.keys())

# Explicit per-plugin target support; omitted targets are not built or listed in
# the release's prebuilt.json. Keep in sync with each plugin's docs.
SUPPORTED_TARGETS = {
    "tarpi-git-sync": ALL_TARGETS,
    "tarpi-tool-call": ALL_TARGETS,
    "tarpi-m2v-embed": ALL_TARGETS,
    "tarpi-tract-embed": ALL_TARGETS,
    # ONNX Runtime release binaries are bundled for Linux x86_64/aarch64; other
    # Linux/Android targets load libonnxruntime dynamically. Windows GNU is not
    # a supported ONNX Runtime target in this matrix (MSVC is upstream's build).
    "tarpi-onnx-embed": [
        "x86_64-unknown-linux-gnu",
        "aarch64-unknown-linux-gnu",
        "armv7-unknown-linux-gnueabihf",
        "aarch64-linux-android",
        "armv7-linux-androideabi",
        "x86_64-linux-android",
    ],
}

SDK_ABI_MINOR = {
    "plugin-sdk-v1.0.0": 1,
    "plugin-sdk-v1.1.0": 2,
}

VERSION_RE = re.compile(r"^[0-9]+\.[0-9]+\.[0-9]+(?:[-+][0-9A-Za-z.-]+)?$")
ID_RE = re.compile(r"^[a-z0-9][a-z0-9._-]{0,127}$")


def fail(msg: str) -> "NoReturn":
    print(f"error: {msg}", file=sys.stderr)
    raise SystemExit(1)


def sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1024 * 1024), b""):
            h.update(chunk)
    return h.hexdigest()


def load_toml(path: Path) -> dict:
    try:
        with path.open("rb") as f:
            return tomllib.load(f)
    except Exception as e:
        fail(f"cannot parse {path}: {e}")


def plugin_manifest_to_dict(raw: dict) -> dict:
    p = raw.get("plugin")
    if not isinstance(p, dict):
        fail("manifest is missing [plugin]")
    unknown = set(p.keys()) - {
        "id",
        "name",
        "version",
        "abi",
        "description",
        "crate",
        "requires",
        "assets",
    }
    if unknown:
        fail(f"manifest has unknown fields: {sorted(unknown)}")
    out = {
        "id": p.get("id"),
        "name": p.get("name"),
        "version": p.get("version"),
        "abi": p.get("abi"),
        "description": p.get("description", ""),
        "crate": p.get("crate"),
        "requires": p.get("requires", []),
        "assets": p.get("assets", []),
    }
    if not isinstance(out["id"], str) or not ID_RE.match(out["id"]):
        fail(f"invalid plugin id {out['id']!r}")
    if not isinstance(out["name"], str) or not out["name"].strip():
        fail("manifest name is required")
    if not isinstance(out["version"], str) or not VERSION_RE.match(out["version"]):
        fail(f"invalid plugin version {out['version']!r}")
    if out["abi"] != 1:
        fail(f"unsupported manifest ABI {out['abi']!r}")
    if not isinstance(out["description"], str):
        fail("manifest description must be a string")
    if out["crate"] is not None and not isinstance(out["crate"], str):
        fail("manifest crate must be a string")
    for key in ("requires", "assets"):
        if not isinstance(out[key], list) or not all(isinstance(x, str) for x in out[key]):
            fail(f"manifest {key} must be a list of strings")
    for a in out["assets"]:
        validate_relative_path(a, "asset path")
    return out


def validate_relative_path(path: str, label: str = "path") -> None:
    if not path or len(path) > 512:
        fail(f"{label} must be 1..=512 characters")
    if path.startswith("/") or path.startswith("\\") or ":" in path:
        fail(f"{label} `{path}` must be relative")
    if any(ord(c) < 32 for c in path):
        fail(f"{label} `{path}` contains control characters")
    for part in path.replace("\\", "/").split("/"):
        if part in ("", ".", ".."):
            fail(f"{label} `{path}` has an invalid component")


def find_member(root: Path, raw_manifest: dict) -> tuple[str, Path]:
    if "group" in raw_manifest:
        return "", root
    if "plugin" in raw_manifest:
        return ".", root
    fail("root tarpi-plugin.toml must contain [group] or [plugin]")


def member_metadata(root: Path, member: str) -> dict:
    member_dir = root if member in ("", ".") else root / member
    manifest_path = member_dir / "tarpi-plugin.toml"
    if not manifest_path.is_file():
        fail(f"member `{member}` has no tarpi-plugin.toml")
    raw = load_toml(manifest_path)
    manifest = plugin_manifest_to_dict(raw)
    cargo_path = member_dir / "Cargo.toml"
    if not cargo_path.is_file():
        fail(f"member `{member}` has no Cargo.toml")
    cargo = load_toml(cargo_path)
    pkg = cargo.get("package", {})
    crate = manifest["crate"] or pkg.get("name")
    if not crate:
        fail("cannot determine Cargo package name")
    crate_dir_name = pkg.get("name")
    if crate_dir_name and manifest["crate"] and crate_dir_name != manifest["crate"]:
        fail(
            f"manifest crate `{manifest['crate']}` does not match Cargo package `{crate_dir_name}`"
        )
    if pkg.get("version") != manifest["version"]:
        fail(
            f"Cargo package version `{pkg.get('version')}` does not match manifest version `{manifest['version']}`"
        )
    deps = cargo.get("dependencies", {})
    sdk = deps.get("tarpi-plugin")
    sdk_tag = None
    if isinstance(sdk, dict):
        sdk_tag = sdk.get("tag")
    if not isinstance(sdk_tag, str) or sdk_tag not in SDK_ABI_MINOR:
        fail(
            f"plugin `{manifest['id']}` must pin a supported tarpi-plugin tag; got {sdk_tag!r}"
        )
    lock = member_dir / "Cargo.lock"
    if lock.is_file():
        text = lock.read_text(errors="replace")
        if f"tag={sdk_tag}" not in text:
            fail(f"Cargo.lock for member `{member}` is not locked to {sdk_tag}")
    return {
        "member": member,
        "member_dir": str(member_dir),
        "manifest": manifest,
        "manifest_path": str(manifest_path),
        "crate": crate,
        "sdk_tag": sdk_tag,
        "abi_minor": SDK_ABI_MINOR[sdk_tag],
        "supported_targets": SUPPORTED_TARGETS.get(member, ALL_TARGETS),
    }


def parse_tag(root: Path, tag: str) -> tuple[str, dict]:
    root_manifest = load_toml(root / "tarpi-plugin.toml")
    if "group" in root_manifest:
        group = root_manifest["group"]
        paths = group.get("paths")
        if not isinstance(paths, list) or not paths:
            fail("group manifest needs paths")
        # Longest member prefix first so nested/overlapping names do not shadow.
        candidates = sorted(
            ((str(p).replace("\\", "/").strip("/"), str(p)) for p in paths),
            key=lambda x: len(x[0]),
            reverse=True,
        )
        for norm, original in candidates:
            prefix = norm.replace("/", "-") + "-v"
            if tag.startswith(prefix):
                version = tag[len(prefix) :]
                if VERSION_RE.match(version):
                    meta = member_metadata(root, norm)
                    if meta["manifest"]["version"] != version:
                        fail(
                            f"tag version `{version}` does not match manifest version `{meta['manifest']['version']}`"
                        )
                    return norm, meta
        fail(
            f"tag `{tag}` must be `<member-dir>-v<version>` matching one of: "
            + ", ".join(p for _, p in candidates)
        )
    if "plugin" in root_manifest:
        if not tag.startswith("v") or not VERSION_RE.match(tag[1:]):
            fail(f"single-plugin tag `{tag}` must be `v<version>`")
        version = tag[1:]
        meta = member_metadata(root, ".")
        if meta["manifest"]["version"] != version:
            fail(
                f"tag version `{version}` does not match manifest version `{meta['manifest']['version']}`"
            )
        return ".", meta
    fail("root tarpi-plugin.toml must contain [group] or [plugin]")


def cmd_validate_tag(args: argparse.Namespace) -> None:
    root = Path(args.root).resolve()
    tag = args.tag.strip()
    member, meta = parse_tag(root, tag)
    supported = meta["supported_targets"]
    for t in supported:
        if t not in TARGETS:
            fail(f"member `{member}` lists unknown target `{t}`")
    include = []
    for t in supported:
        entry = dict(TARGETS[t])
        entry.update(
            {
                "member": meta["member"],
                "crate": meta["crate"],
                "plugin_id": meta["manifest"]["id"],
                "version": meta["manifest"]["version"],
                "sdk_tag": meta["sdk_tag"],
                "abi_minor": meta["abi_minor"],
            }
        )
        include.append(entry)
    source_commit = args.source_commit
    if not source_commit:
        try:
            import subprocess

            source_commit = subprocess.check_output(
                ["git", "-C", str(root), "rev-parse", "HEAD"], text=True
            ).strip()
        except Exception as e:
            fail(f"cannot resolve source commit: {e}")
    if not re.match(r"^[0-9a-fA-F]{40,64}$", source_commit):
        fail(f"invalid source commit `{source_commit}`")
    out = {
        "tag": tag,
        "source_commit": source_commit,
        "member": meta["member"],
        "crate": meta["crate"],
        "plugin_id": meta["manifest"]["id"],
        "version": meta["manifest"]["version"],
        "sdk_tag": meta["sdk_tag"],
        "abi_minor": meta["abi_minor"],
        "supported_targets": supported,
        "matrix": {"include": include},
    }
    if args.github_output:
        with open(args.github_output, "a") as fh:
            for key in (
                "tag",
                "source_commit",
                "member",
                "crate",
                "plugin_id",
                "version",
                "sdk_tag",
                "abi_minor",
            ):
                fh.write(f"{key}={out[key]}\n")
            fh.write(f"matrix={json.dumps(out['matrix'], separators=(',', ':'))}\n")
    print(json.dumps(out, indent=2, sort_keys=True))


def cdylib_stem(crate: str) -> str:
    # Cargo replaces '-' with '_' in library artifact names.
    return crate.replace("-", "_")


def cmd_find_binary(args: argparse.Namespace) -> None:
    triple = args.triple
    crate = cdylib_stem(args.crate)
    rel = Path(args.target_dir) / triple / "release"
    if "windows" in triple:
        names = [f"{crate}.dll", f"lib{crate}.dll"]
    elif "darwin" in triple or "apple" in triple:
        names = [f"lib{crate}.dylib", f"{crate}.dylib"]
    else:
        names = [f"lib{crate}.so", f"{crate}.so"]
    found = [rel / n for n in names if (rel / n).is_file()]
    if len(found) != 1:
        fail(f"expected one cdylib for {crate} in {rel}, found {[str(p) for p in found]}")
    print(found[0])


def dylib_ext(triple: str) -> str:
    if "windows" in triple:
        return "dll"
    if "darwin" in triple or "apple" in triple:
        return "dylib"
    return "so"


def match_assets(member_dir: Path, root: Path, manifest: dict, release_dir: Path, target_dir: Path) -> dict[str, bytes]:
    """Resolve manifest asset declarations into deterministic lib/ archive paths."""
    roots: list[tuple[Path, bool]] = [
        (member_dir, False),
        (root, False),
        (release_dir, True),
        (target_dir / "release", True),
        (target_dir, True),
    ]
    resolved: dict[str, Path] = {}
    for decl in manifest["assets"]:
        norm = decl.replace("\\", "/")
        wildcard = any(c in norm for c in "*?")
        if not wildcard:
            src = None
            for root_dir, follow in roots:
                cand = root_dir / norm
                if not cand.exists() and not cand.is_symlink():
                    continue
                if cand.is_symlink() and not follow:
                    continue
                if cand.is_file():
                    src = cand.resolve() if follow else cand
                    break
            if src is None:
                fail(f"declared asset `{decl}` was not produced by the build")
            dest = norm if norm.startswith("lib/") else f"lib/{norm}"
            validate_relative_path(dest, "asset destination")
            resolved[dest] = src
            continue
        if "/" in norm:
            parent, pattern = norm.rsplit("/", 1)
        else:
            parent, pattern = "", norm
        if any(c in parent for c in "*?"):
            fail(f"asset wildcard is only supported in the file name: `{decl}`")
        matches: list[tuple[str, Path]] = []
        for root_dir, follow in roots:
            d = root_dir / parent if parent else root_dir
            if not d.is_dir():
                continue
            for name in sorted(os.listdir(d)):
                if name in {"manifest.json", "build.json", "Cargo.lock", "plugin.so"}:
                    continue
                p = d / name
                if p.is_symlink() and not follow:
                    continue
                if not p.is_file():
                    continue
                if fnmatch.fnmatchcase(name, pattern):
                    matches.append((name, p.resolve() if follow else p))
            if matches:
                break
        for name, src in matches:
            if norm.startswith("lib/"):
                dest_parent = norm.rsplit("/", 1)[0]
            elif parent:
                dest_parent = f"lib/{parent}"
            else:
                dest_parent = "lib"
            dest = f"{dest_parent}/{name}"
            validate_relative_path(dest, "asset destination")
            resolved.setdefault(dest, src)
    return {dest: src.read_bytes() for dest, src in sorted(resolved.items())}


def deterministic_tar_gz(entries: list[tuple[str, bytes, int]]) -> bytes:
    raw = io.BytesIO()
    with gzip.GzipFile(
        filename="", mode="wb", fileobj=raw, mtime=0, compresslevel=9
    ) as gz:
        with tarfile.open(fileobj=gz, mode="w", format=tarfile.GNU_FORMAT) as tf:
            for name, data, mode in entries:
                ti = tarfile.TarInfo(name)
                ti.size = len(data)
                ti.mtime = 0
                ti.mode = mode
                ti.uid = 0
                ti.gid = 0
                ti.uname = ""
                ti.gname = ""
                ti.type = tarfile.REGTYPE
                tf.addfile(ti, io.BytesIO(data))
    return raw.getvalue()


def cmd_package(args: argparse.Namespace) -> None:
    root = Path(args.root).resolve()
    member = args.member.replace("\\", "/").strip("/")
    if member == "":
        member = "."
    meta = member_metadata(root, member)
    manifest = meta["manifest"]
    if args.source_commit:
        source_commit = args.source_commit
    else:
        import subprocess

        try:
            source_commit = subprocess.check_output(
                ["git", "-C", str(root), "rev-parse", "HEAD"], text=True
            ).strip()
        except Exception as e:
            fail(f"cannot resolve source commit: {e}")
    if not re.match(r"^[0-9a-fA-F]{40,64}$", source_commit):
        fail(f"invalid source commit `{source_commit}`")
    abi_minor = args.abi_minor if args.abi_minor is not None else meta["abi_minor"]
    sdk_tag = args.sdk_tag or meta["sdk_tag"]
    if abi_minor < 0 or abi_minor > 2:
        fail(f"unsupported ABI minor {abi_minor}")
    built_at = args.built_at
    if built_at is None:
        built_at = os.environ.get("SOURCE_DATE_EPOCH")
    if not built_at:
        import time

        built_at = str(int(time.time()))
    if not built_at.strip():
        fail("built_at must not be empty")

    target_dir = Path(args.target_dir).resolve()
    member_dir = Path(meta["member_dir"])
    binary = Path(args.binary).resolve() if args.binary else None
    if binary is None:
        rel = target_dir / args.target / "release"
        crate = cdylib_stem(meta["crate"])
        if "windows" in args.target:
            names = [f"{crate}.dll", f"lib{crate}.dll"]
        elif "darwin" in args.target or "apple" in args.target:
            names = [f"lib{crate}.dylib", f"{crate}.dylib"]
        else:
            names = [f"lib{crate}.so", f"{crate}.so"]
        found = [rel / n for n in names if (rel / n).is_file()]
        if len(found) != 1:
            fail(f"expected one cdylib in {rel}, found {[str(p) for p in found]}")
        binary = found[0].resolve()
    if not binary.is_file():
        fail(f"binary not found: {binary}")
    ext = dylib_ext(args.target)
    plugin_name = f"plugin.{ext}"
    release_dir = target_dir / args.target / "release"

    manifest_bytes = (
        json.dumps(manifest, indent=2, sort_keys=True) + "\n"
    ).encode()
    build_obj = {
        "source_commit": source_commit,
        "target": args.target,
        "abi_minor": abi_minor,
        "sdk_tag": sdk_tag,
        "built_at": built_at,
    }
    build_bytes = (json.dumps(build_obj, indent=2, sort_keys=True) + "\n").encode()
    assets = match_assets(member_dir, root, manifest, release_dir, target_dir)
    entries: list[tuple[str, bytes, int]] = [(plugin_name, binary.read_bytes(), 0o755)]
    for dest, data in assets.items():
        entries.append((dest, data, 0o755 if dest.endswith((".so", ".dll", ".dylib")) else 0o644))
    entries.append(("manifest.json", manifest_bytes, 0o644))
    entries.append(("build.json", build_bytes, 0o644))
    archive_bytes = deterministic_tar_gz(entries)

    prefix = "plugin" if member == "." else member.replace("/", "-")
    archive_name = f"{prefix}-{manifest['version']}-{args.target}.tar.gz"
    out_dir = Path(args.out_dir).resolve()
    out_dir.mkdir(parents=True, exist_ok=True)
    archive_path = out_dir / archive_name
    archive_path.write_bytes(archive_bytes)
    archive_sha = sha256_bytes(archive_bytes)
    fragment = {
        "schema": PREBUILT_SCHEMA,
        "source_commit": source_commit,
        "plugins": {
            manifest["id"]: {
                "version": manifest["version"],
                "abi": manifest["abi"],
                "artifacts": {
                    args.target: {
                        "file": archive_name,
                        "sha256": archive_sha,
                        "size": len(archive_bytes),
                        "abi_minor": abi_minor,
                        "sdk_tag": sdk_tag,
                        "manifest_sha256": sha256_bytes(manifest_bytes),
                    }
                },
            }
        },
    }
    meta_out = Path(args.meta_out).resolve() if args.meta_out else out_dir / f"meta-{manifest['id']}-{args.target}.json"
    meta_out.parent.mkdir(parents=True, exist_ok=True)
    meta_out.write_text(json.dumps(fragment, indent=2, sort_keys=True) + "\n")
    print(
        json.dumps(
            {
                "archive": str(archive_path),
                "meta": str(meta_out),
                "sha256": archive_sha,
                "size": len(archive_bytes),
            },
            sort_keys=True,
        )
    )


def cmd_collect(args: argparse.Namespace) -> None:
    inp = Path(args.input).resolve()
    if not inp.is_dir():
        fail(f"fragment input dir not found: {inp}")
    fragments = sorted(
        p for p in inp.rglob("meta-*.json") if p.is_file()
    )
    if not fragments:
        fail(f"no meta-*.json fragments found under {inp}")
    source_commit = None
    plugins: dict[str, dict] = {}
    seen_files: set[str] = set()
    for path in fragments:
        try:
            frag = json.loads(path.read_text())
        except Exception as e:
            fail(f"cannot parse fragment {path}: {e}")
        if frag.get("schema") != PREBUILT_SCHEMA:
            fail(f"fragment {path} has unsupported schema {frag.get('schema')!r}")
        commit = frag.get("source_commit", "")
        if not re.match(r"^[0-9a-fA-F]{40,64}$", commit):
            fail(f"fragment {path} has invalid source_commit `{commit}`")
        if source_commit is None:
            source_commit = commit
        elif source_commit.lower() != commit.lower():
            fail(f"fragment {path} source_commit {commit} disagrees with {source_commit}")
        fplugins = frag.get("plugins")
        if not isinstance(fplugins, dict) or not fplugins:
            fail(f"fragment {path} has no plugins")
        for pid, entry in fplugins.items():
            if not ID_RE.match(pid):
                fail(f"fragment {path} has invalid plugin id `{pid}`")
            version = entry.get("version")
            if not isinstance(version, str) or not VERSION_RE.match(version):
                fail(f"fragment {path} plugin `{pid}` has invalid version {version!r}")
            if entry.get("abi") != 1:
                fail(f"fragment {path} plugin `{pid}` has unsupported ABI {entry.get('abi')!r}")
            arts = entry.get("artifacts")
            if not isinstance(arts, dict) or not arts:
                fail(f"fragment {path} plugin `{pid}` has no artifacts")
            slot = plugins.setdefault(
                pid, {"version": version, "abi": 1, "artifacts": {}}
            )
            if slot["version"] != version:
                fail(f"plugin `{pid}` versions disagree across fragments")
            for target, art in arts.items():
                if target not in TARGETS:
                    fail(f"fragment {path} has unknown target `{target}`")
                if target in slot["artifacts"]:
                    fail(f"duplicate artifact for plugin `{pid}` target `{target}`")
                file = art.get("file", "")
                validate_relative_path(file, "artifact file")
                if not file.endswith(".tar.gz"):
                    fail(f"artifact `{file}` must end in .tar.gz")
                if not re.match(r"^[0-9a-fA-F]{64}$", str(art.get("sha256", ""))):
                    fail(f"artifact `{file}` has invalid sha256")
                if not re.match(r"^[0-9a-fA-F]{64}$", str(art.get("manifest_sha256", ""))):
                    fail(f"artifact `{file}` has invalid manifest_sha256")
                if not isinstance(art.get("size"), int) or art["size"] <= 0:
                    fail(f"artifact `{file}` has invalid size")
                if not isinstance(art.get("abi_minor"), int) or art["abi_minor"] < 0 or art["abi_minor"] > 2:
                    fail(f"artifact `{file}` has invalid abi_minor")
                if not isinstance(art.get("sdk_tag"), str) or not art["sdk_tag"].strip():
                    fail(f"artifact `{file}` has invalid sdk_tag")
                if file in seen_files:
                    fail(f"duplicate artifact filename `{file}` across fragments")
                seen_files.add(file)
                # Ensure the referenced archive is present beside the fragments
                # when collect is run on a downloaded release asset set.
                candidates = [inp / file] + list(inp.rglob(file))
                if not any(c.is_file() for c in candidates):
                    fail(f"referenced archive `{file}` not found under {inp}")
                slot["artifacts"][target] = {
                    "file": file,
                    "sha256": art["sha256"].lower(),
                    "size": art["size"],
                    "abi_minor": art["abi_minor"],
                    "sdk_tag": art["sdk_tag"],
                    "manifest_sha256": art["manifest_sha256"].lower(),
                }
    doc = {
        "schema": PREBUILT_SCHEMA,
        "source_commit": source_commit,
        "plugins": {pid: plugins[pid] for pid in sorted(plugins)},
    }
    out = Path(args.out).resolve()
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(json.dumps(doc, indent=2, sort_keys=True) + "\n")
    print(str(out))


def wildcard_match(pattern: str, text: str) -> bool:
    return fnmatch.fnmatchcase(text, pattern)


def cmd_verify_archive(args: argparse.Namespace) -> None:
    path = Path(args.archive).resolve()
    if not path.is_file():
        fail(f"archive not found: {path}")
    try:
        raw = gzip.decompress(path.read_bytes())
    except Exception as e:
        fail(f"invalid gzip archive: {e}")
    entries: dict[str, bytes] = {}
    with tarfile.open(fileobj=io.BytesIO(raw), mode="r:") as tf:
        count = 0
        total = 0
        for member in tf.getmembers():
            count += 1
            if count > MAX_ARCHIVE_ENTRIES:
                fail("archive has too many entries")
            if not member.isfile():
                fail(f"archive entry `{member.name}` is not a regular file")
            name = member.name
            if name.startswith("/") or "\\" in name or ":" in name or any(ord(c) < 32 for c in name):
                fail(f"unsafe archive entry `{name}`")
            validate_relative_path(name, "archive entry")
            parts = name.split("/")
            if parts[0] == "lib":
                if len(parts) < 2:
                    fail("archive lib entry must be under lib/")
            elif parts[0] in ALLOWED_TOP_FILES:
                if len(parts) != 1:
                    fail(f"top-level entry `{name}` must not be nested")
            else:
                fail(f"unexpected archive top-level entry `{parts[0]}`")
            if name in entries:
                fail(f"duplicate archive entry `{name}`")
            data = tf.extractfile(member).read()
            total += len(data)
            if total > MAX_ARCHIVE_BYTES:
                fail("archive exceeds uncompressed size bound")
            entries[name] = data
    if not entries:
        fail("archive is empty")
    if "manifest.json" not in entries or "build.json" not in entries:
        fail("archive must contain manifest.json and build.json")
    manifest = json.loads(entries["manifest.json"])
    # Validate against the same field contract the host expects.
    plugin_manifest_to_dict({"plugin": manifest})
    build = json.loads(entries["build.json"])
    for key in ("source_commit", "target", "abi_minor", "sdk_tag", "built_at"):
        if key not in build:
            fail(f"build.json is missing {key}")
    if build["source_commit"] and not re.match(r"^[0-9a-fA-F]{40,64}$", build["source_commit"]):
        fail("build.json source_commit is invalid")
    target = args.target or build.get("target")
    if build.get("target") != target:
        fail(f"build.json target `{build.get('target')}` does not match expected `{target}`")
    ext = dylib_ext(target)
    expected = f"plugin.{ext}"
    for other in ("plugin.so", "plugin.dylib", "plugin.dll"):
        if other != expected and other in entries:
            fail(f"archive contains unexpected {other} for target {target}")
    if expected not in entries:
        fail(f"archive is missing {expected}")
    if build.get("abi_minor") is None or not isinstance(build["abi_minor"], int):
        fail("build.json abi_minor must be an integer")
    if not isinstance(build.get("sdk_tag"), str) or not build["sdk_tag"].strip():
        fail("build.json sdk_tag is invalid")
    if not isinstance(build.get("built_at"), str) or not build["built_at"].strip():
        fail("build.json built_at is invalid")
    # Validate lib/ asset set against manifest declarations.
    files = sorted(k for k in entries if k.startswith("lib/"))
    decls: list[tuple[str, bool]] = []
    for decl in manifest.get("assets", []):
        validate_relative_path(decl, "asset path")
        norm = decl.replace("\\", "/")
        wildcard = any(c in norm for c in "*?")
        lib_pattern = norm if norm.startswith("lib/") else f"lib/{norm}"
        if wildcard:
            if "/" not in lib_pattern:
                fail(f"invalid asset pattern `{decl}`")
            parent, pat = lib_pattern.rsplit("/", 1)
            if any(c in parent for c in "*?") or not pat:
                fail(f"asset wildcard is only supported in the file name: `{decl}`")
        decls.append((lib_pattern, wildcard))
    for f in files:
        ok = False
        parent, base = f.rsplit("/", 1)
        for pat, wildcard in decls:
            if not wildcard and pat == f:
                ok = True
            elif wildcard:
                pp, glob = pat.rsplit("/", 1)
                if pp == parent and wildcard_match(glob, base):
                    ok = True
            if ok:
                break
        if not ok:
            fail(f"undeclared lib asset `{f}`")
    for pat, wildcard in decls:
        if not wildcard and pat not in files:
            fail(f"declared asset `{pat}` is missing")
    print(
        json.dumps(
            {
                "archive": str(path),
                "plugin_id": manifest["id"],
                "version": manifest["version"],
                "target": target,
                "sdk_tag": build["sdk_tag"],
                "source_commit": build["source_commit"],
                "assets": files,
                "sha256": sha256_file(path),
            },
            indent=2,
            sort_keys=True,
        )
    )


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__)
    sub = ap.add_subparsers(dest="cmd", required=True)

    p = sub.add_parser("validate-tag", help="validate a release tag and emit build matrix")
    p.add_argument("--root", default=".")
    p.add_argument("--tag", required=True)
    p.add_argument("--source-commit")
    p.add_argument("--github-output")
    p.set_defaults(func=cmd_validate_tag)

    p = sub.add_parser("find-binary", help="locate the built cdylib")
    p.add_argument("--target-dir", default="target")
    p.add_argument("--triple", required=True)
    p.add_argument("--crate", required=True)
    p.set_defaults(func=cmd_find_binary)

    p = sub.add_parser("package", help="package one target archive + meta fragment")
    p.add_argument("--root", default=".")
    p.add_argument("--member", required=True)
    p.add_argument("--target", required=True)
    p.add_argument("--target-dir", default="target")
    p.add_argument("--binary")
    p.add_argument("--abi-minor", type=int)
    p.add_argument("--sdk-tag")
    p.add_argument("--source-commit")
    p.add_argument("--built-at")
    p.add_argument("--out-dir", required=True)
    p.add_argument("--meta-out")
    p.set_defaults(func=cmd_package)

    p = sub.add_parser("collect", help="merge meta fragments into prebuilt.json")
    p.add_argument("--input", required=True)
    p.add_argument("--out", required=True)
    p.set_defaults(func=cmd_collect)

    p = sub.add_parser("verify-archive", help="verify a packaged archive locally")
    p.add_argument("--archive", required=True)
    p.add_argument("--target")
    p.set_defaults(func=cmd_verify_archive)

    args = ap.parse_args()
    args.func(args)


if __name__ == "__main__":
    main()

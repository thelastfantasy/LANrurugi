#!/usr/bin/env python3
"""One-off (033): move the operations LANrurugi still serves out of the vendored LANraragi OpenAPI
document into this project's own sidecar, so `lanrurugi-api-docgen` stops reading LANraragi's file.

Usage: legacy-openapi-to-sidecar.py <generated openapi.json> <legacy-openapi.yaml> <out.yaml>

The generated document says which operations were sourced from the legacy layer
(`x-lanrurugi-schema-source: legacy`); for each, the original operation is taken from the legacy
file with the same rewrites `legacy.rs` applied (path prefix from `servers`, no `security`, no
`x-mojo-to`, no key marker in the summary), plus every schema it references, transitively.
"""

import json
import re
import sys
from urllib.parse import urlparse

import yaml

METHODS = ("get", "post", "put", "delete", "patch")
KEY_MARKER = "\U0001f511"


def refs(value, found):
    if isinstance(value, dict):
        ref = value.get("$ref")
        if isinstance(ref, str) and ref.startswith("#/components/schemas/"):
            found.add(ref.rsplit("/", 1)[1])
        for item in value.values():
            refs(item, found)
    elif isinstance(value, list):
        for item in value:
            refs(item, found)


def main(generated_path, legacy_path, out_path):
    generated = json.load(open(generated_path))
    legacy = yaml.safe_load(open(legacy_path).read().split("\n---\n", 1)[-1])
    prefix = urlparse(legacy["servers"][0]["url"]).path.rstrip("/")

    wanted = [
        (path, method)
        for path, item in generated["paths"].items()
        for method, op in item.items()
        if method in METHODS and op.get("x-lanrurugi-schema-source") == "legacy"
    ]
    out_paths = {}
    for path, method in sorted(wanted):
        declared = path[len(prefix):] if path.startswith(prefix) else path
        op = dict(legacy["paths"][declared or "/"][method])
        op.pop("security", None)
        op.pop("x-mojo-to", None)
        if KEY_MARKER in op.get("summary", ""):
            op["summary"] = " ".join(op["summary"].replace(KEY_MARKER, "").split())
        out_paths.setdefault(path, {})[method] = op

    schemas = legacy.get("components", {}).get("schemas", {})
    needed, frontier = set(), set()
    refs(out_paths, frontier)
    while frontier:
        name = frontier.pop()
        if name in needed:
            continue
        needed.add(name)
        refs(schemas[name], frontier)

    used_tags = {tag for item in out_paths.values() for op in item.values() for tag in op.get("tags", [])}
    tags = [
        {"name": tag["name"], "description": tag["description"]}
        for tag in legacy.get("tags", [])
        if tag.get("name") in used_tags and tag.get("description")
    ]

    document = dict(out_paths)
    if tags:
        document["tags"] = tags
    if needed:
        document["components"] = {"schemas": {name: schemas[name] for name in sorted(needed)}}

    header = (
        "# The endpoints LANrurugi inherited from LANraragi, documented here since 033 stopped\n"
        "# reading LANraragi's own OpenAPI file (constitution 2.0.0, Principle II). Taken from\n"
        "# LANraragi's tools/openapi.yaml (MIT licence, https://github.com/Difegue/LANraragi) on\n"
        "# 2026-12-04; maintained here from now on, and changed together with the endpoints.\n"
    )
    body = yaml.safe_dump(document, allow_unicode=True, sort_keys=False, width=100)
    open(out_path, "w").write(header + body)
    print(f"{len(wanted)} operations, {len(out_paths)} paths, {len(tags)} tags, {len(needed)} schemas -> {out_path}")


if __name__ == "__main__":
    main(*sys.argv[1:4])

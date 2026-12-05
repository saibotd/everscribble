#!/usr/bin/env python3
"""Generate flatpak/cargo-sources.json from Cargo.lock with zero external deps.

Produces the exact vendored-sources layout expected by flatpak-builder and
Cargo (`CARGO_HOME=/run/build/everscribble/cargo`).
"""

import json
import pathlib
import tomllib

CRATES_IO = "https://static.crates.io/crates"
CARGO_HOME = "cargo"
CARGO_VENDOR = f"{CARGO_HOME}/vendor"


def main() -> None:
    root = pathlib.Path(__file__).resolve().parent.parent
    lock_path = root / "Cargo.lock"
    out_path = root / "flatpak" / "cargo-sources.json"

    with lock_path.open("rb") as f:
        lock = tomllib.load(f)

    sources: list[dict[str, str]] = []
    for pkg in lock.get("package", []):
        source = pkg.get("source")
        if not source:
            continue
        if not source.startswith("registry+"):
            raise SystemExit(
                f"Unsupported non-registry dependency: {pkg['name']} ({source}). "
                "Use upstream flatpak-cargo-generator.py for git dependencies."
            )
        name = pkg["name"]
        version = pkg["version"]
        checksum = pkg["checksum"]
        dest = f"{CARGO_VENDOR}/{name}-{version}"
        sources.append(
            {
                "type": "archive",
                "archive-type": "tar-gzip",
                "url": f"{CRATES_IO}/{name}/{name}-{version}.crate",
                "sha256": checksum,
                "dest": dest,
            }
        )
        sources.append(
            {
                "type": "inline",
                "contents": json.dumps({"package": checksum, "files": {}}),
                "dest": dest,
                "dest-filename": ".cargo-checksum.json",
            }
        )

    config_toml = (
        "[source.vendored-sources]\n"
        f'directory = "{CARGO_VENDOR}"\n'
        "\n"
        "[source.crates-io]\n"
        'replace-with = "vendored-sources"\n'
    )
    sources.append(
        {
            "type": "inline",
            "contents": config_toml,
            "dest": CARGO_HOME,
            "dest-filename": "config.toml",
        }
    )

    out_path.write_text(json.dumps(sources, indent=4) + "\n", encoding="utf-8")
    print(f"Wrote {len(sources)} source entries to {out_path.relative_to(root)}")


if __name__ == "__main__":
    main()

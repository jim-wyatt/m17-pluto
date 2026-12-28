#!/usr/bin/env python3
"""Print what is in the programs, as a CycloneDX list (SBOM).

usage: sbom.py SOURCE TARGET

SOURCE is an unpacked copy of the source, as cargo-cyclonedx leaves files in it.
It lists the Rust crates of `hotspot`, which include those of `m17-tunnel`. It
cannot see the C libraries that are compiled in, so they are added here. The same
commit gives the same list if SOURCE_DATE_EPOCH is set.
"""

import json
import os
import subprocess
import sys

# Folder, the crate that compiles it in, where it comes from, licence.
C_LIBRARIES = [
    ("crates/m17-sys/libm17", "m17-sys", "M17-Project/libm17", "GPL-2.0-or-later"),
    ("crates/iio/libiio", "iio", "analogdevicesinc/libiio", "LGPL-2.1-or-later AND MIT"),
]

source, target = os.path.realpath(sys.argv[1]), sys.argv[2]
subprocess.run(
    ["cargo", "cyclonedx", "--quiet", "--format=json", "--spec-version=1.5",
     f"--target={target}", f"--manifest-path={source}/Cargo.toml"],
    check=True,
)
with open(f"{source}/crates/hotspot/hotspot.cdx.json") as file:
    # The folder it was made in is of no use to anyone.
    bom = json.loads(file.read().replace(f"path+file://{source}/", ""))

for folder, crate, repository, licence in C_LIBRARIES:
    commit = subprocess.check_output(
        ["git", "rev-parse", f"HEAD:{folder}"], text=True
    ).strip()
    purl = f"pkg:github/{repository.lower()}@{commit}"
    bom["components"].append({
        "type": "library",
        "bom-ref": purl,
        "name": repository.split("/")[1],
        "version": commit,
        "scope": "required",
        "licenses": [{"expression": licence}],
        "purl": purl,
    })
    user = next(d for d in bom["dependencies"] if d["ref"].startswith(f"crates/{crate}#"))
    user.setdefault("dependsOn", []).append(purl)
    bom["dependencies"].append({"ref": purl})

json.dump(bom, sys.stdout, indent=2)
print()

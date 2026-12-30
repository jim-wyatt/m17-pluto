#!/usr/bin/env python3
"""Print what is in the programs, as a CycloneDX list (SBOM).

usage: sbom.py SOURCE TARGET...

SOURCE is an unpacked copy of the source, as cargo-cyclonedx leaves files in it.
It lists the Rust crates of `hotspot`, which include those of `m17-tunnel`. It
cannot see the C libraries that are compiled in, so they are added here. The Rust
standard library and Zig's support code are not listed, and a few crates are that
only an unused feature would bring in. There is one list for all targets. A crate that
is not in the programs for all of them says for which it is, as `m17-pluto:target`. The
same commit gives the same list if SOURCE_DATE_EPOCH is set.
"""

import json
import os
import subprocess
import sys
import uuid

# Folder, the crate that uses it, where it comes from, licence, how it is used.
C_LIBRARIES = [
    ("crates/m17-sys/libm17", "m17-sys", "M17-Project/libm17", "GPL-2.0-or-later",
     "Compiled into the programs"),
    ("crates/iio/libiio", "iio", "analogdevicesinc/libiio", "LGPL-2.1-or-later AND MIT",
     "Compiled into the ARM programs. The x86_64 program uses the installed library"),
]

def merge(boms):
    """One list from those of several targets, which are given by name."""
    merged, crates, users, properties = None, {}, {}, []
    for target, bom in boms.items():
        properties += bom["metadata"].pop("properties")
        for crate in bom.pop("components"):
            known, where = crates.setdefault(crate["bom-ref"], (crate, []))
            if crate != known:
                sys.exit(f"sbom.py: {crate['bom-ref']} is another one for {target}")
            where.append(target)
        for user in bom.pop("dependencies"):
            users.setdefault(user["ref"], set()).update(user.get("dependsOn", []))
        if merged is None:
            merged = bom
        elif bom != merged:
            sys.exit(f"sbom.py: the list for {target} differs in more than its crates")
    for crate, where in crates.values():
        if len(where) < len(boms):
            crate.setdefault("properties", []).extend(
                {"name": "m17-pluto:target", "value": target} for target in where)
    merged["metadata"]["properties"] = properties
    merged["components"] = [crate for _, (crate, _) in sorted(crates.items())]
    merged["dependencies"] = [
        {"ref": ref, "dependsOn": sorted(uses)} if uses else {"ref": ref}
        for ref, uses in sorted(users.items())]
    return merged


source, targets = os.path.realpath(sys.argv[1]), sys.argv[2:]
boms = {}
for target in targets:
    subprocess.run(
        ["cargo", "cyclonedx", "--quiet", "--format=json", "--spec-version=1.5",
         f"--target={target}", f"--manifest-path={source}/Cargo.toml"],
        check=True,
    )
    with open(f"{source}/crates/hotspot/hotspot.cdx.json") as file:
        # The folder it was made in is of no use to anyone.
        boms[target] = json.loads(file.read().replace(f"path+file://{source}/", ""))
bom = merge(boms)

for folder, crate, repository, licence, use in C_LIBRARIES:
    commit = subprocess.check_output(
        ["git", "rev-parse", f"HEAD:{folder}"], text=True
    ).strip()
    purl = f"pkg:github/{repository.lower()}@{commit}"
    bom["components"].append({
        "type": "library",
        "bom-ref": purl,
        "name": repository.split("/")[1],
        "version": commit,
        "description": use,
        "scope": "required",
        "licenses": [{"expression": licence}],
        "purl": purl,
    })
    user = next(d for d in bom["dependencies"] if d["ref"].startswith(f"crates/{crate}#"))
    user.setdefault("dependsOn", []).append(purl)
    bom["dependencies"].append({"ref": purl})

# actions/attest refuses a list without this. It follows from the content.
serial = uuid.uuid5(uuid.NAMESPACE_URL, json.dumps(bom, sort_keys=True))
bom["serialNumber"] = f"urn:uuid:{serial}"

json.dump(bom, sys.stdout, indent=2)
print()

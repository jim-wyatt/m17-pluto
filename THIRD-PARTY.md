# Third-party code and data

This project is licensed under [GPL-3.0-or-later](LICENSE). It contains or uses
the following, each under its own licence.

## In the programs

| Component | Version | Licence | How it is used |
|---|---|---|---|
| [libm17](https://github.com/M17-Project/libm17) | commit `c749bb4` | GPL-2.0-or-later | submodule `crates/m17-sys/libm17`, compiled into the programs |
| [libiio](https://github.com/analogdevicesinc/libiio) | v1.0.0 (`9a92966`) | LGPL-2.1-or-later, some files MIT | built for the boards from submodule `crates/iio/libiio` and linked statically; on the PC, ADI's installed library is linked dynamically |
| Rust standard library, and the crates it is built from | 1.101.0 | MIT or Apache-2.0 for the library itself | linked statically |
| Rust crates, below | `Cargo.lock` | below | linked statically |

Because libm17 is compiled in, the programs are distributed under the GPL.
libm17 allows any later version of it, and this project uses GPL-3.0-or-later,
which also lets it take in Apache-2.0 code.

The licence texts of the submodules are in `crates/m17-sys/libm17/LICENSE`, and
in `crates/iio/libiio/COPYING.txt` and `COPYING_MIT.txt`. A copy of the programs
must come with its source, including these two submodules and the Rust crates.
`ci/release.sh` packs all of it into one source archive.

The C library of the system is linked dynamically and is not part of this project.
ARM builds also link in code from Zig's toolchain: LLVM's libunwind (Apache-2.0
with the LLVM exception), compiler support code (MIT) and the start-up code of glibc
(LGPL-2.1-or-later, with an exception for linking).

`ci/release.sh` puts the licence texts of all of this into each archive with
programs, in `licences/`. It takes those of the crates from the crates themselves,
and stops if one has none. Three come without: `gpiocdev`, `gpiocdev-uapi` and
`ioctl-sys`. Their authors offer Apache-2.0, so the text of that is put with them.

## Rust crates

From `cargo deny list`, for the Linux targets we build. Where a crate offers
several licences, any one of them may be chosen.

In the programs:

| Crates | Licence |
|---|---|
| bitflags, cfg-if, ctrlc, libc, num-complex, num-traits, serde, serde_core, serde_spanned, toml, toml_datetime, toml_parser, toml_writer | MIT or Apache-2.0 |
| nix, winnow | MIT |
| gpiocdev, gpiocdev-uapi, ioctl-sys, spidev, thiserror (not in the Pluto's program) | MIT or Apache-2.0 |

Used only while building (bindings, compilers and macros):

| Crates | Licence |
|---|---|
| autocfg, cc, cexpr, cmake, find-msvc-tools, glob, log, minimal-lexical, pkg-config, prettyplease, proc-macro2, quote, regex, regex-automata, regex-syntax, rustc-hash, serde_derive, shlex, syn, thiserror-impl | MIT or Apache-2.0 |
| memchr | MIT or Unlicense |
| clang-sys | Apache-2.0 |
| cfg_aliases, nom | MIT |
| bindgen | BSD-3-Clause |
| libloading | ISC |
| unicode-ident | (MIT or Apache-2.0) and Unicode-3.0 |

Used only for the tests, in addition:

| Crates | Licence |
|---|---|
| itoa, serde_json | MIT or Apache-2.0 |
| zmij | MIT |

Used only for fuzzing (`fuzz/Cargo.lock`), in addition:

| Crates | Licence |
|---|---|
| arbitrary, derive_arbitrary, getrandom, jobserver | MIT or Apache-2.0 |
| libfuzzer-sys | (MIT or Apache-2.0) and NCSA |

## Not part of the programs

| Component | Licence | Notes |
|---|---|---|
| [OpenRTX fork](https://github.com/sp5wwp/OpenRTX), branch `rt950pro-next` | GPL-3.0-or-later | optional submodule `firmware/rt950pro/OpenRTX`, the test radio's firmware |
| `firmware/rt950pro/tx-signal/stubs/peripherals/gpio.h` | GPL-3.0-or-later | carries the OpenRTX contributors' notice |
| `firmware/rt950pro/rx-check/openrtx.cpp` | GPL-3.0-or-later | two functions follow OpenRTX's |

## The 3D view of a board

`site/hardware` is on the website and in this repository, and not in the downloads. The
design and the page are the maintainer's, with
[all rights reserved](LICENSES/LicenseRef-Board-Page.txt). In the page are also:

| Component | Licence | Notes |
|---|---|---|
| [three.js](https://threejs.org) 0.186.1 | MIT | copyright 2010-2026 Three.js Authors |
| [Geist](https://github.com/vercel/geist-font), a typeface | OFL-1.1 | copyright 2026 The Geist Project Authors |
| 3D models of 27 standard parts from the [KiCad libraries](https://gitlab.com/kicad/libraries/kicad-packages3D) | CC-BY-SA-4.0, with an exception for designs and files made from them | converted to meshes, shapes not edited |

## Test data

`crates/m17-radio/tests/data/openrtx_reference_48k.s16` is the first 3 seconds of
`tests/unit/assets/M17_test_baseband.raw` from
[OpenRTX](https://github.com/OpenRTX/OpenRTX) at commit `081eb87`, copyright the
OpenRTX contributors, GPL-3.0-or-later.

`crates/m17-radio/tests/data/m17-conformance` is a submodule: the
[test vectors](https://github.com/M17-Project/m17-conformance) of the M17 Project. We
use only its `vectors`, which are CC0-1.0. Its programs are MIT, or have the licences
that they name, and are not used.

The other recordings, and the reflector capture, were made for this project by
running other people's programs. How each was made is recorded beside it:
[radio](crates/m17-radio/tests/data/README.md),
[reflector](crates/m17-net/tests/data/README.md).

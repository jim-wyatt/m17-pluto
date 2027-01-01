# Versions

Every component this project runs on or is built with. The aim is the latest
stable version that its maintainers support. Last checked 1 January 2027 for the Pluto, the libraries of `Cargo.lock`, libiio and libm17; the rest 27 December 2026.

## Behind

| Component | In use | Latest | Notes |
|---|---|---|---|
| libiio service on the Pluto | 0.26 | 1.0.0 (22 Sep 2026) | Part of firmware v0.40. It serves programs on the PC, which use 1.0.0. 0.x is "legacy" and gets only important bug fixes. |
| Parts inside the Pluto firmware | see below | newer | v0.40 is ADI's latest release. Newer parts need a firmware image of our own. |

## Pluto

There is no package manager: ADI releases the whole system as one image.

| Component | In use | Latest | Notes |
|---|---|---|---|
| ADI firmware | v0.40 | v0.40 (14 Dec 2026) | |
| FPGA design (hdl) | 2026.1.0 | part of the firmware | |
| U-Boot (boot loader) | 2025.01 (`b234c`) | the one in v0.40 | updated by itself, from `boot.frm`: a firmware update does not replace it. It needs its own settings block, so the board's settings have to be carried over. A failed update can leave the board unable to start |
| Linux | 6.12.77 | 6.12.124 | longterm series, still maintained |
| Buildroot | 2026.02 | 2026.11 | |
| Dropbear (SSH) | 2025.89 | 2026.95 | |
| BusyBox | 1.37.0 | 1.38.0 | |
| glibc | 2.40 | not checked | sets the oldest system our ARM build must run on |
| Transmit watchdog | `device/tx-watchdog.sh` | ours | installed in `/mnt/jffs2` |

## PlutoSky R1

Read from the maker's files. No board has been used yet.

| Component | In use | Latest | Notes |
|---|---|---|---|
| Maker's firmware for the memory card | v0.38 port, release v1.0 | v1.0 (13 Nov 2026) | Made from ADI's v0.38. ADI has v0.40 for the Pluto, which must not go onto this board |
| Linux | 5.15.0 | not checked | |
| iiod | 0.25 | 1.0.0 | Off on [our card](device/r1/README.md) |
| Dropbear (SSH) | 2022.83 | 2026.95 | |
| BusyBox | 1.36.1 | 1.38.0 | |
| glibc | 2.25 | not checked | the oldest that our ARM build runs on |

## PC

| Component | In use | Latest |
|---|---|---|
| Windows 11 Pro | 26H2, build 26300 | not checked |
| WSL | 3.0.5 | 3.0.5 (3.1.0 is a prerelease) |
| WSL kernel | 6.18.58.1 | comes with WSL |
| PlutoSDR USB drivers | 0.9 | 0.9 (Apr 2022) |
| Visual Studio Code | 1.151.1 | 1.151.1 |
| Ubuntu | 26.04.1 LTS | 26.04.1, supported until 2031 |

libiio is 1.0.0 (22 Sep 2026), the latest, from ADI's own package, as Ubuntu has only
0.26. Ubuntu had no upgrades waiting. Its packages that the build uses:

| Package | Version |
|---|---|
| build-essential | 12.12ubuntu2.26.04.2 |
| gcc | 15.2.0 |
| clang, libclang-dev | 21.1.6 |
| cmake | 4.2.3 |
| pkg-config (pkgconf) | 2.5.1 |
| git | 2.53.0 |

## Rust

`Cargo.lock` has the exact version of every crate. None has an update waiting.
`rust-toolchain.toml` pins the compiler: raise it there. Dependabot raises both.

| Component | In use | Latest |
|---|---|---|
| Rust, Cargo, Clippy | 1.101.0 | 1.101.0 |
| rustup | 1.29.4 | 1.29.4 |
| ctrlc | 3.5.4 | 3.5.4 |
| serde | 1.0.230 | 1.0.230 |
| serde_json (tests) | 1.0.158 | 1.0.158 |
| toml | 1.2.3 | 1.2.3 |
| spidev (SX1255 board) | 0.7.1 | 0.7.1 |
| gpiocdev (SX1255 board) | 0.8.0 | 0.8.0 |
| nix (SX1255 board) | 0.32.0 | 0.32.0 |
| cmake crate | 0.1.58 | 0.1.58 |
| cargo-zigbuild (ARM builds) | 0.25.1 | 0.25.1 |
| Zig (ARM builds) | 0.17.1 | 0.17.1 |
| cargo-deny (dependency checks) | 0.22.3 | 0.22.3 |
| cargo-cyclonedx (list of parts in a release) | 0.5.10 | 0.5.10 |
| reuse (licence checks, from pipx) | 6.3.0 | 6.3.0 |
| cargo-fuzz (fuzzing) | 0.13.2 | 0.13.2 |
| libfuzzer-sys (fuzzing) | 0.4.13 | 0.4.13 |
| Rust nightly (fuzzing only) | `nightly-2026-12-27` | changes daily |

Some versions are also written where they are used: cargo-zigbuild and Zig in
`ci/zig-requirements.txt`, cargo-deny and cargo-fuzz with their hashes in
`ci/install-tool.sh`, cargo-cyclonedx in `.github/workflows`, the nightly in `fuzz/run.sh`, and libiio in
`ci/install-libiio.sh` and the quick start of `README.md`. Dependabot raises only
cargo-zigbuild and Zig.

`fuzz/Cargo.lock` is a second lock file. After changing what a crate depends on,
bring it up to date too, or "Dependencies" and `lint` can fail.

## GitHub workflows

They run on GitHub's Ubuntu 26.04 machines. Each action is pinned to the commit
of a release, and Dependabot raises them.

| Component | In use | Latest |
|---|---|---|
| actions/checkout | 7.0.1 | 7.0.1 |
| actions/upload-artifact | 7.0.2 | 7.0.2 |
| actions/download-artifact | 8.0.2 | 8.0.2 |
| actions/attest | 4.2.2 | 4.2.2 |
| github/codeql-action | 4.39.7 | 4.39.7 |
| ossf/scorecard-action | 2.6.0 | 2.6.0 |
| actions/upload-pages-artifact | 5.0.1 | 5.0.1 |
| actions/deploy-pages | 5.0.1 | 5.0.1 |

The website is built by `site/build.py` with the Python 3 of the machine.

From Ubuntu's packages on GitHub's machines:

| Package | Version | For |
|---|---|---|
| reuse | 5.0.2 (latest is 6.3.0) | licence checks |
| qemu-user | 10.2.1 | the armv7 tests |
| libc6-armhf-cross | 2.43 | the armv7 tests |

Dependabot waits until a release is a week old. Security updates do not wait.

To check the workflows and scripts on the PC, from their makers' releases:

| Component | In use | Latest |
|---|---|---|
| shellcheck (GitHub's machines have 0.11.0) | 0.12.0 | 0.12.0 |
| actionlint | 1.7.12 | 1.7.12 |
| zizmor | 1.33.1 | 1.33.1 |
| scorecard | 5.7.0 | 5.7.0 |
| gh, to check a release (Ubuntu's 2.46.0 is too old) | 2.108.0 | 2.108.0 |

## Source code we include

libm17, the test vectors and the radio firmware have no numbered releases for what we
use, so they are pinned to a commit.

| Component | In use | Latest |
|---|---|---|
| libiio, for the boards | v1.0.0 | v1.0.0 |
| libm17 | `c749bb4` (9 Dec 2026) | same |
| M17 test vectors | `f11283b` (9 Dec 2026) | same |
| OpenRTX for the RT-950 Pro, branch `rt950pro-next` | `79a0d53b` (24 Nov 2026) | same |

The radio firmware brings its own tools. The fork chooses Zephyr, and the SDK has
to suit it, so these are not ours to raise:

| Component | In use | Latest |
|---|---|---|
| Zephyr | a4de2eb3d1756c445d2e2ecb72e6d562674c118b | 4.5.1 |
| Zephyr SDK | 0.16.9 | 1.0.1 |
| uv | 0.14.0 | 0.14.0 |

## Check again

```bash
sudo apt update && apt list --upgradable
rustup check
cargo update --dry-run --verbose
git submodule status
git ls-remote https://github.com/M17-Project/libm17 HEAD
git ls-remote https://github.com/M17-Project/m17-conformance HEAD
git ls-remote https://github.com/sp5wwp/OpenRTX rt950pro-next
ssh root@192.168.2.1 cat /opt/VERSIONS
wsl.exe --version
```

Releases: [Pluto firmware](https://github.com/analogdevicesinc/plutosdr-fw/releases),
[Pluto Windows drivers](https://github.com/analogdevicesinc/plutosdr-m2k-drivers-win/releases),
[libiio](https://github.com/analogdevicesinc/libiio/releases),
[WSL](https://github.com/microsoft/WSL/releases).

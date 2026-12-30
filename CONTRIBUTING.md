# Contributing

Bug reports, ideas and pull requests are welcome. Please follow the
[code of conduct](CODE_OF_CONDUCT.md). Report security problems privately, see
[SECURITY.md](SECURITY.md).

## Reports and ideas

Open an issue: <https://github.com/jim-wyatt/m17-pluto/issues/new/choose>. There is a form
for bugs, one for radios and boards you tried, and one for ideas and questions. Replace
callsigns with N0CALL and remove passwords.

## Build and test

Install the tools as in the [README](README.md#quick-start-receive), then:

```bash
git clone --recurse-submodules https://github.com/jim-wyatt/m17-pluto.git
cd m17-pluto
cargo test
```

`cargo test` needs no radio. If you cloned without `--recurse-submodules`, run
`git submodule update --init`. The libiio package replaces Ubuntu's older
`libiio-dev`, which does not work here. [VERSIONS.md](VERSIONS.md) lists the
version of every component.

Switch on the pre-commit checks once per clone:

```bash
git config core.hooksPath .githooks
```

The hook runs `lint`, `test` and, if `cargo-zigbuild` is installed, `cross` of
[ci/check.sh](ci/check.sh), and `site` when `README.md` changes. GitHub runs
these for every pull request, and also `arm-test`, some of the tests as armv7
under qemu-user, `deny`, which checks the crates for known holes and licences,
`site`, which builds the website and checks its links, the fuzzers for a minute
each, and CodeQL, a security scanner.

## Tools for working on it

Receive with a Pluto at 192.168.2.1, without the hotspot. It never transmits.

```bash
cargo run --release -p m17-radio --example listen
```

It can record what it hears (`--record`). That and `calibrate`, which measures
`ppm`, are used in the [bench tests](docs/bench-tests.md), and so is `bert`, which counts
the errors of a bit error rate test.

`m17-net` links to a reflector, and its tests run against a simulated one. To try
it by hand, run [mrefd](https://github.com/n7tae/mrefd) or the simulated
reflector (`cargo run -p m17-net --example reflector`) on your own computer, and
use your callsign:

```bash
cargo run -p m17-net --example link -- 127.0.0.1 A CALLSIGN --send PARROT 50
```

### The pretended radio

The tests of the transmitter use a Pluto that exists only in memory,
`crates/m17-radio/src/fake.rs`. It rounds and refuses as the real driver does, and
can fail, lie or be switched off by the watchdog at any step. Only tests contain it.
`Pluto` reaches either one through the traits in `hardware.rs`.

The test `one_step_after_the_other` in `pluto.rs` lists everything the radio is told
in a transmission. If you have to change that list, try the change on a real Pluto:
[device/bench](device/bench/README.md) checks that the transmitter still stops. It
transmits, so read [Transmitting](#transmitting) first. The spectrum, the real power
and the timing of the USB link can only be seen on a real one too.

### Hostile input

[fuzz](fuzz/README.md) feeds hostile input to everything that reads from the
network or the air. Run `fuzz/run.sh` after changing any of that.

## The website

The pages at <https://jim-wyatt.github.io/m17-pluto/> are built from `site/` by
`site/build.py`, which needs only Python 3:

```bash
ci/check.sh site
python3 -m http.server -b 127.0.0.1 -d target/site
```

- A page is `site/pages/NAME.html`: a title comment, a description comment, then
  the content of `<main>`. A new page also goes in the list in `build.py`.
- `<!-- readme: NAME -->` shows the part of `README.md` between
  `<!-- site:NAME -->` and `<!-- /site:NAME -->`. Change the text there. Only
  paragraphs, flat lists, bold, code and links can be shown.
- `<!-- doc: PAGE -->` shows a whole Markdown file, tables included. The roadmap
  and the feature list are made from `ROADMAP.md` and `docs/features.md` this way.
- `<!-- diagram: NAME -->` puts `site/diagrams/NAME.svg` into the page. Drawings
  take their colours from the `d-` classes in `style.css`. `eye.svg` is made by
  `cargo run --release -p m17-phy --example eye`.
- `{{repo}}/PATH#ANCHOR` links to a file on GitHub, and the build checks that the
  file and heading exist.
- No scripts, no style attributes, and nothing loaded from another host. The one
  exception is the 3D view in `site/hardware`, which `build.py` gives a policy of its own.

A push to `main` publishes the site.

## Pull requests

1. Fork, and make a branch from `main`.
2. Make your change, with tests.
3. Check that the two commands below pass. `lint` needs `shellcheck` and `reuse`.
4. Open a pull request against `main`, and say how you tested it.

Nobody can push to `main` directly, the maintainer included. A pull request can be
merged when all checks are green, its branch is up to date with `main`, and every
review comment is resolved. Nobody can switch that off for a single pull request. The
checks take about five minutes. For pull requests from other people, the maintainer has
to start them first.

A pull request also needs an approving review from the maintainer. GitHub does not let
anyone approve their own, so the maintainer merges their own without one, once
everything else is in order.

A change to `ci/`, the release workflow, `Cargo.lock` or the compiler version also
builds the files of a release, as a [dry run](#making-a-release).

```bash
ci/check.sh lint
ci/check.sh test
```

## Rules for changes

- New behaviour needs tests.
- The documentation changes in the same pull request as what it describes: the
  README, `docs/`, the [website](#the-website), `CHANGELOG.md` for what users
  notice, and `VERSIONS.md` for tools and actions.
- A change that starts or finishes a stage of the [roadmap](ROADMAP.md) changes its
  line there. One that alters what the hotspot does with a feature of M17 changes
  its row in [docs/features.md](docs/features.md).
- Every bug seen on the air gets an IQ recording and a regression test.
- A loopback test alone proves nothing: an encoder and a decoder can share the
  same mistake. Check against libm17, the M17 specification or a recording made
  by another program.
- After a change to what is transmitted, let another receiver decode it:
  `firmware/rt950pro/rx-check/check.py`.
- Take sync words, filter taps and bit maps from libm17 or the specification.
  Never type them from memory. Where they disagree, the specification wins.
- Treat everything from the radio and the network as hostile: check bounds, do
  not panic on it, and fuzz parsers (see [fuzz](fuzz/README.md)).
- Keep `unsafe` inside the `m17-sys` and `iio` crates, with a comment that
  justifies each block.
- Keep the DSP crate, `m17-phy`, deterministic and free of I/O.
- Control interfaces listen on localhost by default, and need a password on any
  other address.
- Do not weaken a transmit limit: off by default, the frequency list, the time
  limit, the power cap and the watchdog.

## Transmitting

Never test a transmitter without an amateur radio licence that covers it. Use a
dummy load, or enough attenuation. Never connect a handheld's antenna socket
straight to an SDR input: it will destroy the input. Say in your pull request if
you have not tried a change on hardware.

## Licence

Contributions are under GPL-3.0-or-later, like the rest of the project. Only send
work that you may license that way, and say where copied code or data came from.

## Making a release

For the maintainer. A version is `X.Y.Z`, or `X.Y.Z-alpha.N`, `-beta.N` or `-rc.N` for
a preview, which GitHub marks as a pre-release and never shows as the latest release.
Other versions are refused. The steps are the same for both, with `X.Y.Z` standing for
the whole version, such as `0.1.0-alpha.1`:

1. In a pull request, set `version` in `Cargo.toml`, and bring both lock files up to
   date:

   ```bash
   cargo update --workspace
   cargo update --workspace --manifest-path fuzz/Cargo.toml
   ```

   In `CHANGELOG.md` put the changes under `## [X.Y.Z] - DATE`. Correct the text there,
   in `README.md` and in `SECURITY.md` that says there is no release. In
   `ci/release.sh`, check that what `about`, `dangers` and `preview` say is still true.
   `targets` there lists the archives to publish.
2. Look at the files of that pull request's dry run: at the bottom of its Release
   run, under "Artifacts". `notes.md` is the text of the release.
3. Push a [signed tag](#the-key-for-tags) of the merged commit. GitHub builds it and
   makes a draft release, which only you can see:

   ```bash
   git fetch origin
   git tag -s vX.Y.Z -m vX.Y.Z origin/main
   git push origin vX.Y.Z
   ```

   Do this in a real terminal, as it asks for the passphrase of the key. A tag whose
   commit is not part of `main`, or has another version, is refused. So is a second run
   while there is a draft for the tag: delete the draft first, also one that a failed run
   left unfinished.

4. Download the files of the draft with `gh release download vX.Y.Z` and
   [check them](SECURITY.md#check-a-download). Try the programs.
5. On GitHub, see that the tag shows "Verified" and, for a preview, that the draft is
   marked as a pre-release. Then publish it by hand, when it is complete. From then on
   its files and its tag cannot be changed, and no file can be added. Only its text and
   that mark can.
6. In another pull request, set `version` to the next number with `-dev`, as in step 1:
   `0.1.0-dev` after `0.1.0-alpha.1`, and `0.2.0-dev` after `0.1.0`. `--version` then
   tells a build of `main` from a release. A `-dev` version cannot be released.

Nobody can move or delete a `v*` tag once it is pushed: a rule of the repository
forbids it. So after a mistake start again at step 1, with the next number. Before
step 5, delete the draft first. If you must use the same number, switch the rule
"version tags" off for as long as it takes to delete the tag, and on again. Signatures
already made stay in a public log, which does no harm. After step 5, the tag can never be
used again, even if you delete the release.

To try the pipeline without a pull request, start the Release workflow by hand, or
run `ci/release.sh --dry-run /some/new/folder`. That needs `cargo-cyclonedx`. A dry
run signs and publishes nothing.

### The key for tags

Once, make an SSH key that is used for nothing else, with a passphrase. The last two
lines have to be run inside the repository:

```bash
ssh-keygen -t ed25519 -f ~/.ssh/m17-tags -C "tags of m17-pluto"
git config gpg.format ssh
git config user.signingkey ~/.ssh/m17-tags.pub
```

On GitHub, under Settings, "SSH and GPG keys", "New SSH key", add the content of
`~/.ssh/m17-tags.pub` with the key type "Signing Key". GitHub then shows "Verified"
beside the tag, if `git config user.email` is an address of your account. No rule of the
repository asks for the signature, so step 5 does. Keep the other file,
`~/.ssh/m17-tags`, to yourself.

## Governance

One maintainer decides what goes in. Reviews may be slow, and nobody else reviews
the maintainer's own changes. You are free to fork the project. Anyone who would
like to help review is welcome to say so in an issue.

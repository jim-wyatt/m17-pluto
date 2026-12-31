# Security

## Supported versions

Only the latest [release](https://github.com/jim-wyatt/m17-pluto/releases) gets
fixes, previews (pre-releases) included. A fix comes as a new release, and is in the
`main` branch first.

## Report a problem privately

Use GitHub's private reporting form:
<https://github.com/jim-wyatt/m17-pluto/security/advisories/new>

Never put a security problem in a public issue, pull request or discussion.

Say which version (`hotspot --version`) or commit you used, what you did, and what happened. A file
that triggers the problem helps. Take callsigns and passwords out of anything you
send.

## What happens next

- A first answer within 14 days.
- A fix, or a plan for one, within 90 days.
- We agree with you when to make it public.
- You are credited, unless you would rather not be.

One person maintains this project, in spare time.

## What counts

- Anything that can be sent to the hotspot from a reflector, the network or the
  air and makes it crash, hang or break its own rules.
- The web status page: reading it without the password or under a host name that
  is not listed, changing anything through it, or using it to disturb the
  hotspot.
- The transmit limits. A way round the frequency list, the 180 s time limit, the
  limit of 10 minutes in any 15 or the power cap counts as a vulnerability.
  The three bench tools that transmit, `bert_tx`, `signal_tx` and `bench` in
  `crates/hotspot/examples`, are not in the released programs. They have the same
  limits but for the 10 minutes in any 15: in place of that, they wait after each
  transmission. Whoever runs them can cut that wait short (Ctrl-C, or
  `--no-rest` of `bench`), which is known and does not count.

## What does not

- The Pluto's own firmware, and its well-known default root password.
- Somebody using a callsign that is not theirs. M17 does not prove who is
  talking, so neither can the hotspot.
- The reflector link having no encryption or authentication. The M17 reflector
  protocol has none.
- The status page having no encryption. The password and everything shown cross
  the network in the clear.
- The password being in plain text in the configuration file.
- What another program does with the same radio. The limits above are in this
  software, not in the hardware.

## Check a download

Download `SHA256SUMS` from the same release, into the same folder. Then, with the
name of your file in place of `FILE`, and its version in place of `X.Y.Z`:

```bash
sha256sum --check --ignore-missing SHA256SUMS
gh attestation verify FILE --repo jim-wyatt/m17-pluto --source-ref refs/tags/vX.Y.Z
```

The first line finds a damaged download, and no more. The second checks a signature
made on GitHub: this repository's workflow built the file from that tag. It does
not say that the program is free of faults. It needs a recent
[`gh`](https://cli.github.com/), as Ubuntu 26.04's is too old, and a GitHub login.

Without a login, download the signatures as well, and add
`--bundle m17-hotspot-X.Y.Z.intoto.jsonl`. For a computer without internet, make a
file on another one with `gh attestation trusted-root > trusted_root.jsonl`, and
also add `--custom-trusted-root trusted_root.jsonl`.

The list of parts is signed for each archive with programs. To check that, add
`--predicate-type https://cyclonedx.org/bom`. With `--format json` it is also shown.

A published release cannot be changed. GitHub signs what was in it, and this checks
that a file is the one published. It needs a GitHub login too:

```bash
gh release verify-asset vX.Y.Z FILE --repo jim-wyatt/m17-pluto
```

## What is tested

The handling of reflector datagrams, radio frames, radio signals, relayed
transmissions and requests to the status page is fuzzed for every pull request and
for longer every week, with libm17's C code built with sanitizers for most of them.
The one for radio signals starts from a few made-up transmissions.
[fuzz](fuzz/README.md) lists what each target checks.

Every pull request also goes through CodeQL, for the Rust code, the status page's
JavaScript and the GitHub workflows, and its crates are checked against the known
security holes.

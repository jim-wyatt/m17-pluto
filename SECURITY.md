# Security

## Supported versions

Only the latest version gets fixes. There has been no release yet, so that means
the `main` branch.

## Report a problem privately

Use GitHub's private reporting form:
<https://github.com/jim-wyatt/m17-pluto/security/advisories/new>

Never put a security problem in a public issue, pull request or discussion.

Say which version or commit you used, what you did, and what happened. A file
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
- The transmit limits. A way round the frequency list, the 180 s time limit or
  the power cap counts as a vulnerability.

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

## What is tested

The handling of reflector datagrams, radio frames, radio signals, relayed
transmissions and requests to the status page is fuzzed for every pull request and
for longer every week, with libm17's C code built with sanitizers for most of them.
[fuzz](fuzz/README.md) lists what each target checks.

Every pull request also goes through CodeQL, for the Rust code and the GitHub
workflows, and its crates are checked against the known security holes.

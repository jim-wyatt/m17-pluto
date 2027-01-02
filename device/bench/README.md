# Bench checks

`sdrangel.py` exchanges files with SDRangel and uses no radio: see
[bench tests](../../docs/bench-tests.md#sdrangel). The rest of this page is about the
two scripts that transmit, and [a program that does](#a-bit-error-rate-test).
`loop_check.py` uses [no radio either](#judging-a-test-loop).

**`limits.sh` transmits with a Pluto,** for about four minutes in all, under the
callsign you give it. You need an amateur radio licence that covers that. The tests
of `cargo test` use a pretended radio. This checks the same on a real one, by the
Pluto's own clock:

| Check | Shows |
|---|---|
| Five transmissions, with the receiver on | Each goes out and ends, and none is heard and sent back to the reflector |
| The sender vanishes | The transmitter goes off within 3 s |
| A transmission of 196 s | It is cut off at 180 s |
| The hotspot is killed with `kill -9` | The [watchdog](../README.md#transmit-watchdog) switches off within 3 s |

## What has to be on the transmit port

One of these, and nothing else. Never an antenna.

- `cable`: a cable from the Pluto's transmit port to its own receive port. The
  script transmits at -40 dB, about -31 dBm, which the receiver takes without an
  attenuator. Another program may not be so careful, so 30 dB in the cable is
  better.
- `dummy-load`: a 50 ohm load for 440 MHz. With that, the receiver hardly hears
  the transmitter, so the first check shows less.

## Run it

The Pluto needs the [transmit watchdog](../README.md#transmit-watchdog), and
`m17-tunnel` must not be running. Build the programs for the PC and for the board,
then say what is on the port and who transmits:

```bash
cargo build --release -p hotspot -p m17-net --bins --examples
ci/check.sh cross armv7-unknown-linux-gnueabihf.2.25
device/bench/limits.sh cable YOURCALL
```

The times are those of the transmit oscillator. After each transmission it stays on
for up to 2 s, without a signal, until the watchdog has switched it off.

It takes about five minutes, asks for the Pluto's password once, and ends with a
line for each check. It runs from the Pluto's memory, with a simulated reflector on
the PC, on 441.150 MHz. Nothing goes to the internet.

It switches the transmitter off however it ends, also when you press Ctrl-C, and
says so. If it says that it cannot tell, unplug the Pluto. An installed hotspot is
stopped meanwhile and started again afterwards, but only to receive: for one that
transmits, restart the Pluto.

## The USB cable is pulled

**`pull.sh` transmits too,** three times for up to 30 s, under your callsign and
with the same things on the transmit port. The hotspot runs on the PC here, so
pulling the USB cable cuts it off from a Pluto that is transmitting. The Pluto has
to notice by itself.

```bash
device/bench/pull.sh dummy-load YOURCALL hand
```

It says when to pull the cable and when to plug it in again. **The Pluto needs its
power from its other USB socket meanwhile.** Without that, pulling the cable
switches it off, which proves nothing. It takes about three minutes. With `software` in place of `hand` nobody
has to be there, and the power can stay as it is: the Pluto switches its own USB
port off for 8 s.

It passes if the transmitter is off within 3 s of the last samples, three times of
three. The Pluto measures that itself, because nobody can ask it meanwhile.

## A bit error rate test

**`bert_tx` transmits too,** for as long as you say, up to 179 s. It sends M17's bit error
rate test, for a receiver that counts wrong bits. You need an amateur radio licence for it. The test
has no callsign in it, so it must never reach an antenna. On the transmit port may be a dummy
load, or 60 dB of attenuators and then another receiver,
[connected like this](../../docs/bench-tests.md#a-loop-into-another-receiver): they are a load,
too. Nothing else, and not the plain cable of the scripts above. In both cases say `dummy-load`.
Afterwards it waits, to keep to
10 minutes on the air in any 15. With one Pluto it has been sent into a dummy load, and
through attenuators into another receiver, where m17-demod counted no wrong bit. How to run it, and how to write a file with it instead, is in
[bench tests](../../docs/bench-tests.md#send-one-into-a-load).

## Without a licence

This feeds the converter with the transmitter off, and shows whether samples arrive
without gaps. Nothing goes on the air:

```bash
cargo run --release -p m17-radio --example dry_run
```

## Judging a test loop

In a test loop the hotspot transmits through a cable and attenuators into another
receiver. The sending side writes down what it will send, the plan. The receiving side
answers with a report. `loop_check.py` reads both and says whether the run passed. It
needs only Python 3, and uses no radio and no network.

```bash
python3 device/bench/loop_check.py plan.json report.json
```

It prints a line for each check, `ok` or `FAILED` and why, then what the receiver could
not see, and last the verdict. It ends with 0 if everything passed, with 1 if a check
failed, and with 2 if it cannot read or understand a file.

### The plan

Here with one transmission. `kind` is `voice`, `text` or `bert`. A `voice` one has
`src`, `dst`, `frames` and `payload`, 16 bytes of hex for each frame. A `text` one has
`src`, `dst` and `text`. A `bert` one has `frames`. `carriers` lists every time the
transmitter is on without a signal, and may be empty. With no transmissions and no
carriers, nothing at all may be on the air.

```json
{"format": 1, "run": "example", "program": "0000000", "channel_hz": 441150000,
 "transmissions": [
  {"id": 1, "kind": "text", "start_utc": "2000-01-01T12:00:10Z", "gain_db": -40,
   "src": "N0CALL", "dst": "@ALL", "text": "hello"}],
 "carriers": []}
```

`must_fail` may be added, for a recording that is known to be bad. It lists the checks of
the report that have to fail, to show that they can. The key `wanted` is reserved for
stricter limits. The checker does not know it yet, so it refuses a plan that has it.

### The report

Shortened: `checks` has one of the [names it must have](#the-checks-of-the-report).

```json
{"format": 1, "run": "example", "program": null, "pass": true, "must_fail_met": null,
 "checks": [{"name": "number_of_transmissions", "pass": true, "detail": "1 found, 1 sent"}],
 "rows": [], "quality": [],
 "transmissions": [{"id": 1, "kind": "text", "start_s": 10.1, "end_s": 10.3, "pass": true,
                    "failed": [], "independent_decoders": 2}],
 "between": {"pass": true, "signals": []},
 "carriers": [],
 "recording": {"start_utc": "2000-01-01T12:00:00Z", "seconds": 30.0,
               "clipped_share": 0.0, "lost_samples": 0},
 "not_seen": [],
 "decoders": {"witness 1": "a decoder", "versions": ["a decoder 1.0"]}}
```

`start_s` and `end_s` count from `recording.start_utc`, the time of the first sample. They
include the preamble and the end marker. All times end in `Z`. A transmission ends after
it starts, or the report is refused. A recording lasts 3600 s at most. `run` is that of
the plan. So is `program`, unless it is `null`, and so is `must_fail`, if the report has
it. With a `plan_sha256`, the report must be of this very plan file. Without one the
checker says `not judged: same plan`. It reads only what is shown here, `must_fail` and
`plan_sha256`.

`failed` of a transmission lists names of checks. A transmission that failed may have `null`
times.

`carriers` lists every planned carrier and no other, each as `{"start_utc", "seen",
"start_s", "end_s"}`, with the planned `start_utc`. One that was not seen has `null` for
both times. That is accepted if its `gain_db` is -60 or lower, as it may then be below the
noise. No two planned carriers start at the same time. One that was seen lies inside the
recording, began within 1.5 s of its planned time and lasted as planned, 0.5 s more or
less. A planned carrier is never in `between.signals`, whose entries have `start_s`,
`end_s`, `hz` and `db_over_noise`.

### A known-bad recording

`pass` is true only if nothing failed, also for a known-bad recording. With `must_fail`, the
report needs `must_fail_met`: true if exactly the checks named there are `false`. A `null`
is never what a plan expects: on a named check it fails the run. Without `must_fail`,
`must_fail_met` may be `null`.

A transmission may fail only if its `failed` list is not empty and `must_fail` names every
entry. If its times are `null`, `must_fail` has to name `number_of_transmissions` too.

### The checks of the report

Each entry of `checks` is `{"name", "pass", "detail"}`, with `pass` true, false or `null`
for not judged. No other value is taken. Every report has all of these. A missing one
counts as failed.

`recording_complete`, `recording_covers_plan`, `receiver_not_overloaded`,
`receiver_branches_equal`, `nothing_unplanned`, `number_of_transmissions`,
`times_as_planned`, `length_of_each`, `contents_whole`, `sender_right`, `end_marker`,
`independent_decoders`, `carrier_offset`, `deviation`, `symbol_rate`,
`modulation_error`, `residual_carrier`

It may have one more, `image`: a mirror copy of the signal on the other side of the
channel's centre is weak enough. The receiver sets the limit, -30 dB. Without this check the
checker says `not judged: image`.

A `null` is shown as `not judged`, and an entry of `not_seen` has to give the reason: the
check's name, a colon, a space and some text. `receiver_branches_equal` and `image` may
always be `null`. The others may not:

| Checks | `null` counts as failed |
|---|---|
| `nothing_unplanned`, `recording_complete`, `recording_covers_plan`, `receiver_not_overloaded` | Always |
| `number_of_transmissions`, `times_as_planned`, `length_of_each`, `contents_whole`, `independent_decoders`, `carrier_offset` | If a transmission is planned |
| `sender_right` | If a voice or text one is |
| `end_marker` | If a voice one is |
| `deviation`, `symbol_rate`, `modulation_error`, `residual_carrier` | If a voice or bit error test of 3 s or more is |
| Any other name | Always |

One exception: if `must_fail` names `number_of_transmissions` and it is `false`, nobody
knows which transmission is which. Then `times_as_planned`, `length_of_each`,
`contents_whole`, `sender_right`, `end_marker`, `independent_decoders`, `carrier_offset`,
`image` and the four signal checks may be `null`. They still need a reason, and `must_fail`
cannot name a `null`. Each planned transmission that was not found has `pass` false, `failed`
`["number_of_transmissions"]`, `null` times, and may have `null` for
`independent_decoders`. Nowhere else may that be `null`.

`nothing_unplanned` is `false` exactly when `between.pass` is, and `between.pass` is `false`
exactly when it lists signals. A signal ends after it starts, inside the recording.

A `false` needs its evidence. With `number_of_transmissions` false, a planned one is
missing, doubled or without times, or there is another. `contents_whole`, `sender_right` or
`end_marker` false is named in the `failed` of a transmission, unless the number is wrong.
With a transmission that was not found, none of what the exception above lists can be true.

`decoders` names at least one witness, each key but `ran` and `versions` with a text, and has
`versions`, a list of texts. `ran` may be added. If it is `false`, no decoder was used and
`versions` is empty. That is accepted only if nothing was sent, or if the number is wrong as
expected.

### The checker's own checks

| Check | Passes if |
|---|---|
| `plan channel` | The channel is one of the transmitter's ten |
| `plan gain` | Every gain is from -89.75 to -20 dB |
| `plan transmission time` | Nothing is planned for more than 180 s, counting what touches or overlaps as one, and no transmission has more than 4499 frames with preamble and end marker |
| `plan time on air` | Nothing puts more than 600 s on the air within 900 s |
| `plan overlap` | No transmission overlaps another or a carrier. A text counts as 2 s |
| `same run` | `run`, `program` and `must_fail` of the report fit the plan |
| `same plan` | `plan_sha256`, if there, is that of the plan file |
| `report agrees with itself` | What is said above about `pass`, `must_fail_met`, `null`, `between`, and no check is there twice |
| `decoder named` | `decoders` names a witness and the versions |
| `decoders ran` | Shown only if `ran` is `false`. No decoder was needed, and none is said to have found something |
| `carriers listed` | The planned carriers are listed, and no other |
| `carrier times` | Each one seen is where and as long as planned |
| `loud carriers seen` | Every carrier above -60 dB was seen |
| `must_fail` | Shown only if `must_fail` names something that is no check of the report |
| `report overlap` | No transmission seen overlaps another or a carrier |
| `kinds as planned` | Each transmission is of the planned kind |

`must_fail` cannot name these. It names checks of the report. The following of the checker's
own may fail too, each only if `must_fail` names the check beside it:

| Check | Passes if | May fail with |
|---|---|---|
| `transmission 1` and so on | The report passes it | See above |
| `transmission ids` | Every planned one is reported once, and no other | `number_of_transmissions` |
| `starts` | Each began within 1.5 s of its planned time | `times_as_planned` |
| `lengths` | Voice lasted 40 ms x (frames + 3), a bit error rate test 40 ms x (frames + 2), 50 ms more or less. A text, 0.1 to 2 s | `length_of_each` |
| `each decoded` | Each has an independent decoder. One not found needs none if the number is wrong as expected | `independent_decoders` |
| `between` | Nothing was heard between the transmissions | `nothing_unplanned` |
| `recording has a length` | It is longer than 0 s | `recording_complete` |
| `recording not clipped` | Nothing clipped | `receiver_not_overloaded` |
| `recording lost nothing` | No samples were lost | `recording_complete` |
| `recording covers the plan` | It began 2 s before the first planned event and ended 2 s after the last. With nothing planned, it is at least 4 s long | `recording_covers_plan` |

### What it cannot know

- The cable, the attenuators and what else is connected. Check those yourself.
- A signal outside the band that was recorded, or before or after the recording.
- Whether the report is true. It checks only that it fits the plan and itself.
- How well the receiver made its checks, or why one is not judged.
- Whether a `false` is right, where nothing else in the report can show it. That is so for
  all but the number, the contents, the sender, the end marker and what was unplanned.
- What was on the air before this run, so the time on air counts this plan alone. A
  text counts as 2 s.

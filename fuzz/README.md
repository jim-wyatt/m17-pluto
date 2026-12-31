# Fuzzing

Feeds the hotspot damaged and hostile input, millions of times, and checks that it
neither crashes nor breaks its own rules.

| Target | Input | Also checked |
|---|---|---|
| `reflector` | datagrams from a reflector | only packets that are whole and not encrypted are taken, few answers per datagram, never on the air for longer than 180 s, only allowed packets are transmitted, whole, at most 6 a minute, 3 s apart and never during voice, playback soon over once the reflector is silent |
| `frames` | symbols of single frames from the air, and what is in packets | only listed callsigns and plain voice are relayed, for 180 s at most |
| `receiver` | whole radio signals | transmissions end, and the next good one is received whatever came before |
| `relay` | received transmissions, after the receiver | one stream at a time goes to the reflector and each one ends, packets go only from listed callsigns and not encrypted, an echo is no longer than what was heard |
| `http` | requests to the status page, and lines from the transmit guard of an SX1255's board | whole and well-formed responses, nothing without the password or under another host name, few wrong passwords a second |

libm17 stops on undefined behaviour in all five targets, and on bad memory accesses
in `reflector`, `frames` and `relay`.

It needs clang and a nightly compiler, which nothing else here does. `run.sh` names
the nightly and installs it:

```sh
cargo install --locked cargo-fuzz
fuzz/run.sh 60      # seconds; the first run also has to build
```

GitHub does this for a minute for every pull request, and for 15 minutes every
week. It starts from nothing each time, `receiver` from a few made-up
transmissions that `seeds.py` writes, and keeps the logs and what it found with
the failed run.

What it learned stays in `corpus`, so each run continues from the last. When it
finds something, `logs` names a file under `artifacts`. To repeat just that, with
the nightly that `run.sh` names:

```sh
cargo +nightly-DATE fuzz run reflector fuzz/artifacts/reflector/crash-...
```

Then add an ordinary test for it, so that `cargo test` covers it from then on.

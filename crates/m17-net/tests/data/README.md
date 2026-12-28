# mrefd_capture.txt

What a real reflector sent to a client, one datagram a line in hex, in order. The
last three lines are its answers to a second CONN, to DISC, and to CONN for a
module it does not have.

Captured on 27 December 2026 with a plain socket from
https://github.com/n7tae/mrefd at commit bdbfda4 (version 1.1.6), running on
127.0.0.1 as M17-TST with modules ABC and without DHT. The client linked to module
A as W1AW. The voice stream came from the client in
https://github.com/jancona/m17 at commit 8893d53, linked as N0CALL: 20 frames to
@ALL, stream ID 0x1234, where byte `j` of frame `i` is `(16 * i + j) mod 256`.
None of our code took part. The callsigns are placeholders; nothing left the PC.

# mrefd_packets.txt

What the same reflector does with packets: `what: datagram in hex`.

- `sent`: five packets as the client in https://github.com/jancona/m17 at commit
  1d1d484 made them, linked as N0CALL. Text messages to W1AW and to `M17-TST A`, type
  0 to @ALL with 822 bytes where byte `i` is `7 * i mod 256`, type 0x12345 to W1AW, and
  a text message to `#PARROT`.
- `returned`: what the reflector sent back to that client for the last one.
- `received`: what another client on the module, W1AW, got for the first four.
- The others are damaged copies of these that a script sent: a wrong bit in the
  contents or in the LSF CRC, the TYPE of an encrypted packet, and a zero after the
  longest one. W1AW got them as they are here. The parrot answered a damaged packet with
  a text message.

A packet without contents (37 bytes) and one with the TYPE of a stream went nowhere.

Captured on 28 December 2026 like the first file. The callsigns are placeholders;
nothing left the PC.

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

#!/usr/bin/env python3
"""Exchange M17 files with SDRangel, whose M17 code is not ours. No radio is used.

Start SDRangel first, in this folder, with its log in a file:

    sdrangel --scratch -a 127.0.0.1 -p 8091 >sdrangel.log 2>&1

usage: sdrangel.py rx FILE.cs16 RATE
       sdrangel.py voice|bert FILE.cs16 RATE SECONDS SRC [DST]
       sdrangel.py text FILE.cs16 RATE SRC DST MESSAGE

`rx` plays a file to SDRangel's receiver and prints what that logged. The others
write what its transmitter sends. Leave DST empty for everyone: SDRangel does not
know @ALL. It plays what it receives: turn the sound down first.
"""

import array
import json
import os
import random
import re
import struct
import sys
import tempfile
import time
import urllib.error
import urllib.request
import wave

API = os.environ.get("SDRANGEL", "http://127.0.0.1:8091") + "/sdrangel"
LOG = os.environ.get("SDRANGEL_LOG", "sdrangel.log")
RECEIVE, TRANSMIT = 0, 1
VOICE, PACKET, BERT = 3, 4, 5


def call(method, path, body=None):
    data = None if body is None else json.dumps(body).encode()
    request = urllib.request.Request(API + path, data, method=method)
    request.add_header("Content-Type", "application/json")
    try:
        with urllib.request.urlopen(request, timeout=10) as answer:
            return json.loads(answer.read() or b"{}")
    except urllib.error.HTTPError as e:
        sys.exit(f"{method} {path}: {e.code} {e.read().decode(errors='replace')}")


def device_set(direction, device, channel):
    """One device and one channel, in place of all there were."""
    while call("GET", "")["devicesetlist"]["devicesetcount"]:
        call("DELETE", "/deviceset")
        time.sleep(0.5)
    call("POST", f"/deviceset?direction={direction}")
    time.sleep(1)
    call("PUT", "/deviceset/0/device", {"hwType": device, "direction": direction})
    time.sleep(1)
    call("POST", "/deviceset/0/channel", {"channelType": channel, "direction": direction})
    time.sleep(0.5)


def set_device(kind, direction, settings):
    key = kind[0].lower() + kind[1:] + "Settings"
    body = {"deviceHwType": kind, "direction": direction, key: settings}
    call("PATCH", "/deviceset/0/device/settings", body)


def set_channel(kind, direction, **settings):
    body = {"channelType": kind, "direction": direction, kind + "Settings": settings}
    call("PATCH", "/deviceset/0/channel/0/settings", body)


def receive(path, rate):
    rate = int(rate)
    with open(path, "rb") as f:
        signal = f.read()
    # Its receiver misses the first frame after complete silence, so there is a little
    # noise before and after.
    rng = random.Random(1)
    noise = array.array("h", (int(rng.gauss(0, 30)) for _ in range(2 * rate))).tobytes()
    samples = noise + signal[: len(signal) // 4 * 4] + noise
    with tempfile.NamedTemporaryFile(suffix=".wav") as file:
        with wave.open(file.name, "wb") as out:
            out.setnchannels(2)
            out.setsampwidth(2)
            out.setframerate(rate)
            out.writeframes(samples)
        device_set(RECEIVE, "FileInput", "M17Demod")
        set_device("FileInput", RECEIVE, {"fileName": file.name, "loop": 0})
        set_channel("M17Demod", RECEIVE, squelch=-100)
        start = os.path.getsize(LOG)
        call("POST", "/deviceset/0/device/run")
        time.sleep(len(samples) / 4 / rate + 1)
        try:
            call("DELETE", "/deviceset/0/device/run")
        except (urllib.error.URLError, OSError):
            print("SDRangel has ended. Noise that it takes for a bit error rate test does that.")
    with open(LOG, encoding="utf-8", errors="replace") as log:
        log.seek(start)
        for line in log:
            if re.search(r"decode_lsf|decode_packet|decode \w+_packet|: EOS|BERT|Assert", line):
                print(line.split(") ", 1)[-1].rstrip())


def transmit(mode, path, rate, seconds, src, dst, message=""):
    with tempfile.TemporaryDirectory() as folder:
        file = folder + "/out.sdriq"
        device_set(TRANSMIT, "FileOutput", "M17Mod")
        set_device("FileOutput", TRANSMIT, {"fileName": file, "sampleRate": int(rate)})
        set_channel("M17Mod", TRANSMIT, m17Mode=0, sourceCall=src, destCall=dst)
        call("POST", "/deviceset/0/device/run")
        time.sleep(1)
        more = {}
        if mode == PACKET:
            # The only way to send one without its window: again and again.
            more = {"packetType": 0, "smsText": message, "loopPacket": 1, "loopPacketInterval": 1}
        set_channel("M17Mod", TRANSMIT, m17Mode=mode, audioType=0, **more)
        time.sleep(float(seconds))
        set_channel("M17Mod", TRANSMIT, m17Mode=0, loopPacket=0)
        time.sleep(1.5)
        call("DELETE", "/deviceset/0/device/run")
        time.sleep(0.5)
        with open(file, "rb") as f:
            data = f.read()
    got, _, _, bits = struct.unpack("<IQQI", data[:24])
    if (got, bits) != (int(rate), 16):
        sys.exit(f"SDRangel wrote {got} samples/s of {bits} bits")
    with open(path, "wb") as f:
        f.write(data[32:])


def main(args):
    match args:
        case ["rx", path, rate]:
            receive(path, rate)
        case ["voice" | "bert" as mode, path, rate, seconds, src, *dst] if len(dst) < 2:
            mode = VOICE if mode == "voice" else BERT
            transmit(mode, path, rate, seconds, src, "".join(dst))
        case ["text", path, rate, src, dst, message]:
            transmit(PACKET, path, rate, 1.8, src, dst, message)
        case _:
            sys.exit(__doc__)


main(sys.argv[1:])

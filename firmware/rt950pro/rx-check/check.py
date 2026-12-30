"""Have the receiver of the RT-950 Pro's firmware decode what the hotspot sends.

    check.py [--limits] [--update] [--openrtx DIR]

Runs the real `hotspot` with `--tx-iq`, which writes its signal to a file and uses
no radio, against the simulated reflector on this computer. Compares what the
firmware's receiver (openrtx.cpp) makes of the file with what was sent. Then spoils
the signal, to show that the comparison notices. The firmware's receiver does not
get every frame of an undamaged signal, so it also receives the same frames from the
firmware's own encoder.

Needs what the hotspot needs to build, and g++. Takes a minute, or three with
--limits, which also shows where the receiver stops. Do not load the computer
meanwhile. The files stay in target/rx-check, for another receiver to try.

--openrtx takes the firmware's source from DIR, which it only reads. Otherwise git
fetches the submodule.

--update keeps one over for crates/hotspot/tests/transmit_signal.rs, which compares
the transmitter with it from then on.

What was sent is worked out here from the M17 specification 2.2.0, not with this
project's code.
"""

import argparse
import array
import concurrent.futures
import os
import pathlib
import re
import signal
import socket
import subprocess
import sys
import time

HERE = pathlib.Path(__file__).resolve().parent
ROOT = HERE.parents[2]
RTX = HERE.parent / "OpenRTX"
KEPT = ROOT / "crates/hotspot/tests/data/transmission_24k.cs16"
RATE = 384000
FRAME = 0.04
LAST = 0x8000
# What the hotspot puts in place of a missing frame: Codec2 silence.
SILENCE = bytes.fromhex("010009439ce42108") * 2
# It ends a transmission after this many in a row.
MAX_SILENCE = 25
HOTSPOT, REFLECTOR, CAN = "N0CALL", "M17-SIM A", 5
VOICE_STREAM = 0b101
EXTENDED_CALLSIGNS = 0b10 << 5


def crc(data):
    value = 0xFFFF
    for byte in data:
        value ^= byte << 8
        for _ in range(8):
            value = value << 1 ^ (0x15935 if value & 0x8000 else 0)
    return value


assert crc(b"123456789") == 0x772B  # the specification's test vector


def address(callsign):
    if callsign == "@ALL":
        return b"\xff" * 6
    value = 0
    for char in reversed(callsign):
        value = value * 40 + " ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789-/.".index(char)
    return value.to_bytes(6, "big")


assert address("AB1CD") == bytes.fromhex("0000009fdd51")  # and its example


class Run:
    """One transmission as the specification wants it from a relaying station."""

    def __init__(self, name, to, talker, reflector, mode=VOICE_STREAM):
        kind = mode | EXTENDED_CALLSIGNS | CAN << 7
        self.name = name
        self.lsd = (address(to) + address(HOTSPOT) + kind.to_bytes(2, "big") + address(talker)
                    + (address(reflector) if reflector else bytes(6)) + bytes(2))
        # INVALID is OpenRTX's word for an empty address. The last two bytes are unused.
        self.lsf = (f"LSF to '{to}' from '{HOTSPOT}' type {kind:04x} meta '{talker}' "
                    f"'{reflector or 'INVALID'}' 0000")
        self.frames = []
        self.packet = None

    def add(self, number, data, last):
        self.frames.append(f"frame {number | (LAST if last else 0):04x} {data.hex()}")

    def lines(self):
        """What follows the preamble, 40 ms each."""
        return [self.lsf, *self.frames, "EOT"]

    def recipe(self):
        """For OpenRTX's encoder, which divides a packet into frames by itself."""
        frames = [f"packet {self.packet.hex()}"] if self.packet else self.frames
        return "\n".join([f"LSF {self.lsd.hex()}", *frames, "EOT\n"])


def payload(number):
    """Scrambled, as speech is not regular. transmit_signal.rs has the same."""
    return bytes((number * 16 + j) * 40503 >> 7 & 255 for j in range(16))


class Over:
    """One transmission from the reflector, and what has to come out."""

    def __init__(self, name, talker, numbers, flip=None):
        self.name, self.talker, self.numbers, self.flip = name, talker, numbers, flip

    def datagrams(self, stream_id):
        """The datagrams, and in which 40 ms each is sent."""
        lsd = address("@ALL") + address(self.talker) + VOICE_STREAM.to_bytes(2, "big") + bytes(14)
        for number in self.numbers:
            data = bytearray(payload(number))
            if number == self.flip:
                data[7] ^= 0x10
            flag = LAST if number == self.numbers[-1] else 0
            packet = (b"M17 " + stream_id.to_bytes(2, "big") + lsd
                      + (number | flag).to_bytes(2, "big") + data)
            yield (number - self.numbers[0]) % LAST, packet + crc(packet).to_bytes(2, "big")

    def runs(self):
        """The transmissions it takes. A long gap ends one, and the rest is another."""
        count = (self.numbers[-1] - self.numbers[0]) % LAST + 1
        runs, run, missing = [], None, 0
        for i in range(count):
            number = (self.numbers[0] + i) % LAST
            here = number in self.numbers
            missing = 0 if here else missing + 1
            if run is None:
                if not here:
                    continue
                run = Run(self.name, "@ALL", self.talker, REFLECTOR)
                runs.append(run)
            end = i == count - 1 or missing == MAX_SILENCE
            run.add(number, payload(number) if here else SILENCE, end)
            if end:
                run = None
        return runs


class Message:
    """A packet from the reflector: its type and contents."""

    def __init__(self, name, talker, to, data):
        self.name, self.talker, self.to, self.data = name, talker, to, data

    def datagram(self, kind=0, damage=None):
        # A text in the sender's own link data, which gives way to the callsigns.
        lsd = (address(self.to) + address(self.talker) + kind.to_bytes(2, "big")
               + b"\x11Hello there  ")
        lsf = lsd + crc(lsd).to_bytes(2, "big")
        datagram = bytearray(b"M17P" + lsf + self.data + crc(self.data).to_bytes(2, "big"))
        if damage is not None:
            datagram[damage] ^= 1
        return bytes(datagram)

    def run(self):
        run = Run(self.name, self.to, self.talker, REFLECTOR, mode=0)
        run.packet = self.data
        rest = self.data + crc(self.data).to_bytes(2, "big")
        for number in range(-(-len(rest) // 25)):
            chunk = rest[25 * number:25 * number + 25]
            last = 25 * number + 25 >= len(rest)
            count = f"last {len(chunk)}" if last else f"number {number}"
            run.frames.append(f"packet frame {count} {chunk.ljust(25, bytes(1)).hex()}")
        return run


def without(numbers, *gone):
    return [n for n in numbers if n not in gone]


OVERS = [
    Over("lost frame", "AB1CD", without(range(9), 4)),
    Over("one frame", "N0CALL-7", [0]),
    Over("joined late", "AB1CD/P", [(0x7FFA + i) % LAST for i in range(20)]),
    Over("gap of 1.4 s", "AB1CD   M", without(range(100), *range(30, 65))),
    Over("flipped bit", "N0CALL/P", list(range(12)), flip=6),
    Over("20 s", "N0CALL.Z", list(range(500))),
]


MESSAGES = [
    Message("text message", "AB1CD", "N0CALL-7", b"\x05Hi, 73\0"),
    Message("longer text", "AB1CD/P", "@ALL", "\x05Grüße aus dem Netz, and see you at 9.\0".encode()),
    Message("longest packet", "N0CALL.Z", "AB1CD",
            b"\0" + b"".join(map(payload, range(52)))[:822]),
    Message("four-byte type", "AB1CD   M", "AB1CD/7", b"\xf7\xbf\xbf\xbf" + payload(3)),
    Message("APRS", "N0CALL/P", "@ALL", b"\x02" + payload(5) + payload(6)[:7]),
]
# None of these may go out.
REFUSED = [
    MESSAGES[0].datagram(damage=40),
    MESSAGES[0].datagram(damage=20),
    MESSAGES[0].datagram(kind=0b01 << 3),
    MESSAGES[0].datagram(kind=0b10 << 3),
    Message("IPv4", "AB1CD", "@ALL", b"\x04" + payload(1)).datagram(),
]


def echo():
    """Of what `generate` sends."""
    run = Run("echo", "AB1CD", "AB1CD", None)
    for n in range(30):
        run.add(n, bytes((n * 16 + j) % 256 for j in range(16)), n == 29)
    return run


def build(work, rtx):
    env = dict(os.environ, PATH=os.environ["PATH"] + ":" + os.path.expanduser("~/.cargo/bin"))
    if rtx == RTX:
        subprocess.run(["git", "submodule", "update", "--init", "--checkout", RTX],
                       cwd=ROOT, check=True)
    for what in (["-p", "hotspot"], ["-p", "m17-net", "--example", "reflector"],
                 ["-p", "m17-radio", "--example", "generate"]):
        subprocess.run(["cargo", "build", "-q", "--release", "--locked", *what],
                       cwd=ROOT, env=env, check=True)
    core, m17 = rtx / "openrtx/src/core", rtx / "openrtx/src/protocols/M17"
    # The receiver removes a carrier error with a high-pass at 19 Hz. That also bends
    # the signal, enough to lose a frame now and then. "slower" is a second receiver
    # where it does so ten times less, to see every bit. Nothing else is changed.
    filters = (core / "dsp.cpp").read_text()
    assert filters.count("164 * dcb") == 1
    (work / "slower.cpp").write_text(filters.replace("164 * dcb", "16 * dcb"))
    parts = ("Demodulator FrameDecoder FrameEncoder Golay Callsign LinkSetupFrame DSP"
             " PacketFramer PacketDeframer").split()
    for name, filters in ("openrtx", core / "dsp.cpp"), ("slower", work / "slower.cpp"):
        subprocess.run(["g++", "-std=c++17", "-O2", "-w", "-DCONFIG_M17",
                        f"-I{rtx}/openrtx/include", f"-I{rtx}/platform/targets/linux",
                        HERE / "openrtx.cpp", *(m17 / f"{part}.cpp" for part in parts),
                        filters, core / "crc.c", "-o", work / name], check=True)


def transmit(programs, work):
    """Runs the hotspot. The file it writes."""
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as probe:
        probe.bind(("127.0.0.1", 0))
        port = probe.getsockname()[1]
    # A recording takes the place of the radio: somebody calls ECHO, then silence.
    recording = work / "echo.cs16"
    subprocess.run([programs / "examples/generate", recording, "48000", "30", "AB1CD", "ECHO"],
                   check=True)
    os.truncate(recording, 100 * 48000 * 4)
    config = work / "hotspot.toml"
    config.write_text(f"""callsign = "{HOTSPOT}"
[radio]
uri = "ip:127.0.0.1"
[transmit]
enabled = true
can = {CAN}
packets = true
packet_types = [5, 2, 0, {2 ** 21 - 1}]
[reflector]
host = "127.0.0.1"
port = {port}
name = "{REFLECTOR}"
module = "A"
relay_from = ["AB1CD"]
""")
    signal_file = work / "tx.cs16"
    reflector = subprocess.Popen([programs / "examples/reflector", f"127.0.0.1:{port}", "A"],
                                 stdout=subprocess.DEVNULL)
    hotspot = subprocess.Popen(
        [programs / "hotspot", config, "--iq", recording, "cs16", "48000", "0",
         "--transmit", "--tx-iq", signal_file], stdout=open(work / "log", "w"))
    try:
        with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as talker:
            talker.connect(("127.0.0.1", port))
            time.sleep(1)
            talker.send(b"CONN" + address("AB1CD   T") + b"A")
            time.sleep(4)  # the echo
            for stream_id, over in enumerate(OVERS, 1):
                start = time.monotonic()
                for slot, datagram in over.datagrams(stream_id):
                    time.sleep(max(0, start + slot * FRAME - time.monotonic()))
                    talker.send(datagram)
                    # It has to wait for the end of the voice.
                    if over is OVERS[-1] and slot == 100:
                        talker.send(MESSAGES[0].datagram())
                talker.send(b"PONG" + address("AB1CD   T"))
                time.sleep(1.5)
            for datagram in REFUSED:
                talker.send(datagram)
            for message in MESSAGES[1:]:
                talker.send(b"PONG" + address("AB1CD   T"))
                talker.send(message.datagram())
                time.sleep(6)
        hotspot.send_signal(signal.SIGINT)
        assert hotspot.wait(10) == 0
    finally:
        hotspot.kill()
        reflector.kill()
    return signal_file


# What the receiver says of a frame that it could not read, or of noise.
NOTHING = ("frame rejected", "LSF damaged", "packet damaged", "something else", "unlocked")


def runs_start(runs):
    """When each begins, in seconds. 0.1 s of nothing is before each."""
    starts, at = [], 0.1
    for run in runs:
        starts.append(at)
        at += FRAME * (len(run.lines()) + 1) + 0.1025
    return starts


class Decoded:
    """What the firmware made of a file, put beside what should be there."""

    def __init__(self, receiver, file, runs, skip=0.0, **options):
        options = [f"{name}={value}" for name, value in {**options, "skip": skip}.items()]
        text = subprocess.run([receiver, "decode", file, *options], check=True,
                              capture_output=True, text=True).stdout
        self.carriers, self.right, self.wrong, self.packets = [], {}, [], set()
        starts = [start - skip for start in runs_start(runs)]
        for line in text.splitlines():
            time_, _, line = line.partition(" ")
            at = float(time_)
            if line.startswith("carrier"):
                self.carriers.append([float(x) for x in re.findall(r"-?[\d.]+", line)])
                continue
            i = max((i for i, s in enumerate(starts) if s <= at), default=0)
            slot = int((at - starts[i]) / FRAME) - 2
            lines = runs[i].lines()
            what, _, note = line.partition(", ")
            if what.startswith("LSF to"):
                slot = 0
            if what in NOTHING:
                continue
            if re.fullmatch("packet [0-9a-f]+", what) and runs[i].packet:
                if what == f"packet {runs[i].packet.hex()}":
                    self.packets.add(i)
                    continue
            if 0 <= slot < len(lines) and lines[slot] == what:
                bits = re.match(r"\d+", note)
                self.right[i, slot] = int(bits[0]) if bits else None
            elif not what.startswith("packet frame"):  # has no checksum of its own
                self.wrong.append((i, slot, what))


def summary(receiver, file, runs):
    """The file received at eight moments of sampling, as a radio's clock is not ours:
    its receiver takes five samples a symbol. What was ever right, and all that was
    wrong. A packet is right if OpenRTX puts it together and finds its CRC right."""
    right, wrong, bits, packets = set(), set(), {}, set()
    for delay in range(0, 16, 2):
        decoded = Decoded(receiver, file, runs, delay=delay)
        right |= decoded.right.keys()
        wrong |= set(decoded.wrong)
        packets |= decoded.packets
        for key, n in decoded.right.items():
            if n is not None:
                bits[key] = min(n, bits.get(key, n))
    return right, wrong, bits, packets


failures = 0


def check(what, good):
    global failures
    failures += not good
    print("ok  " if good else "FAIL", what)


def signal_is_right(carriers, runs):
    """Length, deviation and frequency, none of which the firmware's receiver minds.
    12 symbols follow the end marker: the tail of the pulses, and the ramp."""
    return len(carriers) == len(runs) and all(
        abs(ms - (len(run.lines()) + 1) * 40 - 2.5) < 0.1
        and abs(tone / (2400 * 2 ** 0.5) - 1) < 0.05 and abs(middle) < 50
        for (ms, tone, middle), run in zip(carriers, runs))


def kept(file, runs):
    """Every 16th sample of the over with the lost frame, and of the pause after it."""
    first = round((FRAME * (len(runs[0].lines()) + 1) + 0.1025) * RATE)
    count = round((FRAME * (len(runs[1].lines()) + 1) + 0.0025) * RATE)
    samples = array.array("I", file.read_bytes())[first:first + count + 160]
    return samples[::16].tobytes()


def limits(receiver, files, runs, flipped):
    print(f"\nFrames right in %, and how many wrong, with the signal spoiled\n"
          f"{'':18}{'hotspot':>14}{'OpenRTX itself':>20}")
    total = sum(len(run.lines()) for run in runs) - 1
    with concurrent.futures.ThreadPoolExecutor(4) as pool:
        for option, unit, values in (
                ("carrier", "Hz", (0, -1000, -500, -200, 200, 500, 1000)),
                ("clock", "ppm", (-100, -20, 20, 100)),
                ("cnr", "dB", (30, 20, 16, 14, 12, 10, 8, 6, 4))):
            for value in values:
                row = f"{option} {value} {unit}".ljust(18)
                for file in files:
                    decoded = list(pool.map(
                        lambda delay: Decoded(receiver, file, runs, delay=delay, **{option: value}),
                        range(0, 16, 2)))
                    right = sum(len(d.right.keys() - {flipped}) for d in decoded) / 8
                    wrong = sum(w[:2] != flipped for d in decoded for w in d.wrong) / 8
                    row += f"{right / total:12.1%} {wrong:5.1f}"
                print(row)


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--limits", action="store_true", help="also show where the receiver stops")
    parser.add_argument("--update", action="store_true", help=f"write {KEPT.relative_to(ROOT)}")
    parser.add_argument("--openrtx", type=pathlib.Path, default=RTX, metavar="DIR",
                        help="a copy of the firmware's source")
    args = parser.parse_args()
    target = pathlib.Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target"))
    work = target / "rx-check"
    work.mkdir(parents=True, exist_ok=True)
    build(work, args.openrtx)
    openrtx = work / "openrtx"

    voice = [echo()] + [run for over in OVERS for run in over.runs()]
    messages = [message.run() for message in MESSAGES]
    runs = voice + messages
    ours, theirs = transmit(target / "release", work), work / "openrtx.cs16"
    lines = "".join(run.recipe() for run in runs)
    subprocess.run([openrtx, "encode", theirs], input=lines, text=True, check=True)

    places = {(i, slot): line for i, run in enumerate(runs)
              for slot, line in enumerate(run.lines())}
    flipped = next((i, 1 + over.flip) for over in OVERS if over.flip
                   for i, run in enumerate(runs) if run.name == over.name)
    right, wrong, _, whole = summary(openrtx, ours, runs)
    also, also_wrong, _, _ = summary(openrtx, theirs, runs)
    missing, normal = places.keys() - right - {flipped}, places.keys() - also
    ends = {key for key, line in places.items() if line == "EOT" or key[1] == 0}
    frames = {key for key in places.keys() - ends if key[0] < len(voice)}

    print(f"{len(runs)} transmissions in {ours}")
    check("each has the right length, deviation and frequency",
          signal_is_right(Decoded(openrtx, ours, runs).carriers, runs))
    check(f"every start and end is right: {len(ends)}", ends <= right)
    check(f"voice frames right: {len(right & frames)} of {len(frames) - 1}. "
          f"The other {len(missing & frames)} OpenRTX also rejects from its own encoder",
          missing <= normal and not also_wrong)
    sizes = ", ".join(str(len(m.data)) for m in MESSAGES)
    check(f"packets put together, with the right CRC and every byte as sent: {len(whole)} of "
          f"{len(messages)}, of {sizes} bytes", len(whole) == len(messages))
    _, _, bits, _ = summary(work / "slower", ours, runs)
    exact = {key for key, n in bits.items() if n == 0}
    check(f"all 384 bits as its encoder makes them, with a slower filter: {len(exact)} of "
          f"{len(places) - 1} frames", exact == places.keys() - {flipped})
    late = Decoded(openrtx, ours, runs, skip=runs_start(runs)[len(voice) - 1] + 5)
    check("joined in the middle, it learns the callsigns from the voice frames",
          (len(voice) - 1, 0) in late.right and not late.wrong)
    if args.update and not failures:
        KEPT.write_bytes(kept(ours, runs))
    check(f"{KEPT.name} is this signal", KEPT.exists() and KEPT.read_bytes() == kept(ours, runs))

    print("\nIt notices")
    check("one bit of a payload that was changed on purpose",
          [(i, slot) for i, slot, _ in wrong] == [flipped])
    spoiled = Decoded(openrtx, ours, runs, deviation=-1)
    check("the wrong polarity: nothing is decoded", not spoiled.right and not spoiled.packets)
    spoiled = Decoded(openrtx, ours, runs, deviation=0.5)
    check(f"half the deviation, which OpenRTX does not mind ({len(spoiled.right)} right)",
          not signal_is_right(spoiled.carriers, runs))
    if args.limits:
        limits(openrtx, (ours, theirs), runs, flipped)
    sys.exit(failures > 0)


main()

"""Turn the BK4829's tone gain into FM deviation at 48 kHz.

Input: gain in curve units, as floats, 26 MHz / 512 a second.
Output: 16-bit little-endian deviation, 0.25 Hz a unit.

The chip's response is the one its README gives, measured on one radio: 42.4 Hz
a unit, inverted, a 7.9 Hz first-order high-pass, flat to 2.4 kHz, 2 dB down at
2.8 kHz and 13 dB at 3.2 kHz. Linear phase and the slope past 3.2 kHz are
assumptions.
"""

import array
import math
import sys

IN_RATE = 26e6 / 512
OUT_RATE = 48000
RESPONSE_DB = [(0, 0), (2400, 0), (2800, -2), (3200, -13), (3600, -30), (4400, -60)]
HALF_SPAN = int(0.004 * IN_RATE)  # filter length each way, input samples
FINE = 64  # filter table steps per input sample


def response(freq):
    for (f0, d0), (f1, d1) in zip(RESPONSE_DB, RESPONSE_DB[1:]):
        if freq <= f1:
            return 10 ** ((d0 + (d1 - d0) * (freq - f0) / (f1 - f0)) / 20)
    return 0.0


def filter_table():
    step = 20
    bands = [(f, response(f)) for f in range(step // 2, 4400, step)]
    table = []
    for i in range(-HALF_SPAN * FINE, HALF_SPAN * FINE + 1):
        t = i / (IN_RATE * FINE)
        window = 0.5 + 0.5 * math.cos(math.pi * i / (HALF_SPAN * FINE))
        area = sum(h * math.cos(2 * math.pi * f * t) for f, h in bands)
        table.append(window * 2 * step / IN_RATE * area)
    return table


def main():
    gain = array.array("f")
    with open(sys.argv[1], "rb") as f:
        gain.frombytes(f.read())
    decay = math.exp(-2 * math.pi * 7.9 / IN_RATE)
    slow, hz = 0.0, []
    for units in gain:
        value = -42.4 * (units - 156)
        slow = decay * slow + (1 - decay) * value
        hz.append(value - slow)

    table = filter_table()
    out = array.array("h")
    for n in range(int(len(hz) / IN_RATE * OUT_RATE)):
        at = n * IN_RATE / OUT_RATE
        first = max(0, int(at) - HALF_SPAN + 2)
        last = min(len(hz), int(at) + HALF_SPAN - 1)
        value = sum(
            hz[j] * table[round((at - j + HALF_SPAN) * FINE)] for j in range(first, last)
        )
        out.append(round(value * 4))
    if sys.byteorder == "big":
        out.byteswap()
    with open(sys.argv[2], "wb") as f:
        f.write(out.tobytes())
    print(f"{len(out)} samples, peak {max(map(abs, out)) / 4:.0f} Hz")


main()

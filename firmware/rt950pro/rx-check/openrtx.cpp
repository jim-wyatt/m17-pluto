// SPDX-FileCopyrightText: The M17 hotspot authors
// SPDX-FileCopyrightText: Copyright 2020-2026 OpenRTX Contributors
// SPDX-License-Identifier: GPL-3.0-or-later

// The M17 receiver and frame encoder of the RT-950 Pro's firmware (sp5wwp/OpenRTX,
// rt950pro-next), on a PC. check.py runs it. Nothing here comes from this project's
// signal processing or from libm17.
//
// openrtx decode FILE [NAME=VALUE]...
//     What the firmware makes of a file from `hotspot --tx-iq`. The options spoil
//     the signal first: deviation multiplies it (-1 inverts it), carrier in Hz,
//     clock in ppm, cnr in dB and 12.5 kHz. delay, in samples, moves the moments at
//     which the receiver samples; skip, in seconds, makes it come late.
// openrtx encode FILE < FRAMES
//     The same kind of file, made from the frames with the firmware's encoder.
#include <algorithm>
#include <cmath>
#include <complex>
#include <cstdio>
#include <cstring>
#include <random>
#include <string>
#include <vector>
#include "protocols/M17/DSP.hpp"
#include "protocols/M17/Decorrelator.hpp"
#include "protocols/M17/Demodulator.hpp"
#include "protocols/M17/FrameDecoder.hpp"
#include "protocols/M17/FrameEncoder.hpp"
#include "protocols/M17/Interleaver.hpp"
#include "protocols/M17/PacketDeframer.hpp"
#include "protocols/M17/PacketFramer.hpp"
#include "protocols/M17/Utils.hpp"
using namespace M17;
using Iq = std::vector<std::complex<double>>;

// --- the radio: IQ to what the firmware's demodulator reads
static const double CHANNEL = 12500; // Hz, the channel spacing in the specification
static const int RATE = 384000;      // of the files
static const int OUT_RATE = 24000;   // openrtx/include/protocols/M17/Demodulator.hpp:210
// The firmware's own FM demodulator gives this much for a radian of phase between
// two samples at that rate, positive for a rising phase: IF_SCALE in
// platform/drivers/audio/at32_adc.c:70, used in lines 233 to 238. A deviation of
// 2400 Hz is 2 pi 2400 / 24000 rad, or 5027.
static const double UNITS_PER_RADIAN = 8000;

static std::vector<int16_t> demodulate(const Iq &iq) {
    const int step = RATE / OUT_RATE, half = RATE / 1000; // 1 ms each way
    std::vector<double> lowpass;
    for (int i = -half; i <= half; i++) {
        const double x = M_PI * CHANNEL * i / RATE, w = M_PI * i / half;
        const double window = 0.42 + 0.5 * cos(w) + 0.08 * cos(2 * w);
        lowpass.push_back(CHANNEL / RATE * window * (i ? sin(x) / x : 1));
    }
    std::vector<int16_t> out;
    std::complex<double> last;
    for (size_t n = 0; n + 2 * half < iq.size(); n += step) {
        std::complex<double> z;
        for (int i = 0; i <= 2 * half; i++) z += lowpass[i] * iq[n + i];
        out.push_back((int16_t)(UNITS_PER_RADIAN * std::arg(z * std::conj(last))));
        last = z;
    }
    return out;
}

// --- the audio system of the firmware, which hands out half a buffer at a time
static std::vector<int16_t> baseband;
static size_t played, blockSize;
extern "C" {
pathId audioPath_request(enum AudioSource, enum AudioSink, enum AudioPriority) { return 0; }
enum PathStatus audioPath_getStatus(const pathId) { return PATH_OPEN; }
void audioPath_release(const pathId) {}
streamId audioStream_start(const pathId, stream_sample_t *const, const size_t n, const uint32_t rate, const uint8_t) {
    blockSize = n / 2;
    return rate == OUT_RATE ? 0 : -1;
}
void audioStream_terminate(const streamId) {}
dataBlock_t inputStream_getData(streamId) {
    dataBlock_t block = {&baseband[played], blockSize};
    played += blockSize;
    return block;
}
}

// --- what is wrong with the signal, and what it looks like without a receiver
static double option(int argc, char **argv, const char *name, double other) {
    const size_t n = strlen(name);
    for (int i = 3; i < argc; i++)
        if (!strncmp(argv[i], name, n) && argv[i][n] == '=') return atof(argv[i] + n + 1);
    return other;
}

static Iq spoil(const Iq &in, double deviation, double carrier, double ppm, double cnr) {
    Iq out;
    double phase = 0;
    std::complex<double> last;
    std::mt19937 random(1);
    std::normal_distribution<double> noise(0, sqrt(pow(10, -cnr / 10) * RATE / CHANNEL / 2));
    for (double at = 0; at + 1 < in.size(); at += 1 + ppm * 1e-6) {
        const size_t i = at;
        const auto z = in[i] + (at - i) * (in[i + 1] - in[i]);
        phase += deviation * std::arg(z * std::conj(last)) + 2 * M_PI * carrier / RATE;
        last = z;
        out.push_back(std::polar(std::abs(z), phase));
        if (cnr < 200) out.back() += std::complex<double>(noise(random), noise(random));
    }
    return out;
}

// For each time the carrier is on: from when, how long, and the 2400 Hz tone of the
// preamble in 25 ms of it. By the specification the pattern +3 +3 -3 -3 has a peak
// deviation of 2400 sqrt(2) = 3394 Hz. So has the preamble's +3 -3: it has twice as
// many pulses in the tone, 3 dB more, and the RRC filter is 3 dB down at 2400 Hz.
static void measure(const Iq &iq) {
    for (size_t i = 0, start = 0; i < iq.size(); i++) {
        if (iq[i] == 0.0) start = i + 1;
        if (iq[i] == 0.0 || (i + 1 < iq.size() && iq[i + 1] != 0.0) || i - start < RATE / 25) continue;
        const size_t from = start + RATE / 125, count = RATE / 40;
        std::complex<double> tone;
        double mean = 0;
        for (size_t k = 0; k < count; k++) {
            const double hz = std::arg(iq[from + k] * std::conj(iq[from + k - 1])) * RATE / (2 * M_PI);
            tone += hz * std::polar(2.0 / count, 2 * M_PI * 2400 * k / RATE);
            mean += hz / count;
        }
        printf("%.4f carrier for %.1f ms, preamble %.0f Hz, middle %.0f Hz\n", double(start) / RATE,
               1e3 * (i + 1 - start) / RATE, std::abs(tone), mean);
    }
}

// --- what the firmware decodes
static void hex(const uint8_t *b, size_t n) { while (n--) printf("%02x", *b++); }

static int differ(const softFrame_t &soft, const frame_t &want) {
    int n = 0;
    for (size_t i = 0; i < soft.size(); i++) n += hardBit(soft[i]) != getBit(want, i);
    return n;
}

// As FrameEncoder::encodeStreamFrame, which counts by itself and cannot start in
// the middle.
static frame_t streamFrame(LinkSetupFrame lsf, const StreamFrame &data, int count) {
    std::array<uint8_t, 34> coded;
    FrameEncoder().encodeStreamPayload(data, coded);
    lich_t lich;
    lsf.generateLichSegment(lich, count % NUM_LSF_CHUNKS);
    std::array<uint8_t, 46> body;
    std::copy(coded.begin(), coded.end(), std::copy(lich.begin(), lich.end(), body.begin()));
    interleave(body);
    decorrelate(body);
    frame_t frame;
    std::copy(body.begin(), body.end(), std::copy(STREAM_SYNC_WORD.begin(), STREAM_SYNC_WORD.end(), frame.begin()));
    return frame;
}

// The calls OpMode_M17::rxState makes (openrtx/src/rtx/OpMode_M17.cpp:179). With each
// frame: how many of its 384 bits OpenRTX's transmitter would have sent otherwise.
static void receive() {
    static Demodulator demodulator;
    static FrameDecoder decoder;
    demodulator.init();
    demodulator.startBasebandSampling();
    bool locked = false, known = false;
    int count = -1; // stream frames since the LSF, if that was received
    static uint8_t contents[M17_MAX_PACKET_DATA];
    PacketDeframer deframer;
    deframer.init(contents, sizeof contents);
    while (played + blockSize <= baseband.size()) {
        const bool ready = demodulator.update(false);
        const double at = double(played) / OUT_RATE;
        const bool lock = demodulator.isLocked();
        if (lock && !locked) {
            decoder.reset();
            deframer.reset();
            locked = true;
            known = false;
            count = -1;
        }
        if (locked && ready) {
            const softFrame_t soft = demodulator.getSoftFrame();
            const uint32_t accepted = m17StreamStats.accepted;
            const FrameType type = decoder.decodeFrame(soft);
            LinkSetupFrame lsf = decoder.getLsf();
            frame_t again;
            if (type == FrameType::LINK_SETUP) count = 0;
            if (lsf.valid() && !known) {
                known = true;
                const meta_t &meta = lsf.metadata();
                const Callsign to = lsf.getDestination(), from = lsf.getSource(), first(meta.extended_call_sign.call1),
                               second(meta.extended_call_sign.call2);
                printf("%.2f LSF to '%s' from '%s' type %04x meta '%s' '%s' ", at, (const char *)to, (const char *)from,
                       lsf.getType().value, (const char *)first, (const char *)second);
                hex(lsf.getData() + 26, 2);
                if (type == FrameType::LINK_SETUP) {
                    FrameEncoder().encodeLsf(lsf, again);
                    printf(", %d bits differ\n", differ(soft, again));
                } else {
                    printf(", from the stream frames\n");
                }
            } else if (type == FrameType::LINK_SETUP) {
                printf("%.2f LSF damaged\n", at);
            }
            if (type == FrameType::STREAM) {
                StreamFrame frame = decoder.getStreamFrame();
                if (m17StreamStats.accepted == accepted) {
                    printf("%.2f frame rejected\n", at);
                } else {
                    printf("%.2f frame %04x ", at, frame.getFrameNumber());
                    hex(frame.data(), 16);
                    if (known && count >= 0) printf(", %d bits differ", differ(soft, streamFrame(lsf, frame, count)));
                    printf("\n");
                }
                if (count >= 0) count++;
            } else if (type == FrameType::PACKET) {
                const PacketFrame &frame = decoder.getPacketFrame();
                FrameEncoder().encodePacketFrame(frame, again);
                printf("%.2f packet frame %s %d ", at, frame.isEof() ? "last" : "number", frame.getCounter());
                hex(frame.data(), PacketFrame::DATA_SIZE);
                printf(", %d bits differ\n", differ(soft, again));
                // Only the whole packet has a checksum.
                const DeframerResult result = deframer.pushFrame(frame);
                if (result == DeframerResult::COMPLETE) {
                    printf("%.2f packet ", at);
                    hex(deframer.data(), deframer.length());
                    printf("\n");
                } else if (result != DeframerResult::IN_PROGRESS) {
                    printf("%.2f packet damaged\n", at);
                }
            } else if (type == FrameType::EOT) {
                FrameEncoder().encodeEotFrame(again);
                printf("%.2f EOT, %d bits differ\n", at, differ(soft, again));
            } else if (type != FrameType::LINK_SETUP) {
                printf("%.2f something else, type %d\n", at, (int)type);
            }
        }
        if (locked && !lock) printf("%.2f unlocked\n", at);
        locked = lock;
    }
}

// --- the same frames from the firmware's encoder, at the deviation of the specification
static void encode(FILE *out) {
    double sum = 0, phase = 0, last = 0;
    for (float tap : rrc_taps_48k) sum += tap;
    auto symbol = [&](int8_t s) {
        for (int i = 0; i < 10; i++) {
            const double hz = 800 * 10 / sum * rrc_48k(i ? 0.0f : s);
            for (int k = 1; k <= RATE / 48000; k++) {
                phase += 2 * M_PI * (last + (hz - last) * k * 48000 / RATE) / RATE;
                const int16_t iq[2] = {(int16_t)lrint(32767 * cos(phase)), (int16_t)lrint(32767 * sin(phase))};
                fwrite(iq, 2, 2, out);
            }
            last = hz;
        }
    };
    auto send = [&](const frame_t &frame) {
        for (uint8_t byte : frame)
            for (int8_t s : byteToSymbols(byte)) symbol(s);
    };
    // Lines of: LSF and its first 28 bytes, frame number and payload, packet and its
    // type and contents, or EOT.
    char what[8], data[2 * M17_MAX_PACKET_DATA + 1];
    unsigned number;
    int count = 0;
    LinkSetupFrame lsf;
    frame_t frame;
    auto bytes = [&](uint8_t *to, int n) { for (int i = 0; i < n; i++) sscanf(data + 2 * i, "%2hhx", to + i); };
    while (scanf("%7s", what) == 1) {
        if (!strcmp(what, "LSF") && scanf("%1650s", data) == 1) {
            frame.fill(0x77); // 40 ms of +3 -3. The firmware sends four of these.
            send(frame);
            bytes(const_cast<uint8_t *>(lsf.getData()), 28);
            FrameEncoder().encodeLsf(lsf, frame);
            send(frame);
            count = 0;
        } else if (!strcmp(what, "frame") && scanf("%x %1650s", &number, data) == 2) {
            StreamFrame stream;
            stream.setFrameNumber(number);
            if (number & 0x8000) stream.lastFrame();
            bytes(stream.data(), 16);
            send(streamFrame(lsf, stream, count++));
        } else if (!strcmp(what, "packet") && scanf("%1650s", data) == 1) {
            uint8_t contents[M17_MAX_PACKET_DATA];
            bytes(contents, strlen(data) / 2);
            PacketFramer framer;
            PacketFrame packet;
            bool last = !framer.init(contents, strlen(data) / 2);
            while (!last) {
                last = framer.nextFrame(packet);
                FrameEncoder().encodePacketFrame(packet, frame);
                send(frame);
            }
        } else {
            FrameEncoder().encodeEotFrame(frame);
            send(frame);
            for (int i = 0; i < 12; i++) symbol(0);
            const std::vector<char> pause(RATE / 10 * 4);
            fwrite(pause.data(), 1, pause.size(), out);
        }
    }
}

int main(int argc, char **argv) {
    const bool encoding = argc == 3 && !strcmp(argv[1], "encode");
    FILE *f = argc < 3 ? nullptr : fopen(argv[2], encoding ? "wb" : "rb");
    if (!f) return fprintf(stderr, "usage: openrtx decode|encode FILE [NAME=VALUE]...\n"), 1;
    if (encoding) return encode(f), fclose(f);
    auto given = [&](const char *name, double other) { return option(argc, argv, name, other); };
    fseek(f, 4 * lrint(RATE * given("skip", 0)), SEEK_SET);
    // The receiver is on before and after: 100 ms, as between two transmissions.
    Iq iq(RATE / 10 + (int)given("delay", 0));
    int16_t s[2];
    while (fread(s, 2, 2, f) == 2) iq.push_back({s[0] / 32768.0, s[1] / 32768.0});
    fclose(f);
    iq.insert(iq.end(), RATE / 10, 0);
    iq = spoil(iq, given("deviation", 1), given("carrier", 0), given("clock", 0), given("cnr", 999));
    if (given("cnr", 999) > 200) measure(iq);
    baseband = demodulate(iq);
    receive();
}

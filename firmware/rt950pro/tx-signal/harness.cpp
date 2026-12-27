// Runs the RT-950 Pro's own M17 transmit code (sp5wwp/OpenRTX, rt950pro-next)
// on a PC. The firmware's bus words are decoded as the BK4829 would read them.
// Output: the tone gain in curve units at each read of the chip, 26 MHz / 512
// a second, as native floats.
#include "platform/drivers/baseband/BK4829_tone.cpp"
#include <cstdio>
#include "core/audio_stream.h"
#include "core/audio_path.h"
#include "protocols/M17/FrameEncoder.hpp"
#include "protocols/M17/LinkSetupFrame.hpp"
#include "protocols/M17/Modulator.hpp"
using namespace M17;
uint32_t dmaStatus;
static FILE *out;
extern "C" {
int bk4829_set_freq(const BK4829 *, uint32_t) { return 0; }
uint16_t bk4829_read_reg(const BK4829 *, bk4829_reg_t) { return 0; }
void bk4829_write_reg(const BK4829 *, bk4829_reg_t, uint16_t) {}
void bk4829_rtx_off(const BK4829 *) {}
}
static streamCtx ctx;
extern "C" {
pathId audioPath_request(enum AudioSource, enum AudioSink, enum AudioPriority) { return 0; }
enum PathStatus audioPath_getStatus(const pathId) { return PATH_OPEN; }
void audioPath_release(const pathId) {}
streamId audioStream_start(const pathId, stream_sample_t *const b, const size_t n, const uint32_t r, const uint8_t) {
    ctx = {}; ctx.buffer = b; ctx.bufSize = n; ctx.bufMode = BUF_CIRC_DOUBLE; ctx.sampleRate = r;
    return bk4829_tone_audio_driver.start(0, nullptr, &ctx);
}
void audioStream_stop(const streamId) { bk4829_tone_audio_driver.stop(&ctx); }
void audioStream_terminate(const streamId) { bk4829_tone_audio_driver.terminate(&ctx); }
stream_sample_t *outputStream_getIdleBuffer(const streamId) { stream_sample_t *b; bk4829_tone_audio_driver.data(&ctx, &b); return b; }
bool outputStream_sync(const streamId, const bool d) { return bk4829_tone_audio_driver.sync(&ctx, d) == 0; }
}
// --- the chip's side of the bus
static bool sck, sda, scn = true; static uint32_t shift; static int bits, bad, writes;
static float level = UNITS_ZERO; static int64_t slotTick, readTick; static int half;
void playHalf() {
    for (size_t i = 0; i < HALF_SLOTS; i++, slotTick += SLOT_TICKS) {
        for (; readTick <= slotTick; readTick += READ_TICKS) fwrite(&level, 4, 1, out);
        const uint32_t w = tone.bus[half * HALF_SLOTS + i];
        auto pin = [&](int p, bool &v) { if (w & BIT(p)) v = true; else if (w & BIT(p + 16)) v = false; };
        const bool oldSck = sck, oldScn = scn;
        pin(BK_SCK, sck); pin(BK_SDA, sda); pin(tone.chip->scn.pin, scn);
        if (oldScn && !scn) { bits = 0; shift = 0; }
        if (!scn && !oldSck && sck) { shift = shift << 1 | sda; bits++; }
        if (!oldScn && scn) {
            if (bits != 24 || (shift >> 16) != 0x70) bad++; else { writes++; level = gainUnits((shift >> 8) & 0x7F); }
        }
    }
    dmaStatus |= half ? DMA_C4_FDT : DMA_C4_HDT;
    half ^= 1;
    bk4829Tone_isr();
}
int main(int argc, char **argv) {
    out = fopen(argv[1], "wb"); const int frames = argc > 2 ? atoi(argv[2]) : 20;
    static BK4829 chip = {}; const_cast<uint8_t &>(chip.scn.pin) = 15; // UHF chip select
    if (bk4829Tone_keyUp(&chip, 441150000)) return 1;
    LinkSetupFrame lsf; lsf.clear();
    lsf.setSource(Callsign("N0CALL")); lsf.setDestination(Callsign("@ALL"));
    streamType_t type; type.value = 0; type.fields.dataMode = DATAMODE_STREAM; type.fields.dataType = DATATYPE_VOICE; lsf.setType(type);
    // The calls OpMode_M17::txState makes
    FrameEncoder enc; Modulator mod; mod.init(); mod.invertPhase(false);
    if (!mod.start()) return 2;
    mod.sendPreamble();
    frame_t f; enc.encodeLsf(lsf, f); mod.sendFrame(f);
    for (int i = 0; i < frames; i++) {
        payload_t p; for (size_t j = 0; j < p.size(); j++) p[j] = (uint8_t)(16 * i + j);
        enc.encodeStreamFrame(p, f, i == frames - 1); mod.sendFrame(f);
    }
    enc.encodeEotFrame(f); mod.sendFrame(f); mod.stop();
    for (int i = 0; i < 200; i++) playHalf(); // the rest, then the bare carrier
    printf("gain writes %d, malformed %d\n", writes, bad); fclose(out);
}

#pragma once
#include <stdint.h>
extern uint32_t dmaStatus;
static inline void sys_write32(uint32_t v, uintptr_t a) { if (a == 0x40020404) dmaStatus &= ~v; }
static inline uint32_t sys_read32(uintptr_t a) { return a == 0x40020400 ? dmaStatus : 0; }
static inline void sys_set_bits(uintptr_t, uint32_t) {}

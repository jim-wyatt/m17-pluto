#pragma once
#include <stdint.h>
#include <stddef.h>
#define CONFIG_SYS_CLOCK_HW_CYCLES_PER_SEC 120000000
#define ARRAY_SIZE(a) (sizeof(a) / sizeof((a)[0]))
#define K_MSEC(x) (x)
struct k_sem { int count; };
void playHalf();
static inline void k_sem_init(struct k_sem *s, unsigned c, unsigned) { s->count = c; }
static inline void k_sem_give(struct k_sem *s) { s->count = 1; }
// Waiting is what lets the DMA run
static inline int k_sem_take(struct k_sem *s, int) { while (!s->count) playHalf(); s->count = 0; return 0; }
static inline void k_busy_wait(uint32_t) {}
static inline unsigned irq_lock() { return 0; }
static inline void irq_unlock(unsigned) {}

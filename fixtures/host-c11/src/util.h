#ifndef UTIL_H
#define UTIL_H

#include <stdint.h>

/* Clamp a value into [lo, hi]. */
int32_t clamp_i32(int32_t v, int32_t lo, int32_t hi);

#endif

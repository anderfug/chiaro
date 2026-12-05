/* "util/strutil.h" only resolves with -Isrc from the Makefile. */
#include "core/thing.h"
#include "util/strutil.h"

int thing_count(const char *csv) {
    return (int)count_char(csv, ',') + 1;
}

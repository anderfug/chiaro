#include <stdio.h>
#include "core/thing.h"
#include "missing/config.h" // deliberately missing header -> include error

int main(void) {
    printf("%d\n", thing_count("a,b,c"));
    return 0;
}

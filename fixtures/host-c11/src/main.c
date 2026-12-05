#include <stdio.h>
#include <stdbool.h>
#include "util.h"
#include "nope.h" // deliberately missing header -> include error

#define LED_PIN 25

static const char *greeting = "hello, pico";

int main(void) {
    bool on = true;
    for (int i = 0; i < 3; i++) {
        printf("%s %d %c\n", greeting, clamp_i32(i * 10, 0, 15), 'x');
        on = !on;
    }
    return 0;
}

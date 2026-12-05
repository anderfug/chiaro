# Simple Makefile project (no CMake): sources in src/ and src/*/.
SRC := $(wildcard src/*.c) $(wildcard src/*/*.c)
OBJ := $(patsubst src/%.c,obj/%.o,$(SRC))

CFLAGS = -std=c99 -Wall -Wextra -D_POSIX_C_SOURCE=200809L

app: $(OBJ)
	$(CC) $(CFLAGS) -o $@ $^

obj/%.o: src/%.c
	@mkdir -p $(dir $@)
	$(CC) $(CFLAGS) -Isrc -c $< -o $@

clean:
	rm -rf obj app

.PHONY: clean

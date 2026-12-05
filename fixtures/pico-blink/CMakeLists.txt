cmake_minimum_required(VERSION 3.13)

# Requires PICO_SDK_PATH to point at a pico-sdk checkout.
include($ENV{PICO_SDK_PATH}/external/pico_sdk_import.cmake)

project(pico_blink C CXX ASM)

set(CMAKE_C_STANDARD 11)
set(CMAKE_CXX_STANDARD 17)
set(CMAKE_EXPORT_COMPILE_COMMANDS ON)

pico_sdk_init()

add_executable(blink main.c)
target_link_libraries(blink pico_stdlib)
pico_add_extra_outputs(blink)

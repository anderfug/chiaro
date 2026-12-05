cmake_minimum_required(VERSION 3.13)
project(host_c11 C)

set(CMAKE_C_STANDARD 11)
set(CMAKE_C_STANDARD_REQUIRED ON)
set(CMAKE_EXPORT_COMPILE_COMMANDS ON)

add_executable(host_c11 src/main.c src/util.c)
target_include_directories(host_c11 PRIVATE src)

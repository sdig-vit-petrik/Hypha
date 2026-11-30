# Cross toolchain for Linux aarch64 on an x86_64 host. Use it with
#   rustup target add aarch64-unknown-linux-gnu
#   apt install g++-aarch64-linux-gnu
#   cmake -S . -B build-aarch64 -DCMAKE_BUILD_TYPE=Release \
#     -DCMAKE_TOOLCHAIN_FILE=cmake/toolchain-aarch64-linux.cmake -DHYPHA_BUILD_TESTS=OFF
# Set HYPHA_AARCH64_SYSROOT to a target sysroot when the compiler needs one.
set(CMAKE_SYSTEM_NAME Linux)
set(CMAKE_SYSTEM_PROCESSOR aarch64)
set(CMAKE_C_COMPILER aarch64-linux-gnu-gcc)
set(CMAKE_CXX_COMPILER aarch64-linux-gnu-g++)
if(DEFINED ENV{HYPHA_AARCH64_SYSROOT})
  set(CMAKE_SYSROOT "$ENV{HYPHA_AARCH64_SYSROOT}")
endif()
set(CMAKE_FIND_ROOT_PATH_MODE_PROGRAM NEVER)
set(CMAKE_FIND_ROOT_PATH_MODE_LIBRARY ONLY)
set(CMAKE_FIND_ROOT_PATH_MODE_INCLUDE ONLY)

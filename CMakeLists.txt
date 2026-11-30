cmake_minimum_required(VERSION 3.20)
project(hypha_workspace VERSION 0.3.0 LANGUAGES CXX)

# An installed binary finds libhypha_ffi beside it. The build tree uses the
# directories of the linked libraries, which CMake adds by itself.
if(APPLE)
  set(CMAKE_INSTALL_RPATH "@loader_path/../lib")
else()
  set(CMAKE_INSTALL_RPATH "$ORIGIN/../lib")
endif()

get_property(HYPHA_MULTI_CONFIG GLOBAL PROPERTY GENERATOR_IS_MULTI_CONFIG)
if(NOT HYPHA_MULTI_CONFIG AND NOT CMAKE_BUILD_TYPE)
  message(FATAL_ERROR
    "CMAKE_BUILD_TYPE is empty. Configure with -DCMAKE_BUILD_TYPE=Release or Debug.")
endif()

# A native build uses the host's cargo target. A cross build supports Linux on aarch64 only:
# cargo gets --target and the C++ toolchain as its linker, and the message generator is built
# for the host, because it runs during this build. Pass a toolchain file with
# CMAKE_SYSTEM_NAME=Linux and CMAKE_SYSTEM_PROCESSOR=aarch64 (cmake/toolchain-aarch64-linux.cmake).
if(DEFINED ENV{CARGO_BUILD_TARGET})
  message(FATAL_ERROR
    "CARGO_BUILD_TARGET is set in the environment. It moves cargo's output to a "
    "directory this project does not look in. The build passes --target itself.")
endif()
set(HYPHA_CARGO_TARGET_FLAGS "")
set(HYPHA_CARGO_TARGET_SUBDIR "")
set(HYPHA_CARGO_CROSS_ENV "")
if(CMAKE_CROSSCOMPILING)
  if(NOT CMAKE_SYSTEM_NAME STREQUAL "Linux"
     OR NOT CMAKE_SYSTEM_PROCESSOR MATCHES "^(aarch64|arm64)$")
    message(FATAL_ERROR
      "hypha cross-compiles to Linux aarch64 only; got ${CMAKE_SYSTEM_NAME} "
      "${CMAKE_SYSTEM_PROCESSOR}. Other targets build natively.")
  endif()
  set(HYPHA_CARGO_TRIPLE aarch64-unknown-linux-gnu)
  set(HYPHA_CARGO_TARGET_FLAGS --target ${HYPHA_CARGO_TRIPLE})
  set(HYPHA_CARGO_TARGET_SUBDIR "${HYPHA_CARGO_TRIPLE}/")
  # The C++ compiler of the toolchain links the Rust artifacts for the target.
  set(HYPHA_CARGO_CROSS_ENV
      "CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=${CMAKE_CXX_COMPILER}"
      "CXX_aarch64_unknown_linux_gnu=${CMAKE_CXX_COMPILER}")
endif()

# Where cargo writes its output: the one place every CMake file takes it from, and the
# directory the cargo call is given with --target-dir, so the path CMake looks in and the
# one cargo writes to cannot differ (CARGO_TARGET_DIR, a build.target-dir of a cargo
# config). The environment's CARGO_TARGET_DIR when set, else <source>/target.
if(DEFINED ENV{CARGO_TARGET_DIR} AND NOT "$ENV{CARGO_TARGET_DIR}" STREQUAL "")
  set(HYPHA_CARGO_TARGET_DIR "$ENV{CARGO_TARGET_DIR}")
  if(NOT IS_ABSOLUTE "${HYPHA_CARGO_TARGET_DIR}")
    message(FATAL_ERROR
      "CARGO_TARGET_DIR is the relative path '${HYPHA_CARGO_TARGET_DIR}'. Cargo would "
      "resolve it against the directory of each call; give an absolute path.")
  endif()
else()
  set(HYPHA_CARGO_TARGET_DIR "${CMAKE_CURRENT_SOURCE_DIR}/target")
endif()
cmake_path(NORMAL_PATH HYPHA_CARGO_TARGET_DIR)

option(HYPHA_BUILD_TESTS "Build tests" ON)
option(HYPHA_BUILD_APPS "Build and install the command line tools" ON)
option(HYPHA_BUILD_EXAMPLES "Build and install the C++ examples" ON)
option(HYPHA_BUILD_TESTING_MCAP
  "Build and install hypha::testing_mcap: the MCAP replay of the C++ testing component" ON)

# Strict diagnostics for hypha's own C++ targets. A parent project that adds
# hypha with FetchContent or add_subdirectory keeps its own warning policy.
if(CMAKE_SOURCE_DIR STREQUAL CMAKE_CURRENT_SOURCE_DIR)
  add_library(hypha_strict_warnings INTERFACE)
  target_compile_options(hypha_strict_warnings INTERFACE
    -Wall
    -Wextra
    -Wshadow
    -Wnon-virtual-dtor
    -Wold-style-cast
    -Wcast-align
    -Wunused
    -Woverloaded-virtual
    -Wdouble-promotion
    -Wformat=2
    -Werror
  )
endif()

set(GTEST_USE_STATIC_LIBS ON)

enable_testing()

# Everything cargo builds, in one call (crates/hypha_ffi).
set(HYPHA_CARGO_PACKAGE_FLAGS -p hypha_ffi)
if(NOT CMAKE_CROSSCOMPILING)
  list(APPEND HYPHA_CARGO_PACKAGE_FLAGS -p hypha_msggen)
endif()
if(HYPHA_BUILD_APPS)
  list(APPEND HYPHA_CARGO_PACKAGE_FLAGS -p hypha_tools -p hypha_ros_bridge)
endif()
if(HYPHA_BUILD_TESTING_MCAP)
  list(APPEND HYPHA_CARGO_PACKAGE_FLAGS -p hypha_testing_mcap)
endif()

add_subdirectory(crates/hypha_ffi)
add_subdirectory(crates/hypha_msggen)
add_subdirectory(crates/hypha_msgs)

add_subdirectory(crates/hypha-cxx)

if(HYPHA_BUILD_APPS)
  add_subdirectory(apps)
endif()

if(HYPHA_BUILD_EXAMPLES)
  add_subdirectory(examples)
endif()

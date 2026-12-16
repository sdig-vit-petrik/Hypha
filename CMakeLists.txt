cmake_minimum_required(VERSION 3.20)
project(hypha_workspace VERSION 0.4.0 LANGUAGES CXX)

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

set(HYPHA_RUST_TARGET "" CACHE STRING
  "Rust target triple cargo builds for, e.g. aarch64-unknown-linux-gnu. Empty builds for the host.")

# cargo builds for the host it runs on unless HYPHA_RUST_TARGET names the target.
if(CMAKE_CROSSCOMPILING AND NOT HYPHA_RUST_TARGET)
  message(FATAL_ERROR
    "Cross-compiling needs HYPHA_RUST_TARGET, the Rust triple of the target, "
    "e.g. aarch64-unknown-linux-gnu.")
endif()
if(DEFINED ENV{CARGO_BUILD_TARGET})
  message(FATAL_ERROR
    "CARGO_BUILD_TARGET is set in the environment. It moves cargo's output to a "
    "directory this project does not look in.")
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

# A cross build goes to a subdirectory named after the target triple.
set(HYPHA_CARGO_ARTIFACT_DIR "${HYPHA_CARGO_TARGET_DIR}")
set(HYPHA_CARGO_TARGET_FLAGS "")
if(HYPHA_RUST_TARGET)
  set(HYPHA_CARGO_ARTIFACT_DIR "${HYPHA_CARGO_TARGET_DIR}/${HYPHA_RUST_TARGET}")
  set(HYPHA_CARGO_TARGET_FLAGS --target "${HYPHA_RUST_TARGET}")
endif()

option(HYPHA_VEHICLE
  "Build the vehicle safety kernel without replay, testing or graph discovery" OFF)
option(HYPHA_BUILD_TESTS "Build tests" ON)
option(HYPHA_BUILD_APPS "Build and install the command line tools" ON)
option(HYPHA_BUILD_EXAMPLES "Build and install the C++ examples" ON)
option(HYPHA_CXX_TRIAL
  "Trial of #936: bridge one slice of the node runtime with the cxx crate, beside the C ABI" OFF)
option(HYPHA_BUILD_TESTING_MCAP
  "Build and install hypha::testing_mcap: the MCAP replay of the C++ testing component" ON)

if(HYPHA_CXX_TRIAL AND HYPHA_VEHICLE)
  message(FATAL_ERROR "HYPHA_CXX_TRIAL is not part of the vehicle build")
endif()

if(HYPHA_VEHICLE)
  set(HYPHA_BUILD_TESTS OFF)
  set(HYPHA_BUILD_APPS OFF)
  set(HYPHA_BUILD_EXAMPLES OFF)
  set(HYPHA_BUILD_TESTING_MCAP OFF)
endif()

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

# Everything cargo builds, in one call (crates/hypha_ffi). A cross build or vehicle build
# compiles the generator hypha_msggen separately (crates/hypha_msggen), because the vehicle
# build passes --no-default-features to hypha_ffi alone.
set(HYPHA_CARGO_PACKAGE_FLAGS -p hypha_ffi)
set(HYPHA_FFI_CARGO_FEATURE_FLAGS "")
if(HYPHA_VEHICLE)
  set(HYPHA_FFI_CARGO_FEATURE_FLAGS --no-default-features)
elseif(NOT HYPHA_RUST_TARGET)
  list(APPEND HYPHA_CARGO_PACKAGE_FLAGS -p hypha_msggen)
endif()
if(HYPHA_CXX_TRIAL)
  list(APPEND HYPHA_FFI_CARGO_FEATURE_FLAGS --features hypha_ffi/cxx-trial)
endif()
if(HYPHA_BUILD_APPS)
  list(APPEND HYPHA_CARGO_PACKAGE_FLAGS -p hypha_tools -p hypha_ros_bridge -p hypha_gateway)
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

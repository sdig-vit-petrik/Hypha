# Builds the hypha_msggen CLI and exposes hypha_generate_messages(), the
# CMake-time message-generation step.
#
# The function itself lives in cmake/hyphaMessages.cmake, which hypha-cxx also
# installs beside hyphaConfig.cmake.

cmake_minimum_required(VERSION 3.16)

find_program(CARGO_EXECUTABLE cargo)
if(NOT CARGO_EXECUTABLE)
  message(STATUS "cargo not found; hypha_generate_messages() is not available")
  return()
endif()

# Cargo's debug profile only for a Debug build: RelWithDebInfo is still optimised.
if(CMAKE_BUILD_TYPE STREQUAL "Debug")
  set(HYPHA_MSGGEN_PROFILE_FLAG "")
  set(HYPHA_MSGGEN_PROFILE_DIR debug)
else()
  set(HYPHA_MSGGEN_PROFILE_FLAG --release)
  set(HYPHA_MSGGEN_PROFILE_DIR release)
endif()

set(HYPHA_MSGGEN_BIN
    "${HYPHA_CARGO_TARGET_DIR}/${HYPHA_MSGGEN_PROFILE_DIR}/hypha_msggen"
    CACHE INTERNAL "Path to the built hypha_msggen binary")

# The binary is a byproduct, so a generation rule may depend on the file: headers are
# regenerated when the generator changes, not only when a .msg file does.
add_custom_target(hypha_msggen_cargo
  COMMAND "${CMAKE_COMMAND}" -E true
  BYPRODUCTS "${HYPHA_MSGGEN_BIN}"
  VERBATIM)
add_dependencies(hypha_msggen_cargo hypha_ffi_cargo)
if(HYPHA_RUST_TARGET OR HYPHA_VEHICLE)
  # The generator runs on the build machine, so it is built for the host, not the target
  # (and separately from a --no-default-features vehicle build of hypha_ffi).
  # Its path is the same host path as above; no BYPRODUCTS here, to avoid declaring it twice.
  # The compiler flags and the standard-library build of the environment are the target's
  # (scripts/sanitize.sh sets a sanitizer there), so this build drops them.
  add_custom_target(hypha_msggen_host_cargo
    COMMAND "${CMAKE_COMMAND}" -E env --unset=RUSTFLAGS --unset=CARGO_ENCODED_RUSTFLAGS
            --unset=CARGO_UNSTABLE_BUILD_STD
            ${CARGO_EXECUTABLE} build -p hypha_msggen ${HYPHA_MSGGEN_PROFILE_FLAG} --locked
            --target-dir "${HYPHA_CARGO_TARGET_DIR}"
    WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}/../.."
    COMMENT "Building hypha_msggen for the build machine"
    VERBATIM)
  add_dependencies(hypha_msggen_cargo hypha_msggen_host_cargo)
endif()

# crates/hypha-cxx installs this binary.

# The two things hyphaMessages.cmake resolves differently in a source tree than
# from an installed prefix. hyphaConfig.cmake sets the same two names there.
add_executable(hypha::msggen IMPORTED GLOBAL)
set_target_properties(hypha::msggen PROPERTIES IMPORTED_LOCATION "${HYPHA_MSGGEN_BIN}")

set(HYPHA_STANDARD_MSG_DIR "${CMAKE_CURRENT_SOURCE_DIR}/../hypha_msgs/msg"
    CACHE INTERNAL "hypha's canonical .msg definitions")

include("${CMAKE_CURRENT_SOURCE_DIR}/cmake/hyphaMessages.cmake")

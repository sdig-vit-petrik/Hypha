# A starter custom gateway node over hypha::gateway (docs/gateway.md): combines built-in
# udpBridge() with a user-defined Bridge ("demo_bus") in one process.
#
# Self-contained: builds inside the hypha tree, and equally well on its own against an
# installed SDK. It links the gateway's static library and no C++ SDK.
#
#   cmake -S . -B build -DCMAKE_PREFIX_PATH=/path/to/hypha && cmake --build build

cmake_minimum_required(VERSION 3.20)
project(hypha_gateway_example VERSION 0.5.0 LANGUAGES CXX)

include(GNUInstallDirs)

if(NOT TARGET hypha::gateway)
  find_package(hypha CONFIG REQUIRED)
endif()

add_executable(hypha_custom_gateway src/custom_gateway.cpp)
target_include_directories(hypha_custom_gateway PRIVATE inc)
target_link_libraries(hypha_custom_gateway PRIVATE hypha::gateway)
target_compile_features(hypha_custom_gateway PRIVATE cxx_std_23)
target_compile_options(hypha_custom_gateway PRIVATE -Wall -Wextra -Wpedantic)

install(TARGETS hypha_custom_gateway RUNTIME DESTINATION "${CMAKE_INSTALL_BINDIR}")

set(GATEWAY_EXAMPLE_TESTS ON)
if(DEFINED HYPHA_BUILD_TESTS AND NOT HYPHA_BUILD_TESTS)
  set(GATEWAY_EXAMPLE_TESTS OFF)
endif()
if(GATEWAY_EXAMPLE_TESTS)
  enable_testing()
  # The exit code of the gateway for each start that ends at once (test/exit_codes.cmake).
  hypha_add_test(gateway_custom_bridge_test
    COMMAND "${CMAKE_COMMAND}"
      "-DGATEWAY=$<TARGET_FILE:hypha_custom_gateway>"
      "-DCONFIG_DIR=${CMAKE_CURRENT_SOURCE_DIR}"
      -P "${CMAKE_CURRENT_SOURCE_DIR}/test/exit_codes.cmake")
  set_tests_properties(gateway_custom_bridge_test PROPERTIES TIMEOUT 120)
endif()

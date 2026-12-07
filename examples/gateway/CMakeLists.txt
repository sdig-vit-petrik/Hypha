# A starter custom gateway node over hypha::gateway (docs/gateway.md): combines built-in
# udpBridge() with a user-defined Bridge ("demo_bus") in one process.
#
# Self-contained: builds inside the hypha tree, and equally well on its own against an
# installed SDK.
#
#   cmake -S . -B build -DCMAKE_PREFIX_PATH=/path/to/hypha && cmake --build build

cmake_minimum_required(VERSION 3.20)
project(hypha_gateway_example VERSION 0.3.0 LANGUAGES CXX)

include(GNUInstallDirs)

if(NOT TARGET hypha::gateway)
  find_package(hypha CONFIG REQUIRED)
endif()

add_executable(hypha_custom_gateway src/custom_gateway.cpp)
target_include_directories(hypha_custom_gateway PRIVATE inc)
target_link_libraries(hypha_custom_gateway PRIVATE hypha::gateway)
target_compile_features(hypha_custom_gateway PRIVATE cxx_std_23)
target_compile_options(hypha_custom_gateway PRIVATE -Wall -Wextra -Wpedantic)

if(TARGET hypha::ffi)
  get_target_property(HYPHA_FFI_LIBRARY hypha::ffi IMPORTED_LOCATION)
  if(HYPHA_FFI_LIBRARY)
    get_filename_component(HYPHA_FFI_LIBRARY_DIR "${HYPHA_FFI_LIBRARY}" DIRECTORY)
    set_target_properties(hypha_custom_gateway PROPERTIES
      INSTALL_RPATH "${HYPHA_FFI_LIBRARY_DIR}")
  endif()
endif()

install(TARGETS hypha_custom_gateway RUNTIME DESTINATION "${CMAKE_INSTALL_BINDIR}")

set(GATEWAY_EXAMPLE_TESTS ON)
if(DEFINED HYPHA_BUILD_TESTS AND NOT HYPHA_BUILD_TESTS)
  set(GATEWAY_EXAMPLE_TESTS OFF)
endif()
if(GATEWAY_EXAMPLE_TESTS)
  find_package(GTest QUIET)
endif()
if(GATEWAY_EXAMPLE_TESTS AND TARGET GTest::gtest_main)
  enable_testing()
  add_executable(gateway_custom_bridge_test test/test_custom_gateway.cpp)
  target_include_directories(gateway_custom_bridge_test PRIVATE inc)
  target_link_libraries(gateway_custom_bridge_test PRIVATE hypha::gateway GTest::gtest_main)
  target_compile_features(gateway_custom_bridge_test PRIVATE cxx_std_23)
  target_compile_options(gateway_custom_bridge_test PRIVATE -Wall -Wextra -Wpedantic)
  target_compile_definitions(gateway_custom_bridge_test PRIVATE
    GATEWAY_EXAMPLE_CONFIG="${CMAKE_CURRENT_SOURCE_DIR}/custom.toml")
  hypha_add_test(gateway_custom_bridge_test)
  set_tests_properties(gateway_custom_bridge_test PROPERTIES LABELS "needs-iceoryx2" TIMEOUT 120)
endif()

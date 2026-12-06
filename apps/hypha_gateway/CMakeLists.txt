# The fieldbus gateway: bus_udp_bridge, bus_trdp_bridge and bus_can_bridge, C++ over the
# SDK (docs/gateway.md). The TRDP and CANopen bridges need an adapter outside this
# repository: a CMake target that implements trdp_driver.h or can_driver.h.

set(HYPHA_GATEWAY_TRDP_ADAPTER "" CACHE STRING
  "The CMake target that implements hypha_gateway/trdp_driver.h; empty skips bus_trdp_bridge")
set(HYPHA_GATEWAY_CANOPEN_ADAPTER "" CACHE STRING
  "The CMake target that implements hypha_gateway/can_driver.h; empty skips bus_can_bridge")
option(HYPHA_GATEWAY_SANITIZE "Build test_hypha_gateway with ASan and UBSan" ON)

set(HYPHA_GATEWAY_SOURCES
  src/bridge.cpp
  src/can.cpp
  src/endpoint_manager.cpp
  src/trdp.cpp
  src/udp.cpp)

add_library(hypha_gateway STATIC ${HYPHA_GATEWAY_SOURCES})
target_include_directories(hypha_gateway PUBLIC "${CMAKE_CURRENT_SOURCE_DIR}/include")
target_link_libraries(hypha_gateway PUBLIC hypha::sdk PRIVATE hypha_strict_warnings)

add_executable(bus_udp_bridge src/bus_udp_bridge.cpp)
target_link_libraries(bus_udp_bridge PRIVATE hypha_gateway hypha_strict_warnings)
set(HYPHA_GATEWAY_BINARIES bus_udp_bridge)

foreach(bridge IN ITEMS trdp can)
  if(bridge STREQUAL "trdp")
    set(adapter "${HYPHA_GATEWAY_TRDP_ADAPTER}")
    set(option HYPHA_GATEWAY_TRDP_ADAPTER)
  else()
    set(adapter "${HYPHA_GATEWAY_CANOPEN_ADAPTER}")
    set(option HYPHA_GATEWAY_CANOPEN_ADAPTER)
  endif()
  if(adapter STREQUAL "")
    message(STATUS "hypha_gateway: bus_${bridge}_bridge skipped: set ${option} to an adapter target")
  elseif(NOT TARGET "${adapter}")
    message(FATAL_ERROR "hypha_gateway: ${option} names `${adapter}`, which is not a target")
  else()
    add_executable(bus_${bridge}_bridge src/bus_${bridge}_bridge.cpp)
    target_link_libraries(bus_${bridge}_bridge PRIVATE hypha_gateway "${adapter}" hypha_strict_warnings)
    list(APPEND HYPHA_GATEWAY_BINARIES bus_${bridge}_bridge)
  endif()
endforeach()

install(TARGETS ${HYPHA_GATEWAY_BINARIES} RUNTIME DESTINATION ${CMAKE_INSTALL_BINDIR} COMPONENT apps)
# An adapter implements these against the installed SDK.
install(FILES
  include/hypha_gateway/can_driver.h
  include/hypha_gateway/trdp_driver.h
  DESTINATION ${CMAKE_INSTALL_INCLUDEDIR}/hypha_gateway)

if(HYPHA_BUILD_TESTS)
  find_package(GTest REQUIRED)
  # The gateway's sources again, so the sanitizers instrument them.
  add_executable(test_hypha_gateway
    ${HYPHA_GATEWAY_SOURCES}
    "${PROJECT_SOURCE_DIR}/crates/hypha-cxx/test/test_main.cpp"
    test/test_endpoints.cpp
    test/test_udp.cpp
    test/test_trdp.cpp
    test/test_can.cpp)
  target_include_directories(test_hypha_gateway PRIVATE include test)
  target_link_libraries(test_hypha_gateway PRIVATE hypha::sdk GTest::gtest hypha_strict_warnings)
  target_compile_definitions(test_hypha_gateway PRIVATE
    HYPHA_GATEWAY_EXAMPLE_MSG="${PROJECT_SOURCE_DIR}/examples/gateway/msg"
    HYPHA_STANDARD_MSG="${PROJECT_SOURCE_DIR}/crates/hypha_msgs/msg")
  if(HYPHA_GATEWAY_SANITIZE)
    target_compile_options(test_hypha_gateway PRIVATE
      -fsanitize=address,undefined -fno-sanitize-recover=undefined -fno-omit-frame-pointer)
    target_link_options(test_hypha_gateway PRIVATE -fsanitize=address,undefined)
  endif()
  add_test(NAME test_hypha_gateway COMMAND test_hypha_gateway)
  set_tests_properties(test_hypha_gateway PROPERTIES LABELS "needs-iceoryx2")
endif()

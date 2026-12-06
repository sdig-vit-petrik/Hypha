# The fieldbus gateway library (`hypha::gateway`) and `bus_udp_bridge`, C++ over the SDK
# (docs/gateway.md). An application with a proprietary TRDP or CANopen stack links
# `hypha::gateway` against the installed SDK, implements `trdp_driver.h` or `can_driver.h`,
# and runs its own gateway node with `runGateway()`.

option(HYPHA_GATEWAY_SANITIZE "Build test_hypha_gateway with ASan and UBSan" ON)

set(HYPHA_GATEWAY_SOURCES
  src/bridge.cpp
  src/can.cpp
  src/endpoint_manager.cpp
  src/trdp.cpp
  src/udp.cpp)

add_library(hypha_gateway STATIC ${HYPHA_GATEWAY_SOURCES})
add_library(hypha::gateway ALIAS hypha_gateway)
set_target_properties(hypha_gateway PROPERTIES
  EXPORT_NAME gateway
  POSITION_INDEPENDENT_CODE ON)
target_include_directories(hypha_gateway PUBLIC
  $<BUILD_INTERFACE:${CMAKE_CURRENT_SOURCE_DIR}/include>
  $<INSTALL_INTERFACE:${CMAKE_INSTALL_INCLUDEDIR}>)
target_link_libraries(hypha_gateway PUBLIC hypha::sdk)
if(TARGET hypha_strict_warnings)
  target_link_libraries(hypha_gateway PRIVATE $<BUILD_INTERFACE:hypha_strict_warnings>)
endif()

add_executable(bus_udp_bridge src/bus_udp_bridge.cpp)
target_link_libraries(bus_udp_bridge PRIVATE hypha_gateway)
if(TARGET hypha_strict_warnings)
  target_link_libraries(bus_udp_bridge PRIVATE hypha_strict_warnings)
endif()

# The gateway library and its headers install with the SDK so an external adapter repo can
# `find_package(hypha)` and link `hypha::gateway` without rebuilding Hypha.
install(TARGETS hypha_gateway EXPORT hyphaGatewayTargets
  ARCHIVE DESTINATION ${CMAKE_INSTALL_LIBDIR})
install(DIRECTORY include/hypha_gateway DESTINATION ${CMAKE_INSTALL_INCLUDEDIR})
install(EXPORT hyphaGatewayTargets
  NAMESPACE hypha::
  DESTINATION ${CMAKE_INSTALL_LIBDIR}/cmake/hypha)

install(TARGETS bus_udp_bridge RUNTIME DESTINATION ${CMAKE_INSTALL_BINDIR} COMPONENT apps)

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
  target_link_libraries(test_hypha_gateway PRIVATE hypha::sdk GTest::gtest)
  if(TARGET hypha_strict_warnings)
    target_link_libraries(test_hypha_gateway PRIVATE hypha_strict_warnings)
  endif()
  target_compile_definitions(test_hypha_gateway PRIVATE
    HYPHA_GATEWAY_EXAMPLE_MSG="${PROJECT_SOURCE_DIR}/examples/gateway/msg"
    HYPHA_STANDARD_MSG="${PROJECT_SOURCE_DIR}/crates/hypha_msgs/msg")
  if(HYPHA_GATEWAY_SANITIZE AND NOT MSVC)
    target_compile_options(test_hypha_gateway PRIVATE
      -fsanitize=address,undefined -fno-sanitize-recover=undefined -fno-omit-frame-pointer)
    target_link_options(test_hypha_gateway PRIVATE -fsanitize=address,undefined)
  endif()
  add_test(NAME test_hypha_gateway COMMAND test_hypha_gateway)
  set_tests_properties(test_hypha_gateway PROPERTIES LABELS "needs-iceoryx2")
endif()

# The fieldbus gateway (docs/gateway.md): the Rust static library `hypha_gateway` with its
# plugin headers as `hypha::gateway`. An application with a proprietary transport, TRDP
# stack or CANopen stack links `hypha::gateway` against the installed SDK and calls
# `runGateway()`. Such a process must not link the C++ SDK: the static library holds the
# node runtime. `bus_udp_bridge` is the crate's own binary (apps/CMakeLists.txt).

add_library(hypha_gateway_archive STATIC IMPORTED GLOBAL)
add_dependencies(hypha_gateway_archive hypha_ffi_cargo)
set_target_properties(hypha_gateway_archive PROPERTIES IMPORTED_LOCATION "${HYPHA_GATEWAY_LIB}")
get_filename_component(HYPHA_GATEWAY_ARCHIVE_NAME "${HYPHA_GATEWAY_LIB}" NAME)

add_library(hypha_gateway INTERFACE)
add_library(hypha::gateway ALIAS hypha_gateway)
set_target_properties(hypha_gateway PROPERTIES EXPORT_NAME gateway)
target_include_directories(hypha_gateway INTERFACE
  $<BUILD_INTERFACE:${CMAKE_CURRENT_SOURCE_DIR}/include>
  $<INSTALL_INTERFACE:${CMAKE_INSTALL_INCLUDEDIR}>)
target_compile_features(hypha_gateway INTERFACE cxx_std_23)
# The native libraries a Rust static library needs, as `cargo rustc -p hypha_gateway --lib
# --crate-type staticlib -- --print native-static-libs` prints them on Linux. The macOS
# list is rustc's usual one, not checked here.
if(APPLE)
  set(HYPHA_GATEWAY_NATIVE_LIBS iconv System c m)
else()
  set(HYPHA_GATEWAY_NATIVE_LIBS gcc_s util rt pthread m dl c)
endif()
target_link_libraries(hypha_gateway INTERFACE
  $<BUILD_INTERFACE:hypha_gateway_archive>
  $<INSTALL_INTERFACE:$<INSTALL_PREFIX>/${CMAKE_INSTALL_LIBDIR}/${HYPHA_GATEWAY_ARCHIVE_NAME}>
  ${HYPHA_GATEWAY_NATIVE_LIBS})

# The archive and its headers install with the SDK so an adapter repository can
# `find_package(hypha)` and link `hypha::gateway` without rebuilding Hypha.
install(FILES "${HYPHA_GATEWAY_LIB}" DESTINATION ${CMAKE_INSTALL_LIBDIR})
install(DIRECTORY include/hypha_gateway DESTINATION ${CMAKE_INSTALL_INCLUDEDIR})
install(TARGETS hypha_gateway EXPORT hyphaGatewayTargets)
install(EXPORT hyphaGatewayTargets
  NAMESPACE hypha::
  DESTINATION ${CMAKE_INSTALL_LIBDIR}/cmake/hypha)

if(HYPHA_BUILD_TESTS)
  # The adapter of the Rust test tests/adapter.rs: every function of the plugin headers.
  # plugin.h is a C header; test/plugin_header.c compiles it as C.
  enable_language(C)
  add_executable(gateway_probe_adapter test/probe_adapter.cpp test/plugin_header.c)
  target_link_libraries(gateway_probe_adapter PRIVATE hypha::gateway)
  target_compile_options(gateway_probe_adapter PRIVATE -Wall -Wextra -Wpedantic)
endif()

# The command line tools: the one `hypha` executable (hypha topic, hypha play, ...),
# the ROS bridge, the fieldbus gateway and the SOVD server.

find_program(CARGO_EXECUTABLE cargo REQUIRED)

# Named, not globbed: a dropped binary fails the build instead of the device.
set(HYPHA_APP_BINARIES
    hypha
    hypha_ros_bridge
    bus_udp_bridge
    hypha_sovd)

# The tools of `hypha`. Each has the link hy<tool> to `hypha`, which runs the tool its
# name names, and `hy` is a second name of `hypha` itself.
set(HYPHA_TOOLS
    clean
    convert
    doctor
    foxglove
    intercept
    launch
    load
    node
    param
    play
    record
    top
    topic)
set(HYPHA_TOOL_LINKS hy)
foreach(tool IN LISTS HYPHA_TOOLS)
  list(APPEND HYPHA_TOOL_LINKS hy${tool})
endforeach()

# Cargo's debug profile only for a Debug build: RelWithDebInfo is still optimised.
if(CMAKE_BUILD_TYPE STREQUAL "Debug")
  set(HYPHA_APP_PROFILE_DIR debug)
else()
  set(HYPHA_APP_PROFILE_DIR release)
endif()

set(HYPHA_APP_TARGET_DIR "${HYPHA_CARGO_ARTIFACT_DIR}/${HYPHA_APP_PROFILE_DIR}")

# hypha::<tool> (hypha::topic for the link hytopic) names each tool's link, and
# hypha::hypha, hypha::ros_bridge and hypha::bus_udp_bridge the executables, so an application runs
# $<TARGET_FILE:hypha::topic> without knowing cargo's layout or the prefix.
set(HYPHA_APP_OUTPUTS "")
set(tools_file "${CMAKE_CURRENT_BINARY_DIR}/hyphaTools.cmake")
file(WRITE "${tools_file}" "# The command line tools installed with the SDK.\n")
# Write hypha::${tool}, the installed program @p program, to the file. The guard lets a scope
# find the package twice.
macro(hypha_append_installed_tool program)
  file(APPEND "${tools_file}"
    "if(NOT TARGET hypha::${tool})\n"
    "  add_executable(hypha::${tool} IMPORTED)\n"
    "  set_target_properties(hypha::${tool} PROPERTIES IMPORTED_LOCATION "
    "\"\${PACKAGE_PREFIX_DIR}/${CMAKE_INSTALL_BINDIR}/${program}\")\n"
    "endif()\n")
endmacro()
foreach(binary IN LISTS HYPHA_APP_BINARIES)
  set(output "${HYPHA_APP_TARGET_DIR}/${binary}")
  list(APPEND HYPHA_APP_OUTPUTS "${output}")
  string(REGEX REPLACE "^hypha_" "" tool "${binary}")
  add_executable(hypha::${tool} IMPORTED GLOBAL)
  set_target_properties(hypha::${tool} PROPERTIES IMPORTED_LOCATION "${output}")
  add_dependencies(hypha::${tool} hypha_ffi_cargo)
  hypha_append_installed_tool(${binary})
endforeach()

# The links of this tree, next to the built `hypha`, made after each cargo build.
set(HYPHA_TOOL_LINK_DIR "${CMAKE_CURRENT_BINARY_DIR}/tool-links")
set(link_commands "")
foreach(link IN LISTS HYPHA_TOOL_LINKS)
  list(APPEND link_commands COMMAND "${CMAKE_COMMAND}" -E create_symlink
       "${HYPHA_APP_TARGET_DIR}/hypha" "${HYPHA_TOOL_LINK_DIR}/${link}")
endforeach()
add_custom_target(hypha_tool_links ALL
  COMMAND "${CMAKE_COMMAND}" -E make_directory "${HYPHA_TOOL_LINK_DIR}"
  ${link_commands}
  COMMENT "Linking hy and the hy<tool> names to hypha"
  VERBATIM)
add_dependencies(hypha_tool_links hypha_ffi_cargo)

foreach(tool IN LISTS HYPHA_TOOLS)
  add_executable(hypha::${tool} IMPORTED GLOBAL)
  set_target_properties(hypha::${tool} PROPERTIES
    IMPORTED_LOCATION "${HYPHA_TOOL_LINK_DIR}/hy${tool}")
  add_dependencies(hypha::${tool} hypha_tool_links)
  hypha_append_installed_tool(hy${tool})
endforeach()

# Its own component, so that an image stage can install the tools apart from the SDK.
install(PROGRAMS ${HYPHA_APP_OUTPUTS} DESTINATION ${CMAKE_INSTALL_BINDIR} COMPONENT apps)
foreach(link IN LISTS HYPHA_TOOL_LINKS)
  install(CODE "file(CREATE_LINK hypha \"\$ENV{DESTDIR}\${CMAKE_INSTALL_PREFIX}/${CMAKE_INSTALL_BINDIR}/${link}\" SYMBOLIC)"
          COMPONENT apps)
endforeach()
install(FILES "${tools_file}" DESTINATION ${CMAKE_INSTALL_LIBDIR}/cmake/hypha COMPONENT apps)

# hypha::gateway: the gateway's static library and its plugin headers.
add_subdirectory(hypha_gateway)

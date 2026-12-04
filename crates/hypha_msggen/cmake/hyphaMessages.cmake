# hypha_generate_messages(PACKAGE <name>
#                         [MSG_DIR <dir>] [SRV_DIR <dir>]
#                         [DEPENDS <package>...] [OUT_DIR <dir>])
#
# Declares one message package and turns its .msg and .srv files into C++
# headers. It defines <name>, an INTERFACE library carrying the include path and
# the build-order dependency, so a consumer links it and needs nothing else:
#
#   hypha_generate_messages(PACKAGE geometry_msgs
#     MSG_DIR ${CMAKE_SOURCE_DIR}/msg/common_msgs/geometry_msgs/msg
#     DEPENDS std_msgs)
#   target_link_libraries(app PRIVATE geometry_msgs)
#
# The package name is the one given here; the directory names carry no meaning.
# MSG_DIR and SRV_DIR are read with their subdirectories, as rosidl reads a ROS 2
# package's msg/<topic>/Name.msg (#415). The subdirectory is not part of the type
# name, so one name found twice is refused. A symbolic link to a directory is not
# followed. A repository with several packages gets one call per package: a
# MSG_DIR above another package's definitions would read them too.
#
# DEPENDS names the packages whose types this package's fields refer to. Each
# one is declared by an earlier call, or is one of hypha's standard packages
# (std_msgs, geometry_msgs, ...). Their definitions are read, never re-emitted.
# A field may hold the half of a dependency's service (std_srvs/SetBoolRequest):
# the halves of a .srv are messages.
#
# OUT_DIR defaults to ${CMAKE_CURRENT_BINARY_DIR}/generated/include. Headers
# land at their ROS 1 path, <OUT_DIR>/<package>/<Name>.h, and OUT_DIR itself is
# what goes on the include path: #include <app_msgs/Reading.h>.
#
# The target's HYPHA_GENERATED_HEADERS property lists the headers the call
# generates. An application that installs its headers installs that list, not
# OUT_DIR, which can still hold files of a renamed or removed message:
#
#   get_target_property(headers app_msgs HYPHA_GENERATED_HEADERS)
#   install(FILES ${headers} DESTINATION include/app_msgs)
#
# Each package directory has one owner. hypha's standard packages belong to the
# installed SDK, so a second declaration of one from another directory is
# refused, as is a package declared from two directories. Several ports of one
# build may each declare a package they share: a second call from the same
# directories adds nothing.
#
# An application adds to a standard package by naming it with its own definitions:
#
#   hypha_generate_messages(PACKAGE sensor_msgs
#     SRV_DIR ${CMAKE_SOURCE_DIR}/srv/sensor_msgs)      # a SetExposure.srv of its own
#   target_link_libraries(app PRIVATE sensor_msgs_additions)
#
# The SDK's definitions of the package are read (the added ones may name
# sensor_msgs/CameraInfo without DEPENDS) and are not emitted again; one of the
# application's of a name the package has is refused, whatever its kind. The headers
# land in <OUT_DIR>/<package>/ beside, not among, the SDK's, and the target is
# <package>_additions: the package's own target belongs to the SDK. A package is added
# to by one call. DEPENDS on the package, in a later call, names the SDK's definitions of
# it only, not the added ones.

# Every declared package is recorded by name, so DEPENDS can find its
# definitions and the packages those definitions refer to in turn.
function(_hypha_register_message_package package msg_dir closure)
  get_filename_component(msg_dir "${msg_dir}" ABSOLUTE)
  get_property(known GLOBAL PROPERTY HYPHA_MSG_DIR_${package})
  if(known AND NOT known STREQUAL msg_dir)
    message(FATAL_ERROR
      "hypha_generate_messages: package '${package}' is declared from two directories: "
      "'${known}' and '${msg_dir}'. Keep its definitions in one directory that its users "
      "share (as ports/${package}/), declare it from there, and link '${package}' where it "
      "is used.")
  endif()
  set_property(GLOBAL PROPERTY HYPHA_MSG_DIR_${package} "${msg_dir}")
  set_property(GLOBAL PROPERTY HYPHA_MSG_CLOSURE_${package} "${closure}")
endfunction()

# hypha's standard packages are read from their installed definitions, so an
# application names std_msgs without declaring it. Their own dependencies are
# not recorded in the definitions, so each stands for all of them.
if(HYPHA_STANDARD_MSG_DIR AND IS_DIRECTORY "${HYPHA_STANDARD_MSG_DIR}")
  file(GLOB standard_entries LIST_DIRECTORIES true "${HYPHA_STANDARD_MSG_DIR}/*")
  set(standard_packages "")
  foreach(entry ${standard_entries})
    if(IS_DIRECTORY "${entry}")
      get_filename_component(standard_name "${entry}" NAME)
      list(APPEND standard_packages "${standard_name}")
    endif()
  endforeach()
  foreach(standard_name ${standard_packages})
    set(standard_closure "${standard_packages}")
    list(REMOVE_ITEM standard_closure "${standard_name}")
    _hypha_register_message_package(
      "${standard_name}" "${HYPHA_STANDARD_MSG_DIR}/${standard_name}" "${standard_closure}")
    get_filename_component(standard_real "${HYPHA_STANDARD_MSG_DIR}/${standard_name}" REALPATH)
    set_property(GLOBAL PROPERTY HYPHA_STANDARD_DIR_${standard_name} "${standard_real}")
  endforeach()
endif()

function(hypha_generate_messages)
  cmake_parse_arguments(ARG "" "PACKAGE;MSG_DIR;SRV_DIR;OUT_DIR" "DEPENDS" ${ARGN})

  if(NOT ARG_PACKAGE)
    message(FATAL_ERROR "hypha_generate_messages: PACKAGE is required")
  endif()
  if(NOT ARG_MSG_DIR AND NOT ARG_SRV_DIR)
    message(FATAL_ERROR "hypha_generate_messages: ${ARG_PACKAGE} needs MSG_DIR or SRV_DIR")
  endif()
  if(ARG_UNPARSED_ARGUMENTS)
    message(FATAL_ERROR "hypha_generate_messages: unrecognised argument(s): ${ARG_UNPARSED_ARGUMENTS}")
  endif()
  if(NOT TARGET hypha::msggen)
    message(FATAL_ERROR
      "hypha_generate_messages: the hypha_msggen generator was not found. "
      "An installed hypha provides it at <prefix>/bin/hypha_msggen.")
  endif()

  if(NOT ARG_OUT_DIR)
    set(ARG_OUT_DIR "${CMAKE_CURRENT_BINARY_DIR}/generated/include")
  endif()

  # A standard package named with definitions that are not its own is added to.
  set(additive FALSE)
  get_property(standard_dir GLOBAL PROPERTY HYPHA_STANDARD_DIR_${ARG_PACKAGE})
  if(standard_dir)
    set(additive TRUE)
    foreach(definitions_dir ${ARG_MSG_DIR} ${ARG_SRV_DIR})
      get_filename_component(definitions_real "${definitions_dir}" REALPATH)
      if(definitions_real STREQUAL standard_dir)
        set(additive FALSE)
      endif()
    endforeach()
  endif()
  set(target ${ARG_PACKAGE})
  if(additive)
    if(ARG_PACKAGE IN_LIST ARG_DEPENDS)
      message(FATAL_ERROR
        "hypha_generate_messages: ${ARG_PACKAGE} is a package of the SDK and is added to: "
        "its definitions are read already. Remove it from DEPENDS.")
    endif()
    get_property(added GLOBAL PROPERTY HYPHA_ADDED_TO_${ARG_PACKAGE})
    if(added)
      message(FATAL_ERROR
        "hypha_generate_messages: the SDK's package '${ARG_PACKAGE}' is added to by "
        "one call, and an earlier one did. Put the definitions in one call.")
    endif()
    set(target ${ARG_PACKAGE}_additions)
  endif()

  # A package is declared once per build, but several ports may each name one they share:
  # a second call from the same directories adds nothing (#397).
  if(NOT additive AND TARGET ${target})
    set(this_dirs "")
    foreach(definitions_dir ${ARG_MSG_DIR} ${ARG_SRV_DIR})
      get_filename_component(definitions_real "${definitions_dir}" REALPATH)
      list(APPEND this_dirs "${definitions_real}")
    endforeach()
    get_property(declared_dirs GLOBAL PROPERTY HYPHA_DECLARED_DIRS_${ARG_PACKAGE})
    if(declared_dirs STREQUAL this_dirs)
      return()
    endif()
  endif()

  set(msg_files "")
  if(ARG_MSG_DIR)
    file(GLOB_RECURSE msg_files CONFIGURE_DEPENDS "${ARG_MSG_DIR}/*.msg")
  endif()
  set(srv_files "")
  if(ARG_SRV_DIR)
    file(GLOB_RECURSE srv_files CONFIGURE_DEPENDS "${ARG_SRV_DIR}/*.srv")
  endif()
  # The type name is the file name alone: two files of one name in two subdirectories
  # would be one type.
  set(definition_names "")
  foreach(definition ${msg_files} ${srv_files})
    get_filename_component(name "${definition}" NAME_WE)
    if(name IN_LIST definition_names)
      message(FATAL_ERROR
        "hypha_generate_messages: ${ARG_PACKAGE}/${name} is defined twice ('${definition}' "
        "and an earlier file of that name); the subdirectory is not part of the type name.")
    endif()
    list(APPEND definition_names "${name}")
  endforeach()
  if(NOT msg_files AND NOT srv_files)
    message(FATAL_ERROR
      "hypha_generate_messages: no .msg or .srv files for package ${ARG_PACKAGE} "
      "in '${ARG_MSG_DIR}' '${ARG_SRV_DIR}'")
  endif()

  if(additive)
    # A name the SDK's package has is refused here, where the application reads the error,
    # and again by the generator.
    set(taken "")
    file(GLOB base_msgs "${standard_dir}/*.msg")
    file(GLOB base_srvs "${standard_dir}/*.srv")
    foreach(definition ${base_msgs})
      get_filename_component(name "${definition}" NAME_WE)
      list(APPEND taken "${name}")
    endforeach()
    foreach(definition ${base_srvs})
      get_filename_component(name "${definition}" NAME_WE)
      list(APPEND taken "${name}" "${name}Request" "${name}Response")
    endforeach()
    foreach(definition ${msg_files} ${srv_files})
      get_filename_component(name "${definition}" NAME_WE)
      set(own_names "${name}")
      if(definition MATCHES "\\.srv$")
        list(APPEND own_names "${name}Request" "${name}Response")
      endif()
      foreach(own_name ${own_names})
        if(own_name IN_LIST taken)
          message(FATAL_ERROR
            "hypha_generate_messages: ${ARG_PACKAGE}/${own_name} is already defined by the "
            "SDK ('${definition}'). A call that names a package of the SDK adds to it with "
            "names of its own; it does not declare the package again.")
        endif()
      endforeach()
    endforeach()
  endif()

  set(generated_headers "")
  foreach(msg_file ${msg_files})
    get_filename_component(message_name "${msg_file}" NAME_WE)
    list(APPEND generated_headers "${ARG_OUT_DIR}/${ARG_PACKAGE}/${message_name}.h")
  endforeach()
  foreach(srv_file ${srv_files})
    get_filename_component(service_name "${srv_file}" NAME_WE)
    list(APPEND generated_headers
      "${ARG_OUT_DIR}/${ARG_PACKAGE}/${service_name}Request.h"
      "${ARG_OUT_DIR}/${ARG_PACKAGE}/${service_name}Response.h"
      "${ARG_OUT_DIR}/${ARG_PACKAGE}/${service_name}.h")
  endforeach()

  set(generator_args --package "${ARG_PACKAGE}" --out-dir "${ARG_OUT_DIR}")
  if(additive)
    list(APPEND generator_args --base-dir "${standard_dir}")
  endif()
  if(ARG_MSG_DIR)
    list(APPEND generator_args --msg-dir "${ARG_MSG_DIR}")
  endif()
  if(ARG_SRV_DIR)
    list(APPEND generator_args --srv-dir "${ARG_SRV_DIR}")
  endif()

  # The closure holds every package a field can reach, however deep.
  set(closure "")
  foreach(dependency ${ARG_DEPENDS})
    get_property(dependency_dir GLOBAL PROPERTY HYPHA_MSG_DIR_${dependency})
    if(NOT dependency_dir)
      message(FATAL_ERROR
        "hypha_generate_messages: ${ARG_PACKAGE} depends on '${dependency}', which is "
        "not a declared message package. Declare it with hypha_generate_messages() "
        "before this call. hypha's standard packages come with an installed hypha.")
    endif()
    get_property(dependency_closure GLOBAL PROPERTY HYPHA_MSG_CLOSURE_${dependency})
    list(APPEND closure "${dependency}" ${dependency_closure})
  endforeach()
  if(additive)
    # The SDK's other packages are what the package's own definitions refer to.
    get_property(standard_closure GLOBAL PROPERTY HYPHA_MSG_CLOSURE_${ARG_PACKAGE})
    list(APPEND closure ${standard_closure})
  endif()
  list(REMOVE_DUPLICATES closure)

  set(dependency_files "")
  foreach(dependency ${closure})
    get_property(dependency_dir GLOBAL PROPERTY HYPHA_MSG_DIR_${dependency})
    list(APPEND generator_args --dependency "${dependency}=${dependency_dir}")
    file(GLOB_RECURSE dependency_msgs CONFIGURE_DEPENDS
      "${dependency_dir}/*.msg" "${dependency_dir}/*.srv")
    list(APPEND dependency_files ${dependency_msgs})
  endforeach()

  if(additive)
    # Recorded apart: the package stays the SDK's for DEPENDS and for its own headers.
    # The package's own definitions change when the SDK does.
    file(GLOB base_definitions CONFIGURE_DEPENDS "${standard_dir}/*.msg" "${standard_dir}/*.srv")
    list(APPEND dependency_files ${base_definitions})
    set_property(GLOBAL PROPERTY HYPHA_ADDED_TO_${ARG_PACKAGE} TRUE)
  else()
    # A package of services alone is a dependency too: the halves are messages.
    if(ARG_MSG_DIR)
      _hypha_register_message_package("${ARG_PACKAGE}" "${ARG_MSG_DIR}" "${closure}")
    elseif(ARG_SRV_DIR)
      _hypha_register_message_package("${ARG_PACKAGE}" "${ARG_SRV_DIR}" "${closure}")
    endif()
    set(declared_dirs "")
    foreach(definitions_dir ${ARG_MSG_DIR} ${ARG_SRV_DIR})
      get_filename_component(definitions_real "${definitions_dir}" REALPATH)
      list(APPEND declared_dirs "${definitions_real}")
    endforeach()
    set_property(GLOBAL PROPERTY HYPHA_DECLARED_DIRS_${ARG_PACKAGE} "${declared_dirs}")
  endif()

  # hypha_msggen_cargo exists in the hypha source tree only: there, the
  # generator is built by this build rather than found already installed.
  set(generator_dependency "")
  if(TARGET hypha_msggen_cargo)
    set(generator_dependency hypha_msggen_cargo)
  endif()

  set(inputs_file "${CMAKE_CURRENT_BINARY_DIR}/hypha_msggen/${target}.inputs")
  string(REPLACE ";" "\n" inputs_text
    "$<TARGET_FILE:hypha::msggen>;${generator_args};${msg_files};${srv_files};${dependency_files}")
  file(GENERATE OUTPUT "${inputs_file}" CONTENT "${inputs_text}\n")

  add_custom_command(
    OUTPUT ${generated_headers}
    COMMAND hypha::msggen ${generator_args}
    DEPENDS ${msg_files} ${srv_files} ${dependency_files} ${generator_dependency}
            "$<TARGET_FILE:hypha::msggen>" "${inputs_file}"
    COMMENT "Generating the ${target} C++ message and service headers"
    VERBATIM)

  # ALL, not the INTERFACE library's dependency alone: an INTERFACE library is
  # not itself built, so nothing would pull the generation in for a consumer
  # that only carries the headers on its include path.
  add_custom_target(${target}_generate ALL DEPENDS ${generated_headers})

  add_library(${target} INTERFACE)
  target_include_directories(${target} INTERFACE $<BUILD_INTERFACE:${ARG_OUT_DIR}>)
  # The headers this call generates, and nothing else of OUT_DIR: what an install
  # names, so that a file an earlier build left there is never installed.
  set_target_properties(${target} PROPERTIES HYPHA_GENERATED_HEADERS "${generated_headers}")
  add_dependencies(${target} ${target}_generate)
  foreach(dependency ${ARG_DEPENDS})
    if(TARGET ${dependency})
      target_link_libraries(${target} INTERFACE ${dependency})
    endif()
  endforeach()
endfunction()

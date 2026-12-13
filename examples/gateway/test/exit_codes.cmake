# Runs the example gateway for each start that ends at once and checks its exit code and
# what it says. A start with a good manifest runs until a signal, so it is not here.
#
#   cmake -DGATEWAY=<hypha_custom_gateway> -DCONFIG_DIR=<examples/gateway> -P exit_codes.cmake

function(expect_exit code said)
  execute_process(COMMAND "${GATEWAY}" ${ARGN}
    RESULT_VARIABLE result OUTPUT_VARIABLE output ERROR_VARIABLE output)
  if(NOT result STREQUAL "${code}")
    message(FATAL_ERROR "`${ARGN}` returned ${result}, expected ${code}:\n${output}")
  endif()
  string(FIND "${output}" "${said}" found)
  if(found EQUAL -1)
    message(FATAL_ERROR "`${ARGN}` did not say `${said}`:\n${output}")
  endif()
endfunction()

# No manifest: usage.
expect_exit(2 "manifest")
# A manifest that is not there: configuration.
expect_exit(78 "missing.toml" "${CONFIG_DIR}/missing.toml")
# The demo bridge's own strict parameter reader refuses a key it does not read.
expect_exit(78 "typo" "${CONFIG_DIR}/test/unknown_parameter.toml")
# A route whose endpoint.kind no bridge of this gateway serves.
expect_exit(78 "trdp" "${CONFIG_DIR}/trdp.toml")

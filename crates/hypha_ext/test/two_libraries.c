/* A process that loads the minimal libhypha_ffi and libhypha_ext (scripts/test-two-libraries.sh).
 * With the argument "sink" it gives the log lines of the minimal library to the engine of
 * libhypha_ext; without, it leaves them to the minimal library. */
#include <string.h>

#include "hypha/hypha_ffi.h"

/* The sink hook of the minimal library. It is not in hypha_ffi.h while it is a prototype. */
typedef void (*HyphaLogSink)(uint32_t level,
                             const char *target,
                             size_t target_len,
                             const char *text,
                             size_t text_len);
HyphaStatus hypha_log_set_sink(HyphaLogSink sink, uint32_t threshold);
/* The engine of libhypha_ext, as a sink. */
void hypha_ext_log_sink(uint32_t level,
                        const char *target,
                        size_t target_len,
                        const char *text,
                        size_t text_len);

int main(int argc, char **argv) {
  const int with_sink = argc > 1 && strcmp(argv[1], "sink") == 0;
  if (with_sink) {
    if (hypha_log_set_sink(NULL, HYPHA_LOG_LEVEL_TRACE) != HYPHA_STATUS_INVALID_ARGUMENT) return 2;
    if (hypha_log_set_sink(hypha_ext_log_sink, 99) != HYPHA_STATUS_INVALID_ARGUMENT) return 3;
    if (hypha_log_set_sink(hypha_ext_log_sink, HYPHA_LOG_LEVEL_TRACE) != HYPHA_STATUS_OK) return 4;
    /* One process has one sink. */
    if (hypha_log_set_sink(hypha_ext_log_sink, HYPHA_LOG_LEVEL_TRACE) != HYPHA_STATUS_INVALID_STATE) return 5;
  }

  /* A refused node name makes the minimal library log one error line. */
  static const char bad_name[] = "Bad Name";
  HyphaNode *node = NULL;
  if (hypha_node_create(bad_name, sizeof bad_name - 1, NULL, 0, NULL, &node) == HYPHA_STATUS_OK) {
    return 6;
  }

  if (with_sink) {
    /* A line of the application, through the hypha_log_* functions of libhypha_ext. */
    static const char module_name[] = "two_libraries";
    static const char line[] = "a line of the application";
    HyphaLogModule module = 0;
    if (hypha_log_module_register(module_name, sizeof module_name - 1, &module) != HYPHA_STATUS_OK) {
      return 7;
    }
    if (!hypha_log_enabled(module, HYPHA_LOG_LEVEL_WARN)) return 8;
    hypha_log_write(module, HYPHA_LOG_LEVEL_WARN, line, sizeof line - 1);
  }
  return 0;
}

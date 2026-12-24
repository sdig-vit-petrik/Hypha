# The input health of one hypha node, published on ~/state every second.

uint8 INPUTS_USABLE=0
uint8 WAITING=1
uint8 DEGRADED=2

string node
uint8 state
hypha_msgs/RequiredInput[] inputs
uint64 log_lines_dropped
uint64 log_write_failures
# The checks the application declared, as the framework judges them now. An ERROR or
# STALE one makes the state DEGRADED, a NOT_SET one WAITING; a WARN one changes nothing.
hypha_msgs/NodeCheck[] checks

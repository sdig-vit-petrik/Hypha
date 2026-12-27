# What one hypha node says of itself, published on ~/state every second.

# The node can do its work now.
uint8 READY=0
# The node cannot do its work yet.
uint8 WAITING=1
# The node cannot do its work as it should.
uint8 DEGRADED=2

string node
# What the step returned, and nothing else: no input and no check changes it. With several cycles
# it is the worst of their states (DEGRADED, then WAITING, then READY). A node without a cycle
# sets it, and is WAITING until it does.
uint8 state
# Why. With several cycles it names the cycle that sets the state.
string reason
# One row per cycle, in creation order.
hypha_msgs/NodeCycle[] cycles
# The required inputs, as the last steps judged them: facts beside the state.
hypha_msgs/RequiredInput[] inputs
uint64 log_lines_dropped
uint64 log_write_failures
# The checks the application declared, as the framework judges them now: facts beside the state.
hypha_msgs/NodeCheck[] checks

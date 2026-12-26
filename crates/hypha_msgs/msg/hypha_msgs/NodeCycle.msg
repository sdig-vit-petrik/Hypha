# One cycle of a node, in hypha_msgs/NodeState.

string name
# What its last step returned: a state of hypha_msgs/NodeState. WAITING before the first step.
uint8 state
# Why, as the step returned it, at most 256 bytes.
string reason
# The steps it completed.
uint64 steps
# The time since its last step, on the node's clock; 0 before the first.
uint64 age_nanos
# The longest time between two steps: the period of a rate cycle, or the shortest silence limit
# of a cycle's triggers. 0 for a cycle that steps only when a sample arrives.
uint64 due_nanos

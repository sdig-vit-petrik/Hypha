# One check that the application of a node declares about itself (a device answers, a fix
# is held, a calibration is loaded), in hypha_msgs/NodeState. The levels are those of
# diagnostic_msgs/DiagnosticStatus, and NOT_SET.

# Nothing wrong.
uint8 OK=0
# Shown by the node's state, no change in whether the node is ready.
uint8 WARN=1
# The node cannot do its work: its state is DEGRADED, as for a required input that is not ok.
uint8 ERROR=2
# Not set within its freshness rule: counted as ERROR. The framework's verdict, never set.
uint8 STALE=3
# Declared and never set: the node is WAITING, as for an input that never arrived.
uint8 NOT_SET=4

# The freshness rules.
# Set in every completed step of the cycle named in `cycle`.
uint8 EVERY_STEP=0
# Set at least once every `silence_nanos` of the node clock.
uint8 SILENCE=1
# Set once: a fact that holds until its owner goes.
uint8 HOLDS=2

# component/check, [a-z0-9_/], at most 128 bytes.
string name
# What is checked, at most 128 bytes.
string description
uint8 level
# At most 256 bytes.
string message
uint8 freshness
# The cycle of an EVERY_STEP check; empty otherwise.
string cycle
# The span of a SILENCE check; 0 otherwise.
int64 silence_nanos

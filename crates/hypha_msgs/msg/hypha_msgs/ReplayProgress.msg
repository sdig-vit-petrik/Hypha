# How far one node's replay has run, published on /clock_progress once per /clock sample.
# clock_nanos is the simulated time of the newest /clock sample the node read.
# clock_sent_nanos is the transport send time of that sample, which the player
# compares with its own monotonic clock to know the node has read it.
# next_nanos is the earliest time of an event the node knows of and has not run: a
# deadline, a pending trigger sample or a fallback. 18446744073709551615 when it knows none.
# sent counts the samples the node published since its previous report.
string node
uint64 clock_nanos
uint64 clock_sent_nanos
uint64 next_nanos
uint32 sent

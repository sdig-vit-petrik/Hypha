//! The pure rules of the replay: the lockstep acknowledgement of `/clock`, the replay
//! progress contract, the steps of a replay window and the rewind marker. They know no
//! transport; `hypha play`, `hypha record` and the node's timeline share them.

/// Acknowledgement rules of a lockstep `/clock`: the player and the clock driver.
pub mod clock_barrier;
pub mod process_restart;
pub mod replay_progress;
pub mod replay_steps;

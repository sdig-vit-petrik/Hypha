//! Loan budget tracking for a subscriber's outstanding borrowed samples.

#![forbid(unsafe_code)]

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

pub(crate) struct LoanBudget {
    /// The samples the subscriber's owning receives may hold at once.
    pub(crate) budget: AtomicUsize,
    pub(crate) held: AtomicUsize,
    pub(crate) refused: AtomicU64,
}

impl LoanBudget {
    pub(crate) fn reserve(&self) -> bool {
        let mut current = self.held.load(Ordering::Acquire);
        loop {
            if current >= self.budget.load(Ordering::Acquire) {
                return false;
            }
            let next = current.saturating_add(1);
            match self.held.compare_exchange_weak(
                current,
                next,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return true,
                // COVERAGE: the budget is reserved on the thread of one receive and the weak
                // exchange fails only when another thread changes it in between, a lost race.
                Err(observed) => current = observed,
            }
        }
    }

    pub(crate) fn release(&self) {
        let mut current = self.held.load(Ordering::Acquire);
        while current > 0 {
            match self.held.compare_exchange_weak(
                current,
                current.saturating_sub(1),
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return,
                // COVERAGE: a release fails the weak exchange only when another thread changes
                // the count in between, a lost race.
                Err(observed) => current = observed,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::LoanBudget;
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

    fn budget(of: usize) -> LoanBudget {
        LoanBudget {
            budget: AtomicUsize::new(of),
            held: AtomicUsize::new(0),
            refused: AtomicU64::new(0),
        }
    }

    /// The rule of the loan budget (#341): a reserve holds while the subscriber holds less than
    /// its budget, a release frees one, and a release with nothing held holds nothing.
    #[test]
    fn a_reserve_holds_within_the_budget_and_a_release_frees_one() {
        let two = budget(2);
        assert!(two.reserve() && two.reserve(), "two reserves within a budget of two");
        assert!(!two.reserve(), "a third is past the budget");
        assert_eq!(two.held.load(Ordering::Acquire), 2);
        two.release();
        assert!(two.reserve(), "a release frees one");
        assert!(!budget(0).reserve(), "a budget of none refuses every reserve");
        let idle = budget(1);
        idle.release();
        assert_eq!(
            idle.held.load(Ordering::Acquire),
            0,
            "a release with nothing held holds nothing"
        );
        assert!(idle.reserve() && !idle.reserve(), "and the budget stays one");
    }
}

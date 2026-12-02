//! Output buffer storage for live (`HyphaLoan`) and headless (`Vec<u8>`) cycle emissions.

use super::CycleOutput;
use crate::loan::HyphaLoan;
use crate::status::Error;

/// The buffer of one staged or lent output message: a transport loan in a live cycle, or
/// owned heap bytes in a headless step cycle.
pub(crate) enum OutputBuffer {
    Loan(HyphaLoan),
    Memory(Vec<u8>),
}

impl OutputBuffer {
    pub(super) fn payload_mut(&mut self) -> Option<&mut [u8]> {
        match self {
            Self::Loan(loan) => loan.payload_mut(),
            Self::Memory(bytes) => Some(bytes.as_mut_slice()),
        }
    }

    pub(super) fn shrink(&mut self, len: usize) -> Result<(), Error> {
        match self {
            Self::Loan(loan) => crate::loan::loan_shrink(loan, len),
            Self::Memory(bytes) => {
                if len > bytes.len() {
                    return Err(Error::InvalidArgument);
                }
                bytes.truncate(len);
                Ok(())
            }
        }
    }

    pub(crate) fn into_loan(self) -> Option<HyphaLoan> {
        match self {
            Self::Loan(loan) => Some(loan),
            Self::Memory(_) => None,
        }
    }

    pub(crate) fn into_bytes(self) -> Option<Vec<u8>> {
        match self {
            Self::Loan(_) => None,
            Self::Memory(bytes) => Some(bytes),
        }
    }
}

/// Where an [`EmissionView`](super::EmissionView) reserves and lends output buffers.
pub(crate) enum CycleOutputs<'a> {
    Live(&'a [CycleOutput]),
    Fed { count: usize },
}

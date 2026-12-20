//! Randomness from the operating system.

use crate::E2eError;

pub(crate) fn fill(buf: &mut [u8]) -> Result<(), E2eError> {
    getrandom::fill(buf).map_err(|_| E2eError::Random)
}

//! Binary media frames: `[1 byte kind][8 bytes float64 ts][4 bytes uint32 seq][payload]`,
//! header big endian (struct `>BdI`, 13 bytes). Re-exported from `freefall-protocol`.

pub use freefall_protocol::media::*;

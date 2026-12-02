//! Stands in for `live.rs` in a build without `--features live`.

use std::path::Path;
use std::time::Instant;

use super::{BoxResult, Captured};

const NO_LIVE: &str = "this build has no live capture; use --synthetic, or build with \
`--features live` (scripts/docker-run.sh does)";

pub struct Sources;

pub fn prepare(_mic: bool, _system: bool) -> BoxResult<Sources> {
    Err(NO_LIVE.into())
}

pub fn capture(
    _sources: Sources,
    _secs: u32,
    _dir: &Path,
    _base: &str,
    _t0: Instant,
) -> BoxResult<Captured> {
    Err(NO_LIVE.into())
}

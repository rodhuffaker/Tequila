//! Minimal WinHTTP session creation, used by a background startup check.

use std::sync::Arc;

use tequila_host::Host;

use super::state::ProcessState;
use crate::{evidence::Evidence, registry::Registry};

const DLLS: &[&str] = &["winhttp.dll"];
const SESSION: u64 = 0x7fff_ff00_0001;

pub(super) fn register<'h, H: Host + Sync>(
    registry: &mut Registry<'h>,
    _state: &Arc<ProcessState<'h, H>>,
) {
    registry.register(
        "WINHTTP.SESSION.OPEN",
        Evidence::Inferred,
        DLLS,
        "WinHttpOpen",
        5,
        |call| call.set_return_u64(SESSION),
    );
    registry.register(
        "WINHTTP.CALLBACK.SET",
        Evidence::Inferred,
        DLLS,
        "WinHttpSetStatusCallback",
        4,
        |call| call.set_return_u64(0), // no previous callback
    );
}

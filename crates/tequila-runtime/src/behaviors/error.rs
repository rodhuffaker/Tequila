use std::sync::Arc;

use tequila_host::HostMemory;

use super::state::ProcessState;
use crate::evidence::Evidence;
use crate::registry::Registry;

pub const ERROR_GET: &str = "ERROR.GET";
pub const ERROR_SET: &str = "ERROR.SET";

pub(super) fn register<'h, H: HostMemory + Sync>(
    registry: &mut Registry<'h>,
    state: &Arc<ProcessState<'h, H>>,
) {
    // DWORD GetLastError(void)
    let s = state.clone();
    registry.register(
        ERROR_GET,
        Evidence::Documented,
        &["kernel32.dll", "kernelbase.dll"],
        "GetLastError",
        0,
        move |call| call.set_return_u64(u64::from(s.last_error())),
    );
    // void SetLastError(DWORD dwErrCode)
    let s = state.clone();
    registry.register(
        ERROR_SET,
        Evidence::Documented,
        &["kernel32.dll", "kernelbase.dll"],
        "SetLastError",
        1,
        move |call| s.set_last_error(call.u64(0) as u32),
    );
}

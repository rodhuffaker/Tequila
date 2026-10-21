//! Cryptographic random bytes used by Windows applications through CNG.

use std::fs::File;
use std::io::Read;
use std::sync::Arc;

use tequila_host::Host;

use super::state::ProcessState;
use crate::evidence::Evidence;
use crate::registry::Registry;

const DLLS: &[&str] = &["bcrypt.dll"];
const STATUS_SUCCESS: u32 = 0;
const STATUS_INVALID_PARAMETER: u32 = 0xC000_000D;
const STATUS_ACCESS_VIOLATION: u32 = 0xC000_0005;
const BCRYPT_USE_SYSTEM_PREFERRED_RNG: u32 = 0x0000_0002;

pub(super) fn register<'h, H: Host + Sync>(
    registry: &mut Registry<'h>,
    state: &Arc<ProcessState<'h, H>>,
) {
    // NTSTATUS BCryptGenRandom(BCRYPT_ALG_HANDLE, PUCHAR, ULONG, ULONG).
    // BCRYPT_USE_SYSTEM_PREFERRED_RNG selects the system RNG and permits a
    // null algorithm handle. On Tequila's Linux host, the kernel CSPRNG is
    // exposed by /dev/urandom.
    let state = state.clone();
    registry.register(
        "SECURITY.RANDOM",
        Evidence::Documented,
        DLLS,
        "BCryptGenRandom",
        4,
        move |call| {
            let (algorithm, output, length, flags) = (
                call.u64(0),
                call.u64(1) as usize,
                call.u64(2) as usize,
                call.u64(3) as u32,
            );
            if (output == 0 && length != 0)
                || (algorithm == 0 && flags & BCRYPT_USE_SYSTEM_PREFERRED_RNG == 0)
                || (algorithm != 0 && flags & BCRYPT_USE_SYSTEM_PREFERRED_RNG != 0)
            {
                call.set_return_u64(STATUS_INVALID_PARAMETER as u64);
                return;
            }
            if length == 0 {
                call.set_return_u64(STATUS_SUCCESS as u64);
                return;
            }
            let mut bytes = vec![0u8; length];
            let mut random = match File::open("/dev/urandom") {
                Ok(random) => random,
                Err(_) => {
                    call.set_return_u64(STATUS_INVALID_PARAMETER as u64);
                    return;
                }
            };
            if random.read_exact(&mut bytes).is_err() {
                call.set_return_u64(STATUS_INVALID_PARAMETER as u64);
                return;
            }
            if state.host.write(output, &bytes).is_err() {
                call.set_return_u64(STATUS_ACCESS_VIOLATION as u64);
                return;
            }
            call.set_return_u64(STATUS_SUCCESS as u64);
        },
    );
}

//! Common-dialog printer queries against Tequila's empty printer backend.
use super::state::ProcessState;
use crate::{evidence::Evidence, guest_thread, registry::Registry};
use std::sync::Arc;
use tequila_host::Host;

pub(super) fn register<'h, H: Host + Sync>(
    registry: &mut Registry<'h>,
    state: &Arc<ProcessState<'h, H>>,
) {
    registry.register(
        "DIALOG.ERROR",
        Evidence::Documented,
        &["comdlg32.dll"],
        "CommDlgExtendedError",
        0,
        |call| call.set_return_u64(u64::from(guest_thread::common_dialog_error())),
    );
    for name in ["PrintDlgA", "PrintDlgW"] {
        let s = state.clone();
        registry.register(
            "PRINTER.DIALOG",
            Evidence::Documented,
            &["comdlg32.dll"],
            name,
            1,
            move |call| {
                // PRINTDLG has the same 120-byte layout for A and W on Win64.
                // Read the size first so a short, invalid structure need not be read in full.
                let ptr = call.u64(0) as usize;
                let mut size = [0; 4];
                let mut bytes = [0; 120];
                let error = if s.host.read(ptr, &mut size).is_err() {
                    2 // CDERR_INITIALIZATION: Tequila's invalid-pointer policy.
                } else if u32::from_le_bytes(size) != 120 {
                    1 // CDERR_STRUCTSIZE
                } else if s.host.read(ptr, &mut bytes).is_err() {
                    2
                } else if u32::from_le_bytes(bytes[40..44].try_into().unwrap()) & 0x400 != 0 {
                    if bytes[16..32].iter().any(|b| *b != 0) {
                        0x1003 // PDERR_RETDEFFAILURE
                    } else {
                        0x1008 // PDERR_NODEFAULTPRN
                    }
                } else {
                    0x1007 // PDERR_NODEVICES
                };
                guest_thread::set_common_dialog_error(error);
                call.set_return_u64(0);
            },
        );
    }
    // Tequila has no host-backed common-file-picker surface yet. Treat a
    // valid open/save request as the user cancelling the modal picker, so the
    // application can continue running and inspect CommDlgExtendedError().
    for name in [
        "GetOpenFileNameA",
        "GetOpenFileNameW",
        "GetSaveFileNameA",
        "GetSaveFileNameW",
    ] {
        let s = state.clone();
        registry.register(
            "FILE.DIALOG.CANCEL",
            Evidence::Inferred,
            &["comdlg32.dll"],
            name,
            1,
            move |call| {
                let ptr = call.u64(0) as usize;
                let mut size = [0; 4];
                let error = if ptr == 0 || s.host.read(ptr, &mut size).is_err() {
                    2 // CDERR_INITIALIZATION
                } else if u32::from_le_bytes(size) < 76 {
                    1 // CDERR_STRUCTSIZE
                } else {
                    0 // A valid request was cancelled; no path was selected.
                };
                guest_thread::set_common_dialog_error(error);
                call.set_return_u64(0);
            },
        );
    }
}

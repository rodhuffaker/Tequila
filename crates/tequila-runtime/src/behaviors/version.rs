//! Operating system version checks used during application startup.

use std::sync::Arc;

use tequila_abi::ImportCall;
use tequila_host::Host;

use super::{
    state::ProcessState,
    win32::{ERROR_INVALID_PARAMETER, ERROR_NOACCESS},
    window::{read_bytes, u32_at},
};
use crate::{evidence::Evidence, registry::Registry};

const DLLS: &[&str] = &["kernel32.dll", "kernelbase.dll"];
const VERIFY: &str = "VERSION.VERIFY";
const VER_MAJORVERSION: u32 = 0x02;
const VER_MINORVERSION: u32 = 0x01;
const VER_BUILDNUMBER: u32 = 0x04;
const VER_PLATFORMID: u32 = 0x08;
const VER_SP_MINORVERSION: u32 = 0x10;
const VER_SPMAJOR: u32 = 0x20;
const VER_SUITENAME: u32 = 0x40;
const VER_PRODUCT_TYPE: u32 = 0x80;
const ERROR_OLD_WIN_VERSION: u32 = 1150;

// Tequila currently presents a Windows 10 workstation environment.
const GUEST_VERSION: [u32; 8] = [0, 10, 19045, 2, 0, 0, 0, 1];

pub(super) fn register<'h, H: Host + Sync>(
    registry: &mut Registry<'h>,
    state: &Arc<ProcessState<'h, H>>,
) {
    registry.register(
        "VERSION.CONDITION.SET",
        Evidence::Documented,
        DLLS,
        "VerSetConditionMask",
        3,
        |call| {
            let mut mask = call.u64(0);
            let type_mask = call.u64(1) as u32;
            let condition = call.u64(2) as u8 as u64 & 0b111;
            for bit in 0..8 {
                if type_mask & (1 << bit) != 0 {
                    let shift = bit * 3;
                    mask = (mask & !(0b111u64 << shift)) | (condition << shift);
                }
            }
            call.set_return_u64(mask);
        },
    );

    registry.register(
        "VERSION.LOCALE.SET",
        Evidence::Documented,
        DLLS,
        "SetThreadLocale",
        1,
        |call| call.set_return_u64(u64::from(call.u64(0) != 0)),
    );
    registry.register(
        "VERSION.LOCALE.GET",
        Evidence::Documented,
        DLLS,
        "GetThreadLocale",
        0,
        |call| call.set_return_u64(0x0409),
    );
    for (name, value) in [
        ("GetACP", 1252u64),
        ("GetOEMCP", 437u64),
        ("GetConsoleCP", 437u64),
        ("GetUserDefaultLCID", 0x0409u64),
        ("GetUserDefaultUILanguage", 0x0409u64),
        ("GetSystemDefaultUILanguage", 0x0409u64),
    ] {
        registry.register(
            "VERSION.LOCALE.INFO",
            Evidence::Documented,
            DLLS,
            name,
            0,
            move |call| {
                call.set_return_u64(value);
            },
        );
    }
    registry.register(
        "VERSION.LOCALE.VALIDATE",
        Evidence::Documented,
        DLLS,
        "IsValidLocale",
        2,
        |call| call.set_return_u64(u64::from(call.u64(0) != 0)),
    );
    registry.register(
        "VERSION.LOCALE.VALIDATE",
        Evidence::Documented,
        DLLS,
        "IsValidCodePage",
        1,
        |call| call.set_return_u64(u64::from(call.u64(0) != 0)),
    );

    registry.register(
        "VERSION.LEGACY.GET",
        Evidence::Documented,
        DLLS,
        "GetVersion",
        0,
        |call| call.set_return_u64((19045u64 << 16) | 10),
    );

    for name in ["GetSystemInfo", "GetNativeSystemInfo"] {
        let s = state.clone();
        registry.register(
            "SYSTEM.INFO",
            Evidence::Documented,
            DLLS,
            name,
            1,
            move |call| {
                let mut info = [0u8; 48];
                info[0..2].copy_from_slice(&9u16.to_le_bytes());
                info[4..8].copy_from_slice(&4096u32.to_le_bytes());
                info[8..16].copy_from_slice(&0x10000u64.to_le_bytes());
                info[16..24].copy_from_slice(&0x0000_7fff_ffff_ffffu64.to_le_bytes());
                info[24..32].copy_from_slice(&1u64.to_le_bytes());
                info[32..36].copy_from_slice(&1u32.to_le_bytes());
                info[36..40].copy_from_slice(&8664u32.to_le_bytes());
                info[40..44].copy_from_slice(&65536u32.to_le_bytes());
                info[44..46].copy_from_slice(&6u16.to_le_bytes());
                if call.u64(0) == 0 || s.host.write(call.u64(0) as usize, &info).is_err() {
                    s.set_last_error(ERROR_NOACCESS);
                }
                call.set_return_u64(0);
            },
        );
    }

    let s = state.clone();
    registry.register(
        VERIFY,
        Evidence::Documented,
        DLLS,
        "VerifyVersionInfoW",
        3,
        move |call| {
            verify(&s, call);
        },
    );
}

fn verify<H: Host>(state: &ProcessState<'_, H>, call: &mut ImportCall) {
    let ptr = call.u64(0);
    let type_mask = call.u64(1) as u32;
    let condition_mask = call.u64(2);
    // OSVERSIONINFOEXW is 284 bytes on both 32-bit and 64-bit Windows.
    let Some(bytes) = read_bytes(state, ptr, 284) else {
        return fail(state, call, ERROR_INVALID_PARAMETER);
    };
    if u32_at(&bytes, 0) != 284 {
        return fail(state, call, ERROR_INVALID_PARAMETER);
    }

    let requested = [
        u32_at(&bytes, 8),
        u32_at(&bytes, 4),
        u32_at(&bytes, 12),
        u32_at(&bytes, 16),
        u32::from(u16::from_le_bytes(bytes[278..280].try_into().unwrap())),
        u32::from(u16::from_le_bytes(bytes[276..278].try_into().unwrap())),
        u32::from(u16::from_le_bytes(bytes[280..282].try_into().unwrap())),
        u32::from(bytes[282]),
    ];
    let masks = [
        VER_MINORVERSION,
        VER_MAJORVERSION,
        VER_BUILDNUMBER,
        VER_PLATFORMID,
        VER_SP_MINORVERSION,
        VER_SPMAJOR,
        VER_SUITENAME,
        VER_PRODUCT_TYPE,
    ];
    for (i, bit) in masks.into_iter().enumerate() {
        if type_mask & bit == 0 {
            continue;
        }
        let condition = ((condition_mask >> (i * 3)) & 7) as u32;
        let current = GUEST_VERSION[i];
        let wanted = requested[i];
        let matches = match condition {
            1 => current == wanted,
            2 => current > wanted,
            3 => current >= wanted,
            4 => current < wanted,
            5 => current <= wanted,
            6 if i == 6 => current & wanted == wanted,
            7 if i == 6 => current & wanted != 0,
            _ => return fail(state, call, ERROR_INVALID_PARAMETER),
        };
        if !matches {
            return fail(state, call, ERROR_OLD_WIN_VERSION);
        }
    }
    state.set_last_error(0);
    call.set_return_u64(1);
}

fn fail<H: Host>(state: &ProcessState<'_, H>, call: &mut ImportCall, code: u32) {
    state.set_last_error(code);
    call.set_return_u64(0);
}

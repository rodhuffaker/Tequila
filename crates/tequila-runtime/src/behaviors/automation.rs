//! The subset of OLE Automation's VARIANT helpers used during application
//! startup. Numeric and string scalar conversions are handled here; complex
//! arrays, records, and locale-specific date parsing remain unsupported.

use std::sync::Arc;

use tequila_abi::ImportCall;
use tequila_host::Host;

use super::{guest::read_wide, state::ProcessState, window::read_bytes};
use crate::{evidence::Evidence, registry::Registry};

const DLLS: &[&str] = &["oleaut32.dll"];
const S_OK: u64 = 0;
const DISP_E_TYPEMISMATCH: u64 = 0x8002_0005;
const DISP_E_OVERFLOW: u64 = 0x8002_000A;
const VARCMP_LT: u64 = 0;
const VARCMP_EQ: u64 = 1;
const VARCMP_GT: u64 = 2;
const VARCMP_NULL: u64 = 3;
const MAX_STRING: usize = 32_767;

#[derive(Clone, Copy)]
enum Operation {
    Neg,
    Not,
    Add,
    Sub,
    Mul,
    Div,
    Idiv,
    Mod,
    And,
    Or,
    Xor,
}

#[derive(Clone, Copy)]
enum Scalar {
    Integer(i64, u16),
    Float(f64, u16),
}

impl Scalar {
    fn number(self) -> f64 {
        match self {
            Self::Integer(value, 6) => value as f64 / 10_000.0,
            Self::Integer(value, _) => value as f64,
            Self::Float(value, _) => value,
        }
    }

    fn integer(self) -> Option<i64> {
        match self {
            Self::Integer(value, 6) => Some(value / 10_000),
            Self::Integer(value, _) => Some(value),
            Self::Float(value, _) if value.is_finite() => Some(value as i64),
            Self::Float(_, _) => None,
        }
    }
}

pub(super) fn register<'h, H: Host + Sync>(
    registry: &mut Registry<'h>,
    state: &Arc<ProcessState<'h, H>>,
) {
    let s = state.clone();
    registry.register(
        "OLE.VARIANT.COPY",
        Evidence::Documented,
        DLLS,
        "VariantCopy",
        2,
        move |call| variant_copy(&s, call),
    );
    let s = state.clone();
    registry.register(
        "OLE.VARIANT.CLEAR",
        Evidence::Documented,
        DLLS,
        "VariantClear",
        1,
        move |call| variant_clear(&s, call),
    );
    let s = state.clone();
    registry.register(
        "OLE.VARIANT.CHANGE_TYPE",
        Evidence::Documented,
        DLLS,
        "VariantChangeTypeEx",
        5,
        move |call| change_type(&s, call),
    );

    for (name, operation, arity) in [
        ("VarNeg", Operation::Neg, 2),
        ("VarNot", Operation::Not, 2),
        ("VarAdd", Operation::Add, 3),
        ("VarSub", Operation::Sub, 3),
        ("VarMul", Operation::Mul, 3),
        ("VarDiv", Operation::Div, 3),
        ("VarIdiv", Operation::Idiv, 3),
        ("VarMod", Operation::Mod, 3),
        ("VarAnd", Operation::And, 3),
        ("VarOr", Operation::Or, 3),
        ("VarXor", Operation::Xor, 3),
    ] {
        let s = state.clone();
        registry.register(
            "OLE.VARIANT.OP",
            Evidence::Documented,
            DLLS,
            name,
            arity,
            move |call| variant_op(&s, call, operation),
        );
    }
    let s = state.clone();
    registry.register(
        "OLE.VARIANT.COMPARE",
        Evidence::Documented,
        DLLS,
        "VarCmp",
        4,
        move |call| {
            let left = read_scalar(&s, call.u64(0) as usize);
            let right = read_scalar(&s, call.u64(1) as usize);
            let result = match (left, right) {
                (Some(a), Some(b)) => a
                    .number()
                    .partial_cmp(&b.number())
                    .map(|order| match order {
                        std::cmp::Ordering::Less => VARCMP_LT,
                        std::cmp::Ordering::Equal => VARCMP_EQ,
                        std::cmp::Ordering::Greater => VARCMP_GT,
                    })
                    .unwrap_or(VARCMP_NULL),
                _ => VARCMP_NULL,
            };
            call.set_return_u64(result);
        },
    );

    for (name, kind) in [
        ("VarI4FromStr", 3u16),
        ("VarR4FromStr", 4),
        ("VarR8FromStr", 5),
        ("VarDateFromStr", 7),
        ("VarCyFromStr", 6),
        ("VarBoolFromStr", 11),
    ] {
        let s = state.clone();
        registry.register(
            "OLE.VARIANT.PARSE",
            Evidence::Documented,
            DLLS,
            name,
            4,
            move |call| parse_variant_string(&s, call, kind),
        );
    }

    for (name, kind) in [
        ("VarBstrFromCy", 6u16),
        ("VarBstrFromDate", 7),
        ("VarBstrFromBool", 11),
    ] {
        let s = state.clone();
        registry.register(
            "OLE.VARIANT.TO_BSTR",
            Evidence::Documented,
            DLLS,
            name,
            4,
            move |call| scalar_to_bstr(&s, call, kind),
        );
    }
}

fn variant_copy<H: Host>(state: &ProcessState<'_, H>, call: &mut ImportCall) {
    let (destination, source) = (call.u64(0) as usize, call.u64(1) as usize);
    if destination == 0 || source == 0 {
        return call.set_return_u64(0x8000_4003);
    }
    let mut value = [0u8; 24];
    if state.host.read(source, &mut value).is_err() {
        return call.set_return_u64(0x8000_4003);
    }
    if u16::from_le_bytes([value[0], value[1]]) == 8 {
        let source_bstr = u64::from_le_bytes(value[8..16].try_into().unwrap()) as usize;
        if source_bstr != 0 {
            let mut length = [0u8; 4];
            if source_bstr < 4 || state.host.read(source_bstr - 4, &mut length).is_err() {
                return call.set_return_u64(0x8000_4003);
            }
            let length = u32::from_le_bytes(length) as usize;
            let Some(total) = length.checked_add(6) else {
                return call.set_return_u64(DISP_E_OVERFLOW);
            };
            let Some(heap) = state.heaps.process_heap().ok() else {
                return call.set_return_u64(DISP_E_OVERFLOW);
            };
            let Some(base) = state.heaps.alloc(heap, total, true).ok() else {
                return call.set_return_u64(DISP_E_OVERFLOW);
            };
            let mut bytes = vec![0u8; total];
            if state.host.read(source_bstr - 4, &mut bytes).is_err()
                || state.host.write(base, &bytes).is_err()
            {
                let _ = state.heaps.free(heap, base);
                return call.set_return_u64(0x8000_4003);
            }
            value[8..16].copy_from_slice(&((base + 4) as u64).to_le_bytes());
        }
    }
    if state.host.write(destination, &value).is_err() {
        call.set_return_u64(0x8000_4003);
    } else {
        call.set_return_u64(S_OK);
    }
}

fn variant_clear<H: Host>(state: &ProcessState<'_, H>, call: &mut ImportCall) {
    let variant = call.u64(0) as usize;
    if variant == 0 {
        return call.set_return_u64(0x8000_4003);
    }
    let mut header = [0u8; 16];
    if state.host.read(variant, &mut header).is_err() {
        return call.set_return_u64(0x8000_4003);
    }
    if u16::from_le_bytes([header[0], header[1]]) == 8 {
        let bstr = u64::from_le_bytes(header[8..16].try_into().unwrap()) as usize;
        if bstr != 0 && bstr >= 4 {
            if let Ok(heap) = state.heaps.process_heap() {
                let _ = state.heaps.free(heap, bstr - 4);
            }
        }
    }
    let empty = [0u8; 24];
    if state.host.write(variant, &empty).is_err() {
        call.set_return_u64(0x8000_4003);
    } else {
        call.set_return_u64(S_OK);
    }
}

fn read_scalar<H: Host>(state: &ProcessState<'_, H>, address: usize) -> Option<Scalar> {
    let bytes = read_bytes(state, address as u64, 16)?;
    let vt = u16::from_le_bytes(bytes[0..2].try_into().ok()?);
    let raw = u64::from_le_bytes(bytes[8..16].try_into().ok()?);
    Some(match vt {
        2 => Scalar::Integer(raw as i16 as i64, vt),
        3 | 22 => Scalar::Integer(raw as i32 as i64, vt),
        16 => Scalar::Integer(raw as i8 as i64, vt),
        17 => Scalar::Integer(raw as u8 as i64, vt),
        18 => Scalar::Integer(raw as u16 as i64, vt),
        19 | 23 => Scalar::Integer(raw as u32 as i64, vt),
        20 => Scalar::Integer(raw as i64, vt),
        21 => Scalar::Integer(raw as i64, vt),
        4 => Scalar::Float(f32::from_bits(raw as u32) as f64, vt),
        5 | 7 => Scalar::Float(f64::from_bits(raw), vt),
        6 => Scalar::Integer(raw as i64, vt), // CY is scaled by 10,000.
        11 => Scalar::Integer(raw as i16 as i64, vt),
        8 => {
            let pointer = raw as usize;
            if pointer == 0 {
                Scalar::Integer(0, 8)
            } else {
                let length = state.host_u32((pointer - 4) as u64)? as usize / 2;
                if length > MAX_STRING {
                    return None;
                }
                let text = read_wide(state.host, pointer, length + 1).ok()?;
                Scalar::Float(text.trim().parse().ok()?, 8)
            }
        }
        _ => return None,
    })
}

fn variant_op<H: Host>(state: &ProcessState<'_, H>, call: &mut ImportCall, op: Operation) {
    let (left_ptr, right_ptr, result_ptr) = if matches!(op, Operation::Neg | Operation::Not) {
        (call.u64(0) as usize, 0, call.u64(1) as usize)
    } else {
        (
            call.u64(0) as usize,
            call.u64(1) as usize,
            call.u64(2) as usize,
        )
    };
    let (Some(left), Some(right)) = (
        read_scalar(state, left_ptr),
        if right_ptr == 0 {
            Some(Scalar::Integer(0, 3))
        } else {
            read_scalar(state, right_ptr)
        },
    ) else {
        call.set_return_u64(DISP_E_TYPEMISMATCH);
        return;
    };
    let integer_result = matches!(left, Scalar::Integer(..))
        && matches!(right, Scalar::Integer(..))
        && !matches!(op, Operation::Div);
    let result = if integer_result {
        let a = left.integer().unwrap_or(0);
        let b = right.integer().unwrap_or(0);
        let computed = match op {
            Operation::Neg => a.checked_neg(),
            Operation::Not => Some(!a),
            Operation::Add => a.checked_add(b),
            Operation::Sub => a.checked_sub(b),
            Operation::Mul => a.checked_mul(b),
            Operation::Idiv => a.checked_div(b),
            Operation::Mod => a.checked_rem(b),
            Operation::And => Some(a & b),
            Operation::Or => Some(a | b),
            Operation::Xor => Some(a ^ b),
            Operation::Div => None,
        };
        computed.map(|value| Scalar::Integer(value, 20))
    } else {
        let a = left.number();
        let b = right.number();
        let value = match op {
            Operation::Neg => -a,
            Operation::Add => a + b,
            Operation::Sub => a - b,
            Operation::Mul => a * b,
            Operation::Div if b != 0.0 => a / b,
            _ => f64::NAN,
        };
        value.is_finite().then_some(Scalar::Float(value, 5))
    };
    let Some(result) = result else {
        call.set_return_u64(DISP_E_OVERFLOW);
        return;
    };
    let Some(bytes) = scalar_variant(result) else {
        call.set_return_u64(DISP_E_OVERFLOW);
        return;
    };
    if result_ptr == 0 || state.host.write(result_ptr, &bytes).is_err() {
        call.set_return_u64(DISP_E_TYPEMISMATCH);
    } else {
        call.set_return_u64(S_OK);
    }
}

fn scalar_variant(value: Scalar) -> Option<[u8; 16]> {
    let mut out = [0u8; 16];
    match value {
        Scalar::Integer(value, 20) => {
            out[0..2].copy_from_slice(&20u16.to_le_bytes());
            out[8..16].copy_from_slice(&value.to_le_bytes());
        }
        Scalar::Float(value, 5) if value.is_finite() => {
            out[0..2].copy_from_slice(&5u16.to_le_bytes());
            out[8..16].copy_from_slice(&value.to_bits().to_le_bytes());
        }
        _ => return None,
    }
    Some(out)
}

fn parse_variant_string<H: Host>(state: &ProcessState<'_, H>, call: &mut ImportCall, kind: u16) {
    let (source, output) = (call.u64(0) as usize, call.u64(3) as usize);
    let Ok(text) = read_wide(state.host, source, MAX_STRING) else {
        call.set_return_u64(DISP_E_TYPEMISMATCH);
        return;
    };
    let text = text.trim();
    let result = match kind {
        3 => text
            .parse::<i32>()
            .map(|v| (v as u32 as u64, 4))
            .map_err(|_| ()),
        4 => text
            .parse::<f32>()
            .map(|v| (v.to_bits() as u64, 4))
            .map_err(|_| ()),
        5 | 7 => text
            .parse::<f64>()
            .map(|v| (v.to_bits(), 8))
            .map_err(|_| ()),
        6 => text
            .parse::<f64>()
            .map(|v| ((v * 10_000.0) as i64 as u64, 8))
            .map_err(|_| ()),
        11 => match text.to_ascii_lowercase().as_str() {
            "true" | "-1" => Ok((u16::MAX as u64, 2)),
            "false" | "0" => Ok((0, 2)),
            _ => Err(()),
        },
        _ => Err(()),
    };
    let Ok((value, width)) = result else {
        call.set_return_u64(DISP_E_TYPEMISMATCH);
        return;
    };
    if output == 0
        || state
            .host
            .write(output, &value.to_le_bytes()[..width])
            .is_err()
    {
        call.set_return_u64(DISP_E_TYPEMISMATCH);
    } else {
        call.set_return_u64(S_OK);
    }
}

fn scalar_to_bstr<H: Host>(state: &ProcessState<'_, H>, call: &mut ImportCall, kind: u16) {
    let (value, out_ptr) = (call.u64(0), call.u64(3) as usize);
    let Some(scalar) = scalar_from_arg(value, kind) else {
        call.set_return_u64(DISP_E_TYPEMISMATCH);
        return;
    };
    let text = match kind {
        6 => format!("{:.4}", scalar.number()),
        7 => scalar.number().to_string(),
        11 => if value as u16 == 0 { "False" } else { "True" }.to_string(),
        _ => unreachable!(),
    };
    let Some(ptr) = alloc_bstr(state, &text) else {
        call.set_return_u64(DISP_E_OVERFLOW);
        return;
    };
    if out_ptr == 0
        || state
            .host
            .write(out_ptr, &(ptr as u64).to_le_bytes())
            .is_err()
    {
        call.set_return_u64(DISP_E_TYPEMISMATCH);
    } else {
        call.set_return_u64(S_OK);
    }
}

fn scalar_from_arg(raw: u64, kind: u16) -> Option<Scalar> {
    Some(match kind {
        6 => Scalar::Integer(raw as i64, 6),
        7 => Scalar::Float(f64::from_bits(raw), 7),
        11 => Scalar::Integer(raw as i16 as i64, 11),
        _ => return None,
    })
}

fn alloc_bstr<H: Host>(state: &ProcessState<'_, H>, text: &str) -> Option<usize> {
    let utf16: Vec<u16> = text.encode_utf16().collect();
    let bytes = utf16.len().checked_mul(2)?;
    let heap = state.heaps.process_heap().ok()?;
    let base = state.heaps.alloc(heap, bytes.checked_add(6)?, true).ok()?;
    state.host.write(base, &(bytes as u32).to_le_bytes()).ok()?;
    let payload: Vec<u8> = utf16
        .iter()
        .flat_map(|c| c.to_le_bytes())
        .chain([0, 0])
        .collect();
    state.host.write(base + 4, &payload).ok()?;
    Some(base + 4)
}

fn change_type<H: Host>(state: &ProcessState<'_, H>, call: &mut ImportCall) {
    let (destination, source, target) = (
        call.u64(0) as usize,
        call.u64(1) as usize,
        call.u64(4) as u16,
    );
    let Some(value) = read_scalar(state, source) else {
        call.set_return_u64(DISP_E_TYPEMISMATCH);
        return;
    };
    let number = value.number();
    let mut out = [0u8; 16];
    let ok = match target {
        2 => i16::try_from(number as i64)
            .map(|v| {
                out[..2].copy_from_slice(&2u16.to_le_bytes());
                out[8..10].copy_from_slice(&v.to_le_bytes());
            })
            .is_ok(),
        3 | 22 => i32::try_from(number as i64)
            .map(|v| {
                out[..2].copy_from_slice(&target.to_le_bytes());
                out[8..12].copy_from_slice(&v.to_le_bytes());
            })
            .is_ok(),
        4 => {
            out[..2].copy_from_slice(&4u16.to_le_bytes());
            out[8..12].copy_from_slice(&(number as f32).to_bits().to_le_bytes());
            true
        }
        5 | 7 => {
            out[..2].copy_from_slice(&target.to_le_bytes());
            out[8..16].copy_from_slice(&number.to_bits().to_le_bytes());
            true
        }
        6 => {
            out[..2].copy_from_slice(&6u16.to_le_bytes());
            out[8..16].copy_from_slice(&((number * 10_000.0) as i64).to_le_bytes());
            true
        }
        11 => {
            out[..2].copy_from_slice(&11u16.to_le_bytes());
            out[8..10].copy_from_slice(&(if number == 0.0 { 0i16 } else { -1i16 }).to_le_bytes());
            true
        }
        _ => false,
    };
    if !ok {
        call.set_return_u64(DISP_E_TYPEMISMATCH);
    } else if destination == 0 || state.host.write(destination, &out).is_err() {
        call.set_return_u64(DISP_E_TYPEMISMATCH);
    } else {
        call.set_return_u64(S_OK);
    }
}

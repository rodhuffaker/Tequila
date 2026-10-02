//! ComboBoxEx32 forwards ordinary combo behavior through the native combo
//! implementation and adapts its extended item records.
use super::{combobox, controls, state::ProcessState, window};
use tequila_host::Host;

const INSERT_A: u32 = 0x401;
const GET_A: u32 = 0x404;
const SET_A: u32 = 0x405;
const GET_COMBO: u32 = 0x406;
const GET_EDIT: u32 = 0x407;
const INSERT_W: u32 = 0x40b;
const SET_W: u32 = 0x40c;
const GET_W: u32 = 0x40d;
const CBEIF_TEXT: u32 = 1;
const CBEIF_LPARAM: u32 = 0x20;

fn read_u32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}
fn read_i64(b: &[u8], o: usize) -> i64 {
    i64::from_le_bytes(b[o..o + 8].try_into().unwrap())
}
fn read_u64(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().unwrap())
}

pub(super) fn proc<H: Host>(
    s: &ProcessState<'_, H>,
    hwnd: u64,
    m: u32,
    w: u64,
    l: u64,
) -> Result<u64, window::GuestExit> {
    if matches!(m, INSERT_A | INSERT_W | GET_A | GET_W | SET_A | SET_W) {
        let wide = matches!(m, INSERT_W | GET_W | SET_W);
        let Some(b) = window::read_bytes(s, l, 56) else {
            return Ok(u64::MAX);
        };
        let mask = read_u32(&b, 0);
        let index = read_i64(&b, 8);
        if m == INSERT_A || m == INSERT_W {
            if mask & CBEIF_TEXT != 0 {
                let ptr = read_u64(&b, 16);
                let Some(text) = window::read_text(s, wide, ptr) else {
                    return Ok(u64::MAX);
                };
                let Ok(scratch) = window::Scratch::text(
                    s,
                    &text,
                    controls::info(s, hwnd).is_some_and(|i| i.unicode),
                ) else {
                    return Ok(u64::MAX);
                };
                let add = if index < 0 { u64::MAX } else { index as u64 };
                let result = combobox::combobox_proc(
                    s,
                    hwnd,
                    if index < 0 { 0x143 } else { 0x14a },
                    add,
                    scratch.addr(),
                )?;
                if result == u64::MAX {
                    return Ok(result);
                }
                if mask & CBEIF_LPARAM != 0 {
                    combobox::combobox_proc(s, hwnd, 0x151, result, read_u64(&b, 48))?;
                }
                return Ok(result);
            }
            return Ok(u64::MAX);
        }
        if index < 0 {
            return Ok(0);
        }
        let i = index as u64;
        if m == SET_A || m == SET_W {
            if mask & CBEIF_TEXT != 0 {
                let ptr = read_u64(&b, 16);
                let Some(text) = window::read_text(s, wide, ptr) else {
                    return Ok(0);
                };
                let Ok(scratch) = window::Scratch::text(
                    s,
                    &text,
                    controls::info(s, hwnd).is_some_and(|i| i.unicode),
                ) else {
                    return Ok(0);
                };
                if combobox::combobox_proc(s, hwnd, 0x143, u64::MAX, scratch.addr())? == u64::MAX {
                    return Ok(0);
                }
            }
            if mask & CBEIF_LPARAM != 0 {
                return Ok(u64::from(
                    combobox::combobox_proc(s, hwnd, 0x151, i, read_u64(&b, 48))? != u64::MAX,
                ));
            }
            return Ok(1);
        }
        let value = if mask & CBEIF_LPARAM != 0 {
            combobox::combobox_proc(s, hwnd, 0x150, i, 0)?
        } else {
            0
        };
        if mask & CBEIF_LPARAM != 0 {
            let mut out = b.clone();
            out[48..56].copy_from_slice(&value.to_le_bytes());
            if s.host.write(l as usize, &out).is_err() {
                return Ok(0);
            }
        }
        return Ok(1);
    }
    match m {
        GET_COMBO | GET_EDIT => Ok(if m == GET_COMBO {
            hwnd
        } else {
            controls::with(s, hwnd, |c| c.combo.edit)
        }),
        _ => combobox::combobox_proc(s, hwnd, m, w, l),
    }
}

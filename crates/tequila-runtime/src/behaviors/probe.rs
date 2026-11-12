//! In-process software breakpoints for investigating guest code that no
//! debugger can reach.
//!
//! RootsMagic's FireMonkey grid computes a collapsed row-element height deep in
//! overlapping-instruction, non-standard-frame Delphi code that defeats every
//! gdb unwinding method, in an app too multi-threaded for gdb's `record`. But
//! Tequila runs the guest in its own address space and already turns a guest
//! `SIGTRAP` into a delivered fault (see `tequila_host::faults` and the
//! `EXCEPTION.FAULT` handler in `seh.rs`), so it can set and service its own
//! `int3` breakpoints from inside the process, with full guest-memory access
//! and without ptrace.
//!
//! On an entry hit, the original byte is restored and the hit is dumped. A
//! temporary breakpoint is placed at the function's return address. When the
//! function returns, that breakpoint restores its original byte and re-arms the
//! entry breakpoint. This avoids relying on TF single-stepping, which the
//! runtime's resume trampoline does not restore from EFLAGS. Dump and patch
//! operations run in `EXCEPTION.FAULT` behavior, never in signal context.
//!
//! Enabled only when `TEQUILA_PROBE_BP` is set, so there is no cost to an
//! ordinary run. This is a diagnostic tool, not a product feature: it tolerates
//! the occasional missed hit from the tiny window where another thread could
//! run the restored instruction, which is acceptable for sampling and keeps the
//! servicing simple.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{BufWriter, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use tequila_abi::{ImportCall, CONTEXT_SIZE};
use tequila_host::{FaultFrame, Host, Protection};
use tequila_unwind::Context;

use super::seh::{at, context_into_bytes, CONTEXT_CAPTURED};
use super::state::ProcessState;
use super::window::{read_bytes, write_bytes};

/// The one-byte `int3` opcode a software breakpoint patches in.
const INT3: u8 = 0xcc;
struct ReturnBreakpoint {
    original: u8,
    targets: Vec<u64>,
}

/// Everything the probe needs for the life of the process, built once from the
/// environment.
struct Probe {
    /// Each armed address and the original byte the `int3` replaced.
    breakpoints: Mutex<HashMap<u64, u8>>,
    /// Temporary return sites used to re-arm entry breakpoints.
    return_breakpoints: Mutex<HashMap<u64, ReturnBreakpoint>>,
    /// Where hits are written, one line each.
    out: Mutex<BufWriter<File>>,
    /// Hits recorded so far; the probe disarms itself once it reaches `max`.
    hits: AtomicU64,
    /// All breakpoint entries, including ones omitted by the height filter.
    seen: AtomicU64,
    /// Stop after this many hits so a hot breakpoint cannot fill the disk.
    max: u64,
    /// Optional maximum rectangle height to log, while retaining a small
    /// number of ordinary samples for comparison.
    height_max: Option<f32>,
    keep_ordinary: u64,
    /// Optional RBP-relative float to use for height filtering and logging.
    height_rbp_offset: Option<u64>,
    /// When set, this stack offset contains a pointer to the rectangle of
    /// interest; otherwise the configured argument register is used.
    rect_stack_offset: Option<u64>,
    /// General-purpose register index holding the rectangle pointer when no
    /// stack offset is configured. Defaults to `rdx` (Windows x64 arg 2).
    rect_register: usize,
    /// Optional offset from RBP to a pointer to an upstream rectangle.
    rbp_rect_pointer_offset: Option<u64>,
    /// Optional offset from RBP to an upstream rectangle stored inline.
    rbp_rect_value_offset: Option<u64>,
    /// Optional instruction after the probed call, used to re-arm when the
    /// current stack frame has no usable return address.
    rearm_at: Option<u64>,
    /// Addresses whose `int3` has actually been written into the guest. A
    /// breakpoint in a dynamically-loaded DLL (e.g. one brought in by
    /// `LoadLibrary`) is not mappable at process start, so `arm` is re-run on
    /// each module load and patches only the addresses not already in here.
    armed_addrs: Mutex<HashSet<u64>>,
}

/// Reads a probe setting from the host environment or, failing that, the
/// guest's `--env`, so a run can be configured either way.
fn setting<H: Host + Sync>(s: &ProcessState<'_, H>, name: &str) -> Option<String> {
    std::env::var(name).ok().or_else(|| s.env_get(name))
}

/// Parses `TEQUILA_PROBE_BP` once and, when it is set, builds the probe. The
/// state is only consulted on the first call (to read the guest `--env`); the
/// result is cached for the life of the process.
fn probe<H: Host + Sync>(s: &ProcessState<'_, H>) -> Option<&'static Probe> {
    static PROBE: OnceLock<Option<Probe>> = OnceLock::new();
    PROBE
        .get_or_init(|| {
            let spec = setting(s, "TEQUILA_PROBE_BP")?;
            let breakpoints: HashMap<u64, u8> = spec
                .split([',', ' '])
                .filter(|field| !field.is_empty())
                .filter_map(|field| {
                    let digits = field
                        .trim()
                        .trim_start_matches("0x")
                        .trim_start_matches("0X");
                    u64::from_str_radix(digits, 16).ok()
                })
                // The byte is filled in by `arm`; 0 is a placeholder.
                .map(|address| (address, 0u8))
                .collect();
            if breakpoints.is_empty() {
                eprintln!("tequila: TEQUILA_PROBE_BP set but no addresses parsed");
                return None;
            }
            let path =
                setting(s, "TEQUILA_PROBE_OUT").unwrap_or_else(|| "tequila-probe.log".into());
            let file = match File::create(&path) {
                Ok(file) => file,
                Err(error) => {
                    eprintln!("tequila: cannot create probe output '{path}': {error}");
                    return None;
                }
            };
            let max = setting(s, "TEQUILA_PROBE_MAX")
                .and_then(|value| value.parse().ok())
                .unwrap_or(200_000);
            let height_max =
                setting(s, "TEQUILA_PROBE_HEIGHT_MAX").and_then(|value| value.parse().ok());
            let keep_ordinary = setting(s, "TEQUILA_PROBE_KEEP")
                .and_then(|value| value.parse().ok())
                .unwrap_or(12);
            let height_rbp_offset = setting(s, "TEQUILA_PROBE_HEIGHT_RBP_OFFSET")
                .and_then(|value| parse_offset(&value));
            let rect_stack_offset = setting(s, "TEQUILA_PROBE_RECT_STACK_OFFSET")
                .and_then(|value| parse_offset(&value));
            let rect_register = setting(s, "TEQUILA_PROBE_RECT_REGISTER")
                .and_then(|value| match value.trim().to_ascii_lowercase().as_str() {
                    "rcx" => Some(1),
                    "rdx" => Some(2),
                    "r8" => Some(8),
                    "r9" => Some(9),
                    _ => None,
                })
                .unwrap_or(2);
            let rbp_rect_pointer_offset = setting(s, "TEQUILA_PROBE_RBP_RECT_POINTER_OFFSET")
                .and_then(|value| parse_offset(&value));
            let rbp_rect_value_offset = setting(s, "TEQUILA_PROBE_RBP_RECT_VALUE_OFFSET")
                .and_then(|value| parse_offset(&value));
            let rearm_at =
                setting(s, "TEQUILA_PROBE_REARM_AT").and_then(|value| parse_offset(&value));
            eprintln!(
                "tequila: probe configured for {} breakpoint(s) -> {path} (max {max} samples)",
                breakpoints.len()
            );
            Some(Probe {
                breakpoints: Mutex::new(breakpoints),
                return_breakpoints: Mutex::new(HashMap::new()),
                out: Mutex::new(BufWriter::new(file)),
                hits: AtomicU64::new(0),
                seen: AtomicU64::new(0),
                max,
                height_max,
                keep_ordinary,
                height_rbp_offset,
                rect_stack_offset,
                rect_register,
                rbp_rect_pointer_offset,
                rbp_rect_value_offset,
                rearm_at,
                armed_addrs: Mutex::new(HashSet::new()),
            })
        })
        .as_ref()
}

/// Returns whether any probe breakpoints are configured.
pub(super) fn enabled<H: Host + Sync>(s: &ProcessState<'_, H>) -> bool {
    probe(s).is_some()
}

/// Writes the `int3` bytes into the guest once the runtime has mapped the
/// executable and its static dependencies. The `modules` process hook runs
/// after `ModuleSet::load` and before TLS callbacks, DLL initialization, or the
/// executable entry point, so configured addresses are patched before guest
/// code can reach them.
pub(super) fn arm<H: Host + Sync>(s: &ProcessState<'_, H>) {
    let Some(probe) = probe(s) else { return };
    let mut armed = probe.armed_addrs.lock().expect("probe armed mutex");
    let mut breakpoints = probe.breakpoints.lock().expect("probe breakpoints mutex");
    for (&address, original) in breakpoints.iter_mut() {
        if armed.contains(&address) {
            continue;
        }
        // Not yet mappable (e.g. a DLL not loaded at this point); retry on the
        // next module load rather than warning.
        if let Some(byte) = patch_int3(s, address) {
            *original = byte;
            armed.insert(address);
            eprintln!("tequila: probe armed {address:#x}");
        }
    }
}

/// Services a guest breakpoint or single-step that belongs to the probe.
///
/// Returns `true` when the fault was the probe's and the guest has been resumed
/// (the caller must not raise it as a Windows exception); `false` when it is a
/// genuine guest trap the normal path should handle.
pub(super) fn on_trap<H: Host + Sync>(
    s: &ProcessState<'_, H>,
    call: &mut ImportCall,
    frame: &FaultFrame,
    breakpoint: bool,
) -> bool {
    let Some(probe) = probe(s) else { return false };
    if !breakpoint {
        return false;
    }

    // `rip` is just past the `int3`; the breakpoint was at the byte before it.
    let address = frame.rip.wrapping_sub(1);

    if address == 0x1800_13C40 && std::env::var_os("TEQUILA_PROBE_SKIA_FONT_STYLE").is_some() {
        static FONT_STYLE_LOGS: AtomicU64 = AtomicU64::new(0);
        if FONT_STYLE_LOGS.fetch_add(1, Ordering::Relaxed) < probe.max {
            let object = frame.gpr[1];
            let requested = read_bytes(s, frame.gpr[2], 12);
            let existing_color = read_bytes(s, object.wrapping_add(0x5c), 4)
                .map(|bytes| u32::from_le_bytes(bytes.try_into().expect("text style color")))
                .unwrap_or(0);
            let caller = read_bytes(s, frame.gpr[4], 8)
                .map(|bytes| u64::from_le_bytes(bytes.try_into().expect("return address")))
                .unwrap_or(0);
            if let Some(requested) = requested {
                let weight = u32::from_le_bytes(requested[0..4].try_into().expect("weight"));
                let width = u32::from_le_bytes(requested[4..8].try_into().expect("width"));
                let slant = u32::from_le_bytes(requested[8..12].try_into().expect("slant"));
                if (weight, width, slant) != (400, 5, 0)
                    || FONT_STYLE_LOGS.load(Ordering::Relaxed) <= 24
                {
                    let mut out = probe.out.lock().expect("probe output mutex");
                    let _ = writeln!(out, "SKIA_TEXT_FONT_STYLE object={object:#x} weight={weight} width={width} slant={slant} existing_color={existing_color:#010x} caller={caller:#x}");
                    let _ = out.flush();
                }
            }
        }
    }

    // Temporary FMX text-control probe. FUN_140907170 clips to the control's
    // own bounds at +0x44..+0x50; recording those values ties a Skia paint hit
    // to the control geometry that FMX supplied.
    if address == 0x1409_07170 && std::env::var_os("TEQUILA_PROBE_FMX_TEXT_CONTROL").is_some() {
        static FMX_TEXT_LOGS: AtomicU64 = AtomicU64::new(0);
        if FMX_TEXT_LOGS.fetch_add(1, Ordering::Relaxed) < probe.max {
            let object = frame.gpr[1]; // Windows x64 `this` (RCX)
            let bounds = read_bytes(s, object.wrapping_add(0x44), 16);
            let caller = read_bytes(s, frame.gpr[4], 8)
                .map(|bytes| u64::from_le_bytes(bytes.try_into().expect("return address")))
                .unwrap_or(0);
            if let Some(bounds) = bounds {
                let f = |i: usize| f32::from_le_bytes(bounds[i..i + 4].try_into().expect("f32"));
                let (width, height, x, y) = (f(0), f(4), f(8), f(12));
                let mut out = probe.out.lock().expect("probe output mutex");
                let _ = writeln!(
                    out,
                    "FMX_TEXT_CONTROL object={object:#x} bounds=({width},{height},{x},{y}) caller={caller:#x}"
                );
                let _ = out.flush();
            }
        }
    }

    // Temporary FMX text-dispatch probe. The wrapper at 0x1409073f0 gates
    // the text painter at 0x140907170 through FUN_140011250 and context+0x18.
    if std::env::var_os("TEQUILA_PROBE_FMX_PAINT_GATE").is_some()
        && matches!(address, 0x1409_073F0 | 0x1409_07421 | 0x1409_07170)
    {
        static FMX_GATE_LOGS: AtomicU64 = AtomicU64::new(0);
        if FMX_GATE_LOGS.fetch_add(1, Ordering::Relaxed) < probe.max {
            let (phase, control, context, predicate) = match address {
                0x1409_073F0 => ("dispatch", frame.gpr[1], frame.gpr[2], "pending".to_owned()),
                0x1409_07421 => {
                    let control = read_bytes(s, frame.gpr[5].wrapping_add(0x70), 8)
                        .map(|b| u64::from_le_bytes(b.try_into().expect("saved this")))
                        .unwrap_or(0);
                    let context = read_bytes(s, frame.gpr[5].wrapping_add(0x78), 8)
                        .map(|b| u64::from_le_bytes(b.try_into().expect("saved context")))
                        .unwrap_or(0);
                    ("gate", control, context, format!("{}", frame.gpr[0] & 0xff))
                }
                _ => ("paint", frame.gpr[1], frame.gpr[2], "passed".to_owned()),
            };
            let bounds = read_bytes(s, control.wrapping_add(0x44), 16);
            let rect = bounds
                .map(|b| {
                    (0..4)
                        .map(|i| f32::from_le_bytes(b[i * 4..i * 4 + 4].try_into().expect("f32")))
                        .map(|value| format!("{value}"))
                        .collect::<Vec<_>>()
                        .join(",")
                })
                .unwrap_or_else(|| "unreadable".to_owned());
            let context_state = read_bytes(s, context.wrapping_add(0x18), 4)
                .map(|b| u32::from_le_bytes(b.try_into().expect("context state")).to_string())
                .unwrap_or_else(|| "unreadable".to_owned());
            let paragraph_state = if address == 0x1409_07170 {
                read_bytes(s, control.wrapping_add(0x98), 8)
                    .map(|b| u64::from_le_bytes(b.try_into().expect("paragraph collection")))
                    .map(|collection| {
                        if collection == 0 {
                            return "collection=null".to_owned();
                        }
                        let count = read_bytes(s, collection.wrapping_sub(8), 8)
                            .map(|b| i64::from_le_bytes(b.try_into().expect("paragraph count")))
                            .unwrap_or(-1);
                        let entries = (0..count.clamp(0, 4))
                            .map(|index| {
                                let slot = collection.wrapping_add(0x20 + index as u64 * 48);
                                let paragraph = read_bytes(s, slot, 8)
                                    .map(|b| {
                                        u64::from_le_bytes(b.try_into().expect("paragraph pointer"))
                                    })
                                    .unwrap_or(0);
                                let vtable = read_bytes(s, paragraph, 8)
                                    .map(|b| {
                                        u64::from_le_bytes(b.try_into().expect("paragraph vtable"))
                                    })
                                    .unwrap_or(0);
                                format!("{paragraph:#x}/vtable={vtable:#x}")
                            })
                            .collect::<Vec<_>>()
                            .join(",");
                        format!("collection={collection:#x} count={count} paragraphs=[{entries}]")
                    })
                    .unwrap_or_else(|| "collection-unreadable".to_owned())
            } else {
                String::new()
            };
            let text_fields = if address == 0x1409_07170 {
                (0..0x200u64)
                    .step_by(8)
                    .filter_map(|offset| {
                        let pointer = read_bytes(s, control.wrapping_add(offset), 8)
                            .map(|b| u64::from_le_bytes(b.try_into().expect("field pointer")))?;
                        if pointer < 0x10000 {
                            return None;
                        }
                        let length = read_bytes(s, pointer.wrapping_sub(4), 4)
                            .map(|b| u32::from_le_bytes(b.try_into().expect("string length")))?;
                        if length == 0 || length > 256 || length % 2 != 0 {
                            return None;
                        }
                        let bytes = read_bytes(s, pointer, length as usize)?;
                        let words = bytes
                            .chunks_exact(2)
                            .map(|b| u16::from_le_bytes([b[0], b[1]]))
                            .collect::<Vec<_>>();
                        let value = String::from_utf16_lossy(&words);
                        (value.chars().any(char::is_alphabetic)
                            && value.chars().all(|c| !c.is_control()))
                        .then(|| format!("{offset:#x}={value:?}"))
                    })
                    .take(12)
                    .collect::<Vec<_>>()
                    .join(",")
            } else {
                String::new()
            };
            let caller = read_bytes(s, frame.gpr[4], 8)
                .map(|b| format!("{:#x}", u64::from_le_bytes(b.try_into().expect("return"))))
                .unwrap_or_else(|| "unreadable".to_owned());
            let mut out = probe.out.lock().expect("probe output mutex");
            let _ = writeln!(
                out,
                "FMX_PAINT phase={phase} control={control:#x} context={context:#x} predicate={predicate} context18={context_state} bounds=[{rect}] strings=[{text_fields}] {paragraph_state} caller={caller}"
            );
            let _ = out.flush();
        }
    }

    // Temporary lower-level text-layout draw probe. The FMX paragraph adapter
    // reaches the indirect renderer call at 0x1408c7457 after resolving its
    // layout object and canvas target; logging here ties layout identity and
    // placement to the menu control's painter entry.
    if address == 0x1408_c7457 && std::env::var_os("TEQUILA_PROBE_LAYOUT_DRAW").is_some() {
        static LAYOUT_DRAW_LOGS: AtomicU64 = AtomicU64::new(0);
        if LAYOUT_DRAW_LOGS.fetch_add(1, Ordering::Relaxed) < probe.max {
            let paragraph = frame.gpr[1]; // RCX at the Skia paragraph paint call.
            let metrics = read_bytes(s, paragraph.wrapping_add(0x238), 8)
                .map(|b| {
                    let height = f32::from_le_bytes(b[..4].try_into().expect("paragraph height"));
                    let width = f32::from_le_bytes(b[4..].try_into().expect("paragraph max width"));
                    format!("{width}x{height}")
                })
                .unwrap_or_else(|| "unreadable".to_owned());
            let call_target = read_bytes(s, frame.gpr[3], 8)
                .map(|b| u64::from_le_bytes(b.try_into().expect("renderer target")))
                .unwrap_or(0);
            let vtable = read_bytes(s, paragraph, 8)
                .map(|b| u64::from_le_bytes(b.try_into().expect("paragraph vtable")))
                .unwrap_or(0);
            let paint_impl = read_bytes(s, vtable.wrapping_add(0x18), 8)
                .map(|b| u64::from_le_bytes(b.try_into().expect("paragraph paint impl")))
                .unwrap_or(0);
            let line_run_count = read_bytes(s, paragraph.wrapping_add(0x3c8), 4)
                .map(|b| i32::from_le_bytes(b.try_into().expect("line run count")))
                .unwrap_or(-1);
            let line_run = read_bytes(s, paragraph.wrapping_add(0x3c0), 8)
                .map(|b| u64::from_le_bytes(b.try_into().expect("line run array")))
                .unwrap_or(0);
            let fragments = read_bytes(s, line_run.wrapping_add(0xe0), 16)
                .map(|b| {
                    let begin = u64::from_le_bytes(b[..8].try_into().expect("fragment begin"));
                    let end = u64::from_le_bytes(b[8..].try_into().expect("fragment end"));
                    format!("{begin:#x}..{end:#x}/{}", end.saturating_sub(begin))
                })
                .unwrap_or_else(|| "unreadable".to_owned());
            let canvas = frame.gpr[2];
            let canvas_vtable = read_bytes(s, canvas, 8)
                .map(|b| u64::from_le_bytes(b.try_into().expect("canvas vtable")))
                .unwrap_or(0);
            let canvas_draw_impl = read_bytes(s, canvas_vtable.wrapping_add(8), 8)
                .map(|b| u64::from_le_bytes(b.try_into().expect("canvas draw impl")))
                .unwrap_or(0);
            let x = f32::from_le_bytes(frame.xmm[2].to_le_bytes()[..4].try_into().expect("x"));
            let y = f32::from_le_bytes(frame.xmm[3].to_le_bytes()[..4].try_into().expect("y"));
            let mut out = probe.out.lock().expect("probe output mutex");
            let _ = writeln!(
                out,
                "LAYOUT_DRAW paragraph={paragraph:#x} vtable={vtable:#x} paint_impl={paint_impl:#x} line_runs={line_run_count} line_run={line_run:#x} fragment_range={fragments} canvas={canvas:#x} canvas_vtable={canvas_vtable:#x} canvas_draw_impl={canvas_draw_impl:#x} target={call_target:#x} position=({x},{y}) metrics={metrics}",
            );
            let _ = out.flush();
        }
    }

    if address == 0x1807_53760 && std::env::var_os("TEQUILA_PROBE_TEXT_RUN").is_some() {
        static TEXT_RUN_LOGS: AtomicU64 = AtomicU64::new(0);
        if TEXT_RUN_LOGS.fetch_add(1, Ordering::Relaxed) < probe.max {
            let run = frame.gpr[1];
            let field = |offset: u64, size: usize| {
                read_bytes(s, run.wrapping_add(offset), size)
                    .map(|b| {
                        b.iter()
                            .rev()
                            .fold(0u64, |n, byte| (n << 8) | u64::from(*byte))
                    })
                    .unwrap_or(0)
            };
            let value_ptr = field(0x70, 8);
            let value = read_bytes(s, value_ptr, 8)
                .map(|b| u64::from_le_bytes(b.try_into().expect("run value")))
                .unwrap_or(0);
            let paragraph = field(0, 8);
            let font_count = read_bytes(s, paragraph.wrapping_add(0x2e8), 4)
                .map(|b| u32::from_le_bytes(b.try_into().expect("paragraph font count")))
                .unwrap_or(u32::MAX);
            let glyph_begin = field(0x48, 8);
            let glyph_end = field(0x50, 8);
            let x = f32::from_bits(frame.xmm[2] as u32);
            let y = f32::from_bits(frame.xmm[3] as u32);
            let mut out = probe.out.lock().expect("probe output mutex");
            let _ = writeln!(
                out,
                "TEXT_RUN run={run:#x} paragraph={paragraph:#x} range={:#x}..{:#x} style={:#x} glyphs={glyph_begin:#x}..{glyph_end:#x} glyph_ptr={value_ptr:#x} glyph_value={value:#x} font_count={font_count} cached={} x={x} y={y} caller={:#x}",
                field(8, 8),
                field(0x10, 8),
                field(0x78, 4),
                field(0xdd, 1) != 0,
                read_bytes(s, frame.gpr[4], 8)
                    .map(|b| u64::from_le_bytes(b.try_into().expect("return address")))
                    .unwrap_or(0),
            );
            let _ = out.flush();
        }
    }

    if address == 0x1807_53AF0 && std::env::var_os("TEQUILA_PROBE_TEXT_STYLE").is_some() {
        static TEXT_STYLE_LOGS: AtomicU64 = AtomicU64::new(0);
        if TEXT_STYLE_LOGS.fetch_add(1, Ordering::Relaxed) < probe.max {
            let style = frame.gpr[8];
            let glyph_run = frame.gpr[9];
            let glyph_data = read_bytes(s, glyph_run, 8)
                .map(|b| u64::from_le_bytes(b.try_into().expect("glyph data pointer")))
                .unwrap_or(0);
            let glyph_count = read_bytes(s, glyph_run.wrapping_add(16), 4)
                .map(|b| u32::from_le_bytes(b.try_into().expect("glyph count")))
                .unwrap_or(0);
            let glyph_sequence = read_bytes(s, glyph_data.wrapping_add(0x88), 8)
                .map(|b| u64::from_le_bytes(b.try_into().expect("glyph sequence pointer")))
                .unwrap_or(0);
            let glyph_index = read_bytes(s, glyph_run.wrapping_add(8), 4)
                .map(|b| u32::from_le_bytes(b.try_into().expect("glyph index")))
                .unwrap_or(0);
            let bounds = read_bytes(s, glyph_run.wrapping_add(0x1c), 16)
                .map(|b| {
                    let f = |offset| {
                        f32::from_le_bytes(b[offset..offset + 4].try_into().expect("glyph bound"))
                    };
                    format!("{},{},{},{}", f(0), f(4), f(8), f(12))
                })
                .unwrap_or_else(|| "unreadable".to_owned());
            let glyph_ids_ptr = read_bytes(s, glyph_sequence.wrapping_add(0x80), 8)
                .map(|b| u64::from_le_bytes(b.try_into().expect("glyph IDs pointer")))
                .unwrap_or(0)
                .wrapping_add(u64::from(glyph_index) * 2);
            let glyph_ids = read_bytes(s, glyph_ids_ptr, glyph_count.min(16) as usize * 2)
                .map(|b| {
                    b.chunks_exact(2)
                        .map(|g| format!("{:04x}", u16::from_le_bytes([g[0], g[1]])))
                        .collect::<Vec<_>>()
                        .join(",")
                })
                .unwrap_or_else(|| "unreadable".to_owned());
            let flags = read_bytes(s, style.wrapping_add(0xc0), 1)
                .map(|b| b[0])
                .unwrap_or(0xff);
            let font_style = read_bytes(s, style.wrapping_add(0x14), 4)
                .map(|b| u32::from_le_bytes(b.try_into().expect("font style")))
                .unwrap_or(0);
            let text_color = read_bytes(s, style.wrapping_add(0x5c), 4)
                .map(|b| u32::from_le_bytes(b.try_into().expect("style color")))
                .unwrap_or(0);
            let mode = read_bytes(s, style.wrapping_add(0x118), 1)
                .map(|b| b[0])
                .unwrap_or(0xff);
            let mut out = probe.out.lock().expect("probe output mutex");
            let _ = writeln!(
                out,
                "TEXT_STYLE style={style:#x} flags={flags:#x} font_style={font_style:#010x} text_color={text_color:#010x} mode={mode:#x} glyph_run={glyph_run:#x} glyph_data={glyph_data:#x} glyph_sequence={glyph_sequence:#x} glyph_index={glyph_index} glyph_ids_ptr={glyph_ids_ptr:#x} glyph_count={glyph_count} glyph_ids=[{glyph_ids}] bounds=[{bounds}] caller={:#x}",
                read_bytes(s, frame.gpr[4], 8)
                    .map(|b| u64::from_le_bytes(b.try_into().expect("return address")))
                    .unwrap_or(0),
            );
            let _ = out.flush();
        }
    }

    // A temporary return-site trap means the target has finished executing its
    // first instruction (and the rest of its body). Restore the caller's byte,
    // re-arm target entries, then resume at the return site itself.
    {
        let mut returns = probe
            .return_breakpoints
            .lock()
            .expect("probe return-breakpoint mutex");
        if let Some(return_bp) = returns.remove(&address) {
            if !write_bytes(s, address, &[return_bp.original]) {
                eprintln!("tequila: probe cannot restore return site {address:#x}");
            }
            // The probed function has just returned here: rax (gpr[0]) holds its
            // return value. With TEQUILA_PROBE_RET set, log it so a function
            // that returns 0 for a specific case (e.g. a skipped glyph run) can
            // be caught.
            if std::env::var_os("TEQUILA_PROBE_RET").is_some() {
                let mut out = probe.out.lock().expect("probe output mutex");
                let targets: Vec<String> = return_bp
                    .targets
                    .iter()
                    .map(|t| format!("{t:#x}"))
                    .collect();
                let _ = writeln!(
                    out,
                    "RET site={address:#x} rax={:#x} for=[{}]",
                    frame.gpr[0],
                    targets.join(",")
                );
                let _ = out.flush();
            }
            if probe.hits.load(Ordering::Relaxed) < probe.max {
                let breakpoints = probe.breakpoints.lock().expect("probe breakpoints mutex");
                for target in return_bp.targets {
                    if breakpoints.contains_key(&target) && !write_bytes(s, target, &[INT3]) {
                        eprintln!("tequila: probe cannot re-arm {target:#x}");
                    }
                }
            }
            resume(call, frame, address, frame.eflags);
            return true;
        }
    }

    let original = {
        let breakpoints = probe.breakpoints.lock().expect("probe breakpoints mutex");
        match breakpoints.get(&address) {
            Some(&byte) => byte,
            None => return false,
        }
    };
    let seen = probe.seen.fetch_add(1, Ordering::Relaxed);
    let rect = stack_rect_pointer(s, probe, frame).or(Some(frame.gpr[probe.rect_register]));
    let rbp_height = probe.height_rbp_offset.and_then(|offset| {
        read_bytes(s, frame.gpr[5].wrapping_add(offset), 4)
            .map(|bytes| f32::from_le_bytes(bytes.try_into().expect("4 bytes")))
    });
    let height = rbp_height
        .or_else(|| {
            probe
                .rbp_rect_value_offset
                .and_then(|offset| rect_height(s, frame.gpr[5].wrapping_add(offset)))
        })
        .or_else(|| {
            probe.rbp_rect_pointer_offset.and_then(|offset| {
                let slot = frame.gpr[5].wrapping_add(offset);
                read_bytes(s, slot, 8).and_then(|bytes| {
                    let pointer = u64::from_le_bytes(bytes.try_into().expect("8 bytes"));
                    rect_height(s, pointer)
                })
            })
        })
        .or_else(|| rect.and_then(|pointer| rect_height(s, pointer)));
    let should_log = if address == 0x1409_07170
        && std::env::var_os("TEQUILA_PROBE_FMX_TEXT_CONTROL").is_some()
        || matches!(address, 0x1409_073F0 | 0x1409_07421 | 0x1409_07170)
            && std::env::var_os("TEQUILA_PROBE_FMX_PAINT_GATE").is_some()
        || address == 0x1408_C7457 && std::env::var_os("TEQUILA_PROBE_LAYOUT_DRAW").is_some()
        || address == 0x1800_13C40 && std::env::var_os("TEQUILA_PROBE_SKIA_FONT_STYLE").is_some()
    {
        false
    } else {
        match probe.height_max {
            Some(max) => {
                height.is_some_and(|height| height <= max)
                    || probe.hits.load(Ordering::Relaxed) < probe.keep_ordinary
            }
            None => true,
        }
    };
    if should_log {
        let hit = probe.hits.fetch_add(1, Ordering::Relaxed);
        if hit < probe.max {
            dump(
                s,
                probe,
                frame,
                address,
                seen,
                rect.unwrap_or(frame.gpr[probe.rect_register]),
                rbp_height,
            );
        }
    }
    if !write_bytes(s, address, &[original]) {
        eprintln!("tequila: probe cannot restore {address:#x}");
    }

    // Re-arm only after this call returns, so the original instruction at the
    // entry has certainly run. The runtime's context-resume trampoline does not
    // restore EFLAGS, which prevents using the x86 trap flag for single-step.
    if probe.hits.load(Ordering::Relaxed) < probe.max {
        let return_address = (address == 0x1409_07421)
            .then_some(0x1409_07425)
            .or(probe.rearm_at)
            .or_else(|| {
                read_bytes(s, frame.gpr[4], 8)
                    .map(|bytes| u64::from_le_bytes(bytes.try_into().expect("8 bytes")))
            });
        if let Some(return_address) = return_address {
            if return_address != address {
                let mut returns = probe
                    .return_breakpoints
                    .lock()
                    .expect("probe return-breakpoint mutex");
                if let Some(existing) = returns.get_mut(&return_address) {
                    if !existing.targets.contains(&address) {
                        existing.targets.push(address);
                    }
                } else if !probe
                    .breakpoints
                    .lock()
                    .expect("probe breakpoints mutex")
                    .contains_key(&return_address)
                {
                    if let Some(original) = patch_int3(s, return_address) {
                        returns.insert(
                            return_address,
                            ReturnBreakpoint {
                                original,
                                targets: vec![address],
                            },
                        );
                    } else {
                        eprintln!("tequila: probe cannot set return breakpoint at {return_address:#x}; entry stays disarmed");
                    }
                }
            }
        }
    }
    // Optional diagnostic: at a `sk4d_paint_set_alphaf` breakpoint the per-draw
    // opacity arrives as a scalar `f32` in XMM1. With TEQUILA_PROBE_FORCE_ALPHA
    // set, rewrite an incoming 0.0 to 1.0 so a draw FMX requested at opacity 0
    // becomes visible — this distinguishes "selected label drawn at alpha 0"
    // from "selected label never drawn at all".
    if std::env::var_os("TEQUILA_PROBE_FORCE_ALPHA").is_some() {
        let incoming = f32::from_bits((frame.xmm[1] & 0xFFFF_FFFF) as u32);
        if incoming == 0.0 {
            let mut patched = frame.clone();
            patched.xmm[1] = (frame.xmm[1] & !0xFFFF_FFFFu128) | u128::from(1.0f32.to_bits());
            resume(call, &patched, address, frame.eflags);
            return true;
        }
    }

    resume(call, frame, address, frame.eflags);
    true
}

fn rect_height<H: Host>(s: &ProcessState<'_, H>, pointer: u64) -> Option<f32> {
    let bytes = read_bytes(s, pointer, 16)?;
    let top = f32::from_le_bytes(bytes[4..8].try_into().ok()?);
    let bottom = f32::from_le_bytes(bytes[12..16].try_into().ok()?);
    Some(bottom - top)
}

fn stack_rect_pointer<H: Host>(
    s: &ProcessState<'_, H>,
    probe: &Probe,
    frame: &FaultFrame,
) -> Option<u64> {
    let offset = probe.rect_stack_offset?;
    let bytes = read_bytes(s, frame.gpr[4].wrapping_add(offset), 8)?;
    Some(u64::from_le_bytes(bytes.try_into().ok()?))
}

fn parse_offset(value: &str) -> Option<u64> {
    let value = value.trim();
    value
        .strip_prefix("0x")
        .or_else(|| value.strip_prefix("0X"))
        .map(|digits| u64::from_str_radix(digits, 16).ok())
        .unwrap_or_else(|| value.parse().ok())
}

/// Saves the byte at `address`, makes its page writable, and installs `int3`.
fn patch_int3<H: Host>(s: &ProcessState<'_, H>, address: u64) -> Option<u8> {
    let mut byte = [0u8; 1];
    s.host.read(address as usize, &mut byte).ok()?;
    let page = (address & !0xfff) as usize;
    s.host
        .protect(page, 0x1000, Protection::READ_WRITE_EXECUTE)
        .ok()?;
    write_bytes(s, address, &[INT3]).then_some(byte[0])
}

/// Resumes the guest at `rip` with `eflags`, carrying every other register
/// forward unchanged. Mirrors how the `EXCEPTION.FAULT` handler builds the
/// context it raises in.
fn resume(call: &mut ImportCall, frame: &FaultFrame, rip: u64, eflags: u64) {
    let mut bytes = [0u8; CONTEXT_SIZE];
    let context = Context {
        gpr: frame.gpr,
        rip,
        xmm: frame.xmm,
    };
    context_into_bytes(&context, &mut bytes);
    bytes[at::FLAGS..at::FLAGS + 4].copy_from_slice(&CONTEXT_CAPTURED.to_le_bytes());
    bytes[at::MXCSR..at::MXCSR + 4].copy_from_slice(&frame.mxcsr.to_le_bytes());
    bytes[at::EFLAGS..at::EFLAGS + 4].copy_from_slice(&(eflags as u32).to_le_bytes());
    call.request_resume(&bytes);
}

/// Writes one line describing a breakpoint hit: the registers, the return
/// address and a stack window (to find the caller), and the 16 bytes at `rdx`
/// decoded as a `TRectF` of four `f32`s (the rectangle `FUN_1402c4ba0` builds
/// the cell from, whose height is the value under investigation).
fn dump<H: Host>(
    s: &ProcessState<'_, H>,
    probe: &Probe,
    frame: &FaultFrame,
    address: u64,
    hit: u64,
    rect_pointer: u64,
    rbp_height: Option<f32>,
) {
    let gpr = &frame.gpr;
    let (rcx, rdx, rsp, r8, r9) = (gpr[1], gpr[2], gpr[4], gpr[8], gpr[9]);

    let mut line = String::with_capacity(512);
    line.push_str(&format!(
        "bp={address:#x} hit={hit} tid={} rcx={rcx:#x} rdx={rdx:#x} rectptr={rect_pointer:#x} r8={r8:#x} r9={r9:#x} rsp={rsp:#x}",
        thread()
    ));

    // The rectangle at rdx (4x f32): left, top, right, bottom.
    if let Some(bytes) = read_bytes(s, rect_pointer, 16) {
        let f = |i: usize| f32::from_le_bytes(bytes[i..i + 4].try_into().expect("4 bytes"));
        let (l, t, r, b) = (f(0), f(4), f(8), f(12));
        line.push_str(&format!(" rect=[{l},{t},{r},{b}] w={} h={}", r - l, b - t));
    }

    // Return address and a stack window, to locate the (vtable-dispatched)
    // caller that computed the rectangle.
    if let Some(bytes) = read_bytes(s, rsp, 8 * 96) {
        let quads: Vec<String> = bytes
            .chunks_exact(8)
            .map(|q| format!("{:#x}", u64::from_le_bytes(q.try_into().expect("qword"))))
            .collect();
        line.push_str(&format!(" ret={} stack=[{}]", quads[0], quads.join(",")));
    }

    // The first 0x40 bytes of the object at rcx, the image at rdx, r8, and r9
    // (draw_image_rect's destination rect / translate deltas live in r9/xmm).
    for (name, ptr) in [("rcx", rcx), ("rdx", rdx), ("r8", r8), ("r9", r9)] {
        if let Some(bytes) = read_bytes(s, ptr, 0x40) {
            let quads: Vec<String> = bytes
                .chunks_exact(8)
                .map(|q| format!("{:#x}", u64::from_le_bytes(q.try_into().expect("qword"))))
                .collect();
            line.push_str(&format!(" {name}@=[{}]", quads.join(",")));
        }
    }

    if let Some(offset) = probe.rbp_rect_pointer_offset {
        let slot = frame.gpr[5].wrapping_add(offset);
        if let Some(bytes) = read_bytes(s, slot, 8) {
            let pointer = u64::from_le_bytes(bytes.try_into().expect("8 bytes"));
            if let Some(bytes) = read_bytes(s, pointer, 16) {
                let f = |i: usize| f32::from_le_bytes(bytes[i..i + 4].try_into().expect("4 bytes"));
                let (l, t, r, b) = (f(0), f(4), f(8), f(12));
                line.push_str(&format!(
                    " upstream_rect_ptr={pointer:#x} upstream_rect=[{l},{t},{r},{b}] w={} h={}",
                    r - l,
                    b - t
                ));
            }
        }
    }

    if let Some(offset) = probe.rbp_rect_value_offset {
        let pointer = frame.gpr[5].wrapping_add(offset);
        if let Some(bytes) = read_bytes(s, pointer, 16) {
            let f = |i: usize| f32::from_le_bytes(bytes[i..i + 4].try_into().expect("4 bytes"));
            let (l, t, r, b) = (f(0), f(4), f(8), f(12));
            line.push_str(&format!(
                " rbp_rect@{offset:#x}=[{l},{t},{r},{b}] w={} h={}",
                r - l,
                b - t
            ));
        }
    }

    if let (Some(offset), Some(height)) = (probe.height_rbp_offset, rbp_height) {
        line.push_str(&format!(" rbp_height@{offset:#x}={height}"));
        if let Some(bytes) = read_bytes(s, frame.gpr[5].wrapping_add(offset), 0x30) {
            let floats: Vec<String> = bytes
                .chunks_exact(4)
                .map(|chunk| format!("{}", f32::from_le_bytes(chunk.try_into().expect("4 bytes"))))
                .collect();
            line.push_str(&format!(" rbp_f32=[{}]", floats.join(",")));
        }
    }

    // xmm0..xmm5 raw (volatile float registers, where rect math may live).
    let xmm: Vec<String> = frame.xmm[..6].iter().map(|x| format!("{x:#x}")).collect();
    line.push_str(&format!(" xmm=[{}]", xmm.join(",")));

    // sk4d_canvas_draw_image_rect: the SkPaint is arg 5 at [rsp+0x30], and its
    // SkColor4f (r,g,b,a floats) is at paint+0x30. Dump it to see the colour a
    // glyph is actually drawn with.
    if std::env::var_os("TEQUILA_PROBE_PAINT_COLOR").is_some() {
        if let Some(pbytes) = read_bytes(s, frame.gpr[4].wrapping_add(0x30), 8) {
            let paint = u64::from_le_bytes(pbytes.try_into().expect("8 bytes"));
            if let Some(cbytes) = read_bytes(s, paint.wrapping_add(0x30), 16) {
                let c: Vec<f32> = cbytes
                    .chunks_exact(4)
                    .map(|b| f32::from_le_bytes(b.try_into().expect("4 bytes")))
                    .collect();
                line.push_str(&format!(
                    " paint={paint:#x} color4f=[{:.2},{:.2},{:.2},{:.2}]",
                    c[0], c[1], c[2], c[3]
                ));
            }
        }
    }

    let mut out = probe.out.lock().expect("probe output mutex");
    let _ = writeln!(out, "{line}");
    let _ = out.flush();
}

fn thread() -> u64 {
    u64::from(crate::guest_thread::current_id())
}

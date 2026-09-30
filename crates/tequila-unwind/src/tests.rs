use super::*;
use std::collections::HashMap;

/// A sparse memory of bytes.
#[derive(Default)]
struct Mem(HashMap<u64, u8>);
impl Mem {
    fn put(&mut self, at: u64, bytes: &[u8]) {
        for (i, b) in bytes.iter().enumerate() {
            self.0.insert(at + i as u64, *b);
        }
    }
    fn put_u64(&mut self, at: u64, v: u64) {
        self.put(at, &v.to_le_bytes());
    }
}
impl Memory for Mem {
    fn read(&self, address: u64, buf: &mut [u8]) -> bool {
        for (i, slot) in buf.iter_mut().enumerate() {
            match self.0.get(&(address + i as u64)) {
                Some(b) => *slot = *b,
                None => return false,
            }
        }
        true
    }
}

const BASE: u64 = 0x1_4000_0000;

/// UNWIND_INFO header (version 1) plus `codes` (raw 16-bit words, in the
/// order stored), at `rva`.
fn unwind_info(
    mem: &mut Mem,
    rva: u32,
    flags: u8,
    prolog: u8,
    frame: u8,
    codes: &[u16],
    tail: &[u8],
) {
    let header = 1u32
        | (u32::from(flags) << 3)
        | (u32::from(prolog) << 8)
        | ((codes.len() as u32) << 16)
        | (u32::from(frame) << 24);
    let mut bytes = header.to_le_bytes().to_vec();
    for c in codes {
        bytes.extend(c.to_le_bytes());
    }
    if codes.len() % 2 == 1 {
        bytes.extend([0, 0]);
    }
    bytes.extend(tail);
    mem.put(BASE + u64::from(rva), &bytes);
}

/// `offset | op << 8 | info << 12`
fn code(offset: u8, op: u8, info: u8) -> u16 {
    u16::from(offset) | (u16::from(op) << 8) | (u16::from(info) << 12)
}

#[test]
fn a_function_is_found_by_binary_search_over_its_extent() {
    let table = [
        RuntimeFunction {
            begin: 0x1000,
            end: 0x1040,
            unwind_info: 0x2000,
        },
        RuntimeFunction {
            begin: 0x1040,
            end: 0x1050,
            unwind_info: 0x2010,
        },
        RuntimeFunction {
            begin: 0x1100,
            end: 0x1180,
            unwind_info: 0x2020,
        },
    ];
    assert_eq!(lookup(&table, 0x1000).map(|f| f.unwind_info), Some(0x2000));
    assert_eq!(lookup(&table, 0x103f).map(|f| f.unwind_info), Some(0x2000));
    assert_eq!(lookup(&table, 0x1040).map(|f| f.unwind_info), Some(0x2010));
    assert_eq!(lookup(&table, 0x1060), None, "between functions");
    assert_eq!(lookup(&table, 0x0fff), None, "before the first");
    assert_eq!(lookup(&table, 0x1180), None, "the end is exclusive");
}

#[test]
fn a_frame_with_pushes_and_an_allocation_is_undone() {
    // push rbx; push rsi; sub rsp, 0x28  -- codes in reverse order.
    let mut mem = Mem::default();
    unwind_info(
        &mut mem,
        0x2000,
        0,
        6,
        0,
        &[code(6, 2, 4), code(2, 0, 6), code(1, 0, 3)],
        &[],
    );
    let f = RuntimeFunction {
        begin: 0x1000,
        end: 0x1100,
        unwind_info: 0x2000,
    };
    // Inside the body: rsp points at the 0x28 allocation; above it rsi, rbx, return address.
    let rsp = 0x7000;
    mem.put_u64(rsp + 0x28, 0x1111); // rsi
    mem.put_u64(rsp + 0x30, 0x2222); // rbx
    mem.put_u64(rsp + 0x38, 0x1_4000_5000); // return address
    let mut ctx = Context::default();
    ctx.gpr[RSP] = rsp;
    ctx.rip = BASE + 0x1050;
    let out = virtual_unwind(&mem, BASE, &f, ctx.rip, &mut ctx, true).unwrap();
    assert_eq!(ctx.gpr[6], 0x1111, "rsi");
    assert_eq!(ctx.gpr[3], 0x2222, "rbx");
    assert_eq!(ctx.rip, 0x1_4000_5000);
    assert_eq!(
        ctx.gpr[RSP],
        rsp + 0x28 + 8 + 8 + 8,
        "after the return address is popped"
    );
    assert_eq!(out.establisher_frame, rsp);
    assert_eq!(out.handler, None);
}

#[test]
fn control_inside_the_prolog_undoes_only_what_had_run() {
    // Same function; control is after `push rbx` (offset 1) but before `push rsi`.
    let mut mem = Mem::default();
    unwind_info(
        &mut mem,
        0x2000,
        0,
        6,
        0,
        &[code(6, 2, 4), code(2, 0, 6), code(1, 0, 3)],
        &[],
    );
    let f = RuntimeFunction {
        begin: 0x1000,
        end: 0x1100,
        unwind_info: 0x2000,
    };
    let rsp = 0x7000;
    mem.put_u64(rsp, 0x2222); // rbx just pushed
    mem.put_u64(rsp + 8, 0x1_4000_5000);
    let mut ctx = Context::default();
    ctx.gpr[RSP] = rsp;
    ctx.gpr[6] = 0xAAAA; // rsi untouched so far
    ctx.rip = BASE + 0x1001;
    virtual_unwind(&mem, BASE, &f, ctx.rip, &mut ctx, false).unwrap();
    assert_eq!(ctx.gpr[3], 0x2222);
    assert_eq!(
        ctx.gpr[6], 0xAAAA,
        "rsi was never pushed, so it is left alone"
    );
    assert_eq!(ctx.rip, 0x1_4000_5000);
    assert_eq!(ctx.gpr[RSP], rsp + 16);
}

#[test]
fn a_frame_register_finds_the_frame_and_saved_registers_are_restored_from_it() {
    // push rbp; sub rsp, 0x20; lea rbp,[rsp+0x10] (SET_FPREG offset 1); mov [rsp+0x8], rdi (SAVE_NONVOL slot 1)
    let mut mem = Mem::default();
    unwind_info(
        &mut mem,
        0x2000,
        0,
        12,
        5 | (1 << 4),
        &[
            code(12, 4, 7),
            1,
            code(8, 3, 0),
            code(4, 2, 3),
            code(1, 0, 5),
        ],
        &[],
    );
    let f = RuntimeFunction {
        begin: 0x1000,
        end: 0x1100,
        unwind_info: 0x2000,
    };
    // The frame: rsp = 0x7000 after the allocation; rbp = rsp + 0x10.
    let rsp = 0x7000;
    mem.put_u64(rsp + 8, 0xD1D1); // saved rdi
    mem.put_u64(rsp + 0x20, 0xBBBB); // saved rbp
    mem.put_u64(rsp + 0x28, 0x1_4000_6000); // return address
    let mut ctx = Context::default();
    ctx.gpr[RSP] = rsp + 0x1000; // the body has moved rsp (alloca); the frame register still says where the frame is
    ctx.gpr[RBP] = rsp + 0x10;
    ctx.rip = BASE + 0x1080;
    let out = virtual_unwind(&mem, BASE, &f, ctx.rip, &mut ctx, false).unwrap();
    assert_eq!(out.establisher_frame, rsp);
    assert_eq!(ctx.gpr[7], 0xD1D1, "rdi from its save slot");
    assert_eq!(ctx.gpr[RBP], 0xBBBB);
    assert_eq!(ctx.rip, 0x1_4000_6000);
    assert_eq!(ctx.gpr[RSP], rsp + 0x30);
}

#[test]
fn a_large_allocation_and_a_saved_xmm_register_are_undone() {
    // sub rsp, 0x1000 (ALLOC_LARGE, size/8 = 0x200); movaps [rsp+0x20], xmm6 (SAVE_XMM128 slot 2)
    let mut mem = Mem::default();
    unwind_info(
        &mut mem,
        0x2000,
        0,
        12,
        0,
        &[code(12, 8, 6), 2, code(4, 1, 0), 0x200],
        &[],
    );
    let f = RuntimeFunction {
        begin: 0x1000,
        end: 0x1100,
        unwind_info: 0x2000,
    };
    let rsp = 0x7000;
    mem.put(
        rsp + 0x20,
        &0x1234_5678_9abc_def0_1122_3344_5566_7788u128.to_le_bytes(),
    );
    mem.put_u64(rsp + 0x1000, 0x1_4000_7000);
    let mut ctx = Context::default();
    ctx.gpr[RSP] = rsp;
    ctx.rip = BASE + 0x1090;
    virtual_unwind(&mem, BASE, &f, ctx.rip, &mut ctx, false).unwrap();
    assert_eq!(ctx.xmm[6], 0x1234_5678_9abc_def0_1122_3344_5566_7788);
    assert_eq!(ctx.gpr[RSP], rsp + 0x1008);
    assert_eq!(ctx.rip, 0x1_4000_7000);
}

#[test]
fn a_handler_and_its_data_are_reported() {
    // Flags EHANDLER; after the (one, padded) code: handler RVA, then data.
    let mut mem = Mem::default();
    let mut tail = 0x3000u32.to_le_bytes().to_vec(); // handler RVA
    tail.extend(0xAABBCCDDu32.to_le_bytes()); // handler data
    unwind_info(&mut mem, 0x2000, 1, 4, 0, &[code(4, 2, 0)], &tail);
    let f = RuntimeFunction {
        begin: 0x1000,
        end: 0x1100,
        unwind_info: 0x2000,
    };
    mem.put_u64(0x7008, 0x1_4000_8000);
    let mut ctx = Context::default();
    ctx.gpr[RSP] = 0x7000;
    ctx.rip = BASE + 0x1020;
    let out = virtual_unwind(&mem, BASE, &f, ctx.rip, &mut ctx, true).unwrap();
    let handler = out.handler.expect("it has one");
    assert_eq!(handler.rva, 0x3000);
    assert!(handler.kind.exception && !handler.kind.unwind);
    // The data starts right after the handler's RVA.
    assert_eq!(
        BASE + u64::from(handler.data),
        BASE + 0x2000 + 4 + 4 + 4,
        "header, one code + padding, handler rva"
    );
    // Not asked for, not reported.
    let mut ctx = Context::default();
    ctx.gpr[RSP] = 0x7000;
    let out = virtual_unwind(&mem, BASE, &f, BASE + 0x1020, &mut ctx, false).unwrap();
    assert_eq!(out.handler, None);
}

#[test]
fn chained_unwind_information_continues_into_the_parent() {
    // The parent pushed rbx (its codes); the child (chained) allocated 0x10.
    let mut mem = Mem::default();
    unwind_info(&mut mem, 0x2100, 0, 1, 0, &[code(1, 0, 3)], &[]); // parent: push rbx
                                                                   // child: alloc 0x10 (small: info 1 -> 16), CHAININFO to the parent
    let mut chain = 0x1000u32.to_le_bytes().to_vec();
    chain.extend(0x1100u32.to_le_bytes());
    chain.extend(0x2100u32.to_le_bytes());
    unwind_info(&mut mem, 0x2000, 4, 5, 0, &[code(5, 2, 1)], &chain);
    let child = RuntimeFunction {
        begin: 0x1200,
        end: 0x1300,
        unwind_info: 0x2000,
    };
    let rsp = 0x7000;
    mem.put_u64(rsp + 0x10, 0x2222); // rbx
    mem.put_u64(rsp + 0x18, 0x1_4000_9000);
    let mut ctx = Context::default();
    ctx.gpr[RSP] = rsp;
    ctx.rip = BASE + 0x1250;
    virtual_unwind(&mem, BASE, &child, ctx.rip, &mut ctx, false).unwrap();
    assert_eq!(ctx.gpr[3], 0x2222);
    assert_eq!(ctx.rip, 0x1_4000_9000);
    assert_eq!(ctx.gpr[RSP], rsp + 0x20);
}

#[test]
fn unreadable_or_unsupported_information_is_an_error_not_a_guess() {
    let mem = Mem::default();
    let f = RuntimeFunction {
        begin: 0x1000,
        end: 0x1100,
        unwind_info: 0x2000,
    };
    let mut ctx = Context::default();
    assert_eq!(
        virtual_unwind(&mem, BASE, &f, BASE + 0x1000, &mut ctx, false),
        Err(UnwindError::Unreadable)
    );
    let mut bad = Mem::default();
    bad.put(BASE + 0x2000, &[3, 0, 0, 0]); // versions 1 and 2 only
    assert_eq!(
        virtual_unwind(&bad, BASE, &f, BASE + 0x1000, &mut ctx, false),
        Err(UnwindError::Malformed)
    );
}

use std::panic::{catch_unwind, AssertUnwindSafe};

use crate::call::ACTIVE;

/// Size of an import stub, padded so stubs can be laid out in an array.
pub const STUB_SIZE: usize = 32;

extern "C" {
    fn tequila_import_dispatch();
}

/// One imported function on the host side: how many arguments it takes,
/// and the safe Rust that implements it.
///
/// An entry must not move or be dropped while any stub made from it can
/// still be called by guest code; keep entries in a `Box` (or a `Vec` of
/// boxes) owned alongside the stubs' memory.
pub struct ImportEntry<'a> {
    arity: usize,
    handler: Box<dyn Fn(&mut ImportCall) + Send + Sync + 'a>,
}

impl<'a> ImportEntry<'a> {
    /// `arity` is how many arguments the Windows function takes: the
    /// handler may read that many, and no more, since arguments past the
    /// fourth are read from the guest's stack.
    pub fn new(arity: usize, handler: impl Fn(&mut ImportCall) + Send + Sync + 'a) -> Self {
        Self {
            arity,
            handler: Box::new(handler),
        }
    }

    /// The machine code for a stub that, when the guest calls it, enters
    /// this entry's handler. Position independent: copy it anywhere
    /// executable and point the IAT slot at the copy.
    ///
    /// ```text
    /// mov r10, <entry>        ; which import
    /// mov r11, <dispatcher>
    /// jmp r11                 ; guest's call frame is left untouched
    /// ```
    ///
    /// The bytes embed this entry's address, so `self` must stay put for
    /// as long as the stub is callable (see the type-level note).
    pub fn stub(&self) -> [u8; STUB_SIZE] {
        let mut code = [0xCCu8; STUB_SIZE]; // int3 padding
        let entry = self as *const Self as u64;
        let dispatcher = tequila_import_dispatch as *const () as u64;
        code[0..2].copy_from_slice(&[0x49, 0xBA]); // mov r10, imm64
        code[2..10].copy_from_slice(&entry.to_le_bytes());
        code[10..12].copy_from_slice(&[0x49, 0xBB]); // mov r11, imm64
        code[12..20].copy_from_slice(&dispatcher.to_le_bytes());
        code[20..23].copy_from_slice(&[0x41, 0xFF, 0xE3]); // jmp r11
        code
    }
}

/// The guest's view of an in-progress import call, as captured by the
/// dispatcher: `repr(C)` and mirrored by the layout comment in `asm.rs`.
#[repr(C)]
pub(crate) struct RawImportCall {
    gp: [u64; 4],
    xmm: [u64; 4],
    stack_args: *const u64,
    return_address: u64,
    entry: *const ImportEntry<'static>,
    ret_rax: u64,
    ret_xmm0: u64,
    exit_rbp: u64,
    exit_code: u64,
}

/// One call from guest code into an import handler: the arguments as the
/// Win64 convention delivered them, and where the handler puts its result.
///
/// Arguments are read by position: `u64(0)` and `f64(0)` are the same
/// slot seen as an integer (`RCX`) or a `double` (`XMM0`), so the handler
/// reads each argument as the type the Windows prototype declares.
pub struct ImportCall<'c> {
    raw: &'c mut RawImportCall,
    arity: usize,
    exit_requested: bool,
}

impl ImportCall<'_> {
    /// The argument in `index`, as raw bits.
    ///
    /// # Panics
    /// If `index` is not below the entry's declared arity: that is a bug in
    /// the handler's description of the function, not guest behavior.
    fn slot(&self, index: usize, xmm: bool) -> u64 {
        assert!(
            index < self.arity,
            "argument {index} read from a handler declared with {} argument(s)",
            self.arity
        );
        match index {
            0..=3 if xmm => self.raw.xmm[index],
            0..=3 => self.raw.gp[index],
            // Safety: `stack_args` points at the guest's fifth argument;
            // the guest passed at least `arity` arguments, so this slot
            // is part of its call frame. (A guest that passed fewer is
            // misbehaving, and reads its own stack.)
            _ => unsafe { self.raw.stack_args.add(index - 4).read() },
        }
    }

    /// Argument `index` as an integer or pointer. Callees ignore bits above
    /// their declared width; narrow it with `as u32` and friends.
    pub fn u64(&self, index: usize) -> u64 {
        self.slot(index, false)
    }

    pub fn f64(&self, index: usize) -> f64 {
        f64::from_bits(self.slot(index, true))
    }

    pub fn f32(&self, index: usize) -> f32 {
        f32::from_bits(self.slot(index, true) as u32)
    }

    /// The address in the guest the import will return to: who called.
    pub fn return_address(&self) -> u64 {
        self.raw.return_address
    }

    /// Sets an integer/pointer result (`RAX`). The default result is zero.
    pub fn set_return_u64(&mut self, value: u64) {
        self.raw.ret_rax = value;
    }

    pub fn set_return_f64(&mut self, value: f64) {
        self.raw.ret_xmm0 = value.to_bits();
    }

    pub fn set_return_f32(&mut self, value: f32) {
        self.raw.ret_xmm0 = u64::from(value.to_bits());
    }

    /// What the handler has set as the integer result so far.
    pub fn returned_u64(&self) -> u64 {
        self.raw.ret_rax
    }

    /// The exit code the handler asked for with [`ImportCall::request_exit`],
    /// if it did.
    pub fn exit_requested(&self) -> Option<u64> {
        self.exit_requested.then_some(self.raw.exit_code)
    }

    /// Stops the guest once this handler returns: control goes back to the
    /// host call that started it (the [`crate::call`] the guest is running
    /// under), with [`crate::ReturnValue::exited`] set and `code` as its
    /// value. The guest's own frames are abandoned without running any of
    /// its code. This is what `ExitProcess` means, and how a call to an
    /// unimplemented import is stopped safely.
    ///
    /// The exit takes effect after the handler returns, so no Rust frame
    /// is ever skipped.
    pub fn request_exit(&mut self, code: u64) {
        self.raw.exit_code = code;
        self.exit_requested = true;
    }
}

/// Where the dispatcher's assembly calls into Rust.
pub(crate) extern "C" fn dispatch(raw: *mut RawImportCall) {
    // Safety: `raw` is the frame the dispatcher just built; its `entry`
    // came from a stub made by `ImportEntry::stub`, which the owner keeps
    // alive while the stub is callable.
    let raw = unsafe { &mut *raw };
    let entry = unsafe { &*raw.entry };
    let mut call = ImportCall {
        raw,
        arity: entry.arity,
        exit_requested: false,
    };

    // A panic cannot be allowed to unwind into guest frames.
    if catch_unwind(AssertUnwindSafe(|| (entry.handler)(&mut call))).is_err() {
        eprintln!("tequila: import handler panicked; aborting");
        std::process::abort();
    }

    if call.exit_requested {
        let active = ACTIVE.get();
        if active.is_null() {
            eprintln!("tequila: import called outside any guest call; aborting");
            std::process::abort();
        }
        // Safety: `active` is the `RawReturn` of a `call` still on this
        // thread's stack, and is only touched here and by that call.
        unsafe {
            (*active).exited = 1;
            call.raw.exit_rbp = (*active).frame;
        }
    }
}

use std::collections::HashMap;
use std::sync::Arc;

use std::time::Duration;

use tequila_abi::ImportCall;
use tequila_observe::FlightRecorder;

use crate::evidence::Evidence;

/// The host side of one Windows import: the Tequila behavior it means, and
/// either how it is called (a function: how many arguments the Windows
/// function takes, and the adapter that translates the Win64 call into that
/// behavior) or, for the rarer case of an imported *variable* (`msvcrt.dll`
/// exports a handful, such as `_fmode`), the one address that stands for it
/// for the life of the process.
#[derive(Clone)]
pub(crate) struct Binding<'a> {
    pub(crate) behavior: &'static str,
    pub(crate) evidence: Evidence,
    pub(crate) kind: BindingKind<'a>,
}

#[derive(Clone)]
pub(crate) enum BindingKind<'a> {
    Function {
        /// How many arguments the Windows function takes.
        arity: usize,
        /// Reads them from the `ImportCall`, performs the behavior, and
        /// sets the result.
        adapter: Arc<dyn Fn(&mut ImportCall) + Send + Sync + 'a>,
    },
    /// A plain data address: an IAT slot for this import is patched with
    /// `address` directly, never a generated stub. Nothing calls this, so
    /// there is no arity, no adapter, and no event recorded for touching it
    /// (unlike a function import, whose every call is an event); the
    /// behavior it names is only for `docs/BEHAVIOR_LEDGER.md`'s own use.
    Data { address: u64 },
}

/// Maps Windows ABI symbols to Tequila behaviors.
///
/// A symbol here is only a *lookup key*: a DLL name and a function name
/// exactly as an image's import table spells them. Nothing about how
/// Windows arranges its DLLs is modeled; several DLL names may point at
/// one behavior (`kernel32.dll` and `kernelbase.dll` both export
/// `ExitProcess`), and behaviors are named for what they do
/// (`PROCESS.EXIT`), not where they came from.
///
/// The registry is what turns "the image imports 300 functions" into "the
/// image imports 12 that Tequila implements": each behavior is added when
/// an application first needs it.
pub struct Registry<'a> {
    bindings: HashMap<(String, String), Binding<'a>>,
    telemetry: Option<TelemetrySource<'a>>,
    hooks: Option<Arc<ProcessHooks<'a>>>,
    join_grace: Duration,
}

/// How the registry's behaviors take part in a process's life. The runner
/// calls these; the behaviors (which own the process's state) implement
/// them.
pub(crate) struct ProcessHooks<'a> {
    /// A run is starting: here is its recorder, if any.
    pub(crate) begin: Box<dyn Fn(Option<FlightRecorder>) + Send + Sync + 'a>,
    /// The process is ending with this exit code: stop and join its other
    /// threads, waiting at most this long; returns how many did not stop.
    pub(crate) end: Box<dyn Fn(u32, Duration) -> usize + Send + Sync + 'a>,
    /// `Some(code)` once the process has begun to exit (`ExitProcess`, or
    /// the main thread finishing): guest calls must stop, not run.
    pub(crate) exiting: Box<dyn Fn() -> Option<u32> + Send + Sync + 'a>,
    /// Something outside the process (another thread of the host) makes it
    /// begin to exit with this code; see [`Registry::abort`].
    pub(crate) abort: Box<dyn Fn(u32) + Send + Sync + 'a>,
    /// These are the process's modules (the executable first), loaded and
    /// about to run.
    pub(crate) modules: Box<dyn Fn(Vec<ModuleInfo>) + Send + Sync + 'a>,
    /// The calling host thread is about to run guest code as the main
    /// thread: give it its thread environment block. The arguments are the
    /// main image's base, its stack's top and its stack's limit.
    pub(crate) main_thread_block: Box<dyn Fn(u64, u64, u64) + Send + Sync + 'a>,
    /// Where each implemented system symbol's stub is, by (DLL, function),
    /// for `GetProcAddress`. Valid until the run's stubs are dropped.
    /// The process's TLS templates, indices assigned, before any thread
    /// (the main one included) gets its block.
    pub(crate) tls: Box<dyn Fn(Vec<crate::tls::TlsModule>) + Send + Sync + 'a>,
    pub(crate) module_initialized: Box<dyn Fn(u64) + Send + Sync + 'a>,
    pub(crate) dll_notifications: Box<dyn Fn(usize, u64) -> Result<(), u64> + Send + Sync + 'a>,
    /// Current templates, including successful dynamic loads.
    pub(crate) tls_snapshot: Box<dyn Fn() -> Vec<crate::tls::TlsModule> + Send + Sync + 'a>,
    pub(crate) symbols:
        Box<dyn Fn(std::collections::HashMap<(String, String), u64>) + Send + Sync + 'a>,
}

/// One module of the running process, as behaviors that look things up in
/// modules (`GetModuleHandle`, resources) see it.
#[derive(Debug, Clone)]
pub(crate) struct ModuleInfo {
    /// Lower-case, with its extension; empty for the executable, whose
    /// file name the runtime is not told.
    pub(crate) name: String,
    pub(crate) path: Option<String>,
    pub(crate) base: u64,
    pub(crate) size: usize,
    /// The absolute address of the module's entry point (`DllMain`, or the
    /// executable's own entry), 0 for a DLL with none. Used only for the
    /// PEB loader list and dynamic unloading detach callbacks.
    pub(crate) entry_point: u64,
    pub(crate) resources: Option<tequila_pe::ResourceDirectory>,
    /// What it exports, for `GetProcAddress`.
    pub(crate) exports: Vec<tequila_pe::ExportedFunction>,
    /// Its `.pdata`, for `RtlLookupFunctionEntry`, and where the table is.
    pub(crate) functions: Vec<tequila_unwind::RuntimeFunction>,
    pub(crate) function_table_rva: u32,
    /// The mapped page ranges and their current host protections. This lets
    /// memory behaviors operate on PE image pages as well as VirtualAlloc.
    pub(crate) sections: Vec<tequila_loader::MappedSection>,
}

/// A structured record a behavior's supporting layers produced while it
/// ran (a handle inserted, an object destroyed). It becomes a
/// flight-recorder event that is a child of the import call's own event.
#[derive(Debug, Clone)]
pub struct Telemetry {
    pub behavior: String,
    pub arguments: serde_json::Value,
    pub result: serde_json::Value,
}

pub(crate) type TelemetrySource<'a> = Arc<dyn Fn() -> Vec<Telemetry> + Send + Sync + 'a>;

/// DLL names are case-insensitive, and Windows appends `.dll` to a name
/// that has no extension.
pub(crate) fn normalize_dll(name: &str) -> String {
    let lower = name.to_ascii_lowercase();
    if lower.contains('.') {
        lower
    } else {
        format!("{lower}.dll")
    }
}

impl Default for Registry<'_> {
    fn default() -> Self {
        Self {
            bindings: HashMap::new(),
            telemetry: None,
            hooks: None,
            join_grace: Duration::from_secs(1),
        }
    }
}

impl<'a> Registry<'a> {
    pub fn new() -> Self {
        Self::default()
    }

    /// How long ending a process waits for its other threads to stop before
    /// abandoning them. Threads blocked in a wait or sleep stop at once; one
    /// computing without calling into Tequila cannot be stopped.
    pub fn set_thread_join_grace(&mut self, grace: Duration) {
        self.join_grace = grace;
    }

    pub(crate) fn set_process_hooks(&mut self, hooks: ProcessHooks<'a>) {
        self.hooks = Some(Arc::new(hooks));
    }

    pub(crate) fn begin_run(&self, recorder: Option<&FlightRecorder>) {
        if let Some(hooks) = &self.hooks {
            (hooks.begin)(recorder.cloned());
        }
    }

    pub(crate) fn loaded_modules(&self, modules: Vec<ModuleInfo>) {
        if let Some(hooks) = &self.hooks {
            (hooks.modules)(modules);
        }
    }

    /// Ends the process's threads; returns how many were abandoned.
    pub(crate) fn end_process(&self, exit_code: u32) -> usize {
        self.hooks
            .as_ref()
            .map_or(0, |h| (h.end)(exit_code, self.join_grace))
    }

    /// Stops the process from outside, from another host thread: it begins
    /// to exit with `exit_code`, every wait and sleep in it ends, and each of
    /// its threads stops the next time it calls into Tequila, so the run
    /// returns. What a harness does to a guest that is waiting for input that
    /// is never going to come. A guest that computes without calling in
    /// cannot be stopped this way. `false` if this registry has no process.
    pub fn abort(&self, exit_code: u32) -> bool {
        match &self.hooks {
            Some(hooks) => {
                (hooks.abort)(exit_code);
                true
            }
            None => false,
        }
    }

    pub(crate) fn process_hooks(&self) -> Option<Arc<ProcessHooks<'a>>> {
        self.hooks.clone()
    }

    /// Binds `function` (case-sensitive, as in the import table), imported
    /// from any of `dlls`, to `behavior`, whose implementation rests on
    /// `evidence`. `arity` is how many arguments the
    /// Windows function takes; `adapter` reads them from the
    /// [`ImportCall`], performs the behavior, and sets the result.
    ///
    /// # Panics
    /// If a symbol is registered twice. Two behaviors for one import is a
    /// contradiction in Tequila's own knowledge, not something to resolve
    /// silently by picking one.
    pub fn register(
        &mut self,
        behavior: &'static str,
        evidence: Evidence,
        dlls: &[&str],
        function: &str,
        arity: usize,
        adapter: impl Fn(&mut ImportCall) + Send + Sync + 'a,
    ) -> &mut Self {
        let adapter: Arc<dyn Fn(&mut ImportCall) + Send + Sync + 'a> = Arc::new(adapter);
        for dll in dlls {
            let key = (normalize_dll(dll), function.to_string());
            let binding = Binding {
                behavior,
                evidence,
                kind: BindingKind::Function {
                    arity,
                    adapter: adapter.clone(),
                },
            };
            self.insert(key, binding);
        }
        self
    }

    /// Binds `name` (case-sensitive, as in the import table), imported from
    /// any of `dlls`, to `behavior` as a plain *data* address rather than a
    /// callable function: an IAT slot for it is patched with `address`
    /// directly, and nothing is ever generated to call. `address` must
    /// remain valid, and mean whatever a program reading or writing through
    /// it expects, for the life of the process (typically a cell the caller
    /// allocated once on the process heap when it built the registry).
    ///
    /// # Panics
    /// If a symbol is registered twice, the same as [`Self::register`].
    pub fn register_data(
        &mut self,
        behavior: &'static str,
        evidence: Evidence,
        dlls: &[&str],
        name: &str,
        address: u64,
    ) -> &mut Self {
        for dll in dlls {
            let key = (normalize_dll(dll), name.to_string());
            let binding = Binding {
                behavior,
                evidence,
                kind: BindingKind::Data { address },
            };
            self.insert(key, binding);
        }
        self
    }

    fn insert(&mut self, key: (String, String), binding: Binding<'a>) {
        let behavior = binding.behavior;
        if let Some(existing) = self.bindings.insert(key.clone(), binding) {
            panic!(
                "{}!{} is already bound to {}; cannot also bind it to {behavior}",
                key.0, key.1, existing.behavior
            );
        }
    }

    /// Installs a source of [`Telemetry`], called after every behavior runs
    /// to collect what happened underneath it. It is called even when
    /// nothing is being recorded, so it can also drain its buffer.
    pub fn set_telemetry_source(&mut self, source: impl Fn() -> Vec<Telemetry> + Send + Sync + 'a) {
        self.telemetry = Some(Arc::new(source));
    }

    pub(crate) fn telemetry_source(&self) -> Option<TelemetrySource<'a>> {
        self.telemetry.clone()
    }

    pub fn len(&self) -> usize {
        self.bindings.len()
    }

    pub fn is_empty(&self) -> bool {
        self.bindings.is_empty()
    }

    /// Whether `function` imported from `dll` has a behavior.
    pub fn contains(&self, dll: &str, function: &str) -> bool {
        self.lookup(dll, function).is_some()
    }

    /// Every (normalized DLL, function) pair some behavior implements.
    pub(crate) fn symbols(&self) -> impl Iterator<Item = &(String, String)> {
        self.bindings.keys()
    }

    pub(crate) fn lookup(&self, dll: &str, function: &str) -> Option<&Binding<'a>> {
        self.bindings
            .get(&(normalize_dll(dll), function.to_string()))
    }
}

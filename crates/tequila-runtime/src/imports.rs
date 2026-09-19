use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use tequila_abi::{ImportCall, ImportEntry, STUB_SIZE};
use tequila_host::{HostMemory, Protection};
use tequila_loader::MappedImage;
use tequila_memory::MappedRegion;
use tequila_observe::{EventBuilder, EventId, FlightRecorder};

use crate::error::RuntimeError;
use crate::registry::{normalize_dll, Registry};

const MODULE: &str = "tequila-runtime";
const MAIN_THREAD: u64 = 1;

/// The exit status Windows gives a process that calls an entry point its
/// DLLs do not have (`STATUS_ENTRYPOINT_NOT_FOUND`).
const STATUS_ENTRYPOINT_NOT_FOUND: u64 = 0xC000_0139;

/// The first call the guest made to an import nothing implements.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UnresolvedCall {
    pub(crate) dll: String,
    pub(crate) function: String,
}

/// State the import handlers share with the run that owns them.
struct Shared {
    /// The `ENTRY.CALL` event's ID plus one; zero until it exists. Import
    /// events are its children.
    parent: AtomicU64,
    unresolved: Mutex<Option<UnresolvedCall>>,
}

impl Shared {
    fn parent(&self) -> Option<EventId> {
        match self.parent.load(Ordering::SeqCst) {
            0 => None,
            v => Some(EventId(v - 1)),
        }
    }
}

/// An image's imports, bound: every IAT slot points at a stub that enters
/// the handler for the behavior it resolved to (or for "unimplemented").
/// The stubs, and the entries they point at, live as long as this value;
/// the image must not be run after it is dropped.
pub(crate) struct BoundImports<'a, H: HostMemory> {
    // Field order is drop order: stubs first, so nothing can call an entry
    // that is already gone.
    _stubs: Option<MappedRegion<'a, H>>,
    // Boxed on purpose: each stub's machine code embeds its entry's
    // address, so an entry must never move once its stub is written.
    #[allow(clippy::vec_box)]
    _entries: Vec<Box<ImportEntry<'a>>>,
    shared: Arc<Shared>,
}

impl<'a, H: HostMemory> BoundImports<'a, H> {
    /// Resolves every import of `image` against `registry` and patches its
    /// IAT. Nothing is refused: an import with no behavior gets a stub that
    /// stops the guest, and only if the guest calls it. Applications
    /// import far more than they use, and what they actually call is the
    /// demand that drives what gets implemented.
    pub(crate) fn bind(
        image: &MappedImage<'_, H>,
        host: &'a H,
        registry: &'a Registry<'a>,
        recorder: Option<&'a FlightRecorder>,
    ) -> Result<Self, RuntimeError> {
        let shared = Arc::new(Shared {
            parent: AtomicU64::new(0),
            unresolved: Mutex::new(None),
        });
        let total: usize = image.imports().iter().map(|m| m.functions.len()).sum();
        if total == 0 {
            return Ok(Self {
                _stubs: None,
                _entries: Vec::new(),
                shared,
            });
        }

        let image_base = image.base();
        let image_size = image.size();
        let mut entries: Vec<Box<ImportEntry<'a>>> = Vec::with_capacity(total);
        let mut slots: Vec<u32> = Vec::with_capacity(total);
        let mut unresolved_names: Vec<String> = Vec::new();

        for module in image.imports() {
            let dll = normalize_dll(&module.name);
            for function in &module.functions {
                let label = match (&function.name, function.ordinal) {
                    (Some(name), _) => name.clone(),
                    (None, Some(ordinal)) => format!("#{ordinal}"),
                    (None, None) => "?".to_string(),
                };
                // Only imports by name can be looked up so far.
                let binding = function
                    .name
                    .as_deref()
                    .and_then(|name| registry.lookup(&dll, name));

                let entry = match binding {
                    Some(binding) => resolved_entry(
                        binding.behavior,
                        binding.arity,
                        binding.adapter.clone(),
                        format!("{dll}!{label}"),
                        image_base,
                        image_size,
                        recorder,
                        shared.clone(),
                    ),
                    None => {
                        unresolved_names.push(format!("{dll}!{label}"));
                        unresolved_entry(
                            dll.clone(),
                            label,
                            image_base,
                            image_size,
                            recorder,
                            shared.clone(),
                        )
                    }
                };
                entries.push(Box::new(entry));
                slots.push(function.iat_rva);
            }
        }

        // One executable region for every stub.
        let len = (total * STUB_SIZE).next_multiple_of(0x1000);
        let stubs = MappedRegion::reserve(host, len, None)?;
        stubs.protect(0, len, Protection::READ_WRITE)?;
        for (i, entry) in entries.iter().enumerate() {
            stubs.write_at(i * STUB_SIZE, &entry.stub())?;
        }
        stubs.protect(0, len, Protection::READ_EXECUTE)?;

        for (i, iat_rva) in slots.iter().enumerate() {
            let stub_address = (stubs.base() + i * STUB_SIZE) as u64;
            image.write_u64(*iat_rva, stub_address)?;
        }

        if let Some(recorder) = recorder {
            let id = recorder.next_event_id();
            recorder.record(
                EventBuilder::new(id, std::process::id(), MAIN_THREAD, MODULE, "IMPORT.BIND")
                    .arguments(serde_json::json!({
                        "modules": image.imports().len(),
                        "imports": total,
                        "resolved": total - unresolved_names.len(),
                        "unresolved": unresolved_names,
                    }))
                    .host_operation("mmap+mprotect")
                    .build(),
            );
        }

        Ok(Self {
            _stubs: Some(stubs),
            _entries: entries,
            shared,
        })
    }

    /// Import events are recorded as children of `parent`.
    pub(crate) fn set_parent(&self, parent: Option<EventId>) {
        let value = parent.map_or(0, |id| id.0 + 1);
        self.shared.parent.store(value, Ordering::SeqCst);
    }

    /// The unimplemented import the guest called, if it called one.
    pub(crate) fn unresolved_call(&self) -> Option<UnresolvedCall> {
        self.shared.unresolved.lock().expect("mutex").clone()
    }
}

fn caller_fields(call: &ImportCall, image_base: usize, image_size: usize) -> serde_json::Value {
    let ra = call.return_address() as usize;
    let mut fields = serde_json::json!({ "caller": format!("{ra:#x}") });
    if (image_base..image_base + image_size).contains(&ra) {
        fields["caller_rva"] = format!("{:#x}", ra - image_base).into();
    }
    fields
}

#[allow(clippy::too_many_arguments)]
fn resolved_entry<'a>(
    behavior: &'static str,
    arity: usize,
    adapter: Arc<dyn Fn(&mut ImportCall) + Send + Sync + 'a>,
    symbol: String,
    image_base: usize,
    image_size: usize,
    recorder: Option<&'a FlightRecorder>,
    shared: Arc<Shared>,
) -> ImportEntry<'a> {
    ImportEntry::new(arity, move |call| {
        let started = Instant::now();
        adapter(call);
        let Some(recorder) = recorder else { return };

        // Arguments are shown as the integer registers/slots hold them;
        // a floating-point argument appears here as whatever its integer
        // register happened to contain.
        let arguments: Vec<String> = (0..arity).map(|i| format!("{:#x}", call.u64(i))).collect();
        let mut args = caller_fields(call, image_base, image_size);
        args["symbol"] = symbol.clone().into();
        args["arguments"] = arguments.into();
        let id = recorder.next_event_id();
        let mut event = EventBuilder::new(id, std::process::id(), MAIN_THREAD, MODULE, behavior)
            .arguments(args)
            .result(serde_json::json!({
                "returned": format!("{:#x}", call.returned_u64()),
                "exit_requested": call.exit_requested(),
            }))
            .duration(started.elapsed());
        if let Some(parent) = shared.parent() {
            event = event.parent(parent);
        }
        recorder.record(event.build());
    })
}

fn unresolved_entry<'a>(
    dll: String,
    function: String,
    image_base: usize,
    image_size: usize,
    recorder: Option<&'a FlightRecorder>,
    shared: Arc<Shared>,
) -> ImportEntry<'a> {
    // Arity is unknown, so no argument is read.
    ImportEntry::new(0, move |call| {
        if let Some(recorder) = recorder {
            let mut args = caller_fields(call, image_base, image_size);
            args["symbol"] = format!("{dll}!{function}").into();
            let id = recorder.next_event_id();
            let mut event = EventBuilder::new(
                id,
                std::process::id(),
                MAIN_THREAD,
                MODULE,
                "IMPORT.UNRESOLVED",
            )
            .arguments(args)
            .status(format!("{STATUS_ENTRYPOINT_NOT_FOUND:#x}"));
            if let Some(parent) = shared.parent() {
                event = event.parent(parent);
            }
            recorder.record(event.build());
        }
        shared
            .unresolved
            .lock()
            .expect("mutex")
            .get_or_insert_with(|| UnresolvedCall {
                dll: dll.clone(),
                function: function.clone(),
            });
        call.request_exit(STATUS_ENTRYPOINT_NOT_FOUND);
    })
}

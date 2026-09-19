use std::collections::HashMap;
use std::sync::Arc;

use tequila_abi::ImportCall;

use crate::evidence::Evidence;

/// The host side of one Windows import: the Tequila behavior it means, how
/// many arguments the Windows function takes, and the adapter that
/// translates the Win64 call into that behavior.
#[derive(Clone)]
pub(crate) struct Binding<'a> {
    pub(crate) behavior: &'static str,
    pub(crate) evidence: Evidence,
    pub(crate) arity: usize,
    pub(crate) adapter: Arc<dyn Fn(&mut ImportCall) + Send + Sync + 'a>,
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
#[derive(Default)]
pub struct Registry<'a> {
    bindings: HashMap<(String, String), Binding<'a>>,
    telemetry: Option<TelemetrySource<'a>>,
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

impl<'a> Registry<'a> {
    pub fn new() -> Self {
        Self::default()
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
                arity,
                adapter: adapter.clone(),
            };
            if let Some(existing) = self.bindings.insert(key.clone(), binding) {
                panic!(
                    "{}!{} is already bound to {}; cannot also bind it to {behavior}",
                    key.0, key.1, existing.behavior
                );
            }
        }
        self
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

    pub(crate) fn lookup(&self, dll: &str, function: &str) -> Option<&Binding<'a>> {
        self.bindings
            .get(&(normalize_dll(dll), function.to_string()))
    }
}

use std::collections::HashMap;
use std::path::PathBuf;

use tequila_host::HostMemory;
use tequila_loader::{map_image, MappedImage};
use tequila_observe::{EventBuilder, FlightRecorder};
use tequila_pe::Machine;

use crate::error::RuntimeError;
use crate::registry::normalize_dll;

const MODULE: &str = "tequila-runtime";
const MAIN_THREAD: u64 = 1;

/// Where application modules (the DLLs an application ships with, as
/// opposed to Windows' own) come from.
///
/// Names are asked for as an import table spells them, normalized to lower
/// case with an extension. Returning `None` means "not an application
/// module"; the import is then treated as a Windows system symbol and
/// looked up in the behavior registry instead. This is the seam where
/// Tequila's namespace meets the host: the runtime asks for a module by
/// Windows name and never sees how it is stored.
pub trait ModuleProvider {
    fn find(&self, dll: &str) -> Option<Vec<u8>>;
    /// Guest-visible filename, when this provider has a filesystem identity.
    fn guest_path(&self, _dll: &str) -> Option<String> {
        None
    }
}

/// Provides no application modules: every import is a system symbol.
pub struct NoModules;

impl ModuleProvider for NoModules {
    fn find(&self, _dll: &str) -> Option<Vec<u8>> {
        None
    }
}

/// Application modules stored as files in one host directory, the way an
/// application is usually installed: the executable's own directory.
/// Names match case-insensitively, as Windows names do, whatever the host
/// filesystem does.
pub struct DirectoryModules {
    dir: PathBuf,
    guest_directory: Option<String>,
}

impl DirectoryModules {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self {
            dir: dir.into(),
            guest_directory: None,
        }
    }
    /// Give file-backed modules an explicit guest directory, independent
    /// of their host storage location.
    pub fn with_guest_directory(mut self, directory: String) -> Self {
        self.guest_directory = Some(directory);
        self
    }

    fn file(&self, dll: &str) -> Option<PathBuf> {
        let wanted = normalize_dll(dll);
        let mut entries: Vec<_> = std::fs::read_dir(&self.dir)
            .ok()?
            .filter_map(Result::ok)
            .collect();
        entries.sort_by_key(|e| e.file_name());
        entries
            .into_iter()
            .find(|entry| {
                entry.file_name().to_string_lossy().to_ascii_lowercase() == wanted
                    && entry.path().is_file()
            })
            .map(|e| e.path())
    }
}

impl ModuleProvider for DirectoryModules {
    fn find(&self, dll: &str) -> Option<Vec<u8>> {
        std::fs::read(self.file(dll)?).ok()
    }

    fn guest_path(&self, dll: &str) -> Option<String> {
        let dir = self.guest_directory.as_ref()?;
        let file = self.file(dll)?;
        let name = file.file_name()?.to_str()?;
        Some(format!("{}\\{}", dir.trim_end_matches('\\'), name))
    }
}

/// One application DLL, mapped.
pub(crate) struct Loaded<'h, H: HostMemory> {
    /// Normalized name, as importers spell it.
    pub(crate) name: String,
    pub(crate) path: Option<String>,
    pub(crate) image: MappedImage<'h, H>,
}

/// The application DLLs an image depends on, transitively, mapped and
/// ordered for initialization.
pub(crate) struct ModuleSet<'h, H: HostMemory> {
    pub(crate) modules: Vec<Loaded<'h, H>>,
    /// Indices into `modules`, dependencies before dependents: the order
    /// `DllMain(DLL_PROCESS_ATTACH)` runs in. (Detach runs in reverse.)
    pub(crate) init_order: Vec<usize>,
    index: HashMap<String, usize>,
}

/// The modules an image needs loaded before it can run: everything it
/// imports from, and for a DLL also every module one of its exports
/// forwards to (an importer of a forwarded export ends up calling there).
pub(crate) fn dependencies<H: HostMemory>(image: &MappedImage<'_, H>) -> Vec<String> {
    let mut names: Vec<String> = image
        .imports()
        .iter()
        .map(|m| normalize_dll(&m.name))
        .collect();
    for export in image.exports() {
        if let Some(forwarder) = &export.forwarder {
            if let Some((dll, _)) = forwarder.split_once('.') {
                names.push(normalize_dll(dll));
            }
        }
    }
    names
}

impl<'h, H: HostMemory> ModuleSet<'h, H> {
    pub(crate) fn load(
        main: &MappedImage<'_, H>,
        host: &'h H,
        provider: &dyn ModuleProvider,
        recorder: Option<&FlightRecorder>,
    ) -> Result<Self, RuntimeError> {
        let mut set = Self {
            modules: Vec::new(),
            init_order: Vec::new(),
            index: HashMap::new(),
        };
        for dep in dependencies(main) {
            set.load_module(&dep, host, provider, recorder)?;
        }
        Ok(set)
    }

    /// Maps `name` and, first, everything it depends on. A module already
    /// loaded, or still being loaded further up the call chain (a
    /// dependency cycle), is left as it is: Windows tolerates cycles by
    /// initializing each module once, in the order the walk finishes it.
    fn load_module(
        &mut self,
        name: &str,
        host: &'h H,
        provider: &dyn ModuleProvider,
        recorder: Option<&FlightRecorder>,
    ) -> Result<(), RuntimeError> {
        if self.index.contains_key(name) {
            return Ok(());
        }
        let Some(data) = provider.find(name) else {
            return Ok(()); // not ours: a system module
        };

        let started = std::time::Instant::now();
        let image = map_image(&data, host, recorder).map_err(|error| RuntimeError::ModuleLoad {
            dll: name.to_string(),
            error,
        })?;
        check_loadable(name, &image)?;

        if let Some(r) = recorder {
            let id = r.next_event_id();
            r.record(
                EventBuilder::new(id, std::process::id(), MAIN_THREAD, MODULE, "MODULE.LOAD")
                    .arguments(serde_json::json!({
                        "module": name,
                        "base": format!("{:#x}", image.base()),
                        "size": image.size(),
                        "rebased": image.needs_rebase(),
                        "imports": image.imports().iter().map(|m| m.functions.len()).sum::<usize>(),
                        "exports": image.exports().len(),
                    }))
                    .duration(started.elapsed())
                    .build(),
            );
        }

        let deps = dependencies(&image);
        let position = self.modules.len();
        self.index.insert(name.to_string(), position);
        self.modules.push(Loaded {
            name: name.to_string(),
            path: provider.guest_path(name),
            image,
        });
        for dep in deps {
            self.load_module(&dep, host, provider, recorder)?;
        }
        self.init_order.push(position);
        Ok(())
    }

    /// Normalized DLL name -> index into `modules`.
    pub(crate) fn index(&self) -> &HashMap<String, usize> {
        &self.index
    }
}

/// Refuses a provided module the runtime cannot correctly run.
pub(crate) fn check_loadable<H: HostMemory>(
    name: &str,
    image: &MappedImage<'_, H>,
) -> Result<(), RuntimeError> {
    let traits = image.traits();
    let reason = if traits.machine != Machine::Amd64 {
        Some("is not an x86-64 image")
    } else if !traits.is_dll {
        Some("is an executable, not a DLL")
    } else if image.entry_point_rva() != 0 && !crate::entry::entry_is_executable(image) {
        Some("has an entry point outside any executable section")
    } else {
        None
    };
    match reason {
        Some(reason) => Err(RuntimeError::InvalidModule {
            dll: name.to_string(),
            reason,
        }),
        None => Ok(()),
    }
}

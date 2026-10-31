//! The behaviors Tequila implements.
//!
//! A behavior is named for what it does (`PROCESS.EXIT`, `MEMORY.ALLOCATE`),
//! not for the Windows function that asks for it. Each behavior module
//! registers the ABI symbols that mean it: the adapter there does the
//! Win64 translation (which argument is what, how wide it is, which
//! Windows error code a failure becomes), and the work itself is done by
//! Tequila's own crates in terms of Tequila's own types.
//!
//! Behaviors are added when an application first needs them; see
//! docs/BEHAVIOR_MODEL.md, and docs/BEHAVIOR_LEDGER.md for what each rests on.

mod accelerator;
mod atoms;
mod automation;
mod brushes;
mod com;
mod combobox;
mod comboex;
mod common_dialog;
mod controls;
mod critsec;
mod crt;
mod dialog;
mod environment;
mod error;
mod etw;
mod event;
mod figures;
mod file;
mod gdiplus;
mod graphics;
mod guest;
mod handle;
mod heap;
mod input;
mod library;
mod listbox;
mod mapping;
mod memory;
mod menu;
mod menu_ui;
mod msgbox;
mod opengl;
mod paint;
mod place;
mod probe;
mod process;
mod query;
mod rebar;
mod region;
mod registry;
mod resource;
mod richedit;
mod scrollbar;
mod security;
mod seh;
mod shell;
mod state;
mod statusbar;
mod storage;
mod strings;
mod sync;
mod text;
mod thread;
mod time;
mod toolbar;
mod version;
mod web;
mod win32;
mod winbars;
mod window;
mod winhttp;
mod wininet;
mod winsock;

use std::sync::Arc;

use tequila_fs::Namespace;
use tequila_host::{DisplayHost, Host};

use crate::guest_thread;
use crate::modules::{ModuleProvider, NoModules};
use crate::registry::{ProcessHooks, Registry};

pub use accelerator::{
    ACCELERATOR_COPY, ACCELERATOR_CREATE, ACCELERATOR_DESTROY, ACCELERATOR_LOAD,
    ACCELERATOR_TRANSLATE,
};
pub use brushes::{BRUSH_CREATE, PEN_CREATE};
pub use controls::CONTROL_BUTTON_CHECK;
pub use crt::{CRT_FORMAT, CRT_MATH, CRT_MEMORY, CRT_MISC, CRT_STARTUP, CRT_STREAM, CRT_STRING};
pub use dialog::{
    DIALOG_BOX, DIALOG_CREATE, DIALOG_END, DIALOG_ITEM, DIALOG_MESSAGE, DIALOG_NAVIGATE,
    DIALOG_PROC_DEFAULT, DIALOG_UNITS,
};
pub use environment::{
    ENVIRONMENT_EXPAND, ENVIRONMENT_GET, ENVIRONMENT_SET, ENVIRONMENT_STRINGS_FREE,
    ENVIRONMENT_STRINGS_GET,
};
pub use error::{ERROR_GET, ERROR_SET};
pub use event::{EVENT_CREATE, EVENT_OPEN, EVENT_RESET, EVENT_SET};
pub use figures::{GDI_DC_QUERY, GDI_DIB, GDI_FIGURE, GDI_FRAME, RECT_ARITHMETIC};
pub use file::{
    DIRECTORY_CREATE, DIRECTORY_CURRENT_GET, DIRECTORY_CURRENT_SET, DIRECTORY_REMOVE,
    FILE_ATTRIBUTES_GET, FILE_CREATE, FILE_DELETE, FILE_FLUSH, FILE_READ, FILE_SEEK, FILE_SET_END,
    FILE_SIZE, FILE_TYPE, FILE_WRITE, STDIO_GET, STDIO_SET,
};
pub use handle::{
    HANDLE_ATTRIBUTES_GET, HANDLE_ATTRIBUTES_SET, HANDLE_CLOSE, HANDLE_DUPLICATE, PROCESS_CURRENT,
    PROCESS_ID_GET, THREAD_CURRENT, THREAD_ID_GET,
};
pub use heap::{
    HEAP_ALLOCATE, HEAP_CREATE, HEAP_DESTROY, HEAP_FREE, HEAP_PROCESS, HEAP_REALLOCATE, HEAP_SIZE,
};
pub use input::{
    INPUT_ACTIVATE, INPUT_CAPTURE, INPUT_CURSOR, INPUT_ENABLE, INPUT_FOCUS, INPUT_KEY_STATE,
};
pub use library::{LIBRARY_FREE, LIBRARY_LOAD, LIBRARY_SYMBOL};
pub use memory::{MEMORY_ALLOCATE, MEMORY_FREE, MEMORY_PROTECT};
pub use menu::{
    MENU_CREATE, MENU_DESTROY, MENU_INFO, MENU_ITEM_INSERT, MENU_ITEM_REMOVE, MENU_ITEM_STATE,
    MENU_LOAD, MENU_QUERY, MENU_TRACK,
};
pub use menu_ui::{MENU_ATTACH, MENU_DRAW};
pub use msgbox::MESSAGE_BOX;
pub use paint::{
    DC_GET, DC_RELEASE, GDI_BITMAP, GDI_BLIT, GDI_BRUSH_CREATE, GDI_DC_STATE, GDI_FILL, GDI_LINE,
    GDI_OBJECT_DELETE, GDI_OBJECT_SELECT, GDI_PEN_CREATE, GDI_PIXEL, GDI_SHAPE, GDI_STOCK_GET,
    GDI_TEXT, PAINT_BEGIN, PAINT_END, PAINT_INVALIDATE, PAINT_UPDATE, PAINT_VALIDATE,
    SYSTEM_COLOR_GET, SYSTEM_METRICS_GET, WINDOW_RECT_ADJUST, WINDOW_RECT_GET,
};
pub use place::WINDOW_PLACE;
pub use process::{ExitCode, COMMAND_LINE_GET, PROCESS_EXIT};
pub use query::{
    CURSOR_SET, RESOURCE_SYSTEM_LOAD, SOUND_BEEP, WINDOW_CLASS_GET, WINDOW_CLASS_SET,
    WINDOW_CONTROL, WINDOW_ENUM, WINDOW_FIND, WINDOW_TREE,
};
pub use region::{
    CLIP_SET, DC_STATE_SAVE, REGION_COMBINE, REGION_CREATE, REGION_DRAW, REGION_QUERY,
};
pub use registry::{
    REGISTRY_KEY_CLOSE, REGISTRY_KEY_CREATE, REGISTRY_KEY_DELETE, REGISTRY_KEY_OPEN,
    REGISTRY_VALUE_DELETE, REGISTRY_VALUE_GET, REGISTRY_VALUE_SET,
};
pub use resource::{MODULE_GET, RESOURCE_FIND, RESOURCE_LOAD, RESOURCE_STRING_LOAD};
pub use scrollbar::SCROLL_INFO;
pub use seh::{
    CONTEXT_CAPTURE, CONTEXT_RESTORE, EXCEPTION_FAULT, EXCEPTION_HANDLER_C, EXCEPTION_HANDLER_SET,
    EXCEPTION_RAISE, EXCEPTION_UNWIND, JUMP_LONG, JUMP_SET, UNWIND_FUNCTION_FIND, UNWIND_STEP,
};
pub use strings::{STRING_COMPARE, STRING_COPY, STRING_FORMAT, STRING_LENGTH};
pub use sync::{
    MUTEX_CREATE, MUTEX_OPEN, MUTEX_RELEASE, SEMAPHORE_CREATE, SEMAPHORE_OPEN, SEMAPHORE_RELEASE,
    SYNC_WAIT, SYNC_WAIT_MULTIPLE,
};
pub use text::{DEVICE_CAPS_GET, FONT_CREATE, MATH_MULDIV, OBJECT_GET, TEXT_DRAW, TEXT_MEASURE};
pub use thread::{
    THREAD_CREATE, THREAD_EXIT, THREAD_EXIT_CODE, THREAD_RESUME, THREAD_SLEEP, THREAD_YIELD,
    TIME_TICKS, TLS_ALLOC, TLS_FREE, TLS_GET, TLS_SET,
};
pub use time::{TIME_FORMAT, TIME_GET};
pub use winbars::SCROLL_SHOW;
pub use window::{
    MESSAGE_DISPATCH, MESSAGE_GET, MESSAGE_PEEK, MESSAGE_POST, MESSAGE_QUIT, MESSAGE_REPLY,
    MESSAGE_SEND, MESSAGE_TRANSLATE, MESSAGE_WAIT, TIMER_KILL, TIMER_SET, WINDOW_CLASS_REGISTER,
    WINDOW_CLASS_UNREGISTER, WINDOW_CREATE, WINDOW_DESTROY, WINDOW_LONG_GET, WINDOW_LONG_SET,
    WINDOW_PROC_CALL, WINDOW_PROC_DEFAULT, WINDOW_QUERY, WINDOW_SHOW, WINDOW_TEXT_GET,
    WINDOW_TEXT_SET,
};

/// `count` `POINT`s at a guest address.
const MAX_GUEST_POINTS: usize = 1_000_000;

pub(super) fn region_points<H: Host>(
    s: &state::ProcessState<'_, H>,
    ptr: u64,
    count: usize,
) -> Option<Vec<(i32, i32)>> {
    if count > MAX_GUEST_POINTS {
        return None;
    }
    let bytes = window::read_bytes(s, ptr, count.checked_mul(8)?)?;
    Some(
        bytes
            .chunks_exact(8)
            .map(|c| {
                (
                    i32::from_le_bytes(c[0..4].try_into().expect("4 bytes")),
                    i32::from_le_bytes(c[4..8].try_into().expect("4 bytes")),
                )
            })
            .collect(),
    )
}

/// A registry holding every behavior Tequila implements so far, over a
/// fresh process's state: its own address space, heaps, last-error value,
/// kernel objects, handle table and standard streams, all allocated
/// through `host`. Registries do not share state, so each is, in effect,
/// one process. No drive is mapped, so no path names anything; the
/// standard streams and devices still work.
pub fn builtin_registry<'h, H: Host + Sync + 'h>(host: &'h H) -> Registry<'h> {
    builtin_registry_with(host, Namespace::new())
}

/// Like [`builtin_registry`], for a process whose drives are mapped as
/// `namespace` says. Its command line (`GetCommandLineA`/`W`) is empty; use
/// [`builtin_registry_with_command_line`] to give it one.
pub fn builtin_registry_with<'h, H: Host + Sync + 'h>(
    host: &'h H,
    namespace: Namespace,
) -> Registry<'h> {
    builtin_registry_with_command_line(host, namespace, String::new())
}

/// Like [`builtin_registry_with`], with `command_line` as the text
/// `GetCommandLineA`/`W` return: the same, unparsed string a real process
/// gets from whatever started it (conventionally the program's own path,
/// then its arguments, `tequila run`'s job to assemble). Its environment is
/// empty; use [`builtin_registry_with_environment`] to give it one.
pub fn builtin_registry_with_command_line<'h, H: Host + Sync + 'h>(
    host: &'h H,
    namespace: Namespace,
    command_line: String,
) -> Registry<'h> {
    builtin_registry_with_environment(host, namespace, command_line, Vec::new())
}

/// Like [`builtin_registry_with_command_line`], with `environment` as its
/// starting variables (`tequila run --env NAME=VALUE`): not a synthesized
/// default environment the way a real child process inherits one, only
/// what it was explicitly given.
pub fn builtin_registry_with_environment<'h, H: Host + Sync + 'h>(
    host: &'h H,
    namespace: Namespace,
    command_line: String,
    environment: Vec<(String, String)>,
) -> Registry<'h> {
    builtin_registry_with_options(
        host,
        ProcessOptions {
            namespace,
            current_directory: None,
            command_line,
            image_path: String::new(),
            environment,
            display: None,
            provider: None,
        },
    )
}

/// Everything about a new process that is chosen from outside it.
#[derive(Default)]
pub struct ProcessOptions {
    /// Which host directory each drive letter is.
    pub namespace: Namespace,
    /// Initial Windows current directory, if the embedding host supplies one.
    pub current_directory: Option<tequila_fs::WinCwd>,
    /// What `GetCommandLineA`/`W` return.
    pub command_line: String,
    /// Image path exposed in PEB.ProcessParameters, supplied independently
    /// of the command line. Empty when the embedding caller has no path.
    pub image_path: String,
    /// Its starting environment variables.
    pub environment: Vec<(String, String)>,
    /// Where its windows are shown. `None`: a fresh headless display of its
    /// own (`tequila_display_headless`), so a process that makes windows
    /// needs no screen.
    pub display: Option<Arc<dyn DisplayHost>>,
    /// Where an application DLL comes from when `LoadLibrary` is asked for
    /// one at run time that nothing has loaded yet (TQ68): the same
    /// provider a caller of [`run_image`](crate::run_image) gives it for
    /// the modules the main image imports, so both ends of one process
    /// agree on where its DLLs live. `None`: no application DLL can ever be
    /// loaded by name, only Windows' own system symbols.
    pub provider: Option<Arc<dyn ModuleProvider + Send + Sync>>,
}

/// The most general constructor: a registry over a fresh process made as
/// `options` say. The other `builtin_registry*` functions are shorthands
/// for it.
pub fn builtin_registry_with_options<'h, H: Host + Sync + 'h>(
    host: &'h H,
    options: ProcessOptions,
) -> Registry<'h> {
    let display = options
        .display
        .unwrap_or_else(|| Arc::new(tequila_display_headless::HeadlessDisplay::new()));
    let provider = options.provider.unwrap_or_else(|| Arc::new(NoModules));
    let state = Arc::new(state::ProcessState::new(
        host,
        options.namespace,
        options.current_directory,
        options.command_line,
        options.image_path,
        options.environment,
        display,
        provider,
    ));
    let mut registry = Registry::new();
    process::register(&mut registry, &state);
    atoms::register(&mut registry, &state);
    error::register(&mut registry, &state);
    memory::register(&mut registry, &state);
    mapping::register(&mut registry, &state);
    heap::register(&mut registry, &state);
    handle::register(&mut registry, &state);
    event::register(&mut registry, &state);
    etw::register(&mut registry, &state);
    file::register(&mut registry, &state);
    thread::register(&mut registry, &state);
    sync::register(&mut registry, &state);
    critsec::register(&mut registry, &state);
    self::registry::register(&mut registry, &state);
    security::register(&mut registry, &state);
    self::environment::register(&mut registry, &state);
    window::register(&mut registry, &state);
    paint::register(&mut registry, &state);
    place::register(&mut registry, &state);
    input::register(&mut registry, &state);
    query::register(&mut registry, &state);
    resource::register(&mut registry, &state);
    menu::register(&mut registry, &state);
    menu_ui::register(&mut registry, &state);
    strings::register(&mut registry, &state);
    library::register(&mut registry, &state);
    seh::register(&mut registry, &state);
    region::register(&mut registry, &state);
    figures::register(&mut registry, &state);
    brushes::register(&mut registry, &state);
    text::register(&mut registry, &state);
    time::register(&mut registry, &state);
    crt::register(&mut registry, &state);
    dialog::register(&mut registry, &state);
    common_dialog::register(&mut registry, &state);
    msgbox::register(&mut registry, &state);
    controls::register(&mut registry, &state);
    statusbar::register(&mut registry, &state);
    storage::register(&mut registry, &state);
    automation::register(&mut registry, &state);
    com::register(&mut registry, &state);
    shell::register(&mut registry, &state);
    toolbar::register(&mut registry, &state);
    scrollbar::register(&mut registry, &state);
    winbars::register(&mut registry, &state);
    accelerator::register(&mut registry, &state);
    graphics::register(&mut registry, &state);
    gdiplus::register(&mut registry, &state);
    version::register(&mut registry, &state);
    wininet::register(&mut registry, &state);
    winhttp::register(&mut registry, &state);
    winsock::register(&mut registry, &state);
    // What the object layer did underneath each call is reported as events
    // that are children of that call.
    let s = state.clone();
    registry.set_telemetry_source(move || s.drain_telemetry());
    // How the runner tells this process's behaviors that a run is starting,
    // and when and how it ends.
    let (begin, end, exiting, loaded, abort, block, symbols, tls) = (
        state.clone(),
        state.clone(),
        state.clone(),
        state.clone(),
        state.clone(),
        state.clone(),
        state.clone(),
        state.clone(),
    );
    let tls_snapshot = state.clone();
    let initialized = state.clone();
    let notifications = state.clone();
    registry.set_process_hooks(ProcessHooks {
        begin: Box::new(move |recorder| begin.begin_run(recorder)),
        end: Box::new(move |code, grace| end.end_process(code, grace)),
        exiting: Box::new(move || exiting.exiting()),
        abort: Box::new(move |code| abort.begin_process_exit(code)),
        tls: Box::new(move |modules| {
            *tls.tls_modules.lock().expect("tls mutex") = modules;
        }),
        module_initialized: Box::new(move |base| initialized.module_initialized(base)),
        dll_notifications: Box::new(move |stack, reason| {
            library::notify(&notifications, stack, reason)
        }),
        tls_snapshot: Box::new(move || tls_snapshot.tls_modules.lock().expect("tls mutex").clone()),
        symbols: Box::new(move |table| {
            *symbols.symbols.lock().expect("symbols mutex") = table;
        }),
        main_thread_block: Box::new(move |image, top, limit| {
            block.install_thread_block(image, top, limit, guest_thread::MAIN_THREAD_ID);
        }),
        modules: Box::new(move |modules| {
            loaded.set_modules(modules);
            probe::arm(&loaded);
        }),
    });
    registry
}

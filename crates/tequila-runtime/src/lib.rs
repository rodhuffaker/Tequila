//! tequila-runtime: running mapped Windows images (Phase 3 / TQ7).
//!
//! Where `tequila-loader` stops at "the bytes are in place, correctly
//! addressed, with the right permissions", this crate makes them run:
//! [`GuestStack`] gives the guest a stack of the size its PE header asks
//! for, and [`run_entry_point`] transfers control to the image's entry
//! point on it through the Win64 trampoline and reports the result.
//!
//! Imports are where Windows meets Tequila. A [`Registry`] maps ABI symbols
//! (a DLL name and a function name) to named behaviors and the adapters
//! that translate a Win64 call into them; running an image binds its
//! imports against the registry, so each IAT slot enters the right
//! behavior, or, for an import nothing implements, stops the guest with a
//! diagnostic if it is ever called.
//!
//! What "runs" is still narrow: no TLS to set up and no TEB. An image that
//! needs either is refused with a specific [`RuntimeError`] *before* any
//! guest code executes. Every run is recorded as events, with the call
//! event written before control transfers so that a guest crash still
//! leaves a record of what was executing.

mod behaviors;
mod entry;
mod error;
mod evidence;
mod guest_thread;
mod imports;
mod modules;
mod registry;
mod stack;
mod tls;

pub use behaviors::{
    builtin_registry, builtin_registry_with, builtin_registry_with_command_line,
    builtin_registry_with_environment, builtin_registry_with_options, ExitCode, ProcessOptions,
    ACCELERATOR_COPY, ACCELERATOR_CREATE, ACCELERATOR_DESTROY, ACCELERATOR_LOAD,
    ACCELERATOR_TRANSLATE, GDI_BITMAP, GDI_BLIT, COMMAND_LINE_GET, CONTROL_BUTTON_CHECK, CURSOR_SET, DC_GET, DIALOG_BOX, DIALOG_CREATE, DIALOG_END, DIALOG_ITEM,
    DIALOG_MESSAGE, DIALOG_NAVIGATE, DIALOG_PROC_DEFAULT, DIALOG_UNITS, DC_RELEASE, DIRECTORY_CREATE,
    DIRECTORY_CURRENT_GET, DIRECTORY_CURRENT_SET, DIRECTORY_REMOVE, ENVIRONMENT_EXPAND,
    ENVIRONMENT_GET, ENVIRONMENT_SET, ENVIRONMENT_STRINGS_FREE, ENVIRONMENT_STRINGS_GET, ERROR_GET,
    ERROR_SET, EVENT_CREATE, EVENT_OPEN, EVENT_RESET, EVENT_SET, FILE_ATTRIBUTES_GET, FILE_CREATE,
    FILE_DELETE, FILE_FLUSH, FILE_READ, FILE_SEEK, FILE_SET_END, FILE_SIZE, FILE_TYPE, FILE_WRITE,
    GDI_BRUSH_CREATE, GDI_DC_STATE, GDI_FILL, GDI_LINE, GDI_OBJECT_DELETE, GDI_OBJECT_SELECT,
    GDI_PEN_CREATE, GDI_PIXEL, GDI_SHAPE, GDI_STOCK_GET, GDI_TEXT, HANDLE_ATTRIBUTES_GET,
    HANDLE_ATTRIBUTES_SET, HANDLE_CLOSE, HANDLE_DUPLICATE, HEAP_ALLOCATE, HEAP_CREATE,
    HEAP_DESTROY, HEAP_FREE, HEAP_PROCESS, HEAP_REALLOCATE, HEAP_SIZE, INPUT_ACTIVATE,
    INPUT_CAPTURE, INPUT_CURSOR, INPUT_ENABLE, INPUT_FOCUS, INPUT_KEY_STATE, MEMORY_ALLOCATE, MEMORY_FREE,
    MEMORY_PROTECT, MENU_ATTACH, MENU_CREATE, MENU_DESTROY, MENU_DRAW, MENU_INFO, MENU_ITEM_INSERT,
    MENU_ITEM_REMOVE, MENU_ITEM_STATE, MENU_LOAD, MENU_QUERY, MENU_TRACK, MESSAGE_DISPATCH,
    MESSAGE_BOX, MESSAGE_GET, MESSAGE_PEEK, MESSAGE_POST, MESSAGE_QUIT, MESSAGE_REPLY, MESSAGE_SEND,
    MESSAGE_TRANSLATE, MESSAGE_WAIT, MODULE_GET, MUTEX_CREATE, MUTEX_OPEN, MUTEX_RELEASE,
    PAINT_BEGIN, PAINT_END, PAINT_INVALIDATE, PAINT_UPDATE, PAINT_VALIDATE, PROCESS_CURRENT,
    PROCESS_EXIT, PROCESS_ID_GET, REGISTRY_KEY_CLOSE, REGISTRY_KEY_CREATE, REGISTRY_KEY_DELETE,
    REGISTRY_KEY_OPEN, REGISTRY_VALUE_DELETE, REGISTRY_VALUE_GET, REGISTRY_VALUE_SET,
    RESOURCE_FIND, RESOURCE_LOAD, RESOURCE_STRING_LOAD, RESOURCE_SYSTEM_LOAD, SEMAPHORE_CREATE,
    SCROLL_INFO, SCROLL_SHOW, SEMAPHORE_OPEN, SEMAPHORE_RELEASE, CRT_FORMAT, CRT_MATH, CRT_MEMORY, CRT_MISC, CRT_STARTUP, CRT_STREAM, CRT_STRING, CLIP_SET, DC_STATE_SAVE, REGION_COMBINE, REGION_CREATE, REGION_DRAW, REGION_QUERY, JUMP_LONG, JUMP_SET, EXCEPTION_FAULT, EXCEPTION_HANDLER_C, EXCEPTION_HANDLER_SET, EXCEPTION_RAISE, EXCEPTION_UNWIND, CONTEXT_CAPTURE, CONTEXT_RESTORE, UNWIND_FUNCTION_FIND, UNWIND_STEP, LIBRARY_FREE, LIBRARY_LOAD, LIBRARY_SYMBOL, TIME_FORMAT, TIME_GET, STRING_COMPARE, STRING_COPY, STRING_FORMAT, STRING_LENGTH, SOUND_BEEP, STDIO_GET, STDIO_SET, SYNC_WAIT,
    SYNC_WAIT_MULTIPLE, SYSTEM_COLOR_GET, SYSTEM_METRICS_GET, THREAD_CREATE, THREAD_CURRENT,
    THREAD_EXIT, THREAD_EXIT_CODE, THREAD_ID_GET, THREAD_RESUME, THREAD_SLEEP, THREAD_YIELD,
    TIMER_KILL, TIMER_SET, TIME_TICKS, TLS_ALLOC, TLS_FREE, TLS_GET, TLS_SET, WINDOW_CLASS_GET,
    WINDOW_CLASS_REGISTER, WINDOW_CLASS_SET, WINDOW_CLASS_UNREGISTER, WINDOW_CONTROL,
    WINDOW_CREATE, WINDOW_DESTROY, WINDOW_ENUM, WINDOW_FIND, WINDOW_LONG_GET, WINDOW_LONG_SET,
    WINDOW_PLACE, WINDOW_PROC_CALL, WINDOW_PROC_DEFAULT, WINDOW_QUERY, WINDOW_RECT_ADJUST,
    WINDOW_RECT_GET, WINDOW_SHOW, WINDOW_TEXT_GET, WINDOW_TEXT_SET, WINDOW_TREE,
};
pub use entry::{run_entry_point, run_image, EntryOutcome};
pub use error::RuntimeError;
pub use evidence::Evidence;
pub use modules::{DirectoryModules, ModuleProvider, NoModules};
pub use registry::{Registry, Telemetry};
pub use stack::{GuestStack, MAX_STACK_SIZE, MIN_STACK_SIZE};

#[cfg(test)]
mod dll_tests;
#[cfg(test)]
mod tests;

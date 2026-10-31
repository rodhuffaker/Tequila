//! Linux OpenGL context support for applications that use WGL.

use std::collections::HashMap;
use std::ffi::{c_char, c_int, c_uint, c_void};
use std::ptr;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use tequila_gdi::Bitmap;
use tequila_host::Host;

use super::state::ProcessState;
use crate::{evidence::Evidence, registry::Registry};

#[cfg(target_os = "linux")]
#[link(name = "X11")]
unsafe extern "C" {
    fn XOpenDisplay(name: *const c_char) -> *mut c_void;
    fn XFree(data: *mut c_void) -> c_int;
}

#[cfg(target_os = "linux")]
#[link(name = "GL")]
unsafe extern "C" {
    fn glXChooseFBConfig(
        display: *mut c_void,
        screen: c_int,
        attributes: *const c_int,
        count: *mut c_int,
    ) -> *mut *mut c_void;
    fn glXCreatePbuffer(display: *mut c_void, config: *mut c_void, attributes: *const c_int)
        -> u64;
    fn glXDestroyPbuffer(display: *mut c_void, pbuffer: u64);
    fn glXCreateNewContext(
        display: *mut c_void,
        config: *mut c_void,
        render_type: c_int,
        share: *mut c_void,
        direct: c_int,
    ) -> *mut c_void;
    fn glXDestroyContext(display: *mut c_void, context: *mut c_void);
    fn glXMakeCurrent(display: *mut c_void, drawable: u64, context: *mut c_void) -> c_int;
    fn glXGetProcAddressARB(name: *const u8) -> *const c_void;
    fn glFinish();
    fn glReadPixels(
        x: c_int,
        y: c_int,
        width: c_int,
        height: c_int,
        format: c_uint,
        kind: c_uint,
        pixels: *mut c_void,
    );
}

const GLX_RGBA_TYPE: c_int = 0x8014;
const GLX_PBUFFER_BIT: c_int = 0x0004;
const GLX_RGBA_BIT: c_int = 0x0001;
const GLX_DRAWABLE_TYPE: c_int = 0x8010;
const GLX_RENDER_TYPE: c_int = 0x8011;
const GLX_RED_SIZE: c_int = 8;
const GLX_GREEN_SIZE: c_int = 9;
const GLX_BLUE_SIZE: c_int = 10;
const GLX_ALPHA_SIZE: c_int = 11;
const GLX_DEPTH_SIZE: c_int = 12;
const GLX_STENCIL_SIZE: c_int = 13;
const GLX_DOUBLEBUFFER: c_int = 5;
const GLX_PBUFFER: c_int = 0x8023;
const GLX_PBUFFER_WIDTH: c_int = 0x8041;
const GLX_PBUFFER_HEIGHT: c_int = 0x8040;
const PBUFFER_SIZE: c_int = 4096;
const GL_RGBA: c_uint = 0x1908;
const GL_UNSIGNED_BYTE: c_uint = 0x1401;

struct Runtime {
    display: usize,
    config: usize,
}

struct Context {
    pbuffer: u64,
    native: usize,
}

static RUNTIME: OnceLock<Option<Runtime>> = OnceLock::new();
static CONTEXTS: OnceLock<Mutex<HashMap<u64, Context>>> = OnceLock::new();
static NEXT_CONTEXT: AtomicU64 = AtomicU64::new(0x7fff_ff10_0000);

thread_local! {
    static CURRENT: std::cell::Cell<(u64, u64)> = const { std::cell::Cell::new((0, 0)) };
}

fn runtime() -> Option<&'static Runtime> {
    RUNTIME
        .get_or_init(|| unsafe {
            let display = XOpenDisplay(ptr::null());
            if display.is_null() {
                return None;
            }
            // A pbuffer is independent of Tequila's software window surface;
            // SwapBuffers copies its rendered pixels back into that surface.
            let attributes = [
                GLX_DRAWABLE_TYPE,
                GLX_PBUFFER_BIT,
                GLX_RENDER_TYPE,
                GLX_RGBA_BIT,
                GLX_RED_SIZE,
                8,
                GLX_GREEN_SIZE,
                8,
                GLX_BLUE_SIZE,
                8,
                GLX_ALPHA_SIZE,
                8,
                GLX_DEPTH_SIZE,
                24,
                GLX_STENCIL_SIZE,
                8,
                GLX_DOUBLEBUFFER,
                1,
                0,
            ];
            let mut count = 0;
            let configs = glXChooseFBConfig(display, 0, attributes.as_ptr(), &mut count);
            if configs.is_null() || count == 0 {
                let _ = XFree(configs.cast());
                return None;
            }
            let config = *configs;
            let _ = XFree(configs.cast());
            Some(Runtime {
                display: display as usize,
                config: config as usize,
            })
        })
        .as_ref()
}

fn contexts() -> &'static Mutex<HashMap<u64, Context>> {
    CONTEXTS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn create_context() -> u64 {
    let Some(runtime) = runtime() else { return 0 };
    unsafe {
        let display = runtime.display as *mut c_void;
        let pbuffer_attributes = [
            GLX_PBUFFER_WIDTH,
            PBUFFER_SIZE,
            GLX_PBUFFER_HEIGHT,
            PBUFFER_SIZE,
            0,
        ];
        let pbuffer = glXCreatePbuffer(
            display,
            runtime.config as *mut c_void,
            pbuffer_attributes.as_ptr(),
        );
        if pbuffer == 0 {
            return 0;
        }
        let native = glXCreateNewContext(
            display,
            runtime.config as *mut c_void,
            GLX_RGBA_TYPE,
            ptr::null_mut(),
            1,
        );
        if native.is_null() {
            glXDestroyPbuffer(display, pbuffer);
            return 0;
        }
        let handle = NEXT_CONTEXT.fetch_add(1, Ordering::Relaxed);
        contexts().lock().expect("OpenGL contexts mutex").insert(
            handle,
            Context {
                pbuffer,
                native: native as usize,
            },
        );
        handle
    }
}

fn make_current(hdc: u64, handle: u64) -> bool {
    let Some(runtime) = runtime() else {
        return false;
    };
    let Some(context) = contexts()
        .lock()
        .expect("OpenGL contexts mutex")
        .get(&handle)
        .map(|context| (context.pbuffer, context.native))
    else {
        return false;
    };
    let ok = unsafe {
        glXMakeCurrent(
            runtime.display as *mut c_void,
            context.0,
            context.1 as *mut c_void,
        ) != 0
    };
    if ok {
        CURRENT.with(|current| current.set((hdc, handle)));
    }
    ok
}

pub(super) fn register<'h, H: Host + Sync>(
    registry: &mut Registry<'h>,
    state: &std::sync::Arc<ProcessState<'h, H>>,
) {
    register_pixel_format(registry, state);
    let s = state.clone();
    registry.register(
        "GRAPHICS.OPENGL.CONTEXT.CREATE",
        Evidence::Inferred,
        &["opengl32.dll"],
        "wglCreateContext",
        1,
        move |call| {
            let handle = create_context();
            if handle == 0 {
                s.set_last_error(8);
            }
            static LOGS: AtomicUsize = AtomicUsize::new(0);
            if std::env::var_os("TEQUILA_OPENGL_TRACE").is_some()
                && LOGS.fetch_add(1, Ordering::Relaxed) < 2000
            {
                eprintln!(
                    "GRAPHICS-OPENGL-CONTEXT-CREATE hdc={:#x} handle={handle:#x}",
                    call.u64(0)
                );
            }
            call.set_return_u64(handle);
        },
    );

    let s = state.clone();
    registry.register(
        "GRAPHICS.OPENGL.CONTEXT.CURRENT",
        Evidence::Inferred,
        &["opengl32.dll"],
        "wglMakeCurrent",
        2,
        move |call| {
            let (hdc, handle) = (call.u64(0), call.u64(1));
            let ok = make_current(hdc, handle);
            static LOGS: AtomicUsize = AtomicUsize::new(0);
            if std::env::var_os("TEQUILA_OPENGL_TRACE").is_some()
                && LOGS.fetch_add(1, Ordering::Relaxed) < 2000
            {
                eprintln!(
                    "GRAPHICS-OPENGL-CONTEXT-CURRENT hdc={hdc:#x} handle={handle:#x} ok={ok}"
                );
            }
            call.set_return_u64(u64::from(ok));
        },
    );

    for (name, arity, current) in [
        ("wglGetCurrentDC", 0, true),
        ("wglGetCurrentContext", 0, false),
    ] {
        registry.register(
            "GRAPHICS.OPENGL.CONTEXT.GET",
            Evidence::Documented,
            &["opengl32.dll"],
            name,
            arity,
            move |call| {
                CURRENT.with(|slot| {
                    call.set_return_u64(if current { slot.get().0 } else { slot.get().1 })
                });
            },
        );
    }

    registry.register(
        "GRAPHICS.OPENGL.CONTEXT.SHARE",
        Evidence::Inferred,
        &["opengl32.dll"],
        "wglShareLists",
        2,
        |call| call.set_return_u64(1),
    );

    registry.register(
        "GRAPHICS.OPENGL.CONTEXT.DELETE",
        Evidence::Inferred,
        &["opengl32.dll"],
        "wglDeleteContext",
        1,
        move |call| {
            let handle = call.u64(0);
            if let Some(runtime) = runtime() {
                if let Some(context) = contexts()
                    .lock()
                    .expect("OpenGL contexts mutex")
                    .remove(&handle)
                {
                    unsafe {
                        glXDestroyContext(
                            runtime.display as *mut c_void,
                            context.native as *mut c_void,
                        );
                        glXDestroyPbuffer(runtime.display as *mut c_void, context.pbuffer);
                    }
                }
            }
            CURRENT.with(|current| {
                if current.get().1 == handle {
                    current.set((0, 0));
                }
            });
            call.set_return_u64(1);
        },
    );

    let s = state.clone();
    registry.register(
        "GRAPHICS.OPENGL.GET.INTEGER",
        Evidence::Documented,
        &["opengl32.dll"],
        "glGetIntegerv",
        2,
        move |call| {
            let name = call.u64(0) as c_uint;
            let output = call.u64(1) as usize as *mut c_int;
            if output.is_null() {
                return call.set_return_u64(0);
            }
            let mut value = 0;
            if CURRENT.with(|current| current.get().1 != 0) {
                let proc = unsafe { glXGetProcAddressARB(b"glGetIntegerv\0".as_ptr()) };
                if !proc.is_null() {
                    let function: unsafe extern "C" fn(c_uint, *mut c_int) =
                        unsafe { std::mem::transmute(proc) };
                    unsafe { function(name, &mut value) };
                }
            }
            let _ = s.host.write(output as usize, &value.to_le_bytes());
            call.set_return_u64(0);
        },
    );

    let s = state.clone();
    registry.register(
        "GRAPHICS.OPENGL.PROC.ADDRESS",
        Evidence::Inferred,
        &["opengl32.dll"],
        "wglGetProcAddress",
        1,
        move |call| {
            let address = call.u64(0) as usize;
            if address == 0 {
                return call.set_return_u64(0);
            }
            let mut name = Vec::new();
            for offset in 0..128 {
                let mut byte = [0u8; 1];
                if s.host.read(address + offset, &mut byte).is_err() || byte[0] == 0 {
                    break;
                }
                name.push(byte[0]);
            }
            let _proc = unsafe {
                glXGetProcAddressARB(name.iter().copied().chain([0]).collect::<Vec<_>>().as_ptr())
            };
            static LOGS: AtomicUsize = AtomicUsize::new(0);
            if std::env::var_os("TEQUILA_OPENGL_TRACE").is_some()
                && LOGS.fetch_add(1, Ordering::Relaxed) < 2000
            {
                eprintln!(
                    "GRAPHICS-OPENGL-PROC-ADDRESS {:?} -> {_proc:p}",
                    String::from_utf8_lossy(&name)
                );
            }
            call.set_return_u64(0);
        },
    );

    let s = state.clone();
    registry.register(
        "GRAPHICS.OPENGL.SWAP",
        Evidence::Inferred,
        &["gdi32.dll"],
        "SwapBuffers",
        1,
        move |call| {
            let hdc = call.u64(0);
            let ok = swap_buffers(&s, hdc);
            static LOGS: AtomicUsize = AtomicUsize::new(0);
            if std::env::var_os("TEQUILA_OPENGL_TRACE").is_some()
                && LOGS.fetch_add(1, Ordering::Relaxed) < 2000
            {
                eprintln!("GRAPHICS-OPENGL-SWAP hdc={hdc:#x} ok={ok}");
            }
            call.set_return_u64(u64::from(ok));
        },
    );
}

fn register_pixel_format<'h, H: Host + Sync>(
    registry: &mut Registry<'h>,
    state: &std::sync::Arc<ProcessState<'h, H>>,
) {
    for (name, arity) in [("ChoosePixelFormat", 2usize), ("SetPixelFormat", 3)] {
        let s = state.clone();
        registry.register(
            "GRAPHICS.OPENGL.PIXEL_FORMAT",
            Evidence::Inferred,
            &["gdi32.dll"],
            name,
            arity,
            move |call| {
                if arity == 2 {
                    write_pixel_format(&s, call.u64(1) as usize);
                }
                call.set_return_u64(1);
            },
        );
    }
    let s = state.clone();
    registry.register(
        "GRAPHICS.OPENGL.PIXEL_FORMAT.DESCRIBE",
        Evidence::Inferred,
        &["gdi32.dll"],
        "DescribePixelFormat",
        4,
        move |call| {
            write_pixel_format(&s, call.u64(2) as usize);
            call.set_return_u64(1);
        },
    );
    registry.register(
        "GRAPHICS.OPENGL.PIXEL_FORMAT.GET",
        Evidence::Inferred,
        &["gdi32.dll"],
        "GetPixelFormat",
        1,
        |call| call.set_return_u64(1),
    );
}

fn write_pixel_format<H: Host>(state: &ProcessState<'_, H>, output: usize) {
    if output == 0 {
        return;
    }
    let mut pfd = [0u8; 40];
    pfd[0..2].copy_from_slice(&40u16.to_le_bytes());
    pfd[2..4].copy_from_slice(&1u16.to_le_bytes());
    pfd[4..8].copy_from_slice(&0x25u32.to_le_bytes());
    pfd[9] = 32;
    pfd[10] = 8;
    pfd[11] = 16;
    pfd[12] = 8;
    pfd[13] = 8;
    pfd[14] = 8;
    pfd[16] = 8;
    pfd[22] = 24;
    pfd[23] = 8;
    let _ = state.host.write(output, &pfd);
}

fn swap_buffers<H: Host>(state: &ProcessState<'_, H>, hdc: u64) -> bool {
    let target = {
        let gdi = state.gdi.lock().expect("gdi mutex");
        let Some(dc) = gdi.dcs.get(&hdc) else {
            return false;
        };
        let surfaces = state.surfaces.lock().expect("surfaces mutex");
        let Some(surface) = surfaces.get(&dc.top) else {
            return false;
        };
        (dc.top, surface.bitmap.width(), surface.bitmap.height())
    };
    let (top, width, height) = target;
    if CURRENT.with(|current| current.get().0 != hdc || current.get().1 == 0)
        || width == 0
        || height == 0
        || width > PBUFFER_SIZE as u32
        || height > PBUFFER_SIZE as u32
    {
        return false;
    }
    let mut rgba = vec![0u8; width as usize * height as usize * 4];
    unsafe {
        glFinish();
        glReadPixels(
            0,
            0,
            width as c_int,
            height as c_int,
            GL_RGBA,
            GL_UNSIGNED_BYTE,
            rgba.as_mut_ptr().cast(),
        );
    }
    let mut pixels = vec![0u32; width as usize * height as usize];
    for y in 0..height as usize {
        for x in 0..width as usize {
            let at = ((height as usize - 1 - y) * width as usize + x) * 4;
            let [r, g, b, _] = rgba[at..at + 4].try_into().expect("RGBA pixel");
            pixels[y * width as usize + x] =
                0xff00_0000 | (u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b);
        }
    }
    let mut surfaces = state.surfaces.lock().expect("surfaces mutex");
    let Some(surface) = surfaces.get_mut(&top) else {
        return false;
    };
    surface.bitmap = Bitmap::from_pixels(width, height, pixels);
    surface.mark_dirty();
    drop(surfaces);
    super::paint::present(state, top);
    true
}

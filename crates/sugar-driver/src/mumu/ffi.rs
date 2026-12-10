use std::{
    ffi::{c_char, c_void},
    os::windows::ffi::OsStrExt,
    path::Path,
    ptr::NonNull,
};

use crate::{DriverError, DriverResult};

use super::Backend;

type Connect = unsafe extern "C" fn(*const u16, i32) -> i32;
type Disconnect = unsafe extern "C" fn(i32);
type Capture = unsafe extern "C" fn(i32, i32, i32, *mut i32, *mut i32, *mut u8) -> i32;
type Down = unsafe extern "C" fn(i32, i32, i32, i32) -> i32;
type Up = unsafe extern "C" fn(i32, i32) -> i32;

// SDK calls are made by the same dedicated worker that loaded the DLL.
#[link(name = "kernel32")]
unsafe extern "system" {
    fn LoadLibraryExW(path: *const u16, file: *mut c_void, flags: u32) -> *mut c_void;
    fn GetProcAddress(module: *mut c_void, name: *const c_char) -> *mut c_void;
    fn FreeLibrary(module: *mut c_void) -> i32;
}

const SEARCH_DLL_LOAD_DIR: u32 = 0x0000_0100;
const SEARCH_DEFAULT_DIRS: u32 = 0x0000_1000;
const DISPLAY_ID: i32 = 0;

struct Library(NonNull<c_void>);

impl Library {
    fn open(path: &Path) -> DriverResult<Self> {
        let path = wide(path)?;
        // SAFETY: the path is NUL-terminated and is the validated absolute SDK path.
        let loaded = unsafe {
            LoadLibraryExW(
                path.as_ptr(),
                std::ptr::null_mut(),
                SEARCH_DLL_LOAD_DIR | SEARCH_DEFAULT_DIRS,
            )
        };
        NonNull::new(loaded)
            .map(Self)
            .ok_or(DriverError::BackendUnavailable(
                "load external_renderer_ipc.dll",
            ))
    }

    fn symbol(&self, name: &std::ffi::CStr) -> DriverResult<*mut c_void> {
        // SAFETY: the module remains loaded and the name is NUL-terminated.
        let result = unsafe { GetProcAddress(self.0.as_ptr(), name.as_ptr()) };
        if result.is_null() {
            return Err(DriverError::BackendUnavailable("nemu_ipc SDK symbol"));
        }
        Ok(result)
    }
}

impl Drop for Library {
    fn drop(&mut self) {
        // SAFETY: this handle was obtained by LoadLibraryExW and is owned by this object.
        unsafe { FreeLibrary(self.0.as_ptr()) };
    }
}

pub(super) struct NativeBackend {
    _library: Library,
    connection: i32,
    capture: Capture,
    disconnect: Disconnect,
    touch: Option<(Down, Up)>,
}

impl NativeBackend {
    pub(super) fn connect(path: &Path, root: &Path, id: u32, input: bool) -> DriverResult<Self> {
        let library = Library::open(path)?;
        let root = wide(root)?;
        let id = i32::try_from(id)
            .map_err(|_| DriverError::Transport("MuMu instance ID is out of range"))?;
        macro_rules! symbol {
            ($name:literal, $signature:ty) => {
                // SAFETY: each known SDK export is bound to its documented C ABI.
                unsafe { std::mem::transmute::<*mut c_void, $signature>(library.symbol($name)?) }
            };
        }
        let capture = symbol!(c"nemu_capture_display", Capture);
        let disconnect = symbol!(c"nemu_disconnect", Disconnect);
        let connect = symbol!(c"nemu_connect", Connect);
        let touch = if input {
            Some((
                symbol!(c"nemu_input_event_touch_down", Down),
                symbol!(c"nemu_input_event_touch_up", Up),
            ))
        } else {
            None
        };
        // SAFETY: root points to a NUL-terminated owner path valid for the duration of the call.
        let connection = unsafe { connect(root.as_ptr(), id) };
        if connection <= 0 {
            return Err(DriverError::Transport(
                "connect to the running MuMu instance",
            ));
        }
        Ok(Self {
            _library: library,
            connection,
            capture,
            disconnect,
            touch,
        })
    }
}

impl Backend for NativeBackend {
    fn dimensions(&mut self) -> DriverResult<[u32; 2]> {
        let (mut width, mut height) = (0i32, 0i32);
        // SAFETY: for the SDK dimension query, capacity is zero and the pixel buffer is null.
        let status = unsafe {
            (self.capture)(
                self.connection,
                DISPLAY_ID,
                0,
                &mut width,
                &mut height,
                std::ptr::null_mut(),
            )
        };
        if status != 0 {
            return Err(DriverError::Transport("MuMu renderer dimensions"));
        }
        let width = u32::try_from(width).map_err(|_| DriverError::InvalidFrame("MuMu width"))?;
        let height = u32::try_from(height).map_err(|_| DriverError::InvalidFrame("MuMu height"))?;
        Ok([width, height])
    }

    fn capture(&mut self, dimensions: [u32; 2], pixels: &mut [u8]) -> DriverResult<()> {
        let [mut width, mut height] = dimensions.map(|value| value as i32);
        let capacity = i32::try_from(pixels.len())
            .map_err(|_| DriverError::InvalidFrame("MuMu buffer capacity"))?;
        // SAFETY: pixels owns capacity writable bytes, width and height are in/out values,
        // and the SDK receives the exact allocated capacity for this call.
        let status = unsafe {
            (self.capture)(
                self.connection,
                DISPLAY_ID,
                capacity,
                &mut width,
                &mut height,
                pixels.as_mut_ptr(),
            )
        };
        if status != 0 {
            return Err(DriverError::Transport("MuMu renderer capture"));
        }
        if dimensions != [width as u32, height as u32] {
            return Err(DriverError::InvalidFrame(
                "MuMu orientation changed during capture",
            ));
        }
        Ok(())
    }

    fn down(&mut self, [x, y]: [i32; 2]) -> bool {
        self.touch.is_some_and(|(down, _)| {
            // SAFETY: worker serializes touch events and uses an owned SDK connection.
            unsafe { down(self.connection, DISPLAY_ID, x, y) == 0 }
        })
    }

    fn up(&mut self) -> bool {
        self.touch.is_some_and(|(_, up)| {
            // SAFETY: worker serializes touch events and uses an owned SDK connection.
            unsafe { up(self.connection, DISPLAY_ID) == 0 }
        })
    }
}

impl Drop for NativeBackend {
    fn drop(&mut self) {
        // SAFETY: this is the single disconnect for the connection, before unloading its module.
        unsafe { (self.disconnect)(self.connection) };
    }
}

fn wide(path: &Path) -> DriverResult<Vec<u16>> {
    let mut path: Vec<_> = path.as_os_str().encode_wide().collect();
    if path.contains(&0) {
        return Err(DriverError::BackendUnavailable("invalid MuMu path"));
    }
    // canonicalize may apply the Win32 verbatim prefix. The renderer SDK concatenates a VM path
    // and expects a normal DOS path. LoadLibraryExW accepts the same absolute DOS path.
    if path.starts_with(&[92, 92, 63, 92, 85, 78, 67, 92]) {
        path.splice(..8, [92, 92]);
    } else if path.starts_with(&[92, 92, 63, 92]) {
        path.drain(..4);
    }
    path.push(0);
    Ok(path)
}

//! Window effects Windows does for us: acrylic blur behind, and rounded corners.

#[cfg(windows)]
pub fn set_blur(window: isize, on: bool) -> bool {
    use std::ffi::c_void;

    #[repr(C)]
    struct AccentPolicy { state: u32, flags: u32, color: u32, animation: u32 }
    #[repr(C)]
    struct CompositionData { attribute: u32, data: *mut c_void, size: usize }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetModuleHandleA(name: *const u8) -> *mut c_void;
        fn GetProcAddress(module: *mut c_void, name: *const u8) -> *mut c_void;
    }

    type SetAttribute = unsafe extern "system" fn(isize, *mut CompositionData) -> i32;

    // SAFETY: the function is looked up by name (it is not in the import library) and
    // is given a valid window handle and structures that live for the whole call.
    unsafe {
        let user32 = GetModuleHandleA(b"user32.dll\0".as_ptr());
        let address = GetProcAddress(user32, b"SetWindowCompositionAttribute\0".as_ptr());
        if address.is_null() {
            return false;
        }
        let function: SetAttribute = std::mem::transmute(address);
        // 4 is acrylic blur, 0 is off. The colour stays almost clear because the app paints
        // its own tint; a fully clear one makes Windows drop the effect.
        let mut policy = AccentPolicy { state: if on { 4 } else { 0 }, flags: 0, color: 0x0100_0000, animation: 0 };
        let mut data = CompositionData {
            attribute: 19,
            data: (&mut policy as *mut AccentPolicy).cast(),
            size: std::mem::size_of::<AccentPolicy>(),
        };
        function(window, &mut data) != 0
    }
}

#[cfg(not(windows))]
pub fn set_blur(_: isize, _: bool) -> bool { false }

/// Rounds the window's corners. Windows 11 does it, and squares them again while maximized;
/// Windows 10 has no such setting and ignores the request.
#[cfg(windows)]
pub fn round_corners(window: isize) {
    #[link(name = "dwmapi")]
    extern "system" {
        fn DwmSetWindowAttribute(window: isize, attribute: u32, value: *const u32, size: u32) -> i32;
    }
    const CORNER_PREFERENCE: u32 = 33;
    const ROUND: u32 = 2;
    // SAFETY: a valid window handle and a value that lives for the whole call.
    unsafe { DwmSetWindowAttribute(window, CORNER_PREFERENCE, &ROUND, 4) };
}

#[cfg(not(windows))]
pub fn round_corners(_: isize) {}

#[derive(Clone, PartialEq)]
pub struct Window { pub handle: isize, pub pid: u32, pub title: String }

#[link(name = "user32")]
extern "system" {
    fn EnumWindows(callback: unsafe extern "system" fn(isize, isize) -> i32, data: isize) -> i32;
    fn IsWindowVisible(window: isize) -> i32;
    fn GetWindowTextW(window: isize, text: *mut u16, max: i32) -> i32;
    fn GetWindowThreadProcessId(window: isize, pid: *mut u32) -> u32;
}

unsafe extern "system" fn visit(handle: isize, data: isize) -> i32 {
    // SAFETY: `data` is the Vec passed to EnumWindows below, alive for the whole call.
    let list = &mut *(data as *mut Vec<Window>);
    let mut text = [0u16; 256];
    let len = GetWindowTextW(handle, text.as_mut_ptr(), 256);
    let mut pid = 0;
    GetWindowThreadProcessId(handle, &mut pid);
    if IsWindowVisible(handle) != 0 && len > 0 && pid != std::process::id() {
        let title = String::from_utf16_lossy(&text[..len as usize]);
        if title != "Program Manager" { list.push(Window { handle, pid, title }); }
    }
    1
}

pub fn list() -> Vec<Window> {
    let mut out: Vec<Window> = vec![];
    // SAFETY: the callback only runs during this call.
    unsafe { EnumWindows(visit, &mut out as *mut _ as isize) };
    out
}

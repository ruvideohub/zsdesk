use crate::desktop_snap::Rect;

pub fn during_drag(hwnd: windows::Win32::Foundation::HWND, x: i32, y: i32, w: i32, h: i32, monitor: windows::Win32::Foundation::RECT, dpi: f32) -> (i32, i32) {
    use windows::Win32::Foundation::{HWND, LPARAM, RECT};
    use windows::Win32::UI::WindowsAndMessaging::{EnumWindows, GetClassNameW, GetWindowRect, IsWindowVisible};
    struct Context { own: HWND, rects: Vec<Rect> }
    unsafe extern "system" fn visit(hwnd: HWND, param: LPARAM) -> windows::core::BOOL {
        let ctx = unsafe { &mut *(param.0 as *mut Context) };
        if hwnd == ctx.own || !unsafe { IsWindowVisible(hwnd) }.as_bool() { return true.into(); }
        let mut name = [0u16; 80];
        let len = unsafe { GetClassNameW(hwnd, &mut name) }.max(0) as usize;
        let class = String::from_utf16_lossy(&name[..len.min(name.len())]);
        if !matches!(class.as_str(), "AuraExplorerDesktopClock" | "AuraExplorerDesktopSystem") { return true.into(); }
        let mut r = RECT::default();
        if unsafe { GetWindowRect(hwnd, &mut r) }.is_ok() && r.right > r.left && r.bottom > r.top {
            ctx.rects.push(Rect { left: r.left, top: r.top, right: r.right, bottom: r.bottom });
        }
        true.into()
    }
    let mut ctx = Context { own: hwnd, rects: Vec::new() };
    unsafe { let _ = EnumWindows(Some(visit), LPARAM(&mut ctx as *mut _ as isize)); }
    crate::desktop_snap::snap(x, y, w, h, Rect { left: monitor.left, top: monitor.top, right: monitor.right, bottom: monitor.bottom }, &ctx.rects, (8.0 * dpi.max(1.0)).round() as i32)
}

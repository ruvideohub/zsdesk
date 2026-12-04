//! Win32 gesture plumbing; resizing never activates the desktop window.
use std::cell::Cell;
use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows::Win32::UI::WindowsAndMessaging::{GetCursorPos, GetWindowRect, PostMessageW, SetWindowPos, LoadCursorW, SetCursor, IDC_SIZENS, IDC_SIZEWE, IDC_SIZENWSE, IDC_SIZENESW, SWP_NOACTIVATE, SWP_NOZORDER, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_SETCURSOR, WM_CANCELMODE, WM_CAPTURECHANGED};
use crate::desktop_resize_policy::{self as policy, Rect, Edges};

#[derive(Clone, Copy)]
struct Gesture { hwnd: HWND, initial: Rect, start: POINT, edges: Edges, screen: Rect, min: (i32,i32), max: (i32,i32), base: (f32,f32) }
thread_local! { static GESTURE: Cell<Option<Gesture>> = const { Cell::new(None) }; }
pub fn active(hwnd: HWND) -> bool { GESTURE.with(|s| s.get().is_some_and(|g| g.hwnd == hwnd)) }
fn bounds(r: RECT) -> Rect { Rect { left:r.left, top:r.top, right:r.right, bottom:r.bottom } }
fn geometry(hwnd: HWND) -> Option<(RECT,POINT)> {
    let mut r=RECT::default(); let mut p=POINT::default();
    if unsafe { GetWindowRect(hwnd,&mut r) }.is_err() || unsafe { GetCursorPos(&mut p) }.is_err() { return None }
    Some((r,p))
}
fn hit(r: RECT, p: POINT, dpi: f32) -> Edges {
    policy::edges(p.x-r.left,p.y-r.top,r.right-r.left,r.bottom-r.top,(8.0*dpi.max(1.0)).round() as i32)
}
/// Returns true when the message belongs to a resize gesture.
pub fn handle(hwnd: HWND, msg: u32, locked: bool, monitor: RECT, dpi: f32, dock: HWND, base: (f32,f32)) -> bool {
    let current = GESTURE.with(|s| s.get()).filter(|g| g.hwnd == hwnd);
    match msg {
        WM_SETCURSOR if !locked && current.is_none() => {
            let Some((r,p))=geometry(hwnd) else { return false }; let e=hit(r,p,dpi);
            let cursor=if (e.left && e.top)||(e.right && e.bottom) { IDC_SIZENWSE }
                else if (e.left && e.bottom)||(e.right && e.top) { IDC_SIZENESW }
                else if e.left||e.right { IDC_SIZEWE } else if e.top||e.bottom { IDC_SIZENS } else { return false };
            if let Ok(c)=unsafe { LoadCursorW(None,cursor) } { unsafe { SetCursor(Some(c)); } return true; }
            false
        }
        WM_LBUTTONDOWN if !locked && current.is_none() => {
            let Some((r,p))=geometry(hwnd) else { return false }; let e=hit(r,p,dpi); if !e.any() {return false}
            let d=dpi.max(1.0);
            let g=Gesture { hwnd, initial:bounds(r), start:p, edges:e, screen:bounds(monitor),
                min:((base.0*0.75*d).round() as i32,(base.1*0.75*d).round() as i32),
                max:((800.0*d).round() as i32,(600.0*d).round() as i32), base };
            GESTURE.with(|s| s.set(Some(g))); unsafe { let _=SetCapture(hwnd); } true
        }
        WM_MOUSEMOVE if current.is_some() => {
            let g=current.unwrap(); let Some((_,p))=geometry(hwnd) else {return true};
            let dx=p.x.saturating_sub(g.start.x); let dy=p.y.saturating_sub(g.start.y);
            let r=if (!(g.edges.left || g.edges.right) || dx==0) && (!(g.edges.top || g.edges.bottom) || dy==0) { g.initial } else { policy::resized_proportional(g.initial,g.screen,g.edges,dx,dy,g.min,g.max,g.base) };
            unsafe { let _=SetWindowPos(hwnd,None,r.left,r.top,r.right-r.left,r.bottom-r.top,SWP_NOACTIVATE|SWP_NOZORDER); } true
        }
        WM_LBUTTONUP if current.is_some() => {
            GESTURE.with(|s| s.set(None));
            unsafe { let _=ReleaseCapture(); let _=PostMessageW(Some(dock),crate::dock::WM_APP_WIDGET_RESIZED,WPARAM(hwnd.0 as usize),LPARAM(0)); }
            true
        }
        WM_CANCELMODE | WM_CAPTURECHANGED if current.is_some() => {
            let g=current.unwrap(); GESTURE.with(|s| s.set(None));
            unsafe { let _=SetWindowPos(hwnd,None,g.initial.left,g.initial.top,g.initial.right-g.initial.left,g.initial.bottom-g.initial.top,SWP_NOACTIVATE|SWP_NOZORDER); }
            if msg == WM_CANCELMODE { unsafe { let _=ReleaseCapture(); } }
            // WM_CAPTURECHANGED is often synchronous and bypasses the host loop.
            unsafe { let _=PostMessageW(Some(hwnd),crate::dock::WM_APP_WIDGET_REPAINT,WPARAM(0),LPARAM(0)); }
            true
        }
        _ => false,
    }
}
/// Saved dimensions are optional and bounded. Existing profiles use their old sizes.
pub fn saved_size(cfg: &crate::config::Config, id: &str, dpi: f32, default: (i32,i32), base: (f32,f32)) -> (i32,i32) {
    let Some([w,h]) = cfg.desktop_widget_sizes.get(id).copied() else {return default};
    if !w.is_finite() || !h.is_finite() { return default }
    let d=dpi.max(1.0);
    ((w.clamp(base.0*0.75,800.0)*d).round() as i32,(h.clamp(base.1*0.75,600.0)*d).round() as i32)
}
pub fn physical_size(hwnd: HWND, fallback: (i32,i32)) -> (i32,i32) {
    let mut r=RECT::default();
    if unsafe { GetWindowRect(hwnd,&mut r) }.is_ok() && r.right>r.left && r.bottom>r.top { (r.right-r.left,r.bottom-r.top) } else { fallback }
}
pub fn fit(hwnd: HWND, fallback: (i32,i32), base: (f32,f32), dpi: f32) -> (f32,f32,f32) {
    let (w,h)=physical_size(hwnd,fallback);
    let gutter = crate::desktop_card_policy::shadow_gutter(w as f32, h as f32, dpi);
    let (k,x,y) = policy::fit((w as f32 - 2.0*gutter).max(1.0), (h as f32 - 2.0*gutter).max(1.0),base.0,base.1,4.0*dpi.max(1.0));
    (k,(x+gutter).round(),(y+gutter).round())
}
pub fn logical_point(hwnd: HWND, fallback: (i32,i32), base: (f32,f32), dpi: f32, x:i32,y:i32) -> (f32,f32) {
    let (k,ox,oy)=fit(hwnd,fallback,base,dpi); ((x as f32-ox)/k,(y as f32-oy)/k)
}

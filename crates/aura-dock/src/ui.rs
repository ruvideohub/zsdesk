//! A small UI toolkit on Windows Composition.
//!
//! Everything is a visual the GPU compositor owns: vector rounded rectangles
//! (ShapeVisual: crisp at any size, animatable), text rendered once into a
//! surface, glass panels (blurred desktop + tint) with a soft shadow, and
//! pop-up windows that host a visual tree. Rust only builds and moves visuals;
//! the compositor animates them.

use windows::core::{w, Interface, Result, HSTRING};
use windows::Foundation::TimeSpan;
use windows::UI::Color;
use windows::UI::Composition::Desktop::DesktopWindowTarget;
use windows::UI::Composition::*;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_EXCLUDED_FROM_PEEK, DWMWA_USE_HOSTBACKDROPBRUSH};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::WinRT::Composition::ICompositorDesktopInterop;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows_numerics::{Vector2, Vector3};

use crate::gfx::{Gfx, TextStyle};

pub fn v2(x: f32, y: f32) -> Vector2 {
    Vector2 { X: x, Y: y }
}
pub fn v3(x: f32, y: f32, z: f32) -> Vector3 {
    Vector3 { X: x, Y: y, Z: z }
}
pub fn ms(n: i64) -> TimeSpan {
    TimeSpan { Duration: n * 10_000 }
}
pub fn hs(s: &str) -> HSTRING {
    HSTRING::from(s)
}
pub fn rgba(r: u8, g: u8, b: u8, a: f32) -> Color {
    Color { A: (a.clamp(0.0, 1.0) * 255.0).round() as u8, R: r, G: g, B: b }
}

/// Colours shared by Laminar surfaces. Dark glass by default; light glass when Windows'
/// apps are set to light mode (and the "Match Windows light/dark" setting is on).
/// Everything is drawn from these, so switching is a redraw.
pub mod theme {
    use super::rgba;
    use std::sync::atomic::{AtomicBool, Ordering};
    use windows::UI::Color;
    static LIGHT: AtomicBool = AtomicBool::new(false);
    // Only the separate desktop-widget hosts set these; the Dock process keeps
    // its existing palette until it explicitly adopts the same policy.
    static DESKTOP_HIGH_CONTRAST: AtomicBool = AtomicBool::new(false);
    static DESKTOP_TRANSPARENCY: AtomicBool = AtomicBool::new(true);
    pub fn set_desktop_accessibility(high_contrast: bool, transparency: bool) {
        DESKTOP_HIGH_CONTRAST.store(high_contrast, Ordering::Relaxed);
        DESKTOP_TRANSPARENCY.store(transparency, Ordering::Relaxed);
    }
    pub fn high_contrast() -> bool { DESKTOP_HIGH_CONTRAST.load(Ordering::Relaxed) }
    pub fn transparency() -> bool { DESKTOP_TRANSPARENCY.load(Ordering::Relaxed) }
    fn system_color(which: windows::Win32::Graphics::Gdi::SYS_COLOR_INDEX) -> Color {
        let c = unsafe { windows::Win32::Graphics::Gdi::GetSysColor(which) };
        rgba((c & 255) as u8, ((c >> 8) & 255) as u8, ((c >> 16) & 255) as u8, 1.0)
    }
    fn color_tuple(c: Color) -> (f32, f32, f32, f32) {
        (c.R as f32 / 255.0, c.G as f32 / 255.0, c.B as f32 / 255.0, c.A as f32 / 255.0)
    }
    pub fn set_light(on: bool) {
        LIGHT.store(on, Ordering::Relaxed);
    }
    pub fn light() -> bool {
        LIGHT.load(Ordering::Relaxed)
    }
    fn ink_rgb() -> (f32, f32, f32) {
        if light() {
            (0.07, 0.07, 0.09)
        } else {
            (0.96, 0.96, 0.97)
        }
    }
    /// Primary, secondary and tertiary text.
    pub fn text() -> (f32, f32, f32, f32) {
        if high_contrast() { return color_tuple(system_color(windows::Win32::Graphics::Gdi::COLOR_WINDOWTEXT)); }
        let (r, g, b) = ink_rgb();
        (r, g, b, if light() { 0.92 } else { 1.0 })
    }
    pub fn text_2() -> (f32, f32, f32, f32) {
        if high_contrast() { return text(); }
        let (r, g, b) = ink_rgb();
        (r, g, b, if light() { 0.62 } else { 0.62 })
    }
    pub fn text_3() -> (f32, f32, f32, f32) {
        if high_contrast() { return text(); }
        let (r, g, b) = ink_rgb();
        (r, g, b, if light() { 0.45 } else { 0.40 })
    }
    /// White, for text and glyphs on accent-coloured fills in either theme.
    pub const WHITE: (f32, f32, f32, f32) = (1.0, 1.0, 1.0, 1.0);
    pub const DANGER: (f32, f32, f32, f32) = (1.0, 0.27, 0.23, 1.0);
    /// A translucent fill that contrasts with the glass (cards, tracks, hover): white on
    /// dark glass, near-black on light glass. `a` is the dark-theme opacity.
    pub fn ink(a: f32) -> Color {
        if high_contrast() {
            return if a >= 0.18 { system_color(windows::Win32::Graphics::Gdi::COLOR_WINDOWTEXT) } else { rgba(0, 0, 0, 0.0) };
        }
        if light() {
            rgba(20, 20, 30, a * 0.6)
        } else {
            rgba(255, 255, 255, a)
        }
    }
    /// Glass tint for panels, menus and pop-ups.
    pub fn surface(a: f32) -> Color {
        if high_contrast() { return system_color(windows::Win32::Graphics::Gdi::COLOR_WINDOW); }
        let [r,g,b] = if light() { aura_core::desktop_style::SURFACE_LIGHT } else { aura_core::desktop_style::SURFACE_DARK };
        rgba(r, g, b, if light() { (a + 0.08).min(1.0) } else { a })
    }
    /// Dock shelf and its adjacent system strip share exactly the same tint.
    /// In high contrast use an opaque system surface for legible status icons.
    pub fn dock_surface(tint: f32) -> Color {
        if high_contrast() { return system_color(windows::Win32::Graphics::Gdi::COLOR_WINDOW); }
        let light = light();
        let [r, g, b] = if light { aura_core::desktop_style::SURFACE_LIGHT } else { aura_core::desktop_style::SURFACE_DARK };
        let a = if light { (tint + 0.12).min(0.92) } else { tint };
        Color { A: (a.clamp(0.0, 1.0) * 255.0) as u8, R: r, G: g, B: b }
    }
    /// The tint over the whole screen behind Launchpad.
    pub fn scrim(a: f32) -> Color {
        if light() {
            rgba(236, 236, 242, a)
        } else {
            rgba(8, 8, 18, a)
        }
    }
    pub fn accent() -> Color {
        if high_contrast() { return system_color(windows::Win32::Graphics::Gdi::COLOR_HIGHLIGHT); }
        rgba(10, 132, 255, 1.0)
    }
    /// Text on an accent fill must follow the system's highlight-text colour in high contrast.
    pub fn accent_text() -> (f32, f32, f32, f32) {
        if high_contrast() { color_tuple(system_color(windows::Win32::Graphics::Gdi::COLOR_HIGHLIGHTTEXT)) }
        else { WHITE }
    }
    /// The accent as (r, g, b, a) for text and glyphs.
    pub fn accent_f() -> (f32, f32, f32, f32) {
        let c = accent();
        (c.R as f32 / 255.0, c.G as f32 / 255.0, c.B as f32 / 255.0, c.A as f32 / 255.0)
    }
    pub fn fill_2() -> Color {
        ink(0.14)
    }
    pub fn hair() -> Color {
        ink(0.10)
    }
}

/// A vector rounded rectangle (ShapeVisual). Returns the visual, its geometry and shape so
/// size and colour can be changed or animated later.
pub fn rounded(
    c: &Compositor,
    w: f32,
    h: f32,
    r: f32,
    color: Color,
) -> Result<(ShapeVisual, CompositionRoundedRectangleGeometry, CompositionSpriteShape)> {
    let sv = c.CreateShapeVisual()?;
    let geom = c.CreateRoundedRectangleGeometry()?;
    geom.SetSize(v2(w, h))?;
    geom.SetCornerRadius(v2(r, r))?;
    let shape = c.CreateSpriteShapeWithGeometry(&geom)?;
    shape.SetFillBrush(&c.CreateColorBrushWithColor(color)?)?;
    sv.Shapes()?.Append(&shape)?;
    sv.SetSize(v2(w, h))?;
    Ok((sv, geom, shape))
}

/// Optional app-icon plate. In high contrast, use system window colours and a
/// visible outline rather than the ordinary translucent glass tint.
pub fn icon_plate(c: &Compositor, size: f32, radius: f32) -> Result<ShapeVisual> {
    let contrast = theme::high_contrast();
    let fill = if contrast { theme::surface(1.0) } else { theme::fill_2() };
    let (visual, _, shape) = rounded(c, size, size, radius, fill)?;
    if contrast {
        shape.SetStrokeBrush(&c.CreateColorBrushWithColor(theme::ink(0.5))?)?;
        shape.SetStrokeThickness((size / 48.0).max(1.0))?;
    }
    Ok(visual)
}

/// A sprite showing a surface at its natural pixel size.
pub fn surface_sprite(c: &Compositor, surface: &CompositionDrawingSurface, w: f32, h: f32) -> Result<SpriteVisual> {
    let s = c.CreateSpriteVisual()?;
    let b = c.CreateSurfaceBrushWithSurface(surface)?;
    b.SetStretch(CompositionStretch::None)?;
    b.SetHorizontalAlignmentRatio(0.0)?;
    b.SetVerticalAlignmentRatio(0.0)?;
    s.SetBrush(&b)?;
    s.SetSize(v2(w, h))?;
    Ok(s)
}

/// A sprite showing a surface stretched to w×h (for surfaces painted at a higher resolution).
pub fn stretch_sprite(c: &Compositor, surface: &CompositionDrawingSurface, w: f32, h: f32) -> Result<SpriteVisual> {
    let s = c.CreateSpriteVisual()?;
    let b = c.CreateSurfaceBrushWithSurface(surface)?;
    b.SetStretch(CompositionStretch::Fill)?;
    b.SetBitmapInterpolationMode(CompositionBitmapInterpolationMode::Linear)?;
    s.SetBrush(&b)?;
    s.SetSize(v2(w, h))?;
    Ok(s)
}

/// A text sprite. Returns (visual, width, height) in pixels.
pub fn text(c: &Compositor, gfx: &Gfx, s: &str, style: &TextStyle) -> Result<(SpriteVisual, f32, f32)> {
    let (surface, w, h) = gfx.text(s, style)?;
    Ok((surface_sprite(c, &surface, w, h)?, w, h))
}

/// Glass = the live, blurred desktop behind the window (HostBackdropBrush) + a tint,
/// clipped to a rounded rectangle. Size it with `container.SetSize` + `geom.SetSize`.
pub fn glass(
    c: &Compositor,
    backdrop: &CompositionBrush,
    tint: Color,
    radius: f32,
) -> Result<(ContainerVisual, CompositionRoundedRectangleGeometry)> {
    let cont = c.CreateContainerVisual()?;
    let blur = c.CreateSpriteVisual()?;
    blur.SetBrush(backdrop)?;
    blur.SetRelativeSizeAdjustment(v2(1.0, 1.0))?;
    let t = c.CreateSpriteVisual()?;
    t.SetBrush(&c.CreateColorBrushWithColor(tint)?)?;
    t.SetRelativeSizeAdjustment(v2(1.0, 1.0))?;
    cont.Children()?.InsertAtTop(&blur)?;
    cont.Children()?.InsertAtTop(&t)?;
    let geom = c.CreateRoundedRectangleGeometry()?;
    geom.SetCornerRadius(v2(radius, radius))?;
    cont.SetClip(&c.CreateGeometricClipWithGeometry(&geom)?)?;
    Ok((cont, geom))
}

/// A glass panel with a soft shadow and a hairline rim, as one container of size
/// (w + 2*margin, h + 2*margin); the panel itself sits at (margin, margin).
pub struct Panel {
    pub root: ContainerVisual,
    pub body: ContainerVisual,
    pub content: ContainerVisual,
    pub margin: f32,
    pub w: f32,
    pub h: f32,
    shadow: SpriteVisual,
    radius: f32,
    scale: f32,
    strength: f32,
}

/// The panel's drop shadow at `strength` 0..1, drawn hollow (none under the glass).
fn panel_shadow_brush(c: &Compositor, gfx: &Gfx, radius: f32, scale: f32, strength: f32) -> Result<CompositionNineGridBrush> {
    let blur = 22.0 * scale;
    let (sh, insets) = gfx.hollow_shadow_surface(radius, blur, strength.clamp(0.0, 1.0), 6.0 * scale)?;
    let sb = c.CreateSurfaceBrushWithSurface(&sh)?;
    sb.SetStretch(CompositionStretch::Fill)?;
    let nine = c.CreateNineGridBrush()?;
    nine.SetSource(&sb)?;
    nine.SetInsets(insets)?;
    Ok(nine)
}

impl Panel {
    /// Redraw the shadow at a new strength (Settings → Panel shadow, while dragging).
    pub fn set_shadow(&mut self, c: &Compositor, gfx: &Gfx, strength: f32) -> Result<()> {
        if (strength - self.strength).abs() < 0.001 {
            return Ok(());
        }
        self.shadow.SetBrush(&panel_shadow_brush(c, gfx, self.radius, self.scale, strength)?)?;
        self.strength = strength;
        Ok(())
    }
}

pub fn panel(
    c: &Compositor,
    gfx: &Gfx,
    backdrop: &CompositionBrush,
    w: f32,
    h: f32,
    radius: f32,
    tint: Color,
    scale: f32,
    shadow: f32,
) -> Result<Panel> {
    let blur = 22.0 * scale;
    let margin = (blur + 6.0 * scale).ceil();
    let root = c.CreateContainerVisual()?;
    root.SetSize(v2(w + 2.0 * margin, h + 2.0 * margin))?;
    // Shadow, slightly offset downwards.
    // `shadow` 0..1 (Settings → Glass → Panel shadow); 0.42 was the original strength.
    let strength = shadow;
    let nine = panel_shadow_brush(c, gfx, radius, scale, strength)?;
    let shadow = c.CreateSpriteVisual()?;
    shadow.SetBrush(&nine)?;
    shadow.SetSize(v2(w + 2.0 * blur, h + 2.0 * blur))?;
    shadow.SetOffset(v3(margin - blur, margin - blur + 6.0 * scale, 0.0))?;
    root.Children()?.InsertAtTop(&shadow)?;
    // Glass body
    let body = c.CreateContainerVisual()?;
    body.SetSize(v2(w, h))?;
    body.SetOffset(v3(margin, margin, 0.0))?;
    let (g, geom) = glass(c, backdrop, tint, radius)?;
    g.SetSize(v2(w, h))?;
    geom.SetSize(v2(w, h))?;
    body.Children()?.InsertAtTop(&g)?;
    // Hairline rim
    let (rim, _, rim_shape) = rounded(c, w, h, radius, rgba(0, 0, 0, 0.0))?;
    rim_shape.SetStrokeBrush(&c.CreateColorBrushWithColor(theme::ink(0.16))?)?;
    rim_shape.SetStrokeThickness(1.0)?;
    body.Children()?.InsertAtTop(&rim)?;
    let content = c.CreateContainerVisual()?;
    content.SetSize(v2(w, h))?;
    body.Children()?.InsertAtTop(&content)?;
    root.Children()?.InsertAtTop(&body)?;
    Ok(Panel { root, body, content, margin, w, h, shadow, radius, scale, strength })
}

/// LAMINAR_TESTCTL (test driver): animations jump to their end. Keyframes only advance
/// on composed frames, which a locked session (where the overnight tests run) barely has,
/// so captures would show half-finished fades.
pub fn instant() -> bool {
    static V: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *V.get_or_init(|| std::env::var("LAMINAR_TESTCTL").is_ok())
}

/// Set an animatable property at once. Visual properties are set directly (so later
/// direct sets still work); property-set values are inserted.
fn set_now(c: &Compositor, obj: &CompositionObject, prop: &str, v: [f32; 3], scalar: bool) -> Result<()> {
    let _ = c;
    let _ = obj.StopAnimation(&hs(prop));
    if let Ok(vis) = obj.cast::<Visual>() {
        return match prop {
            "Opacity" => vis.SetOpacity(v[0]),
            "Offset" => vis.SetOffset(v3(v[0], v[1], v[2])),
            "Scale" => vis.SetScale(v3(v[0], v[1], v[2])),
            _ => {
                let e = c.CreateExpressionAnimationWithExpression(&hs(&if scalar { format!("{:.6}", v[0]) } else { format!("Vector3({:.6}, {:.6}, {:.6})", v[0], v[1], v[2]) }))?;
                obj.StartAnimation(&hs(prop), &e)
            }
        };
    }
    if let Ok(ps) = obj.cast::<CompositionPropertySet>() {
        return if scalar { ps.InsertScalar(&hs(prop), v[0]) } else { ps.InsertVector3(&hs(prop), v3(v[0], v[1], v[2])) };
    }
    Ok(())
}

/// Animate a scalar property to `to` over `dur` ms with a smooth ease-out.
pub fn animate_scalar(c: &Compositor, obj: &CompositionObject, prop: &str, to: f32, dur: i64) -> Result<()> {
    if instant() {
        return set_now(c, obj, prop, [to, 0.0, 0.0], true);
    }
    let a = c.CreateScalarKeyFrameAnimation()?;
    let e = c.CreateCubicBezierEasingFunction(v2(0.2, 0.8), v2(0.2, 1.0))?;
    a.InsertKeyFrameWithEasingFunction(1.0, to, &e)?;
    a.SetDuration(ms(dur.max(1)))?;
    obj.StartAnimation(&hs(prop), &a)
}

/// Animate a Vector3 property (Offset, Scale) to `to` over `dur` ms with a smooth ease-out.
pub fn animate_v3(c: &Compositor, obj: &CompositionObject, prop: &str, to: Vector3, dur: i64) -> Result<()> {
    if instant() {
        return set_now(c, obj, prop, [to.X, to.Y, to.Z], false);
    }
    let a = c.CreateVector3KeyFrameAnimation()?;
    let e = c.CreateCubicBezierEasingFunction(v2(0.2, 0.8), v2(0.2, 1.0))?;
    a.InsertKeyFrameWithEasingFunction(1.0, to, &e)?;
    a.SetDuration(ms(dur.max(1)))?;
    obj.StartAnimation(&hs(prop), &a)
}

/// Same, from an explicit start value.
pub fn animate_v3_from(c: &Compositor, obj: &CompositionObject, prop: &str, from: Vector3, to: Vector3, dur: i64) -> Result<()> {
    if instant() {
        let _ = from;
        return set_now(c, obj, prop, [to.X, to.Y, to.Z], false);
    }
    let a = c.CreateVector3KeyFrameAnimation()?;
    let e = c.CreateCubicBezierEasingFunction(v2(0.2, 0.9), v2(0.2, 1.0))?;
    a.InsertKeyFrame(0.0, from)?;
    a.InsertKeyFrameWithEasingFunction(1.0, to, &e)?;
    a.SetDuration(ms(dur.max(1)))?;
    obj.StartAnimation(&hs(prop), &a)
}

/// A top-level pop-up window hosting its own Composition visual tree
/// (menus, previews, stacks, Launchpad, Settings).
pub struct Popup {
    pub hwnd: HWND,
    pub root: ContainerVisual,
    _target: DesktopWindowTarget,
}

/// Register the window class every pop-up uses, with the procedure that handles
/// their messages. Call once at startup, before creating pop-ups.
pub fn register_popup_class(proc_: unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT) -> Result<()> {
    unsafe {
        let instance = GetModuleHandleW(None)?;
        let wc = WNDCLASSW {
            lpfnWndProc: Some(proc_),
            hInstance: instance.into(),
            lpszClassName: w!("LaminarPopup"),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            ..Default::default()
        };
        RegisterClassW(&wc);
    }
    Ok(())
}

impl Popup {
    /// `activatable`: windows that take keyboard focus (menus, Launchpad, Settings).
    pub fn new(c: &Compositor, activatable: bool) -> Result<Self> {
        unsafe {
            let instance = GetModuleHandleW(None)?;
            let mut ex = WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW | WS_EX_TOPMOST;
            if !activatable {
                ex |= WS_EX_NOACTIVATE;
            }
            let hwnd = CreateWindowExW(ex, w!("LaminarPopup"), w!("Laminar"), WS_POPUP, 0, 0, 1, 1, None, None, Some(instance.into()), None)?;
            let on: i32 = 1;
            let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_HOSTBACKDROPBRUSH, &on as *const _ as _, 4);
            let _ = DwmSetWindowAttribute(hwnd, DWMWA_EXCLUDED_FROM_PEEK, &on as *const _ as _, 4);
            let target = c.cast::<ICompositorDesktopInterop>()?.CreateDesktopWindowTarget(hwnd, true)?;
            let root = c.CreateContainerVisual()?;
            target.SetRoot(&root)?;
            Ok(Self { hwnd, root, _target: target })
        }
    }

    /// Move/resize (screen pixels) and show.
    pub fn show(&self, r: RECT, activate: bool) {
        unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                Some(HWND_TOPMOST),
                r.left,
                r.top,
                r.right - r.left,
                r.bottom - r.top,
                if activate { SWP_SHOWWINDOW } else { SWP_SHOWWINDOW | SWP_NOACTIVATE },
            );
            if activate {
                take_foreground(self.hwnd);
            }
        }
    }

    /// Non-activating system islands follow the dock's non-topmost band when
    /// Explorer's taskbar is visible, rather than floating over applications.
    pub fn show_beside_dock(&self, r: RECT, dock: HWND, top_panel: bool) {
        if !top_panel { self.show(r, false); return; }
        unsafe {
            let _ = SetWindowPos(self.hwnd, Some(HWND_NOTOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            let _ = SetWindowPos(self.hwnd, Some(dock), r.left, r.top, r.right-r.left, r.bottom-r.top, SWP_SHOWWINDOW | SWP_NOACTIVATE);
        }
    }

    pub fn hide(&self) {
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
    }
}

/// Bring a window to the foreground even when Windows' foreground lock would refuse
/// (e.g. after a global hotkey): briefly attach to the current foreground thread's input.
pub fn take_foreground(hwnd: HWND) {
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::Input::KeyboardAndMouse::SetFocus;
    unsafe {
        let _ = SetForegroundWindow(hwnd);
        if GetForegroundWindow() == hwnd {
            return;
        }
        let fg = GetForegroundWindow();
        let fg_thread = GetWindowThreadProcessId(fg, None);
        let me = GetCurrentThreadId();
        if fg_thread != 0 && fg_thread != me {
            let _ = windows::Win32::System::Threading::AttachThreadInput(me, fg_thread, true);
            let _ = BringWindowToTop(hwnd);
            let _ = SetForegroundWindow(hwnd);
            let _ = SetFocus(Some(hwnd));
            let _ = windows::Win32::System::Threading::AttachThreadInput(me, fg_thread, false);
        }
    }
}

/// Clamp a rectangle so it stays on the given monitor.
pub fn clamp_rect(mut r: RECT, m: RECT) -> RECT {
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    if r.right > m.right {
        r.left = m.right - w;
    }
    if r.left < m.left {
        r.left = m.left;
    }
    if r.bottom > m.bottom {
        r.top = m.bottom - h;
    }
    if r.top < m.top {
        r.top = m.top;
    }
    r.right = r.left + w;
    r.bottom = r.top + h;
    r
}

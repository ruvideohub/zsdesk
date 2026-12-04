//! A small, non-activating notification strip at the lower right of the main display.
use crate::gfx::{Gfx, TextStyle};
use crate::tray_mini_layout as layout;
use crate::tray_strip::TrayIconView;
use crate::ui::{self, Popup};
use std::time::{Duration, Instant};
use windows::core::Result;
use windows::Win32::Foundation::{HWND, RECT};
use windows::UI::Composition::{CompositionBrush, Compositor, ContainerVisual, ShapeVisual};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hit {
    Icon(u64),
    Overflow,
    Network,
    Volume,
    Battery,
    Language,
    Clock,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Status {
    pub network: &'static str,
    pub volume: &'static str,
    pub battery: Option<(u8, bool)>,
    pub language: String,
    pub time: String,
    pub date: String,
}

pub struct MiniTray {
    popup: Popup,
    tooltip: Popup,
    pub visible: bool,
    bounds: RECT,
    cells: Vec<(RECT, Hit)>,
    highlights: Vec<(Hit, ShapeVisual)>,
    status_group: Option<ContainerVisual>,
    language_group: Option<ContainerVisual>,
    clock_group: Option<ContainerVisual>,
    status: Option<Status>,
    scale: f32,
    last_request: Instant,
    waiting: bool,
    battery_present: bool,
    volume_wheel: layout::VolumeWheel,
    pub ready: bool,
}
impl MiniTray {
    pub fn new(c: &Compositor) -> Result<Self> {
        Ok(Self {
            popup: Popup::new(c, false)?,
            tooltip: Popup::new(c, false)?,
            visible: false,
            bounds: RECT::default(),
            cells: Vec::new(),
            highlights: Vec::new(),
            status_group: None,
            language_group: None,
            clock_group: None,
            status: None,
            scale: 1.0,
            last_request: Instant::now() - Duration::from_secs(20),
            waiting: false,
            battery_present: false,
            volume_wheel: layout::VolumeWheel::default(),
            ready: false,
        })
    }
    pub fn hwnd(&self) -> HWND {
        self.popup.hwnd
    }
    pub fn bounds(&self) -> RECT {
        self.bounds
    }
    pub fn at(&self, x: f32, y: f32) -> Option<Hit> {
        self.cells
            .iter()
            .find(|(r, _)| {
                x >= r.left as f32 && x < r.right as f32 && y >= r.top as f32 && y < r.bottom as f32
            })
            .map(|(_, hit)| *hit)
    }
    pub fn overflow_rect(&self) -> Option<RECT> {
        self.cells
            .iter()
            .find(|(_, h)| *h == Hit::Overflow)
            .map(|(r, _)| RECT {
                left: self.bounds.left + r.left,
                top: self.bounds.top + r.top,
                right: self.bounds.left + r.right,
                bottom: self.bounds.top + r.bottom,
            })
    }
    pub fn contains(&self, x: i32, y: i32) -> bool {
        self.visible
            && x >= self.bounds.left
            && x < self.bounds.right
            && y >= self.bounds.top
            && y < self.bounds.bottom
    }
    pub fn hide_tip(&self) {
        self.tooltip.hide();
    }
    pub fn hide(&mut self) {
        self.visible = false;
        self.hide_tip();
        self.popup.hide();
    }
    pub fn show_tip(
        &self,
        c: &Compositor,
        gfx: &Gfx,
        backdrop: &CompositionBrush,
        key: u64,
        text: &str,
        monitor: RECT,
        scale: f32,
    ) -> Result<()> {
        let Some((cell, _)) = self.cells.iter().find(|(_, hit)| *hit == Hit::Icon(key)) else {
            return Ok(());
        };
        let label: String = text
            .lines()
            .next()
            .unwrap_or_default()
            .chars()
            .take(100)
            .collect();
        if label.trim().is_empty() {
            return Ok(());
        }
        let style = TextStyle {
            px: 12.0 * scale,
            color: ui::theme::text(),
            max_w: Some(270.0 * scale),
            ..Default::default()
        };
        let (sprite, w, h) = ui::text(c, gfx, &label, &style)?;
        let pad = 8.0 * scale;
        let width = (w + 2.0 * pad).ceil() as i32;
        let height = (h + 2.0 * pad).ceil() as i32;
        let rightmost = (monitor.right - width).max(monitor.left);
        let left = (self.bounds.left + cell.left + (cell.right - cell.left - width) / 2)
            .clamp(monitor.left, rightmost);
        let top = (self.bounds.top - height - (5.0 * scale) as i32).max(monitor.top);
        let root = &self.tooltip.root;
        root.Children()?.RemoveAll()?;
        root.SetSize(ui::v2(width as f32, height as f32))?;
        let (glass, shape) = ui::glass(c, backdrop, ui::theme::surface(0.92), 7.0 * scale)?;
        glass.SetSize(ui::v2(width as f32, height as f32))?;
        shape.SetSize(ui::v2(width as f32, height as f32))?;
        root.Children()?.InsertAtTop(&glass)?;
        sprite.SetOffset(ui::v3(pad, pad, 0.0))?;
        root.Children()?.InsertAtTop(&sprite)?;
        self.tooltip.show(
            RECT {
                left,
                top,
                right: left + width,
                bottom: top + height,
            },
            false,
        );
        Ok(())
    }
    pub fn set_hover(&self, hit: Option<Hit>) {
        for (item, visual) in &self.highlights {
            let _ = visual.SetOpacity(if Some(*item) == hit { 0.6 } else { 0.0 });
        }
    }
    /// At most one outstanding periodic system read; the service is shared
    /// with search and Wi-Fi, so a blocked worker cannot grow an unbounded queue.
    pub fn should_poll(&mut self) -> bool {
        if self.waiting || self.last_request.elapsed() < Duration::from_secs(15) {
            return false;
        }
        self.last_request = Instant::now();
        self.waiting = true;
        true
    }
    pub fn battery_layout_differs(&self, present: bool) -> bool {
        self.battery_present != present
    }
    pub fn wheel(&mut self, delta: i16) -> Option<i32> {
        self.volume_wheel.push(delta)
    }
    pub fn wheel_done(&mut self) -> Option<i32> {
        self.volume_wheel.complete()
    }
    pub fn control_received(&mut self) {
        self.waiting = false;
        self.ready = true;
    }
    /// Refresh only the status visuals, without recreating the window,
    /// disturbing pointer capture, or dismissing tray tooltips.
    pub fn update_status(&mut self, c: &Compositor, gfx: &Gfx, status: Status) -> Result<()> {
        if self.status.as_ref() == Some(&status) {
            return Ok(());
        }
        let (Some(group), Some(language), Some(clock)) =
            (&self.status_group, &self.language_group, &self.clock_group)
        else {
            return Ok(());
        };
        let s = self.scale;
        let h = layout::HEIGHT * s;
        group.Children()?.RemoveAll()?;
        for (i, g) in [status.network, status.volume].into_iter().enumerate() {
            let (v, w, gh) = ui::text(
                c,
                gfx,
                g,
                &TextStyle {
                    icons: g != "?",
                    px: 14.0 * s,
                    color: ui::theme::text(),
                    ..Default::default()
                },
            )?;
            let cell = layout::CONTROL * s / 2.0;
            v.SetOffset(ui::v3(
                i as f32 * cell + (cell - w) / 2.0,
                (h - gh) / 2.0,
                0.0,
            ))?;
            group.Children()?.InsertAtTop(&v)?;
        }
        if let Some((percent, charging)) = status.battery {
            let glyph = layout::battery_glyph(percent, charging);
            let (v, w, gh) = ui::text(
                c,
                gfx,
                &glyph,
                &TextStyle {
                    icons: true,
                    px: 14.0 * s,
                    color: ui::theme::text(),
                    ..Default::default()
                },
            )?;
            v.SetOffset(ui::v3(
                layout::CONTROL * s + (layout::BATTERY * s - w) / 2.0,
                (h - gh) / 2.0,
                0.0,
            ))?;
            group.Children()?.InsertAtTop(&v)?;
        }
        language.Children()?.RemoveAll()?;
        let (v, w, lh) = ui::text(
            c,
            gfx,
            &status.language,
            &TextStyle {
                px: 11.0 * s,
                weight: 600,
                color: ui::theme::text(),
                max_w: Some(layout::LANGUAGE * s - 4.0 * s),
                ..Default::default()
            },
        )?;
        v.SetOffset(ui::v3(
            (layout::LANGUAGE * s - w) / 2.0,
            (h - lh) / 2.0,
            0.0,
        ))?;
        language.Children()?.InsertAtTop(&v)?;
        clock.Children()?.RemoveAll()?;
        let (v, w, th) = ui::text(
            c,
            gfx,
            &status.time,
            &TextStyle {
                px: 12.0 * s,
                weight: 600,
                color: ui::theme::text(),
                max_w: Some(layout::CLOCK * s - 4.0 * s),
                ..Default::default()
            },
        )?;
        let top = if status.date.is_empty() {
            (h - th) / 2.0
        } else {
            2.0 * s
        };
        v.SetOffset(ui::v3((layout::CLOCK * s - w) / 2.0, top, 0.0))?;
        clock.Children()?.InsertAtTop(&v)?;
        if !status.date.is_empty() {
            let (v, w, dh) = ui::text(
                c,
                gfx,
                &status.date,
                &TextStyle {
                    px: 10.0 * s,
                    color: ui::theme::text_2(),
                    max_w: Some(layout::CLOCK * s - 4.0 * s),
                    ..Default::default()
                },
            )?;
            v.SetOffset(ui::v3((layout::CLOCK * s - w) / 2.0, h - dh - 2.0 * s, 0.0))?;
            clock.Children()?.InsertAtTop(&v)?;
        }
        self.status = Some(status);
        Ok(())
    }
    pub fn show(
        &mut self,
        c: &Compositor,
        gfx: &Gfx,
        backdrop: &CompositionBrush,
        icons: &[TrayIconView],
        overflow: bool,
        screen: RECT,
        scale: f32,
        status: Status,
        glass_tint: f32,
        shelf_bottom: i32,
        corner_radius: f32,
        edge_highlight: f32,
        dock: HWND,
        top_panel: bool,
        tray_expand_up: bool,
    ) -> Result<()> {
        // On very narrow/scaled monitors shrink the complete strip rather than
        // clipping the clock or chevron outside its actual window bounds.
        let available = (screen.right - screen.left).max(1) as f32;
        let has_battery = status.battery.is_some();
        let logical = layout::width(icons.len(), overflow, has_battery, 1.0) as f32;
        let s = scale.max(0.25).min(available / (logical + 16.0));
        let width = layout::width(icons.len(), overflow, has_battery, s).min(available as i32);
        let height = (layout::HEIGHT * s).ceil() as i32;
        let margin = (8.0 * s).round() as i32;
        let right = (screen.right - margin).max(screen.left + width);
        let bottom =
            shelf_bottom.clamp(screen.top + height, screen.bottom.max(screen.top + height));
        self.bounds = RECT {
            left: right - width,
            top: bottom - height,
            right,
            bottom,
        };
        self.hide_tip();
        self.cells.clear();
        self.highlights.clear();
        let root = &self.popup.root;
        root.Children()?.RemoveAll()?;
        root.SetSize(ui::v2(width as f32, height as f32))?;
        let radius = (corner_radius * s).clamp(0.0, height as f32 / 2.0);
        let (glass, shape) = ui::glass(c, backdrop, ui::theme::dock_surface(glass_tint), radius)?;
        glass.SetSize(ui::v2(width as f32, height as f32))?;
        shape.SetSize(ui::v2(width as f32, height as f32))?;
        root.Children()?.InsertAtTop(&glass)?;
        // Use the same rim treatment as the main dock, independently of its size.
        let rim_w = (radius * 2.0 + 4.0).ceil();
        let surface = gfx.rim_surface(rim_w, height as f32, radius, edge_highlight)?;
        let brush = c.CreateSurfaceBrushWithSurface(&surface)?;
        brush.SetStretch(windows::UI::Composition::CompositionStretch::Fill)?;
        let nine = c.CreateNineGridBrush()?;
        nine.SetSource(&brush)?;
        nine.SetLeftInset(radius + 1.0)?;
        nine.SetRightInset(radius + 1.0)?;
        let rim = c.CreateSpriteVisual()?;
        rim.SetBrush(&nine)?;
        rim.SetSize(ui::v2(width as f32, height as f32))?;
        root.Children()?.InsertAtTop(&rim)?;
        let mut x = layout::PAD * s;
        let slot = layout::SLOT * s;
        let h = height as f32;
        if overflow {
            self.cells.push((rect(x, 0.0, slot, h), Hit::Overflow));
            let (bg, _, _) = ui::rounded(c, slot, h - 4.0 * s, 7.0 * s, ui::theme::fill_2())?;
            bg.SetOffset(ui::v3(x, 2.0 * s, 0.0))?;
            bg.SetOpacity(0.0)?;
            root.Children()?.InsertAtTop(&bg)?;
            self.highlights.push((Hit::Overflow, bg));
            let (glyph, gw, gh) = ui::text(
                c,
                gfx,
                if !tray_expand_up {
                    "\u{E76B}"
                } else if top_panel {
                    "\u{E70D}"
                } else {
                    "\u{E70E}"
                },
                &TextStyle {
                    icons: true,
                    px: 12.0 * s,
                    color: ui::theme::text(),
                    ..Default::default()
                },
            )?;
            glyph.SetOffset(ui::v3(x + (slot - gw) / 2.0, (h - gh) / 2.0, 0.0))?;
            root.Children()?.InsertAtTop(&glyph)?;
            x += slot;
        }
        for icon in icons {
            self.cells
                .push((rect(x, 0.0, slot, h), Hit::Icon(icon.key)));
            let (bg, _, _) = ui::rounded(c, slot, h - 4.0 * s, 7.0 * s, ui::theme::fill_2())?;
            bg.SetOffset(ui::v3(x, 2.0 * s, 0.0))?;
            bg.SetOpacity(0.0)?;
            root.Children()?.InsertAtTop(&bg)?;
            self.highlights.push((Hit::Icon(icon.key), bg));
            if let Some(brush) = &icon.brush {
                let visual = c.CreateSpriteVisual()?;
                visual.SetBrush(brush)?;
                let size = 16.0 * s;
                visual.SetSize(ui::v2(size, size))?;
                visual.SetOffset(ui::v3(x + (slot - size) / 2.0, (h - size) / 2.0, 0.0))?;
                root.Children()?.InsertAtTop(&visual)?;
            }
            x += slot;
        }
        // Keep the non-activating language button distinct from quick settings.
        let lw = layout::LANGUAGE * s;
        self.cells.push((rect(x, 0.0, lw, h), Hit::Language));
        let (bg, _, _) = ui::rounded(c, lw, h - 4.0 * s, 7.0 * s, ui::theme::fill_2())?;
        bg.SetOffset(ui::v3(x, 2.0 * s, 0.0))?;
        bg.SetOpacity(0.0)?;
        root.Children()?.InsertAtTop(&bg)?;
        self.highlights.push((Hit::Language, bg));
        let language = c.CreateContainerVisual()?;
        language.SetSize(ui::v2(layout::LANGUAGE * s, h))?;
        language.SetOffset(ui::v3(x, 0.0, 0.0))?;
        root.Children()?.InsertAtTop(&language)?;
        x += layout::LANGUAGE * s;
        let cw = layout::CONTROL * s
            + if has_battery {
                layout::BATTERY * s
            } else {
                0.0
            };
        for (i, hit) in [Hit::Network, Hit::Volume].into_iter().enumerate() {
            let cell = layout::CONTROL * s / 2.0;
            let left = x + i as f32 * cell;
            self.cells.push((rect(left, 0.0, cell, h), hit));
            let (bg, _, _) = ui::rounded(c, cell, h - 4.0 * s, 7.0 * s, ui::theme::fill_2())?;
            bg.SetOffset(ui::v3(left, 2.0 * s, 0.0))?;
            bg.SetOpacity(0.0)?;
            root.Children()?.InsertAtTop(&bg)?;
            self.highlights.push((hit, bg));
        }
        if has_battery {
            let left = x + layout::CONTROL * s;
            let cell = layout::BATTERY * s;
            self.cells.push((rect(left, 0.0, cell, h), Hit::Battery));
            let (bg, _, _) = ui::rounded(c, cell, h - 4.0 * s, 7.0 * s, ui::theme::fill_2())?;
            bg.SetOffset(ui::v3(left, 2.0 * s, 0.0))?;
            bg.SetOpacity(0.0)?;
            root.Children()?.InsertAtTop(&bg)?;
            self.highlights.push((Hit::Battery, bg));
        }
        let group = c.CreateContainerVisual()?;
        group.SetSize(ui::v2(cw, h))?;
        group.SetOffset(ui::v3(x, 0.0, 0.0))?;
        root.Children()?.InsertAtTop(&group)?;
        x += cw;
        let tw = layout::CLOCK * s;
        self.cells.push((rect(x, 0.0, tw, h), Hit::Clock));
        let (bg, _, _) = ui::rounded(c, tw, h - 4.0 * s, 7.0 * s, ui::theme::fill_2())?;
        bg.SetOffset(ui::v3(x, 2.0 * s, 0.0))?;
        bg.SetOpacity(0.0)?;
        root.Children()?.InsertAtTop(&bg)?;
        self.highlights.push((Hit::Clock, bg));
        let clock = c.CreateContainerVisual()?;
        clock.SetSize(ui::v2(tw, h))?;
        clock.SetOffset(ui::v3(x, 0.0, 0.0))?;
        root.Children()?.InsertAtTop(&clock)?;
        self.battery_present = has_battery;
        self.status_group = Some(group);
        self.language_group = Some(language);
        self.clock_group = Some(clock);
        self.status = None;
        self.scale = s;
        self.update_status(c, gfx, status)?;
        self.popup.show_beside_dock(self.bounds, dock, top_panel);
        self.visible = true;
        Ok(())
    }
}
fn rect(x: f32, y: f32, width: f32, height: f32) -> RECT {
    RECT {
        left: x.floor() as i32,
        top: y.floor() as i32,
        right: (x + width).ceil() as i32,
        bottom: (y + height).ceil() as i32,
    }
}

/// Find the actual keyboard focus inside the foreground window. Some apps use a
/// different thread for the outer frame, so its layout need not be the input layout.
fn foreground_input() -> Option<(HWND, isize)> {
    use windows::Win32::UI::Input::KeyboardAndMouse::GetKeyboardLayout;
    use windows::Win32::UI::WindowsAndMessaging::{
        GetForegroundWindow, GetGUIThreadInfo, GetWindowThreadProcessId, GUITHREADINFO,
    };
    unsafe {
        let front = GetForegroundWindow();
        if front.0.is_null() {
            return None;
        }
        let thread = GetWindowThreadProcessId(front, None);
        if thread == 0 {
            return None;
        }
        let mut info = GUITHREADINFO {
            cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        let target = if GetGUIThreadInfo(thread, &mut info).is_ok() && !info.hwndFocus.0.is_null() {
            info.hwndFocus
        } else {
            front
        };
        let target_thread = GetWindowThreadProcessId(target, None);
        if target_thread == 0 {
            return None;
        }
        let hkl = GetKeyboardLayout(target_thread);
        if hkl.0.is_null() {
            return None;
        }
        Some((target, hkl.0 as isize))
    }
}

/// Input language of the focused thread. Transient IME identifiers are not stable
/// language identifiers and must not be reported as though they were.
pub fn foreground_language() -> Option<String> {
    use windows::core::PCWSTR;
    use windows::Win32::Globalization::{
        GetLocaleInfoEx, LCIDToLocaleName, LOCALE_SISO639LANGNAME2,
    };
    let (_, hkl) = foreground_input()?;
    let langid = (hkl as usize & 0xffff) as u32;
    if !layout::usable_language_id(langid) {
        return None;
    }
    unsafe {
        let mut locale = [0u16; 85];
        if LCIDToLocaleName(langid, Some(&mut locale), 0) <= 1 {
            return None;
        }
        let mut code = [0u16; 16];
        let n = GetLocaleInfoEx(
            PCWSTR(locale.as_ptr()),
            LOCALE_SISO639LANGNAME2,
            Some(&mut code),
        );
        if n <= 1 {
            return None;
        }
        let value = String::from_utf16(&code[..(n as usize - 1)]).ok()?;
        layout::language_label(&value)
    }
}

/// A user click requests the next installed layout on the focused window.
/// This is a request, not a guarantee (e.g. elevated apps can reject it), so
/// the label is only changed by the next actual read, never optimistically.
pub fn switch_foreground_language() -> bool {
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyboardLayoutList, HKL};
    use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_INPUTLANGCHANGEREQUEST};
    let Some((window, current)) = foreground_input() else {
        return false;
    };
    unsafe {
        let count = GetKeyboardLayoutList(None);
        if count < 2 || count > 1024 {
            return false;
        }
        let mut layouts = vec![HKL::default(); count as usize];
        let copied = GetKeyboardLayoutList(Some(&mut layouts));
        if copied < 2 {
            return false;
        }
        layouts.truncate((copied as usize).min(layouts.len()));
        let ids: Vec<isize> = layouts.iter().map(|h| h.0 as isize).collect();
        let Some(next) = layout::next_layout(&ids, current) else {
            return false;
        };
        PostMessageW(
            Some(window),
            WM_INPUTLANGCHANGEREQUEST,
            WPARAM(0),
            LPARAM(next),
        )
        .is_ok()
    }
}

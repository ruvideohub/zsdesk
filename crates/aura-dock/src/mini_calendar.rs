//! Compact calendar opened by the system strip's clock. A normal activatable
//! popup (not a nested event loop) with the same glass as the adjacent dock.
use crate::gfx::{Gfx, TextStyle};
use crate::mini_calendar_logic as logic;
use crate::ui::{self, Popup};
use windows::core::Result;
use windows::Win32::Foundation::{HWND, RECT};
use windows::UI::Composition::{CompositionBrush, Compositor};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Hit {
    Previous,
    Today,
    Next,
}

pub struct Calendar {
    popup: Popup,
    pub open: bool,
    year: u32,
    month: u32,
    scale: f32,
    pressed: Option<Hit>,
    day_seen: (u16, u16, u16),
}
impl Calendar {
    pub fn new(c: &Compositor) -> Result<Self> {
        Ok(Self {
            popup: Popup::new(c, true)?,
            open: false,
            year: 2026,
            month: 1,
            scale: 1.0,
            pressed: None,
            day_seen: (0, 0, 0),
        })
    }
    pub fn hwnd(&self) -> HWND {
        self.popup.hwnd
    }
    pub fn hide(&mut self) {
        if self.open {
            self.open = false;
            self.pressed = None;
            self.popup.hide();
        }
    }
    pub fn press(&mut self, x: f32, y: f32) -> bool {
        self.pressed = self.hit(x, y);
        self.pressed.is_some()
    }
    pub fn cancel(&mut self) {
        self.pressed = None;
    }
    pub fn release(&mut self, x: f32, y: f32) -> Option<Hit> {
        let before = self.pressed.take();
        before.filter(|h| self.hit(x, y) == Some(*h))
    }
    fn hit(&self, x: f32, y: f32) -> Option<Hit> {
        let (x, y) = (x / self.scale, y / self.scale);
        if !(12.0..52.0).contains(&y) {
            return None;
        }
        if (12.0..48.0).contains(&x) {
            Some(Hit::Previous)
        } else if (216.0..252.0).contains(&x) {
            Some(Hit::Next)
        } else if (48.0..216.0).contains(&x) {
            Some(Hit::Today)
        } else {
            None
        }
    }
    pub fn show(
        &mut self,
        c: &Compositor,
        gfx: &Gfx,
        backdrop: &CompositionBrush,
        anchor: RECT,
        monitor: RECT,
        scale: f32,
        tint: f32,
    ) -> Result<()> {
        let now = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
        self.year = u32::from(now.wYear);
        self.month = u32::from(now.wMonth);
        let avail_w = (monitor.right - monitor.left).max(1) as f32;
        let avail_h = (anchor.top - monitor.top).max(1) as f32;
        self.scale = scale.max(0.1).min(avail_w / 280.0).min(avail_h / 280.0);
        let w = (264.0 * self.scale).ceil() as i32;
        let h = (264.0 * self.scale).ceil() as i32;
        let right = anchor
            .right
            .clamp(monitor.left + w, monitor.right.max(monitor.left + w));
        let bottom = (anchor.top - (8.0 * self.scale) as i32)
            .clamp(monitor.top + h, monitor.bottom.max(monitor.top + h));
        self.render(c, gfx, backdrop, tint)?;
        self.popup.show(
            RECT {
                left: right - w,
                top: bottom - h,
                right,
                bottom,
            },
            true,
        );
        self.open = true;
        Ok(())
    }
    pub fn activate(
        &mut self,
        hit: Hit,
        c: &Compositor,
        gfx: &Gfx,
        backdrop: &CompositionBrush,
        tint: f32,
    ) -> Result<()> {
        match hit {
            Hit::Previous => {
                (self.year, self.month) = logic::shift_month(self.year, self.month, -1)
            }
            Hit::Next => (self.year, self.month) = logic::shift_month(self.year, self.month, 1),
            Hit::Today => {
                let now = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
                self.year = now.wYear.into();
                self.month = now.wMonth.into();
            }
        }
        self.render(c, gfx, backdrop, tint)
    }
    pub fn tick(
        &mut self,
        c: &Compositor,
        gfx: &Gfx,
        backdrop: &CompositionBrush,
        tint: f32,
    ) -> Result<()> {
        if !self.open || self.pressed.is_some() {
            return Ok(());
        }
        let now = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
        if (now.wYear, now.wMonth, now.wDay) != self.day_seen {
            self.render(c, gfx, backdrop, tint)?;
        }
        Ok(())
    }
    fn render(
        &mut self,
        c: &Compositor,
        gfx: &Gfx,
        backdrop: &CompositionBrush,
        tint: f32,
    ) -> Result<()> {
        let s = self.scale;
        let root = &self.popup.root;
        root.Children()?.RemoveAll()?;
        root.SetSize(ui::v2(264.0 * s, 264.0 * s))?;
        let (glass, shape) = ui::glass(c, backdrop, ui::theme::dock_surface(tint), 14.0 * s)?;
        glass.SetSize(ui::v2(264.0 * s, 264.0 * s))?;
        shape.SetSize(ui::v2(264.0 * s, 264.0 * s))?;
        root.Children()?.InsertAtTop(&glass)?;
        let ru = crate::strings::russian();
        let label = crate::desktop_calendar::month_label(self.year, self.month, ru);
        let text = |value: &str,
                    x: f32,
                    y: f32,
                    width: f32,
                    size: f32,
                    weight: u32,
                    color|
         -> Result<()> {
            let (v, w, h) = ui::text(
                c,
                gfx,
                value,
                &TextStyle {
                    px: size * s,
                    weight,
                    color,
                    max_w: Some(width * s),
                    ..Default::default()
                },
            )?;
            v.SetOffset(ui::v3(
                x * s + (width * s - w) / 2.0,
                y * s + (24.0 * s - h) / 2.0,
                0.0,
            ))?;
            root.Children()?.InsertAtTop(&v)?;
            Ok(())
        };
        text("‹", 12.0, 20.0, 36.0, 20.0, 500, ui::theme::text())?;
        text(&label, 48.0, 20.0, 168.0, 14.0, 600, ui::theme::text())?;
        text("›", 216.0, 20.0, 36.0, 20.0, 500, ui::theme::text())?;
        let weekdays = if ru {
            ["Пн", "Вт", "Ср", "Чт", "Пт", "Сб", "Вс"]
        } else {
            ["Su", "Mo", "Tu", "We", "Th", "Fr", "Sa"]
        };
        for (i, name) in weekdays.iter().enumerate() {
            text(
                name,
                13.0 + i as f32 * 34.0,
                59.0,
                34.0,
                10.0,
                500,
                ui::theme::text_2(),
            )?;
        }
        let now = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
        self.day_seen = (now.wYear, now.wMonth, now.wDay);
        let start = if ru { 1 } else { 0 };
        for (day, col, row) in crate::desktop_calendar::cells(
            logic::days(self.year, self.month),
            logic::first_weekday(self.year, self.month),
            start,
        ) {
            let x = 13.0 + col as f32 * 34.0;
            let y = 88.0 + row as f32 * 28.0;
            let today = self.year == u32::from(now.wYear)
                && self.month == u32::from(now.wMonth)
                && day == u32::from(now.wDay);
            if today {
                let (bg, _, _) = ui::rounded(c, 26.0 * s, 24.0 * s, 12.0 * s, ui::theme::accent())?;
                bg.SetOffset(ui::v3((x + 4.0) * s, y * s, 0.0))?;
                root.Children()?.InsertAtTop(&bg)?;
            }
            text(
                &day.to_string(),
                x,
                y,
                34.0,
                12.0,
                if today { 600 } else { 400 },
                if today {
                    ui::theme::accent_text()
                } else {
                    ui::theme::text()
                },
            )?;
        }
        Ok(())
    }
}

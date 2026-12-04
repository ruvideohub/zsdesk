//! Layout, overflow and popup UI for notification-area icons.
//!
//! The protocol host lives in `tray.rs`; this module only arranges the icons the dock shows.

use std::time::{Duration, Instant};
use windows::core::Interface;
use windows::Win32::Foundation::RECT;
use windows::UI::Composition::{
    CompositionBrush, CompositionObject, CompositionSurfaceBrush, Compositor, ShapeVisual,
};

use crate::gfx::{Gfx, TextStyle};
use crate::ui::{self, Popup};

pub const MAX_ON_BAR: usize = 5;

/// One icon ready to be drawn by either the bar or the overflow popup.
#[derive(Clone)]
pub struct TrayIconView {
    pub key: u64,
    pub stable_id: String,
    pub tip: String,
    pub brush: Option<CompositionSurfaceBrush>,
    /// The application itself marked this icon hidden; do not display it.
    pub app_hidden: bool,
    pub standard_tip: bool,
}

/// Sort icons using the user's saved order, then put newly registered icons at the end.
pub fn ordered(icons: &[TrayIconView], order: &[String]) -> Vec<TrayIconView> {
    let rank: std::collections::HashMap<&str, usize> = order
        .iter()
        .enumerate()
        .map(|(i, id)| (id.as_str(), i))
        .collect();
    let mut out = icons.to_vec();
    out.sort_by_key(|icon| {
        rank.get(icon.stable_id.as_str())
            .copied()
            .unwrap_or(usize::MAX)
    });
    out
}

/// Split a complete icon list into the strip and its overflow popup.
pub fn partition(
    icons: &[TrayIconView],
    order: &[String],
    hidden: &[String],
    max_on_bar: usize,
) -> (Vec<TrayIconView>, Vec<TrayIconView>) {
    let sorted = ordered(icons, order);
    let mut bar = Vec::new();
    let mut overflow = Vec::new();
    for icon in sorted {
        match crate::tray_policy::placement(
            icon.app_hidden,
            hidden.iter().any(|id| id == &icon.stable_id),
            bar.len() < max_on_bar,
        ) {
            crate::tray_policy::Placement::HiddenByApp => {}
            crate::tray_policy::Placement::Strip => bar.push(icon),
            crate::tray_policy::Placement::Overflow => overflow.push(icon),
        }
    }
    (bar, overflow)
}

/// Move one stable identity relative to a target identity. `after` selects the insertion side.
pub fn move_before(order: &mut Vec<String>, moving: &str, target: &str, after: bool) {
    if moving == target {
        return;
    }
    if let Some(i) = order.iter().position(|id| id == moving) {
        order.remove(i);
    }
    if !order.iter().any(|id| id == target) {
        order.push(target.to_string());
    }
    let offset = if after { 1 } else { 0 };
    let at = order
        .iter()
        .position(|id| id == target)
        .unwrap_or(order.len())
        + offset;
    order.insert(at.min(order.len()), moving.to_string());
}

#[derive(Clone)]
struct Cell {
    key: u64,
    stable_id: String,
    tip: String,
    rect: RECT,
    icon_rect: RECT,
    background: ShapeVisual,
}

/// Non-activating horizontal strip anchored to the left of the system island.
/// All app icons stay here; the user's saved order and hidden flags are not changed.
pub struct TrayPopup {
    pub popup: Popup,
    tooltip: Popup,
    pub open: bool,
    closing: bool,
    vertical: bool,
    pub hover: Option<u64>,
    cells: Vec<Cell>,
    bounds: RECT,
    monitor: RECT,
    scale: f32,
    backdrop: Option<CompositionBrush>,
    page: usize,
    pages: usize,
    previous: Option<RECT>,
    next: Option<RECT>,
    clickable_at: Instant,
}

impl TrayPopup {
    pub fn new(c: &Compositor) -> windows::core::Result<Self> {
        Ok(Self {
            popup: Popup::new(c, false)?,
            tooltip: Popup::new(c, false)?,
            open: false,
            closing: false,
            vertical: false,
            hover: None,
            cells: Vec::new(),
            bounds: RECT::default(),
            monitor: RECT::default(),
            scale: 1.0,
            backdrop: None,
            page: 0,
            pages: 0,
            previous: None,
            next: None,
            clickable_at: Instant::now(),
        })
    }
    pub fn hwnd(&self) -> windows::Win32::Foundation::HWND {
        self.popup.hwnd
    }
    pub fn bounds(&self) -> RECT {
        self.bounds
    }
    fn ready(&self) -> bool {
        self.open && Instant::now() >= self.clickable_at
    }
    pub fn cell_at(&self, x: f32, y: f32) -> Option<u64> {
        if !self.ready() {
            return None;
        }
        self.cells
            .iter()
            .find(|cell| inside(cell.rect, x, y))
            .map(|cell| cell.key)
    }
    /// Returns -1 or 1 only for enabled pagination buttons.
    pub fn page_at(&self, x: f32, y: f32) -> Option<i32> {
        if !self.ready() {
            return None;
        }
        if self.page > 0 && self.previous.is_some_and(|r| inside(r, x, y)) {
            Some(-1)
        } else if self.page + 1 < self.pages && self.next.is_some_and(|r| inside(r, x, y)) {
            Some(1)
        } else {
            None
        }
    }
    pub fn change_page(&mut self, direction: i32) -> bool {
        if !self.ready() || self.pages < 2 {
            return false;
        }
        let next = (self.page as i64 + i64::from(direction.signum()))
            .clamp(0, self.pages as i64 - 1) as usize;
        if next == self.page {
            return false;
        }
        self.page = next;
        true
    }
    pub fn tip(&self, key: u64) -> Option<&str> {
        self.cells
            .iter()
            .find(|c| c.key == key)
            .map(|c| c.tip.as_str())
    }
    pub fn stable_id(&self, key: u64) -> Option<&str> {
        self.cells
            .iter()
            .find(|c| c.key == key)
            .map(|c| c.stable_id.as_str())
    }
    pub fn screen_rect(&self, key: u64) -> Option<RECT> {
        let r = self.cells.iter().find(|c| c.key == key)?.icon_rect;
        Some(RECT {
            left: self.bounds.left + r.left,
            top: self.bounds.top + r.top,
            right: self.bounds.left + r.right,
            bottom: self.bounds.top + r.bottom,
        })
    }
    pub fn set_hover(&mut self, key: Option<u64>) -> bool {
        if self.hover == key {
            return false;
        }
        self.hover = key;
        for cell in &self.cells {
            let _ = cell
                .background
                .SetOpacity(if Some(cell.key) == key { 1.0 } else { 0.0 });
        }
        true
    }
    /// Keep the right edge fixed and expand into the available space to its left.
    /// If the monitor is too narrow, use a screen-bounded row above the island.
    pub fn show(
        &mut self,
        c: &Compositor,
        gfx: &Gfx,
        backdrop: &CompositionBrush,
        icons: &[TrayIconView],
        anchor: RECT,
        monitor: RECT,
        _below: bool,
        scale: f32,
        _shadow: f32,
        glass_tint: f32,
        corner_radius: f32,
        edge_highlight: f32,
        dock: windows::Win32::Foundation::HWND,
        top_panel: bool,
        vertical: bool,
        animate: bool,
    ) -> windows::core::Result<()> {
        use crate::tray_expand_layout as geo;
        if icons.is_empty() {
            self.hide();
            return Ok(());
        }
        let was_open = self.open;
        if !was_open {
            self.page = 0;
        }
        let actual_scale =
            ((anchor.bottom - anchor.top).max(1) as f32 / geo::HEIGHT).min(scale.max(0.1));
        let min_length = 2.0 * geo::PAD + 3.0 * geo::CELL;
        let left_room = (anchor.left - monitor.left).max(0) as f32;
        let above_fallback = !vertical && left_room < min_length * actual_scale;
        let room = if vertical {
            if top_panel {
                (monitor.bottom - anchor.bottom).max(1) as f32
            } else {
                (anchor.top - monitor.top).max(1) as f32
            }
        } else if above_fallback {
            (monitor.right - monitor.left).max(1) as f32
        } else {
            left_room
        };
        let cross_room = if vertical {
            (monitor.right - monitor.left).max(1) as f32
        } else {
            (monitor.bottom - monitor.top).max(1) as f32
        };
        let s = actual_scale
            .min(room / min_length)
            .min(cross_room / geo::HEIGHT)
            .max(0.001);
        let p = geo::page(icons.len(), room / s, self.page);
        self.page = p.page;
        self.pages = p.pages;
        self.scale = s;
        self.vertical = vertical;
        self.monitor = monitor;
        self.backdrop = Some(backdrop.clone());
        self.hover = None;
        self.cells.clear();
        self.previous = None;
        self.next = None;
        self.tooltip.hide();
        let length = geo::logical_width(&p) * s;
        let cross = geo::HEIGHT * s;
        let (w, h) = if vertical {
            (cross, length)
        } else {
            (length, cross)
        };
        let width = w.ceil() as i32;
        let height = h.ceil() as i32;
        let (left, top) = if vertical {
            geo::vertical_origin(
                anchor.left,
                anchor.top,
                anchor.bottom,
                (monitor.left, monitor.top, monitor.right, monitor.bottom),
                (width, height),
                top_panel,
            )
        } else if above_fallback {
            let right = anchor.right.min(monitor.right).max(monitor.left + width);
            let top = if top_panel {
                anchor.bottom
            } else {
                anchor.top - height
            };
            (
                right - width,
                top.clamp(monitor.top, (monitor.bottom - height).max(monitor.top)),
            )
        } else {
            (anchor.left - width, anchor.top)
        };
        self.bounds = RECT {
            left,
            top,
            right: left + width,
            bottom: top + height,
        };
        let root = &self.popup.root;
        let obj: CompositionObject = root.cast()?;
        let _ = obj.StopAnimation(&ui::hs("Scale"));
        root.SetScale(ui::v3(1.0, 1.0, 1.0))?;
        root.Children()?.RemoveAll()?;
        root.SetSize(ui::v2(width as f32, height as f32))?;
        let radius = (corner_radius * s).clamp(0.0, w.min(h) / 2.0);
        let (glass, shape) = ui::glass(c, backdrop, ui::theme::dock_surface(glass_tint), radius)?;
        glass.SetSize(ui::v2(width as f32, height as f32))?;
        shape.SetSize(ui::v2(width as f32, height as f32))?;
        root.Children()?.InsertAtTop(&glass)?;
        let surface = gfx.rim_surface(
            (radius * 2.0 + 4.0).ceil(),
            height as f32,
            radius,
            edge_highlight,
        )?;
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
        let slot = geo::CELL * s;
        let mut pos = geo::PAD * s;
        let cell = |pos: f32| -> (f32, f32, f32, f32) {
            if vertical {
                (0.0, pos, w, slot)
            } else {
                (pos, 0.0, slot, h)
            }
        };
        if p.controls {
            let (x, y, cw, ch) = cell(pos);
            self.previous = Some(make_rect(x, y, cw, ch));
            let (v, tw, th) = ui::text(
                c,
                gfx,
                if vertical { "⌃" } else { "‹" },
                &TextStyle {
                    px: 18.0 * s,
                    color: ui::theme::text(),
                    ..Default::default()
                },
            )?;
            v.SetOffset(ui::v3(x + (cw - tw) / 2.0, y + (ch - th) / 2.0, 0.0))?;
            if p.page == 0 {
                v.SetOpacity(0.3)?;
            }
            root.Children()?.InsertAtTop(&v)?;
            pos += slot;
        }
        for icon in &icons[p.range()] {
            let (x, y, cw, ch) = cell(pos);
            let (bg, _, _) =
                ui::rounded(c, cw - 4.0 * s, ch - 4.0 * s, 7.0 * s, ui::theme::fill_2())?;
            bg.SetOffset(ui::v3(x + 2.0 * s, y + 2.0 * s, 0.0))?;
            bg.SetOpacity(0.0)?;
            root.Children()?.InsertAtTop(&bg)?;
            let size = 16.0 * s;
            let ix = x + (cw - size) / 2.0;
            let iy = y + (ch - size) / 2.0;
            if let Some(brush) = &icon.brush {
                let visual = c.CreateSpriteVisual()?;
                visual.SetBrush(brush)?;
                visual.SetSize(ui::v2(size, size))?;
                visual.SetOffset(ui::v3(ix, iy, 0.0))?;
                root.Children()?.InsertAtTop(&visual)?;
            }
            self.cells.push(Cell {
                key: icon.key,
                stable_id: icon.stable_id.clone(),
                tip: icon.tip.clone(),
                rect: make_rect(x, y, cw, ch),
                icon_rect: make_rect(ix, iy, size, size),
                background: bg,
            });
            pos += slot;
        }
        if p.controls {
            let (x, y, cw, ch) = cell(pos);
            self.next = Some(make_rect(x, y, cw, ch));
            let (v, tw, th) = ui::text(
                c,
                gfx,
                if vertical { "⌄" } else { "›" },
                &TextStyle {
                    px: 18.0 * s,
                    color: ui::theme::text(),
                    ..Default::default()
                },
            )?;
            v.SetOffset(ui::v3(x + (cw - tw) / 2.0, y + (ch - th) / 2.0, 0.0))?;
            if p.page + 1 >= p.pages {
                v.SetOpacity(0.3)?;
            }
            root.Children()?.InsertAtTop(&v)?;
        }
        let center = if vertical {
            ui::v3(0.0, if top_panel { 0.0 } else { height as f32 }, 0.0)
        } else {
            ui::v3(width as f32, 0.0, 0.0)
        };
        root.SetCenterPoint(center)?;
        let anim = animate && !was_open && !ui::instant();
        if anim {
            root.SetScale(if vertical {
                ui::v3(1.0, 0.01, 1.0)
            } else {
                ui::v3(0.01, 1.0, 1.0)
            })?;
            ui::animate_v3(
                c,
                &obj,
                "Scale",
                ui::v3(1.0, 1.0, 1.0),
                i64::from(geo::ANIM_MS),
            )?;
        }
        self.popup.show_beside_dock(self.bounds, dock, top_panel);
        self.open = true;
        self.closing = false;
        self.clickable_at =
            Instant::now() + Duration::from_millis(if anim { u64::from(geo::ANIM_MS) } else { 0 });
        Ok(())
    }
    pub fn show_tip(&mut self, c: &Compositor, gfx: &Gfx, key: u64) {
        let Some(text) = self.tip(key).map(str::to_string) else {
            return;
        };
        let text: String = text
            .lines()
            .next()
            .unwrap_or_default()
            .chars()
            .take(70)
            .collect();
        if text.trim().is_empty() {
            return;
        }
        let (Some(r), Some(backdrop)) = (self.screen_rect(key), self.backdrop.as_ref()) else {
            return;
        };
        let style = TextStyle {
            px: 12.0 * self.scale,
            color: ui::theme::text(),
            max_w: Some(250.0 * self.scale),
            ..Default::default()
        };
        let Ok((sprite, w, h)) = ui::text(c, gfx, &text, &style) else {
            return;
        };
        let pad = 8.0 * self.scale;
        let width = (w + 2.0 * pad).ceil() as i32;
        let height = (h + 2.0 * pad).ceil() as i32;
        let left = ((r.left + r.right - width) / 2).clamp(
            self.monitor.left,
            (self.monitor.right - width).max(self.monitor.left),
        );
        let top = (self.bounds.top - height - (4.0 * self.scale) as i32).max(self.monitor.top);
        let root = &self.tooltip.root;
        let Ok(children) = root.Children() else {
            return;
        };
        let _ = children.RemoveAll();
        let _ = root.SetSize(ui::v2(width as f32, height as f32));
        let Ok((glass, shape)) = ui::glass(c, backdrop, ui::theme::surface(0.92), 7.0 * self.scale)
        else {
            return;
        };
        let _ = glass.SetSize(ui::v2(width as f32, height as f32));
        let _ = shape.SetSize(ui::v2(width as f32, height as f32));
        let _ = children.InsertAtTop(&glass);
        let _ = sprite.SetOffset(ui::v3(pad, pad, 0.0));
        let _ = children.InsertAtTop(&sprite);
        self.tooltip.show(
            RECT {
                left,
                top,
                right: left + width,
                bottom: top + height,
            },
            false,
        );
    }
    pub fn reset_header(&mut self, _c: &Compositor, _gfx: &Gfx) {
        self.tooltip.hide();
    }
    pub fn set_drop_target(&mut self, key: Option<u64>) {
        for cell in &self.cells {
            let _ = cell.background.SetOpacity(if Some(cell.key) == key {
                1.0
            } else if Some(cell.key) == self.hover {
                0.55
            } else {
                0.0
            });
        }
    }
    /// Start a close animation; caller arms a short timer to hide the HWND afterwards.
    pub fn begin_hide(&mut self, c: &Compositor, animate: bool) -> bool {
        if !self.open {
            return false;
        }
        self.open = false;
        self.hover = None;
        self.tooltip.hide();
        if animate && !ui::instant() {
            if let Ok(obj) = self.popup.root.cast::<CompositionObject>() {
                if ui::animate_v3(
                    c,
                    &obj,
                    "Scale",
                    if self.vertical {
                        ui::v3(1.0, 0.01, 1.0)
                    } else {
                        ui::v3(0.01, 1.0, 1.0)
                    },
                    i64::from(crate::tray_expand_layout::ANIM_MS),
                )
                .is_ok()
                {
                    self.closing = true;
                    return true;
                }
            }
        }
        self.hide();
        false
    }
    pub fn finish_hide(&mut self) {
        if self.closing {
            self.hide();
        }
    }
    pub fn hide(&mut self) {
        self.open = false;
        self.closing = false;
        self.hover = None;
        self.cells.clear();
        self.page = 0;
        self.pages = 0;
        self.previous = None;
        self.next = None;
        self.tooltip.hide();
        self.popup.hide();
        self.bounds = RECT::default();
    }
}
fn make_rect(x: f32, y: f32, w: f32, h: f32) -> RECT {
    RECT {
        left: x.floor() as i32,
        top: y.floor() as i32,
        right: (x + w).ceil() as i32,
        bottom: (y + h).ceil() as i32,
    }
}

fn inside(r: RECT, x: f32, y: f32) -> bool {
    x >= r.left as f32 && x < r.right as f32 && y >= r.top as f32 && y < r.bottom as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    fn icon(key: u64, stable_id: &str, app_hidden: bool) -> TrayIconView {
        TrayIconView {
            key,
            stable_id: stable_id.into(),
            tip: String::new(),
            brush: None,
            app_hidden,
            standard_tip: true,
        }
    }

    #[test]
    fn partition_keeps_saved_order_and_sends_hidden_and_excess_to_overflow() {
        let icons = vec![
            icon(1, "a", false),
            icon(2, "b", false),
            icon(3, "c", true),
            icon(4, "d", false),
        ];
        let order = vec!["d".into(), "b".into(), "a".into(), "c".into()];
        let (bar, overflow) = partition(&icons, &order, &[], 2);
        assert_eq!(
            bar.iter().map(|i| i.stable_id.as_str()).collect::<Vec<_>>(),
            vec!["d", "b"]
        );
        assert_eq!(
            overflow
                .iter()
                .map(|i| i.stable_id.as_str())
                .collect::<Vec<_>>(),
            vec!["a"]
        );
    }

    #[test]
    fn all_visible_icons_follow_saved_order_behind_chevron_without_mutating_hidden() {
        let icons = vec![
            icon(1, "a", false),
            icon(2, "b", false),
            icon(3, "c", true),
            icon(4, "d", false),
        ];
        let order = vec!["d".into(), "a".into(), "b".into()];
        let hidden = vec!["d".to_string(), "b".to_string()];
        let (bar, overflow) = partition(&icons, &order, &hidden, 0);
        assert!(bar.is_empty());
        assert_eq!(
            overflow
                .iter()
                .map(|i| i.stable_id.as_str())
                .collect::<Vec<_>>(),
            vec!["d", "a", "b"]
        );
        assert_eq!(hidden, vec!["d", "b"]);
    }

    #[test]
    fn app_hidden_icons_are_not_shown_even_in_overflow() {
        let icons = vec![icon(1, "a", true), icon(2, "b", false)];
        let (bar, overflow) = partition(&icons, &[], &["a".to_string()], 0);
        assert!(bar.is_empty());
        assert_eq!(
            overflow
                .iter()
                .map(|i| i.stable_id.as_str())
                .collect::<Vec<_>>(),
            vec!["b"]
        );
    }

    #[test]
    fn user_hidden_icons_remain_in_overflow_even_when_the_bar_has_room() {
        let icons = vec![icon(1, "a", false), icon(2, "b", false)];
        let hidden = vec!["a".to_string()];
        let (bar, overflow) = partition(&icons, &[], &hidden, MAX_ON_BAR);
        assert_eq!(
            bar.iter().map(|i| i.stable_id.as_str()).collect::<Vec<_>>(),
            vec!["b"]
        );
        assert_eq!(
            overflow
                .iter()
                .map(|i| i.stable_id.as_str())
                .collect::<Vec<_>>(),
            vec!["a"]
        );
    }

    #[test]
    fn drag_updates_order_without_duplicates() {
        let mut order = vec!["a".into(), "b".into(), "c".into()];
        move_before(&mut order, "c", "a", false);
        assert_eq!(
            order,
            vec!["c".to_string(), "a".to_string(), "b".to_string()]
        );
        move_before(&mut order, "a", "b", true);
        assert_eq!(
            order,
            vec!["c".to_string(), "b".to_string(), "a".to_string()]
        );
    }

    #[test]
    fn drag_can_be_placed_after_a_new_icon_not_yet_in_saved_order() {
        let mut order = vec!["known".into()];
        move_before(&mut order, "moving", "new", true);
        assert_eq!(
            order,
            vec!["known".to_string(), "new".to_string(), "moving".to_string()]
        );
    }
}

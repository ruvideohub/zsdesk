//! One desktop fence: a translucent, per-pixel-alpha layered window that sits
//! just above the desktop. Geometry and hit-testing are pure; painting uses
//! the shared Direct2D target and is presented with `UpdateLayeredWindow`.

use std::collections::HashSet;

use windows::Win32::{
    Foundation::{HWND, POINT, SIZE, RECT},
    Graphics::{Direct2D::ID2D1Bitmap, Gdi::{CreateRoundRectRgn, GetDC, ReleaseDC, SetWindowRgn, AC_SRC_ALPHA, AC_SRC_OVER, BLENDFUNCTION}},
    UI::WindowsAndMessaging::{GetWindowRect, UpdateLayeredWindow, ULW_ALPHA},
};
use aura_fences_model::desktop::{Fence, FenceView, TITLE_H};
use aura_ui::{chrome::{scale, Rect}, theme::{glyph, FencePalette}};
use aura_windows::{desktop::ShellEntry, gfx::{Align, Canvas, Color, Gfx, RectF, Surface, TextStyle}, shell::notify::ChangeNotify};

pub const EDGE: i32 = 6;

thread_local! {
    /// Frosted glass is enabled for fence surfaces.
    static BLUR: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static ACRYLIC: std::cell::Cell<(bool,bool)> = const { std::cell::Cell::new((false,true)) };
    static CORNER_RADIUS: std::cell::Cell<u8> = const { std::cell::Cell::new(24) };
    static LAYOUT: std::cell::Cell<(u16,u8,u8)> = const { std::cell::Cell::new((100,6,0)) };
    static EDGE_HIGHLIGHT: std::cell::Cell<u8> = const { std::cell::Cell::new(55) };
}

pub fn set_blur(on: bool) { BLUR.with(|b| b.set(on)); }
pub fn set_blur_style(acrylic:bool,dark:bool) { ACRYLIC.with(|v|v.set((acrylic,dark))); }
pub fn set_corner_radius(radius: u8) { CORNER_RADIUS.with(|r| r.set(radius.min(40))); }
pub fn set_layout(icon_scale:u16,padding:u8,spacing:u8) {
    LAYOUT.with(|v|v.set((icon_scale.clamp(50,200),padding.min(24),spacing.min(32))));
}
pub fn set_edge_highlight(value:u8) { EDGE_HIGHLIGHT.with(|v|v.set(value.min(100))); }

/// Applies or removes the frosted-glass blur and the matching rounded window region.
pub fn apply_glass(hwnd: HWND) {
    // The window-wide accent policy ignores SetWindowRgn on layered windows.
    // Clear it; the separately clipped Composition glass layer is owned by FenceWin.
    aura_windows::theme::set_blur_behind(hwnd,false);
    shape_window(hwnd);
}

/// Keeps the blur region in step with the painted corners (after every resize).
pub fn shape_window(hwnd: HWND) {
    if hwnd.0.is_null() { return; }
    if is_desktop_item(hwnd) || CORNER_RADIUS.with(std::cell::Cell::get) == 0 {
        let _ = unsafe { SetWindowRgn(hwnd, None, true) };
        return;
    }
    let mut r = RECT::default();
    if unsafe { GetWindowRect(hwnd, &mut r) }.is_err(){return;}
    let dpi = unsafe { windows::Win32::UI::HiDpi::GetDpiForWindow(hwnd) }.max(96);
    let diameter = scale(i32::from(CORNER_RADIUS.with(std::cell::Cell::get)) * 2, dpi)
        .min((r.right-r.left).min(r.bottom-r.top)).max(1);
    // The system owns the region after SetWindowRgn succeeds.
    let region = unsafe { CreateRoundRectRgn(0, 0, r.right - r.left + 1, r.bottom - r.top + 1, diameter, diameter) };
    if region.0.is_null(){return;}
    if unsafe { SetWindowRgn(hwnd, Some(region), true) }==0{let _=unsafe{windows::Win32::Graphics::Gdi::DeleteObject(region.into())};}
}

fn is_desktop_item(hwnd: HWND) -> bool {
    !unsafe { windows::Win32::UI::WindowsAndMessaging::GetPropW(hwnd, windows::core::w!("AuraFences.DesktopItem")) }.0.is_null()
}

/// What the pointer is over.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FenceHit { None, Title, More, Back, Edge(Edges), Item(usize), Empty, Scrollbar, Tab(usize), AddTab, TabList }

/// One tab of the fence's group as measured at the last render.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TabMeta { pub id: u64, pub label: String, pub width: i32, pub locked: bool }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectionChange { All, Clear, Invert }

fn changed_selection<'a>(keys: impl IntoIterator<Item=&'a str>, previous: &HashSet<String>, change: SelectionChange) -> HashSet<String> {
    keys.into_iter().filter(|key| match change {
        SelectionChange::All => true, SelectionChange::Clear => false, SelectionChange::Invert => !previous.contains(*key),
    }).map(str::to_owned).collect()
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Edges { pub left: bool, pub top: bool, pub right: bool, pub bottom: bool }

/// Pointer interaction in progress.
#[derive(Clone, Debug)]
pub enum Interaction {
    Move { cursor: POINT, rect: RECT },
    Resize { edges: Edges, cursor: POINT, rect: RECT },
    Press { key: String, cursor: POINT },
    /// Rubber-band selection; `start` is in content coordinates (client y +
    /// scroll at the press), `current` in client coordinates.
    Rubber { start: POINT, current: POINT, base: HashSet<String> },
    Thumb { cursor_y: i32, scroll: i32 },
    /// Pressed on a tab: a click switches to it, a drag reorders or tears it off.
    TabPress { tab: u64, cursor: POINT },
    TabDrag { tab: u64, torn: bool },
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Cell { pub cell: Rect, pub icon: Rect, pub label: Rect }

/// Uniform cells are computed from the first cell and two strides. A mapped
/// folder can have many more entries than will ever be visible at once.
#[derive(Clone, Copy, Debug, Default)]
pub struct Cells {
    first_cell: Cell,
    count: usize,
    columns: usize,
    dx: i32,
    dy: i32,
}

impl Cells {
    pub(super) fn new(first_cell:Cell,count:usize,columns:usize,dx:i32,dy:i32)->Self{
        Self{first_cell,count,columns:columns.max(1),dx,dy:dy.max(1)}
    }
    pub fn len(&self)->usize{self.count}
    #[allow(dead_code)]
    pub fn is_empty(&self)->bool{self.count==0}
    pub fn at(&self,i:usize)->Cell{
        debug_assert!(i<self.count);
        let x=(i%self.columns) as i32*self.dx;
        let y=(i/self.columns) as i64*i64::from(self.dy);
        let offset=|r:Rect|Rect::new(r.x+x,(i64::from(r.y)+y).clamp(i64::from(i32::MIN),i64::from(i32::MAX)) as i32,r.width,r.height);
        Cell{cell:offset(self.first_cell.cell),icon:offset(self.first_cell.icon),label:offset(self.first_cell.label)}
    }
    pub fn get(&self,i:usize)->Option<Cell>{(i<self.count).then(||self.at(i))}
    pub fn first(&self)->Option<Cell>{self.get(0)}
    pub fn iter(&self)->impl Iterator<Item=Cell>+'_ {(0..self.count).map(|i|self.at(i))}
    fn rows_between(&self,top:i32,bottom:i32)->std::ops::Range<usize>{
        if self.count==0||bottom<top{return 0..0;}
        let first=self.first_cell.cell;
        let dy=i64::from(self.dy);
        let start=(i64::from(top)-i64::from(first.bottom())+dy-1).div_euclid(dy).max(0) as usize;
        let end=((i64::from(bottom)-i64::from(first.y)).div_euclid(dy)+1).max(0) as usize;
        start.saturating_mul(self.columns).min(self.count)..end.saturating_mul(self.columns).min(self.count)
    }
    pub fn visible(self,viewport:Rect)->impl Iterator<Item=(usize,Cell)>{
        self.rows_between(viewport.y,viewport.bottom()).map(move |i|(i,self.at(i)))
    }
}

#[derive(Clone, Debug, Default)]
pub struct Geometry {
    pub width: i32,
    pub height: i32,
    pub title: Rect,
    pub more: Rect,
    pub back: Rect,
    pub content: Rect,
    pub cells: Cells,
    pub content_height: i32,
    pub max_scroll: i32,
    pub thumb: Rect,
    pub icon_px: i32,
    /// Visible tab chips: (index into the fence's tabs, rectangle).
    pub tabs: Vec<(usize, Rect)>,
    pub add: Rect,
    /// The "+" keeps its place in the layout but is only drawn and clickable
    /// while the pointer is on the title bar.
    pub add_hidden: bool,
    pub tab_list: Rect,
    pub hidden_tabs: usize,
    pub list_view: bool,
}

impl Geometry {
    pub fn desktop_item(width: i32, height: i32, dpi: u32, size: i32, count: usize) -> Self {
        let mut geometry = Self { width, height, content: Rect::new(0, 0, width, height), icon_px: scale(size, dpi), ..Default::default() };
        if count != 0 {
            let icon = geometry.icon_px.min(width.saturating_sub(scale(8, dpi))).max(1);
            geometry.cells=Cells::new(Cell {
                cell: Rect::new(0, 0, width, height),
                icon: Rect::new((width - icon) / 2, scale(4, dpi), icon, icon),
                label: Rect::new(scale(2, dpi), scale(8, dpi) + icon, (width - scale(4, dpi)).max(0), (height - icon - scale(10, dpi)).max(0)),
            },1,1,0,height);
        }
        geometry
    }
    #[allow(dead_code)]
    pub fn new(width: i32, height: i32, dpi: u32, fence: &Fence, count: usize, scroll: i32, browsing: bool) -> Self {
        Self::with_collapse(width,height,dpi,fence,count,scroll,browsing,fence.collapsed)
    }
    fn with_collapse(width:i32,height:i32,dpi:u32,fence:&Fence,count:usize,scroll:i32,browsing:bool,collapsed:bool)->Self{
        let s = |v: i32| scale(v, dpi);
        let title_h = s(TITLE_H);
        let mut g = Geometry { width, height, list_view:fence.view==FenceView::List, ..Default::default() };
        g.title = Rect::new(0, 0, width, title_h.min(height));
        g.more = Rect::new(width - s(32), s(3), s(28), title_h - s(6));
        g.back = if browsing { Rect::new(s(4), s(3), s(28), title_h - s(6)) } else { Rect::default() };
        g.content = Rect::new(s(4), title_h, (width - s(8)).max(0), (height - title_h - s(4)).max(0));
        let (icon_scale, padding, spacing) = LAYOUT.with(std::cell::Cell::get);
        let icon_dip = (fence.icon_size.pixels() * i32::from(icon_scale) / 100).max(16);
        g.icon_px = s(icon_dip);
        if collapsed || g.content.height <= 0 { g.content.height = 0; return g; }
        let pad = s(i32::from(padding)).min((g.content.width / 2 - 1).max(0));
        let spacing = s(i32::from(spacing));
        let inner_w = (g.content.width - pad * 2).max(1);
        match fence.view {
            FenceView::Icons => {
                let icon = g.icon_px.min((inner_w - s(8)).max(1));
                g.icon_px = icon;
                let min_cell = icon + s(36) + spacing;
                let columns = (inner_w / min_cell).max(1);
                let cell_w = inner_w / columns;
                let label_h = s(34);
                let cell_h = icon + s(10) + label_h + spacing;
                {
                    let x = g.content.x + pad;
                    let y = g.content.y + pad - scroll;
                    let cell = Rect::new(x + s(2), y, cell_w - s(4), cell_h - s(2));
                    let icon_rect = Rect::new(x + (cell_w - icon) / 2, y + s(4), icon, icon);
                    let label = Rect::new(x + s(4), icon_rect.bottom() + s(3), cell_w - s(8), label_h - s(2));
                    g.cells=Cells::new(Cell {cell,icon:icon_rect,label},count,columns as usize,cell_w,cell_h);
                }
                let rows = (count as i32 + columns - 1) / columns;
                g.content_height = rows * cell_h + pad * 2;
            }
            FenceView::List => {
                let icon = s((20 * i32::from(icon_scale) / 100).max(10)).min((inner_w-s(8)).max(1));
                let row_h = (icon + s(6) + spacing).max(s(26));
                g.icon_px=icon;
                {
                    let y = g.content.y + pad - scroll;
                    let cell = Rect::new(g.content.x + pad, y, inner_w, row_h - s(2));
                    let icon_rect = Rect::new(cell.x + s(4), y + (row_h - s(2) - icon) / 2, icon, icon);
                    let label = Rect::new(icon_rect.right() + s(8), y, (cell.right() - icon_rect.right() - s(12)).max(0), row_h - s(2));
                    g.cells=Cells::new(Cell {cell,icon:icon_rect,label},count,1,0,row_h);
                }
                g.content_height = count as i32 * row_h + pad * 2;
            }
        }
        g.max_scroll = (g.content_height - g.content.height).max(0);
        if g.max_scroll > 0 {
            let track = g.content.height - s(8);
            let thumb_h = ((track as i64 * g.content.height as i64 / g.content_height.max(1) as i64) as i32).max(s(24)).min(track);
            let y = g.content.y + s(4) + ((track - thumb_h) as i64 * scroll as i64 / g.max_scroll.max(1) as i64) as i32;
            g.thumb = Rect::new(width - s(9), y, s(4), thumb_h);
        }
        g
    }

    /// Lays out the pill tab strip. A single tab keeps the centred title and
    /// only offers "+" next to the menu button; tabs that do not fit collapse
    /// into a list button while the active tab stays visible.
    pub fn layout_tabs(&mut self, tabs: &[TabMeta], active: usize, dpi: u32) {
        let s = |v: i32| scale(v, dpi);
        let chip_h = s(28).min(self.title.height);
        let y = (self.title.height - chip_h) / 2;
        let button = s(28);
        if self.more.right() <= 0 { return; }
        if tabs.len() < 2 {
            self.add = Rect::new((self.more.x - s(2) - button).max(0), y, button, chip_h);
            return;
        }
        let gap = s(2);
        let left = if self.back.is_empty() { s(6) } else { self.back.right() + s(4) };
        let right = self.more.x - s(4);
        let total: i32 = tabs.iter().map(|t| t.width + gap).sum();
        let mut visible: Vec<usize> = (0..tabs.len()).collect();
        if left + total + button > right {
            let list_w = s(40);
            let room = right - left - button - list_w - gap * 2;
            visible.clear();
            let mut used = 0;
            for (i, tab) in tabs.iter().enumerate() {
                if used + tab.width + gap > room { break; }
                visible.push(i);
                used += tab.width + gap;
            }
            let active = active.min(tabs.len() - 1);
            if !visible.contains(&active) {
                match visible.last_mut() { Some(last) => *last = active, None => visible.push(active) }
                visible.sort_unstable();
            }
            self.hidden_tabs = tabs.len() - visible.len();
        }
        let reserve = button + if self.hidden_tabs > 0 { s(40) + gap } else { 0 };
        let mut x = left;
        for i in visible {
            let width = tabs[i].width.min((right - x - reserve).max(s(40)));
            self.tabs.push((i, Rect::new(x, y, width, chip_h)));
            x += width + gap;
        }
        if self.hidden_tabs > 0 { self.tab_list = Rect::new(x, y, s(40), chip_h); x += s(40) + gap; }
        self.add = Rect::new(x.min(right - button).max(left), y, button, chip_h);
    }

    pub fn hit(&self, x: i32, y: i32, dpi: u32, locked: bool, collapsed: bool) -> FenceHit {
        let edge = scale(EDGE, dpi);
        if !locked {
            let edges = Edges {
                left: x < edge, right: x >= self.width - edge,
                top: y < edge / 2, bottom: !collapsed && y >= self.height - edge,
            };
            if edges.left || edges.right || edges.top || edges.bottom {
                if !(collapsed && (edges.top || edges.bottom) && !(edges.left || edges.right)) { return FenceHit::Edge(edges); }
            }
        }
        if self.title.contains(x, y) {
            if self.more.contains(x, y) { return FenceHit::More; }
            if !self.back.is_empty() && self.back.contains(x, y) { return FenceHit::Back; }
            if let Some((i, _)) = self.tabs.iter().find(|(_, r)| r.contains(x, y)) { return FenceHit::Tab(*i); }
            if !self.tab_list.is_empty() && self.tab_list.contains(x, y) { return FenceHit::TabList; }
            if !self.add_hidden && !self.add.is_empty() && self.add.contains(x, y) { return FenceHit::AddTab; }
            return FenceHit::Title;
        }
        if !self.thumb.is_empty() && x >= self.thumb.x - scale(4, dpi) && self.content.contains(x, y) { return FenceHit::Scrollbar; }
        if self.content.contains(x, y) {
            if let Some(i) = self.cells.rows_between(y,y).find(|&i|self.cells.at(i).cell.contains(x,y)) { return FenceHit::Item(i); }
            return FenceHit::Empty;
        }
        FenceHit::None
    }

    /// Item indices intersecting a rubber-band rectangle.
    pub fn in_rect(&self, a: POINT, b: POINT) -> Vec<usize> {
        let (l, r) = (a.x.min(b.x), a.x.max(b.x));
        let (t, bo) = (a.y.min(b.y), a.y.max(b.y));
        self.cells.rows_between(t,bo).filter(|&i|{let c=self.cells.at(i).cell;c.x<r&&c.right()>l&&c.y<bo&&c.bottom()>t}).collect()
    }

    /// Insertion index for a drop at `(x, y)` (manual ordering).
    pub fn insertion(&self, x: i32, y: i32) -> usize {
        let (mut lo,mut hi)=(0,self.cells.len());
        while lo<hi{
            let mid=lo+(hi-lo)/2;let c=self.cells.at(mid).cell;
            let before=if self.list_view{y<c.y+c.height/2}else{y<c.y||(y<c.bottom()&&x<c.x+c.width/2)};
            if before{hi=mid;}else{lo=mid+1;}
        }
        lo
    }

    /// Columns in icon view (for keyboard navigation).
    pub fn columns(&self) -> usize {
        self.cells.columns.min(self.cells.len()).max(1)
    }
}

/// Runtime state of one fence window.
pub struct FenceWin {
    pub id: u64,
    pub hwnd: HWND,
    pub dpi: u32,
    pub entries: Vec<ShellEntry>,
    pub selection: HashSet<String>,
    pub anchor: Option<usize>,
    pub focus: Option<usize>,
    pub hover: FenceHit,
    pub scroll: i32,
    pub zoom_remainder: i32,
    /// A loose desktop icon has no fence header, frame, background or tabs.
    pub standalone: bool,
    pub interaction: Option<Interaction>,
    pub surface: Option<Surface>,
    pub shadow: Option<super::shadow::Shadow>,
    pub glass: Option<super::glass_layer::Glass>,
    pub notify: Option<ChangeNotify>,
    pub notify_path: Option<std::path::PathBuf>,
    pub drop: Option<aura_windows::ole::DropRegistration>,
    /// Item under a drag (folder target) or `usize::MAX` for the whole fence.
    pub drop_hover: Option<usize>,
    pub rename: Option<(HWND, RenameTarget)>,
    pub message: Option<String>,
    pub notice:Option<(String,std::time::Instant)>,
    pub cut_keys:HashSet<String>,
    pub pending_selection:Option<(Vec<std::path::PathBuf>,bool,std::time::Instant,u64)>,
    pub operation_epoch:u64,
    pub tracking: bool,
    /// A collapsed fence temporarily rolled down under the pointer.
    pub peek: bool,
    /// Explicitly collapsed under the pointer: no peek until it leaves.
    pub peek_blocked: bool,
    /// The fence's tab group (empty or one entry for a plain fence).
    pub tabs: Vec<TabMeta>,
    /// Translucent while dragged onto another fence to merge.
    pub ghost: bool,
    /// Title of a fence being dragged onto this one's title bar.
    pub merge_hover: Option<String>,
    /// Tab under a file drag.
    pub drop_tab: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RenameTarget { Item(String), Title }

impl FenceWin {
    pub fn advance_operation_epoch(&mut self){
        static NEXT:std::sync::atomic::AtomicU64=std::sync::atomic::AtomicU64::new(1);
        self.operation_epoch=NEXT.fetch_add(1,std::sync::atomic::Ordering::Relaxed);self.pending_selection=None;
    }
    pub fn new(id: u64) -> Self {
        let mut value=Self { id, hwnd: HWND::default(), dpi: 96, entries: Vec::new(), selection: HashSet::new(), anchor: None, focus: None,
            hover: FenceHit::None, scroll: 0, zoom_remainder: 0, standalone: false, interaction: None, surface: None, shadow: None, glass: None, notify: None, notify_path: None, drop: None,
            drop_hover: None, rename: None, message: None,notice:None,cut_keys:HashSet::new(),pending_selection:None,operation_epoch:0, tracking: false, peek: false, peek_blocked: false,
            tabs: Vec::new(), ghost: false, merge_hover: None, drop_tab: None };
        value.advance_operation_epoch();value
    }

    /// More than one tab: the title bar shows the tab strip.
    pub fn tabbed(&self) -> bool { self.tabs.len() > 1 }
    pub fn active_index(&self) -> usize { self.tabs.iter().position(|t| t.id == self.id).unwrap_or(0) }

    pub fn window_rect(&self) -> RECT {
        let mut r = RECT::default();
        let _ = unsafe { GetWindowRect(self.hwnd, &mut r) };
        r
    }

    pub fn geometry(&self, fence: &Fence) -> Geometry {
        let r = self.window_rect();
        if self.standalone { return Geometry::desktop_item(r.right-r.left, r.bottom-r.top, self.dpi, fence.icon_size.pixels(), self.entries.len()); }
        let mut g=Geometry::with_collapse(r.right-r.left,r.bottom-r.top,self.dpi,fence,self.entries.len(),self.scroll,fence.browse.is_some(),self.collapsed(fence));
        g.layout_tabs(&self.tabs, self.active_index(), self.dpi);
        g.add_hidden = !self.title_hovered() || (self.peek && !self.tabbed());
        g
    }

    /// Pointer on the title bar or one of its buttons. A fence rolled down by
    /// hovering shows no "+" until it is a tab group: adding tabs stays in the
    /// fence menu and the strip is not cluttered on every roll-down.
    fn title_hovered(&self) -> bool {
        matches!(self.hover, FenceHit::Title | FenceHit::Tab(_) | FenceHit::AddTab | FenceHit::TabList | FenceHit::More | FenceHit::Back)
    }

    /// Collapsed as displayed right now (a peeking fence behaves as expanded).
    pub fn collapsed(&self, fence: &Fence) -> bool { fence.collapsed && !self.peek }

    pub fn clamp_scroll(&mut self, fence: &Fence) {
        let g = self.geometry(fence);
        self.scroll = self.scroll.clamp(0, g.max_scroll);
    }

    pub fn selected_entries(&self) -> Vec<&ShellEntry> {
        self.entries.iter().filter(|e| self.selection.contains(&e.key)).collect()
    }

    pub fn change_selection(&mut self, change: SelectionChange) {
        self.selection = changed_selection(self.entries.iter().map(|entry| entry.key.as_str()), &self.selection, change);
        if !self.focus.and_then(|index| self.entries.get(index)).is_some_and(|entry| self.selection.contains(&entry.key)) {
            self.focus = self.entries.iter().position(|entry| self.selection.contains(&entry.key));
        }
        self.anchor = self.focus;
    }

    /// Paints and presents the fence. `icon` resolves item bitmaps.
    pub fn render(&mut self, gfx: &Gfx, fence: &Fence, palette: &FencePalette, show_counts: bool, mut icon: impl FnMut(&ShellEntry, i32) -> Option<ID2D1Bitmap>) -> bool {
        if self.hwnd.0.is_null() { return false; }
        let rect = self.window_rect();
        let (w, h) = (rect.right - rect.left, rect.bottom - rect.top);
        if w <= 0 || h <= 0 { return false; }
        let g = self.geometry(fence);
        let visible:Vec<_>=g.cells.visible(g.content).map(|(index,cell)|{
            (index,cell,icon(&self.entries[index],g.icon_px))
        }).collect();
        if Surface::ensure(&mut self.surface, w, h).is_none() { return false; }
        let Some(surface) = self.surface.as_ref() else { return false };
        let dpi = self.dpi;
        let sf = |v: f32| v * dpi as f32 / 96.0;
        let col = |c: aura_ui::theme::Color| Color::rgba8(c.r, c.g, c.b, c.a);
        let drawn = gfx.draw(surface, |cv: &Canvas| {
            let outer = RectF::new(0.5, 0.5, w as f32 - 1.0, h as f32 - 1.0);
            let radius = sf(f32::from(CORNER_RADIUS.with(std::cell::Cell::get))).min(w.min(h) as f32 / 2.0);
            let drop_all = self.drop_hover == Some(usize::MAX);
            let hovered = !matches!(self.hover, FenceHit::None);
            let high_contrast = aura_windows::theme::high_contrast();
            if !self.standalone {
            cv.round(outer, radius, col(palette.background));
            // Keep the selected surface colour and opacity uniform across the
            // header; a quiet divider gives structure without another opaque
            // layer. High contrast retains the native raised-title colour.
            let title = RectF::new(0.0, 0.0, w as f32, g.title.height as f32);
            // Keep the count in its existing hit-test area; tabs and high
            // contrast retain their original presentation.
            let count_badge = if show_counts && !hovered && !self.tabbed() && !high_contrast && self.merge_hover.is_none() {
                super::header_style::count_badge(w as f32, title.h, dpi as f32 / 96.0)
            } else { None };
            if high_contrast {
                cv.push_clip(title);
                cv.round(outer, radius, col(palette.title));
                cv.pop_clip();
            }
            if g.content.height > 0 {
                let inset = sf(12.0).min((w as f32 - 2.0).max(0.0) / 2.0);
                let line = RectF::new(inset, (title.h - sf(1.0)).max(0.0),
                    (w as f32 - 2.0 * inset).max(0.0), sf(1.0).max(1.0));
                let color = if high_contrast { col(palette.border) } else { col(palette.border).with_alpha(0.6) };
                cv.fill(line, color);
            }
            let renaming_title = matches!(self.rename, Some((_, RenameTarget::Title)));
            if self.merge_hover.is_some() {
                cv.push_clip(title);
                cv.round(outer, radius, col(palette.selected).with_alpha(0.6));
                cv.pop_clip();
            }
            if self.tabbed() {
                let dragged = match &self.interaction { Some(Interaction::TabDrag { tab, .. }) => Some(*tab), _ => None };
                for &(i, r) in &g.tabs {
                    let tab = &self.tabs[i];
                    let chip = rf(r);
                    let active = tab.id == self.id;
                    let dropping = self.drop_tab == Some(i);
                    if dropping {
                        cv.round(chip, sf(6.0), col(palette.selected));
                        cv.stroke_round(chip, sf(6.0), col(palette.accent), sf(1.5));
                    } else if active {
                        cv.round(chip, sf(6.0), col(palette.chip));
                    } else if self.hover == FenceHit::Tab(i) {
                        cv.round(chip, sf(6.0), col(palette.hover));
                    }
                    let mut color = if active || dropping { col(palette.text) } else { col(palette.text_secondary) };
                    if dragged == Some(tab.id) { color = color.with_alpha(0.45); }
                    let x = chip.x + sf(10.0);
                    if !(active && renaming_title) {
                        let style = TextStyle::ui(sf(13.0)).weight(if active { 600 } else { 400 });
                        let lock = if tab.locked { sf(16.0) } else { 0.0 };
                        let right = chip.right() - sf(10.0) - lock;
                        cv.text(&tab.label, RectF::new(x, chip.y, (right - x).max(0.0), chip.h), &style, color);
                        if tab.locked { cv.glyph(glyph::LOCK, RectF::new(right + sf(2.0), chip.y, sf(14.0), chip.h), sf(10.0), color); }
                    }
                    if active && !dropping {
                        // Windows 11 selector-bar indicator under the selected tab.
                        let bar = sf(16.0).min(chip.w - sf(12.0)).max(0.0);
                        cv.round(RectF::new(chip.x + (chip.w - bar) / 2.0, chip.bottom() - sf(3.0), bar, sf(3.0)), sf(1.5), col(palette.accent));
                    }
                }
                if !g.tab_list.is_empty() {
                    let list = rf(g.tab_list);
                    if self.hover == FenceHit::TabList { cv.round(list, sf(6.0), col(palette.hover)); }
                    cv.glyph(glyph::CHEVRON_DOWN_SMALL, RectF::new(list.x + sf(6.0), list.y, sf(12.0), list.h), sf(10.0), col(palette.text_secondary));
                    cv.text(&g.hidden_tabs.to_string(), RectF::new(list.x + sf(20.0), list.y, list.w - sf(22.0), list.h),
                        &TextStyle::ui(sf(12.0)), col(palette.text_secondary));
                }
            } else if !renaming_title {
                let title_style = TextStyle::ui(sf(13.0)).weight(600).align(Align::Center);
                let side = super::header_style::title_side(dpi as f32 / 96.0, hovered, count_badge.is_some(), fence.locked);
                let lock = if fence.locked { sf(16.0) } else { 0.0 };
                let room = (w as f32 - side * 2.0 - lock).max(0.0);
                let area = RectF::new(side + lock / 2.0, 0.0, room, title.h);
                cv.text(&fence.title, area, &title_style, col(palette.text));
                if fence.locked {
                    // Fluent lock glyph after the centred title (not a color emoji).
                    let (text_w, _) = cv.gfx().measure(&fence.title, &title_style, room);
                    let x = area.x + (room + text_w.min(room)) / 2.0 + sf(4.0);
                    cv.glyph(glyph::LOCK, RectF::new(x, 0.0, sf(12.0), title.h), sf(10.0), col(palette.text_secondary));
                }
            }
            if !g.add_hidden && !g.add.is_empty() && self.merge_hover.is_none() {
                let add = rf(g.add);
                if self.hover == FenceHit::AddTab { cv.round(add, sf(6.0), col(palette.hover)); }
                cv.glyph(glyph::ADD, add, sf(11.0), col(palette.text_secondary));
            }
            if let Some(incoming) = &self.merge_hover {
                // Where the dragged fence will land as a tab.
                let width = sf(96.0).min((w as f32 - sf(80.0)).max(sf(40.0)));
                let x = if self.tabbed() { g.add.x as f32 } else { g.more.x as f32 - sf(4.0) - width };
                let chip = RectF::new(x.min(w as f32 - sf(36.0) - width).max(sf(6.0)), (title.h - sf(28.0)) / 2.0, width, sf(28.0));
                cv.stroke_round(chip, sf(6.0), col(palette.accent), sf(1.5));
                cv.text(incoming, chip.inset(sf(10.0), 0.0), &TextStyle::ui(sf(13.0)).weight(600), col(palette.accent));
            }
            let small = TextStyle::ui(sf(11.0)).align(Align::End);
            if hovered && !g.more.is_empty() {
                let more = rf(g.more);
                if self.hover == FenceHit::More { cv.round(more, sf(4.0), col(palette.hover)); }
                cv.glyph(glyph::MORE, more, sf(13.0), col(palette.text));
            } else if show_counts {
                if let Some(b) = count_badge {
                    cv.round(RectF::new(b.x, b.y, b.width, b.height), sf(8.0), col(palette.hover));
                }
                let count = self.entries.len().to_string();
                cv.text(&count, RectF::new(w as f32 - sf(40.0), 0.0, sf(30.0), title.h), &small, col(palette.text_secondary));
            }
            if !g.back.is_empty() {
                let back = rf(g.back);
                if self.hover == FenceHit::Back { cv.round(back, sf(4.0), col(palette.hover)); }
                cv.glyph("\u{E72B}", back, sf(12.0), col(palette.text));
            }
            }
            if g.content.height > 0 {
                let content = rf(g.content);
                cv.push_clip(content);
                if self.entries.is_empty() && !self.standalone {
                    let hint = self.message.clone().unwrap_or_else(|| if fence.is_desktop() { aura_core::i18n::text("将桌面图标拖到这里").into() } else { aura_core::i18n::text("此文件夹为空").into() });
                    let layout = if self.message.is_none() {
                        super::empty_style::layout(content.w, content.h, dpi as f32 / 96.0)
                    } else { None };
                    if let Some(layout) = layout {
                        let tile = layout.icon_tile;
                        let tile = RectF::new(content.x + tile.x, content.y + tile.y, tile.w, tile.h);
                        cv.round(tile, sf(10.0), col(palette.hover));
                        if high_contrast { cv.stroke_round(tile, sf(10.0), col(palette.border), sf(1.0).max(1.0)); }
                        cv.glyph(if fence.is_desktop() { glyph::TILES_VIEW } else { glyph::FOLDER }, tile, sf(17.0), col(palette.text_secondary));
                        let m = layout.message;
                        cv.text(&hint, RectF::new(content.x + m.x, content.y + m.y, m.w, m.h),
                            &TextStyle::ui(sf(12.0)).align(Align::Center), col(palette.text_secondary));
                    } else {
                        cv.text(&hint, content, &TextStyle::ui(sf(12.0)).align(Align::Center), col(palette.text_secondary));
                    }
                }
                let label_style = if fence.view == FenceView::List { TextStyle::ui(sf(12.0)) } else { TextStyle::ui(sf(12.0)).align(Align::Center).top().wrapped() };
                for (i,cell,bitmap) in &visible {
                    let i=*i;
                    let entry = &self.entries[i];
                    let selected = self.selection.contains(&entry.key);
                    let r = rf(cell.cell);
                    // Nonzero alpha only over the icon's own cell. The rest of
                    // the desktop remains native and receives clicks normally.
                    if self.standalone { cv.fill(r, Color::rgba8(0, 0, 0, 1)); }
                    let item_radius = sf(if self.standalone { 4.0 } else { f32::from(aura_core::desktop_style::ITEM_RADIUS_DIP) })
                        .min(r.w.min(r.h) / 2.0).max(0.0);
                    let selection_stroke = if self.standalone { 1.0 } else { sf(1.0).max(1.0) };
                    if self.drop_hover == Some(i) {
                        cv.round(r, item_radius, col(palette.selected));
                        cv.stroke_round(r, item_radius, col(palette.accent), sf(1.5));
                    } else if selected {
                        cv.round(r, item_radius, col(palette.selected));
                        cv.stroke_round(r, item_radius, col(palette.selected_border), selection_stroke);
                    } else if self.hover == FenceHit::Item(i) {
                        cv.round(r, item_radius, col(palette.hover));
                    }
                    if self.focus == Some(i) && selected {
                        if self.standalone {
                            // Preserve the released desktop icon presentation.
                            cv.stroke_round(r, item_radius, col(palette.selected_border), selection_stroke);
                        } else if let Some(ring) = super::selection_style::focus_ring(r.w, r.h, item_radius, dpi as f32 / 96.0) {
                            let color = if high_contrast { col(palette.text) } else { col(palette.text).with_alpha(0.7) };
                            cv.stroke_round(r.inset(ring.inset, ring.inset), ring.radius, color, ring.width);
                        }
                    }
                    let icon_rect = rf(cell.icon);
                    let opacity = if entry.ghosted || self.cut_keys.contains(&entry.key) { 0.5 } else { 1.0 };
                    let size = icon_rect.w.min(icon_rect.h);
                    let x = icon_rect.x + (icon_rect.w-size)/2.0;
                    let y = icon_rect.y + (icon_rect.h-size)/2.0;
                    let shape=aura_core::icon_shape::current();
                    let content_rect = if shape==aura_core::icon_shape::IconShape::Original {icon_rect} else {RectF::new(x,y,size,size)};
                    match bitmap {
                        Some(bitmap) => {
                            let (bw, bh) = bitmap_size(bitmap);
                            cv.image(bitmap, fit(content_rect, bw, bh), opacity);
                        }
                        None => {
                            if let Some(p)=aura_core::icon_shape::plate(shape,x,y,size) {
                                // Placeholder remains legible while the real icon loads.
                                let bg=if high_contrast {col(palette.title)}else if ACRYLIC.with(|v|v.get().1){Color::rgba8(48,56,56,255)}else{Color::rgba8(246,248,250,255)};
                                cv.round(content_rect,p.radius,Color{a:opacity,..bg});
                            }
                            cv.glyph(if entry.is_container() { glyph::FOLDER } else { "\u{E8A5}" }, content_rect, content_rect.h * 0.7, col(palette.text_secondary).with_alpha(opacity));
                        },
                    }
                    if entry.is_link && fence.view == FenceView::Icons {
                        // Shortcut overlay arrow, like the desktop.
                        let a = RectF::new(icon_rect.x, icon_rect.bottom() - sf(14.0), sf(14.0), sf(14.0));
                        cv.round(a, sf(2.0), Color::rgba8(0xFF, 0xFF, 0xFF, 0xF0).with_alpha(opacity));
                        cv.glyph("\u{E8A7}", a, sf(9.0), Color::rgba8(0x00, 0x5F, 0xB8, 0xFF).with_alpha(opacity));
                    }
                    if let Some((_, RenameTarget::Item(key))) = &self.rename { if *key == entry.key { continue; } }
                    let label = rf(cell.label);
                    let shadow = col(palette.text_shadow);
                    if shadow.a > 0.0 && !selected {
                        cv.text(&entry.name, RectF::new(label.x + 1.0, label.y + 1.0, label.w, label.h), &label_style, shadow);
                    }
                    cv.text(&entry.name, label, &label_style, col(palette.text));
                }
                if let Some(Interaction::Rubber { start, current, .. }) = &self.interaction {
                    let start = POINT { x: start.x, y: start.y - self.scroll };
                    let band = RectF::new(start.x.min(current.x) as f32, start.y.min(current.y) as f32,
                        (start.x - current.x).abs() as f32, (start.y - current.y).abs() as f32);
                    cv.fill(band, col(palette.selected));
                    cv.stroke_round(band, 0.0, col(palette.selected_border), 1.0);
                }
                if !self.standalone{if let Some((text,until))=&self.notice{if std::time::Instant::now()<*until{
                    let height=sf(28.0).min(content.h);let area=RectF::new(content.x+sf(6.0),content.bottom()-height-sf(4.0),(content.w-sf(12.0)).max(0.0),height);
                    cv.round(area,sf(5.0),col(palette.title).with_alpha(0.96));
                    cv.text(text,RectF::new(area.x+sf(8.0),area.y,(area.w-sf(16.0)).max(0.0),area.h),&TextStyle::ui(sf(11.0)),col(palette.text));
                }}}
                cv.pop_clip();
                if !g.thumb.is_empty() {
                    let dragging = matches!(self.interaction, Some(Interaction::Thumb { .. }));
                    let appearance = super::scroll_style::appearance(hovered, dragging, high_contrast);
                    if appearance.show_track {
                        if let Some(height) = super::scroll_style::track_height(content.h, dpi as f32 / 96.0) {
                            let track = RectF::new(g.thumb.x as f32, content.y + sf(4.0), g.thumb.width as f32, height);
                            cv.round(track, sf(2.0), col(palette.hover));
                        }
                    }
                    let ink = if high_contrast { col(palette.text) } else { col(palette.text_secondary) };
                    cv.round(rf(g.thumb), sf(2.0), ink.with_alpha(appearance.thumb_opacity));
                }
            }
            let highlight = drop_all || self.merge_hover.is_some();
            let mut border = if highlight { col(palette.accent) } else { col(palette.border) };
            if !highlight && !aura_windows::theme::high_contrast() { border.a = (border.a * f32::from(EDGE_HIGHLIGHT.with(std::cell::Cell::get)) / 55.0).clamp(0.0, 1.0); }
            if !self.standalone { cv.stroke_round(outer, radius, border, if highlight { sf(2.0) } else { 1.0 }); }
        });
        if drawn.is_err() { return false; }
        if !self.standalone && !surface.bits.is_null() {
            if let Some(len) = (w as usize).checked_mul(h as usize).and_then(|n| n.checked_mul(4)) {
                // D2D EndDraw has completed and this Surface exclusively owns the
                // top-down, 32-bit DIB. Keep colour premultiplied while clipping.
                let pixels = unsafe { std::slice::from_raw_parts_mut(surface.bits, len) };
                super::rounded_mask::apply_bgra(pixels, w as usize, h as usize,
                    sf(f32::from(CORNER_RADIUS.with(std::cell::Cell::get))));
            }
        }
        let screen = unsafe { GetDC(None) };
        let alpha = if self.ghost { 150 } else { 255 };
        let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: alpha, AlphaFormat: AC_SRC_ALPHA as u8 };
        let position = POINT { x: rect.left, y: rect.top };
        let size = SIZE { cx: w, cy: h };
        let origin = POINT::default();
        let shown = unsafe { UpdateLayeredWindow(self.hwnd, Some(screen), Some(&position), Some(&size), Some(surface.dc), Some(&origin),
            Default::default(), Some(&blend), ULW_ALPHA) };
        unsafe { ReleaseDC(None, screen); }
        shown.is_ok()
    }
}

fn rf(r: Rect) -> RectF { RectF::new(r.x as f32, r.y as f32, r.width as f32, r.height as f32) }

fn bitmap_size(bitmap: &ID2D1Bitmap) -> (f32, f32) {
    let size = unsafe { bitmap.GetPixelSize() };
    (size.width as f32, size.height as f32)
}

/// Fits a bitmap into `rect` keeping its aspect ratio (thumbnails are not square).
fn fit(rect: RectF, w: f32, h: f32) -> RectF {
    if w <= 0.0 || h <= 0.0 { return rect; }
    let scale = (rect.w / w).min(rect.h / h).min(4.0);
    let (fw, fh) = (w * scale, h * scale);
    RectF::new(rect.x + (rect.w - fw) / 2.0, rect.y + (rect.h - fh), fw, fh)
}

#[cfg(test)]
mod tests {
    use super::*;
    use aura_fences_model::desktop::{FenceSource, Placement};

    fn fence() -> Fence { Fence::new(1, "t", FenceSource::Desktop, Placement::default()) }

    #[test]
    fn inverse_selection_uses_the_complete_original_set() {
        let old = HashSet::from(["a".to_string(), "gone".to_string()]);
        let inverse = changed_selection(["a", "b", "c"], &old, SelectionChange::Invert);
        assert_eq!(inverse, HashSet::from(["b".to_string(), "c".to_string()]));
        assert_eq!(changed_selection(["a", "b", "c"], &inverse, SelectionChange::Invert), HashSet::from(["a".to_string()]));
        assert!(changed_selection(["a", "b"], &old, SelectionChange::Clear).is_empty());
        assert_eq!(changed_selection(["a", "b"], &old, SelectionChange::All), HashSet::from(["a".to_string(), "b".to_string()]));
    }

    #[test]
    fn a_million_fence_entries_allocate_only_visible_bitmap_slots(){
        for view in [FenceView::Icons,FenceView::List]{
            let mut f=fence();f.view=view;
            let large=Geometry::new(340,250,96,&f,1_000_000,117_000,false);
            assert_eq!(large.cells.len(),1_000_000);
            let visible:Vec<_>=large.cells.visible(large.content).collect();
            assert!(!visible.is_empty()&&visible.len()<100);
            let first=visible.first().unwrap().0;
            assert!(first>0);
            assert!(large.cells.at(first-1).cell.bottom()<large.content.y);
            let last=visible.last().unwrap().0;
            assert!(large.cells.at(last+1).cell.y>large.content.bottom());
            for (i,cell) in visible{
                assert!(cell.cell.bottom()>=large.content.y&&cell.cell.y<=large.content.bottom());
                assert_eq!(cell.cell,large.cells.at(i).cell);
            }
            println!("layout {:?}: entries={}, fixed_grid_bytes={}, former_cell_bytes={}, visible_slots={}",view,large.cells.len(),std::mem::size_of::<Cells>(),large.cells.len()*std::mem::size_of::<Cell>(),large.cells.visible(large.content).count());
        }
    }

    #[test]
    fn appearance_layout_changes_size_padding_and_spacing_at_different_dpis() {
        struct Restore; impl Drop for Restore {fn drop(&mut self){set_layout(100,6,0);}}
        let _restore=Restore;
        for dpi in [96,144,192] {
            set_layout(100,6,0);
            let base=Geometry::new(scale(340,dpi),scale(360,dpi),dpi,&fence(),12,0,false);
            set_layout(150,14,12);
            let changed=Geometry::new(scale(340,dpi),scale(360,dpi),dpi,&fence(),12,0,false);
            assert!(changed.icon_px>base.icon_px);
            assert!(changed.cells.at(0).cell.x>base.cells.at(0).cell.x);
            assert!(changed.cells.at(0).cell.height>base.cells.at(0).cell.height);
            assert!(changed.columns()<=base.columns());
            for cell in changed.cells.iter() {assert!(cell.icon.x>=changed.content.x && cell.icon.right()<=changed.content.right());}
        }
    }

    #[test]
    fn icon_grid_wraps_and_scrolls() {
        let g = Geometry::new(340, 250, 96, &fence(), 30, 0, false);
        assert_eq!(g.cells.len(), 30);
        assert!(g.columns() >= 3);
        assert!(g.max_scroll > 0);
        assert!(g.cells.iter().all(|c| c.cell.x >= g.content.x && c.cell.right() <= g.content.right()));
        let scrolled = Geometry::new(340, 250, 96, &fence(), 30, 40, false);
        assert_eq!(scrolled.cells.at(0).cell.y, g.cells.at(0).cell.y - 40);
    }

    #[test]
    fn released_item_geometry_has_no_fence_chrome_at_multiple_dpi() {
        for dpi in [96,144,192] {
            let geometry=Geometry::desktop_item(scale(96,dpi),scale(104,dpi),dpi,48,1);
            assert!(geometry.title.is_empty()&&geometry.more.is_empty()&&geometry.add.is_empty());
            assert!(geometry.tabs.is_empty()&&geometry.thumb.is_empty());
            assert_eq!(geometry.cells.len(),1);
            let cell=geometry.cells.at(0);
            assert!(cell.icon.bottom()<=cell.label.y&&cell.label.bottom()<=geometry.height);
            assert_eq!(geometry.hit(cell.icon.x+1,cell.icon.y+1,dpi,true,false),FenceHit::Item(0));
        }
        assert!(Geometry::desktop_item(96,104,96,48,0).cells.is_empty());
    }

    #[test]
    fn hit_testing_prefers_edges_then_title_then_items() {
        let g = Geometry::new(300, 200, 96, &fence(), 3, 0, false);
        assert!(matches!(g.hit(1, 100, 96, false, false), FenceHit::Edge(Edges { left: true, .. })));
        assert_eq!(g.hit(1, 100, 96, true, false), FenceHit::None);
        assert_eq!(g.hit(150, 10, 96, false, false), FenceHit::Title);
        let c = g.cells.at(1).cell;
        assert_eq!(g.hit(c.x + 3, c.y + 3, 96, false, false), FenceHit::Item(1));
        assert_eq!(g.hit(150, 190, 96, true, false), FenceHit::Empty);
    }

    #[test]
    fn collapsed_fence_has_no_content_or_vertical_resize() {
        let mut f = fence();
        f.collapsed = true;
        let g = Geometry::new(300, TITLE_H, 96, &f, 10, 0, false);
        assert!(g.cells.is_empty());
        assert_eq!(g.hit(150, TITLE_H - 1, 96, false, true), FenceHit::Title);
    }

    fn tabs(widths: &[i32]) -> Vec<TabMeta> {
        widths.iter().enumerate().map(|(i, w)| TabMeta { id: i as u64 + 1, label: format!("t{i}"), width: *w, locked: false }).collect()
    }

    #[test]
    fn single_tab_keeps_the_title_and_offers_add_beside_the_menu() {
        let mut g = Geometry::new(300, 200, 96, &fence(), 0, 0, false);
        g.layout_tabs(&tabs(&[60]), 0, 96);
        assert!(g.tabs.is_empty() && g.tab_list.is_empty());
        assert!(g.add.right() <= g.more.x);
        assert_eq!(g.hit(g.add.x + 2, g.add.y + 2, 96, false, false), FenceHit::AddTab);
        assert_eq!(g.hit(100, 20, 96, false, false), FenceHit::Title, "the centred title still moves the fence");
    }

    #[test]
    fn tabs_fit_in_order_with_add_after_them() {
        let mut g = Geometry::new(400, 200, 96, &fence(), 0, 0, false);
        g.layout_tabs(&tabs(&[60, 70, 80]), 1, 96);
        assert_eq!(g.tabs.iter().map(|(i, _)| *i).collect::<Vec<_>>(), vec![0, 1, 2]);
        assert!(g.tabs.windows(2).all(|p| p[0].1.right() < p[1].1.x));
        assert!(g.tabs.last().unwrap().1.right() < g.add.x && g.add.right() <= g.more.x);
        let (_, second) = g.tabs[1];
        assert_eq!(g.hit(second.x + 3, second.y + 3, 96, false, false), FenceHit::Tab(1));
        assert_eq!(g.hit(g.add.right() + 4, 20, 96, false, false), FenceHit::Title, "space after the tabs moves the fence");
        g.add_hidden = true;
        assert_eq!(g.hit(g.add.x + 2, g.add.y + 2, 96, false, false), FenceHit::Title, "a hidden + is not clickable");
    }

    #[test]
    fn overflowing_tabs_keep_the_active_tab_and_a_list_button() {
        for dpi in [96, 144] {
            let width = scale(260, dpi);
            let mut g = Geometry::new(width, scale(200, dpi), dpi, &fence(), 0, 0, false);
            let metas = tabs(&[scale(70, dpi); 8]);
            g.layout_tabs(&metas, 6, dpi);
            assert!(g.hidden_tabs > 0 && !g.tab_list.is_empty());
            assert_eq!(g.tabs.len() + g.hidden_tabs, 8);
            assert!(g.tabs.iter().any(|(i, _)| *i == 6));
            let mut rects: Vec<Rect> = g.tabs.iter().map(|(_, r)| *r).collect();
            rects.extend([g.tab_list, g.add]);
            for (n, a) in rects.iter().enumerate() {
                assert!(a.x >= 0 && a.right() <= g.more.x, "{a:?} at {dpi} DPI");
                for b in &rects[n + 1..] { assert!(a.right() <= b.x || b.right() <= a.x, "{a:?} overlaps {b:?}"); }
            }
            assert_eq!(g.hit(g.tab_list.x + 2, g.tab_list.y + 2, dpi, false, false), FenceHit::TabList);
        }
        // Even the narrowest fence shows the active tab.
        let mut g = Geometry::new(160, 200, 96, &fence(), 0, 0, false);
        g.layout_tabs(&tabs(&[90, 90, 90]), 2, 96);
        assert_eq!(g.tabs.iter().map(|(i, _)| *i).collect::<Vec<_>>(), vec![2]);
    }

    #[test]
    fn insertion_index_follows_reading_order() {
        let g = Geometry::new(340, 400, 96, &fence(), 6, 0, false);
        let c = g.cells.at(1).cell;
        assert_eq!(g.insertion(c.x + 2, c.y + 5), 1);
        assert_eq!(g.insertion(c.right() - 2, c.y + 5), 2);
        assert_eq!(g.insertion(5, 399), 6);
    }
    #[test]fn list_insertion_depends_on_vertical_half_not_pointer_column(){
        for dpi in [96,144,192]{
            let mut model=fence();model.view=FenceView::List;
            let g=Geometry::new(scale(340,dpi),scale(400,dpi),dpi,&model,6,scale(20,dpi),false);
            assert_eq!(g.icon_px,scale(20,dpi));
            let row=g.cells.at(2).cell;
            for x in [row.x+1,row.x+row.width/2,row.right()-1]{
                assert_eq!(g.insertion(x,row.y+1),2);assert_eq!(g.insertion(x,row.bottom()-1),3);
            }
        }
    }

    #[test]
    fn thumbnails_keep_aspect_ratio() {
        let r = fit(RectF::new(0.0, 0.0, 48.0, 48.0), 96.0, 48.0);
        assert_eq!((r.w, r.h), (48.0, 24.0));
        assert_eq!(r.bottom(), 48.0);
    }
}

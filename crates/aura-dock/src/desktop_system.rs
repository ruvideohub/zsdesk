//! The desktop load card: processor, memory and disk, as three quiet meters on one glass
//! card — the second desktop widget, next to the clock.
//!
//! It is built exactly like the clock card (`desktop_clock.rs`): a window of its own process
//! (`widgets.exe --component system`), never topmost, never taking the keyboard focus, sitting
//! above the wallpaper and below application windows. It is its own settings dialog too:
//! right-click asks the panel for the card's menu, dragging moves it, and the panel — the one
//! writer of the settings — saves the spot and restarts this process.
//!
//! The numbers come from the system, not from a service — `laminar_sys::stats` already samples
//! them for the panel's own monitor widget (processor deltas, memory, the system drive), so
//! the card and the widget can never disagree about what the machine is doing. The first
//! reading has no delta behind it, so it is drawn as «…» rather than as a made-up zero.

use windows::core::{w, Interface, Result};
use windows::UI::Composition::*;
use windows::UI::Composition::Desktop::DesktopWindowTarget;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_EXCLUDED_FROM_PEEK, DWMWA_USE_HOSTBACKDROPBRUSH};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::WinRT::Composition::ICompositorDesktopInterop;
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetCursorPos, GetWindowLongPtrW, GetWindowRect,
    RegisterClassW, SetWindowLongPtrW, SetWindowPos, ShowWindow, GWLP_USERDATA, SWP_NOACTIVATE,
    SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, SW_SHOWNOACTIVATE, WM_CONTEXTMENU, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSEMOVE, WM_RBUTTONUP, WM_COPYDATA, WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_POPUP,
};

use crate::config::ClockCorner;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind { System, Network, Battery, Calendar, Weather, Radio, Power }

impl Kind {
    fn id(self) -> &'static str {
        match self { Self::System => "system", Self::Network => "network", Self::Battery => "battery", Self::Calendar => "calendar", Self::Weather => "weather", Self::Radio => "radio", Self::Power => "power" }
    }
    fn title(self) -> &'static str {
        match self { Self::System => "Система", Self::Network => "Сеть", Self::Battery => "Батарея", Self::Calendar => if crate::strings::russian() { "Календарь" } else { "Calendar" }, Self::Weather => if crate::strings::russian() { "Погода" } else { "Weather" }, Self::Radio => if crate::strings::russian() { "Радио" } else { "Radio" }, Self::Power => if crate::strings::russian() { "Питание" } else { "Power" } }
    }
    fn menu_message(self) -> u32 {
        match self { Self::System => crate::dock::WM_APP_SYSTEM_MENU, Self::Network => crate::dock::WM_APP_NETWORK_MENU, Self::Battery => crate::dock::WM_APP_BATTERY_MENU, Self::Calendar => crate::dock::WM_APP_CALENDAR_MENU, Self::Weather => crate::dock::WM_APP_WEATHER_MENU, Self::Radio => crate::dock::WM_APP_RADIO_MENU, Self::Power => crate::dock::WM_APP_POWER_MENU }
    }
    fn moved_message(self) -> u32 {
        match self { Self::System => crate::dock::WM_APP_SYSTEM_MOVED, Self::Network => crate::dock::WM_APP_NETWORK_MOVED, Self::Battery => crate::dock::WM_APP_BATTERY_MOVED, Self::Calendar => crate::dock::WM_APP_CALENDAR_MOVED, Self::Weather => crate::dock::WM_APP_WEATHER_MOVED, Self::Radio => crate::dock::WM_APP_RADIO_MOVED, Self::Power => crate::dock::WM_APP_POWER_MOVED }
    }
}

use crate::gfx::Gfx;
use crate::ui::theme;

/// The card at its normal size, in device-independent pixels.
const CARD_W: f32 = 268.0;
const CARD_H: f32 = 168.0;
const CALENDAR_H: f32 = 240.0;
/// Distance from the corner of the screen.
const MARGIN: f32 = 24.0;
/// Where the three rows sit, and how tall a meter bar is.
const ROWS: [f32; 3] = [62.0, 94.0, 126.0];
const BAR_H: f32 = 5.0;
const NETWORK_TILE_X: [f32; 2] = [18.0, 137.0];
const NETWORK_TILE_W: f32 = 113.0;
const NETWORK_TILE_Y: f32 = 62.0;
const NETWORK_TILE_H: f32 = 84.0;
/// The same quiet inset language also applies when no battery data exists.
const BATTERY_EMPTY_X: f32 = 18.0;
const BATTERY_EMPTY_Y: f32 = 62.0;
const BATTERY_EMPTY_W: f32 = 232.0;
const BATTERY_EMPTY_H: f32 = 64.0;

const POWER_CONFIRM_TIMER: usize = 2;

const CLASS: windows::core::PCWSTR = w!("AuraExplorerDesktopSystem");

/// What the card looks like: everything the card's own menu changes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Prefs {
    pub corner: ClockCorner,
    /// 0.75–1.5 multiplier on the whole card.
    pub scale: f32,
    /// Where the card was left, in physical px; `None` means its corner.
    pub pos: Option<(i32, i32)>,
    /// Dragging does nothing while this is on.
    pub locked: bool,
}

impl Prefs {
    pub fn from_config(cfg: &crate::config::Config) -> Self {
        Self {
            corner: cfg.system_corner,
            scale: cfg.system_scale,
            pos: cfg.system_pos.map(|[x, y]| (x, y)),
            locked: cfg.system_locked,
        }
    }

    pub fn for_kind(cfg: &crate::config::Config, kind: Kind) -> Self {
        match kind {
            Kind::System => Self::from_config(cfg),
            Kind::Network => Self { corner: ClockCorner::TopLeft, scale: 1.0, pos: cfg.network_pos.map(|[x,y]| (x,y)), locked: cfg.network_locked },
            Kind::Battery => Self { corner: ClockCorner::BottomLeft, scale: 1.0, pos: cfg.battery_pos.map(|[x,y]| (x,y)), locked: cfg.battery_locked },
            Kind::Calendar => Self { corner: ClockCorner::TopLeft, scale: 1.0, pos: cfg.calendar_pos.map(|[x,y]| (x,y)), locked: cfg.calendar_locked },
            Kind::Weather => Self { corner: ClockCorner::BottomRight, scale: 1.0, pos: cfg.desktop_weather_pos.map(|[x,y]| (x,y)), locked: cfg.desktop_weather_locked },
            Kind::Radio => Self { corner: ClockCorner::TopRight, scale: 1.0, pos: cfg.desktop_radio_pos.map(|[x,y]| (x,y)), locked: cfg.desktop_radio_locked },
            Kind::Power => Self { corner: ClockCorner::BottomRight, scale: 1.0, pos: cfg.desktop_power_pos.map(|[x,y]| (x,y)), locked: cfg.desktop_power_locked },
        }
    }

    fn scale_ok(&self) -> f32 {
        self.scale.clamp(0.75, 1.5)
    }
}

/// One meter: what it is and how full it is, 0.0–1.0, and the number to print.
#[derive(Clone, Debug, PartialEq)]
pub struct Meter {
    pub label: &'static str,
    /// 0.0–1.0; negative means "no reading yet" (the first second of the processor).
    pub fill: f32,
    pub text: String,
}

/// "23%": a whole percent, the way a person reads a meter.
fn percent(fill: f32) -> String {
    format!("{}%", (fill * 100.0).round() as i32)
}

/// One decimal, the Russian way: «7,8».
fn decimal(value: f32) -> String {
    format!("{value:.1}").replace('.', ",")
}

/// Everything the window procedure touches. Boxed, so the address in `GWLP_USERDATA`
/// survives the value being moved into the caller's state.
#[derive(Clone, Copy)]
struct PowerPress {
    x: i32, y: i32, grab_x: i32, grab_y: i32,
    target: Option<crate::desktop_power_policy::Action>,
    moved: bool,
}

struct SystemState {
    hwnd: HWND,
    root: ContainerVisual,
    backdrop: Option<CompositionBrush>,
    _target: DesktopWindowTarget,
    /// The panel's window: where the card posts its menu and drag requests.
    dock: HWND,
    monitor: RECT,
    dpi: f32,
    prefs: Prefs,
    kind: Kind,
    /// The meters last drawn, so a tick that changes nothing costs nothing.
    drawn: Vec<Meter>,
    /// The shared system sampler: the same numbers the panel's monitor widget shows.
    sampler: laminar_sys::stats::Sampler,
    /// The first reading has no delta behind it and is drawn as «…».
    sampled: bool,
    /// Weather requests are kept in the card process, never on its UI thread.
    weather: Option<crate::desktop_weather::Worker>,
    weather_city: String,
    radio_view: Option<crate::desktop_radio::View>,
    radio_seen: Option<std::time::Instant>,
    power_guard: crate::desktop_power_policy::Guard,
    power_epoch: std::time::Instant,
    power_press: Option<PowerPress>,
    power_pending: Option<crate::desktop_power_policy::Action>,
    /// Pointer offset inside the card while dragging.
    drag: Option<(i32, i32)>,
    saved_size: Option<(i32, i32)>,
}

impl SystemState {
    fn point(&self, x:i32, y:i32) -> (f32,f32) {
        let h=if self.kind == Kind::Calendar { CALENDAR_H } else { CARD_H };
        crate::desktop_resize_windows::logical_point(self.hwnd,self.size(),(CARD_W,h),self.dpi,x,y)
    }
    /// Screen pixels per logical pixel: the display's scale times the card's own size.
    fn k(&self) -> f32 {
        self.dpi.max(1.0) * self.prefs.scale_ok()
    }

    /// The card's size in physical pixels.
    fn size(&self) -> (i32, i32) {
        let k = self.k();
        let h = if self.kind == Kind::Calendar { CALENDAR_H } else { CARD_H };
        self.saved_size.unwrap_or(((CARD_W * k).round() as i32, (h * k).round() as i32))
    }

    /// Move the card into the corner the settings ask for.
    fn place(&self) {
        let (w, h) = self.size();
        let margin = (MARGIN * self.dpi.max(1.0)).round() as i32;
        let (x, y) = match self.prefs.pos {
            Some((px, py)) => (
                px.clamp(self.monitor.left, (self.monitor.right - w).max(self.monitor.left)),
                py.clamp(self.monitor.top, (self.monitor.bottom - h).max(self.monitor.top)),
            ),
            None => corner_origin(self.prefs.corner, self.monitor, w, h, margin),
        };
        unsafe {
            let _ = SetWindowPos(self.hwnd, None, x, y, w, h, SWP_NOACTIVATE | SWP_SHOWWINDOW | SWP_NOZORDER);
            let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
        }
        crate::desktop_layer::keep_below_windows(self.hwnd);
    }

    /// Read the three numbers. The processor needs two samples, so the first tick draws it
    /// as «…» and the second one shows the truth.
    fn measure(&mut self) -> Vec<Meter> {
        if self.kind == Kind::Power {
            return vec![Meter { label: if self.power_pending.is_some() { "pending" } else if self.power_guard.is_locked() { "locked" } else { "unlocked" }, fill: 0.0, text: String::new() }];
        }
        if self.kind == Kind::Calendar {
            let now = crate::widgets::Now::get();
            return vec![Meter { label: "date", fill: 0.0, text: now.ymd() }];
        }
        if self.kind == Kind::Weather {
            let worker = self.weather.as_mut().expect("weather worker belongs to weather card");
            worker.poll();
            use crate::desktop_weather::Status;
            let label = match worker.status { Status::Loading => "loading", Status::Ready => "ready", Status::Unavailable => "error", Status::Stale => "stale" };
            let mut result = vec![Meter { label, fill: 0.0, text: self.weather_city.clone() }];
            if let Some(w) = &worker.data {
                result.push(Meter { label: "temp", fill: 0.0, text: format!("{:.0}°", w.temp_c) });
                result.push(Meter { label: "description", fill: 0.0, text: crate::desktop_weather::description(w.code, crate::strings::russian()).into() });
                result.push(Meter { label: "range", fill: 0.0, text: format!("↑ {:.0}°   ↓ {:.0}°", w.high_c, w.low_c) });
            }
            return result;
        }
        if self.kind == Kind::Radio {
            crate::desktop_radio::request(self.dock, self.hwnd, crate::desktop_radio::QUERY);
            let current = self.radio_seen.is_some_and(|at| at.elapsed() < std::time::Duration::from_secs(5));
            if let Some(view) = self.radio_view.as_ref().filter(|_| current) {
                return vec![Meter { label: if view.playing { "playing" } else { "paused" }, fill: 0.0, text: view.name.clone() },
                    Meter { label: "caption", fill: 0.0, text: view.caption.clone() }];
            }
            return vec![Meter { label: "waiting", fill: 0.0, text: String::new() }];
        }
        let stats = self.sampler.sample();
        let first = !self.sampled;
        self.sampled = true;
        match self.kind {
            Kind::System => meters(&stats, first),
            Kind::Network => network_meters(&stats, first),
            Kind::Battery => battery_meters(),
            Kind::Calendar | Kind::Weather | Kind::Radio | Kind::Power => unreachable!("other cards return before sampling"),
        }
    }
}

/// Convert real readings to visible meters without treating a failed query as zero.
fn meters(stats: &laminar_sys::stats::Stats, first: bool) -> Vec<Meter> {
    let cpu_fill = (stats.cpu_percent / 100.0).clamp(0.0, 1.0);
    let cpu = if first {
        Meter { label: "ЦП", fill: 0.0, text: "…".to_string() }
    } else if stats.cpu_valid {
        Meter { label: "ЦП", fill: cpu_fill, text: percent(cpu_fill) }
    } else {
        Meter { label: "ЦП", fill: 0.0, text: "нет данных".to_string() }
    };
    let memory = if stats.mem_total_gb > 0.0 {
        let fill = (stats.mem_used_gb / stats.mem_total_gb).clamp(0.0, 1.0);
        Meter { label: "Память", fill, text: format!("{} из {} ГБ", decimal(stats.mem_used_gb), decimal(stats.mem_total_gb)) }
    } else {
        Meter { label: "Память", fill: 0.0, text: "нет данных".to_string() }
    };
    let disk = match stats.disk_c_free_gb {
        Some(free) => Meter { label: "Диск C:", fill: (stats.disk_c_used_percent / 100.0).clamp(0.0, 1.0), text: format!("свободно {} ГБ", decimal(free)) },
        None => Meter { label: "Диск C:", fill: 0.0, text: "нет данных".to_string() },
    };
    vec![cpu, memory, disk]

}

fn rate(bytes: f64) -> String {
    if bytes >= 1_000_000.0 { format!("{:.1} МБ/с", bytes / 1_000_000.0) }
    else if bytes >= 1_000.0 { format!("{:.0} КБ/с", bytes / 1_000.0) }
    else { format!("{:.0} Б/с", bytes.max(0.0)) }
}

fn network_meters(stats: &laminar_sys::stats::Stats, first: bool) -> Vec<Meter> {
    let display = |n| if !first && stats.net_valid { rate(n) } else { "нет данных".to_string() };
    vec![Meter { label: "Получение", fill: 0.0, text: display(stats.net_down_bps) },
         Meter { label: "Отправка", fill: 0.0, text: display(stats.net_up_bps) }]
}

fn battery_meters() -> Vec<Meter> {
    let feed = match laminar_sys::connectors::local::battery() {
        Ok(feed) => feed,
        Err(laminar_sys::feed::FeedError::NeedsSetup(_)) => return vec![Meter { label: "Батарея", fill: 0.0, text: "нет батареи".into() }],
        Err(_) => return vec![Meter { label: "Батарея", fill: 0.0, text: "нет данных".into() }],
    };
    let fill = feed.frac.unwrap_or(0.0).clamp(0.0, 1.0);
    let status = if feed.extra.get("charging").map(String::as_str) == Some("true") { "заряжается" }
        else if feed.extra.get("plugged_in").map(String::as_str) == Some("true") { "от сети" }
        else if feed.extra.get("power_known").map(String::as_str) == Some("true") { "от батареи" }
        else { "неизвестно" };
    let left = feed.extra.get("time_left").filter(|v| !v.is_empty()).cloned().unwrap_or_else(|| "—".into());
    vec![Meter { label: "Заряд", fill, text: percent(fill) },
         Meter { label: "Питание", fill: 0.0, text: status.into() },
         Meter { label: "Осталось", fill: 0.0, text: left }]
}

/// Top-left of a card of `w`×`h` in `corner` of `monitor`, `margin` px from the edges.
fn corner_origin(corner: ClockCorner, monitor: RECT, w: i32, h: i32, margin: i32) -> (i32, i32) {
    let left = monitor.left + margin;
    let right = monitor.right - w - margin;
    let top = monitor.top + margin;
    let bottom = monitor.bottom - h - margin;
    match corner {
        ClockCorner::TopLeft => (left, top),
        ClockCorner::TopRight => (right, top),
        ClockCorner::BottomLeft => (left, bottom),
        ClockCorner::BottomRight => (right, bottom),
    }
}

pub struct DesktopSystem {
    state: Box<SystemState>,
}

impl DesktopSystem {
    /// Create the card on `monitor`, or return an error the caller can simply ignore:
    /// a desktop without this card is fine, a desktop that fails to start is not.
    pub fn new(c: &Compositor, monitor: RECT, dpi: f32, prefs: Prefs, dock: HWND, kind: Kind) -> Result<Self> {
        unsafe {
            let instance = GetModuleHandleW(None)?;
            let class = WNDCLASSW {
                lpfnWndProc: Some(procedure),
                hCursor: windows::Win32::UI::WindowsAndMessaging::LoadCursorW(None, windows::Win32::UI::WindowsAndMessaging::IDC_ARROW).unwrap_or_default(),
                lpszClassName: CLASS,
                ..Default::default()
            };
            RegisterClassW(&class);
            let ex = WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
            let hwnd = CreateWindowExW(
                ex,
                CLASS,
                w!("AuraUI Desktop Load"),
                WS_POPUP,
                0,
                0,
                1,
                1,
                None,
                None,
                Some(instance.into()),
                None,
            )?;
            let on: i32 = 1;
            let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_HOSTBACKDROPBRUSH, &on as *const _ as _, 4);
            let _ = DwmSetWindowAttribute(hwnd, DWMWA_EXCLUDED_FROM_PEEK, &on as *const _ as _, 4);
            let target = c.cast::<ICompositorDesktopInterop>()?.CreateDesktopWindowTarget(hwnd, true)?;
            let root = c.CreateContainerVisual()?;
            target.SetRoot(&root)?;
            let cfg = if kind == Kind::Weather { Some(crate::config::Config::load().unwrap_or_default()) } else { None };
            let weather = cfg.as_ref().map(|c| crate::desktop_weather::Worker::new(c.weather_lat, c.weather_lon));
            let weather_city = cfg.map(|c| c.weather_city).unwrap_or_default();
            let state = Box::new(SystemState {
                hwnd,
                root,
                backdrop: crate::desktop_style::backdrop(c, dpi),
                _target: target,
                dock,
                monitor,
                dpi,
                prefs,
                kind,
                drawn: Vec::new(),
                sampler: laminar_sys::stats::Sampler::new(),
                sampled: false,
                weather,
                weather_city,
                radio_view: None,
                radio_seen: None,
                power_guard: Default::default(),
                power_epoch: std::time::Instant::now(),
                power_press: None,
                power_pending: None,
                drag: None,
                saved_size: {
                    let cfg = crate::config::Config::load().unwrap_or_default();
                    let h = if kind == Kind::Calendar { CALENDAR_H } else { CARD_H };
                    cfg.desktop_widget_sizes.get(kind.id()).map(|_| crate::desktop_resize_windows::saved_size(&cfg, kind.id(), dpi, ((CARD_W*dpi*prefs.scale_ok()).round() as i32,(h*dpi*prefs.scale_ok()).round() as i32), (CARD_W,h)))
                },
            });
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, &*state as *const SystemState as isize);
            let card = Self { state };
            card.state.place();
            Ok(card)
        }
    }

    pub fn hwnd(&self) -> HWND {
        self.state.hwnd
    }

    #[allow(dead_code)]
    pub fn prefs(&self) -> Prefs {
        self.state.prefs
    }

    /// Apply new settings: move, resize and repaint if anything changed.
    pub fn set_prefs(&mut self, prefs: Prefs) {
        if self.state.prefs == prefs {
            return;
        }
        self.state.prefs = prefs;
        self.state.drawn.clear();
        self.state.place();
    }

    /// Draw the card now, whatever was drawn before.
    pub fn repaint(&mut self, c: &Compositor, gfx: &Gfx) -> Result<()> {
        self.state.drawn.clear();
        self.tick(c, gfx)
    }

    /// Draw the card. Called on a one-second timer; redraws only when a number changed.
    pub fn tick(&mut self, c: &Compositor, gfx: &Gfx) -> Result<()> {
        crate::desktop_layer::keep_below_windows(self.state.hwnd);
        let meters = self.state.measure();
        if meters == self.state.drawn {
            return Ok(());
        }

        let base_h = if self.state.kind == Kind::Calendar { CALENDAR_H } else { CARD_H };
        let (w,h) = crate::desktop_resize_windows::physical_size(self.state.hwnd,self.state.size());
        let (k,ox,oy) = crate::desktop_resize_windows::fit(self.state.hwnd,self.state.size(),(CARD_W,base_h),self.state.dpi);
        let root = &self.state.root;
        root.Children()?.RemoveAll()?;
        use crate::desktop_style as style;
        style::surface(c, gfx, root, self.state.backdrop.as_ref(), w as f32, h as f32, self.state.dpi)?;
        let content = c.CreateContainerVisual()?;
        content.SetOffset(crate::ui::v3(ox,oy,0.0))?;
        root.Children()?.InsertAtTop(&content)?;
        let root = &content;
        let (subtitle, glyph) = match self.state.kind {
            Kind::System => ("НАГРУЗКА УСТРОЙСТВА", "\u{E7F4}"),
            Kind::Network => ("СКОРОСТЬ СОЕДИНЕНИЯ", "\u{E701}"),
            Kind::Battery => ("ПИТАНИЕ УСТРОЙСТВА", "\u{E83E}"),
            Kind::Calendar => (if crate::strings::russian() { "ТЕКУЩИЙ МЕСЯЦ" } else { "THIS MONTH" }, "\u{E787}"),
            Kind::Weather => (if crate::strings::russian() { "ТЕКУЩАЯ ПОГОДА" } else { "CURRENT WEATHER" }, "\u{E706}"),
            Kind::Radio => (if crate::strings::russian() { "ОНЛАЙН-РАДИО" } else { "ONLINE RADIO" }, "\u{E189}"),
            Kind::Power => (if crate::strings::russian() { "УПРАВЛЕНИЕ СИСТЕМОЙ" } else { "SYSTEM CONTROLS" }, "\u{E7E8}"),
        };
        style::header(c, gfx, root, self.state.kind.title(), subtitle, glyph, k)?;

        match self.state.kind {
            Kind::Power => {
                let ru = crate::strings::russian();
                for (i, x) in [18.0_f32, 97.0, 176.0].into_iter().enumerate() {
                    style::tile(c, root, x*k, 74.0*k, 74.0*k, 60.0*k, 12.0*k, k)?;
                    let (glyph, label) = match i {
                        0 => ("⇥", if ru { "Выход" } else { "Sign out" }),
                        1 => ("↻", if ru { "Перезапуск" } else { "Restart" }),
                        _ => ("⏻", if ru { "Выключить" } else { "Shut down" }),
                    };
                    style::centered_text(c, gfx, root, glyph, x*k, 79.0*k, 74.0*k, 21.0*k, 600, theme::text())?;
                    style::centered_text(c, gfx, root, label, (x+2.0)*k, 111.0*k, 70.0*k, 10.0*k, 600, theme::text())?;
                }
                if self.state.power_guard.is_locked() {
                    // Respect system high contrast instead of forcing a red translucent overlay.
                    let color = if theme::high_contrast() { theme::surface(1.0) } else { crate::ui::rgba(188, 38, 45, 0.45) };
                    style::rect(c, root, 12.0*k, 67.0*k, 244.0*k, 73.0*k, 12.0*k, color)?;
                }
                let tip = if self.state.power_pending.is_some() {
                    if ru { "Ожидание подтверждения…" } else { "Waiting for confirmation…" }
                } else if self.state.power_guard.is_locked() {
                    if ru { "Нажмите, чтобы разблокировать" } else { "Click to unlock" }
                } else if ru { "Нажмите вне кнопок, чтобы закрыть" } else { "Click outside the buttons to lock" };
                style::centered_text(c, gfx, root, tip, 16.0*k, 146.0*k, 236.0*k, 10.0*k, 500, style::secondary_text())?;
            }
            Kind::Radio => {
                let waiting = meters[0].label == "waiting";
                let title = if waiting { if crate::strings::russian() { "Связь с проигрывателем…" } else { "Connecting to player…" } } else { &meters[0].text };
                style::fitted_text(c, gfx, root, title, 22.0*k, 61.0*k, 224.0*k, 14.0*k, 600, theme::text(), false)?;
                if !waiting { style::text(c, gfx, root, &meters[1].text, 22.0*k, 87.0*k, 224.0*k, 11.0*k, 500, style::secondary_text(), false, false)?; }
                style::text(c, gfx, root, if crate::strings::russian() { "Список станций и плейлист ›" } else { "Stations and playlist ›" }, 58.0*k, 150.0*k, 190.0*k, 10.0*k, 500, style::secondary_text(), false, false)?;
                for (index, x) in [52.0_f32, 112.0, 172.0].into_iter().enumerate() {
                    style::tile(c, root, x*k, 117.0*k, 44.0*k, 30.0*k, 10.0*k, k)?;
                    let glyph = match index { 0 => "◀", 1 if meters[0].label == "playing" => "Ⅱ", 1 => "▶", _ => "▶▶" };
                    style::text(c, gfx, root, glyph, (x + if index == 2 { 9.0 } else { 15.0 })*k, 122.0*k,
                        32.0*k, 13.0*k, 600, theme::text(), false, false)?;
                }
            }
            Kind::Weather => {
                let russian = crate::strings::russian();
                let city = &meters[0];
                style::fitted_text(c, gfx, root, &city.text, 22.0*k, 59.0*k, 224.0*k, 12.0*k, 600, style::secondary_text(), false)?;
                if meters.len() == 4 {
                    style::text(c, gfx, root, &meters[1].text, 21.0*k, 79.0*k, 100.0*k, 32.0*k, 600, theme::text(), true, false)?;
                    style::fitted_text(c, gfx, root, &meters[2].text, 121.0*k, 84.0*k, 126.0*k, 12.0*k, 600, theme::text(), false)?;
                    style::text(c, gfx, root, &meters[3].text, 121.0*k, 105.0*k, 126.0*k, 11.0*k, 500, style::secondary_text(), false, false)?;
                    if city.label == "stale" {
                        style::text(c, gfx, root, if russian { "Данные могут устареть" } else { "Data may be out of date" }, 22.0*k, 139.0*k, 224.0*k, 10.0*k, 500, style::secondary_text(), false, false)?;
                    }
                } else {
                    let message = if city.label == "error" { if russian { "Нет данных — повторим запрос" } else { "Unavailable — retrying" } }
                        else if russian { "Загрузка погоды…" } else { "Loading weather…" };
                    style::text(c, gfx, root, message, 22.0*k, 91.0*k, 224.0*k, 12.0*k, 500, style::secondary_text(), false, false)?;
                }
            }
            Kind::Calendar => {
                let now = crate::widgets::Now::get();
                let russian = crate::strings::russian();
                let label = crate::desktop_calendar::month_label(now.year, now.month, russian);
                style::text(c, gfx, root, &label, 22.0*k, 59.0*k, 224.0*k, 14.0*k, 600, theme::text(), false, false)?;
                let start = if russian { 1 } else { 0 };
                let weekday_names = if russian { ["Пн", "Вт", "Ср", "Чт", "Пт", "Сб", "Вс"] } else { ["Su", "Mo", "Tu", "We", "Th", "Fr", "Sa"] };
                for (col, label) in weekday_names.iter().enumerate() {
                    style::centered_text(c, gfx, root, label, (20.0 + col as f32 * 32.5)*k, 82.0*k, 30.0*k, 11.0*k, 600, style::secondary_text())?;
                }
                for (day, x, y) in crate::desktop_calendar::grid(now.days_in_month(), now.first_weekday(), start) {
                    let (x, y) = (x*k, y*k);
                    let today = day == now.day;
                    if today { style::rect(c, root, x + 3.0*k, y, 24.0*k, 20.0*k, 10.0*k, theme::accent())?; }
                    style::centered_text(c, gfx, root, &day.to_string(), x, y + 2.0*k,
                        30.0*k, 12.0*k, if today { 700 } else { 500 }, if today { theme::accent_text() } else { theme::text() })?;
                }
            }
            Kind::System => {
                for (index, meter) in meters.iter().enumerate() {
                    let y = ROWS[index] * k;
                    style::text(c, gfx, root, meter.label, 21.0*k, y, 74.0*k, 12.0*k, 500, style::secondary_text(), false, false)?;
                    style::fitted_text_right(c, gfx, root, &meter.text, 100.0*k, y, 147.0*k, 12.0*k, 600, theme::text())?;
                    style::meter(c, root, 21.0*k, y + 19.0*k, 226.0*k, BAR_H*k, meter.fill)?;
                }
            }
            Kind::Network => {
                // Throughput has no honest 0–100% scale: use two equal value tiles,
                // not empty progress bars that would suggest a connection limit.
                for (i, meter) in meters.iter().enumerate() {
                    let x = NETWORK_TILE_X[i] * k;
                    style::tile(c, root, x, NETWORK_TILE_Y*k, NETWORK_TILE_W*k, NETWORK_TILE_H*k, 16.0*k, k)?;
                    let (arrow, label) = if i == 0 { ("↓", "ПОЛУЧЕНИЕ") } else { ("↑", "ОТПРАВКА") };
                    let arrow_color = if theme::high_contrast() { theme::text() } else { theme::accent_f() };
                    style::text(c, gfx, root, arrow, x + 12.0*k, 71.0*k, 14.0*k, 12.0*k, 600, arrow_color, false, false)?;
                    style::text(c, gfx, root, label, x + 29.0*k, 73.0*k, 75.0*k, 10.0*k, 600, style::secondary_text(), false, false)?;
                    style::fitted_text(c, gfx, root, &meter.text, x + 12.0*k, 101.0*k, 91.0*k, 15.0*k, 600, theme::text(), true)?;
                }
            }
            Kind::Battery => {
                if let Some(charge) = meters.first() {
                    let has_details = meters.len() == 3;
                    if has_details {
                        style::text(c, gfx, root, &charge.text, 21.0*k, 63.0*k, 118.0*k,
                            29.0*k, 600, theme::text(), true, false)?;
                        style::text(c, gfx, root, &meters[1].text, 22.0*k, 103.0*k, 116.0*k,
                            11.0*k, 500, style::secondary_text(), false, false)?;
                        style::tile(c, root, 151.0*k, 65.0*k, 97.0*k, 55.0*k, 15.0*k, k)?;
                        style::text(c, gfx, root, "ОСТАЛОСЬ", 162.0*k, 72.0*k, 76.0*k, 9.0*k, 600, style::secondary_text(), false, false)?;
                        style::fitted_text(c, gfx, root, &meters[2].text, 162.0*k, 91.0*k, 76.0*k, 12.0*k, 600, theme::text(), false)?;
                        style::meter(c, root, 21.0*k, 138.0*k, 226.0*k, 5.0*k, charge.fill)?;
                    } else {
                        // Do not draw an empty progress bar or a fabricated 0%:
                        // the existing message is the only available reading.
                        style::tile(c, root, BATTERY_EMPTY_X*k, BATTERY_EMPTY_Y*k, BATTERY_EMPTY_W*k, BATTERY_EMPTY_H*k, 16.0*k, k)?;
                        style::fitted_text(c, gfx, root, &charge.text, 30.0*k, 82.0*k, 208.0*k,
                            15.0*k, 600, theme::text(), false)?;
                    }
                }
            }
        }

        self.state.drawn = meters;
        Ok(())
    }

    pub fn destroy(&mut self) {
        if !self.state.hwnd.0.is_null() {
            unsafe {
                let _ = DestroyWindow(self.state.hwnd);
            }
            self.state.hwnd = HWND(std::ptr::null_mut());
        }
    }
}

impl Drop for DesktopSystem {
    fn drop(&mut self) {
        self.destroy();
    }
}

fn state_of(hwnd: HWND) -> Option<&'static mut SystemState> {
    let raw = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut SystemState;
    unsafe { raw.as_mut() }
}

unsafe extern "system" fn procedure(hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let resize_context = state_of(hwnd).map(|s| (s.prefs.locked || (s.kind == Kind::Power && s.power_pending.is_some()), s.monitor, s.dpi, s.dock, if s.kind == Kind::Calendar { CALENDAR_H } else { CARD_H }));
    if let Some((locked, monitor, dpi, dock, h)) = resize_context {
        if crate::desktop_resize_windows::handle(hwnd,message,locked,monitor,dpi,dock,(CARD_W,h)) {
            return LRESULT(if message == windows::Win32::UI::WindowsAndMessaging::WM_SETCURSOR { 1 } else { 0 });
        }
    }
    match message {
        // Right-click (and the keyboard menu key) opens the card's menu, drawn by the panel.
        WM_RBUTTONUP | WM_CONTEXTMENU => {
            if let Some(state) = state_of(hwnd) {
                let _ = unsafe {
                    windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                        Some(state.dock),
                        state.kind.menu_message(),
                        WPARAM(0),
                        LPARAM(0),
                    )
                };
            }
            LRESULT(0)
        }
        WM_COPYDATA => {
            if let Some(state) = state_of(hwnd) {
                if state.kind == Kind::Radio && wparam.0 == state.dock.0 as usize {
                    if let Some(view) = unsafe { crate::desktop_radio::receive(lparam.0) } {
                        state.radio_view = Some(view);
                        state.radio_seen = Some(std::time::Instant::now());
                        return LRESULT(1);
                    }
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            if let Some(state) = state_of(hwnd) {
                if state.kind == Kind::Power {
                    if state.power_pending.is_some() { return LRESULT(0); }
                    let mut point = POINT::default();
                    let mut rect = RECT::default();
                    unsafe { let _ = GetCursorPos(&mut point); let _ = GetWindowRect(hwnd, &mut rect); }
                    let target = { let (x,y)=state.point(point.x-rect.left,point.y-rect.top); crate::desktop_power_policy::hit(x,y) };
                    state.power_press = Some(PowerPress { x: point.x, y: point.y, grab_x: point.x-rect.left, grab_y: point.y-rect.top, target, moved: false });
                    unsafe { let _ = SetCapture(hwnd); }
                    return LRESULT(0);
                }
                if state.kind == Kind::Radio {
                    let mut point = POINT::default();
                    let mut rect = RECT::default();
                    unsafe { let _ = GetCursorPos(&mut point); let _ = GetWindowRect(hwnd, &mut rect); }
                    if let Some(action) = { let (x,y)=state.point(point.x-rect.left,point.y-rect.top); crate::desktop_radio::hit(x,y) } {
                        crate::desktop_radio::request(state.dock, hwnd, action);
                        return LRESULT(0);
                    }
                }
                if state.prefs.locked {
                    return LRESULT(0);
                }
                let mut pointer = POINT::default();
                let mut card = RECT::default();
                unsafe {
                    let _ = GetCursorPos(&mut pointer);
                    let _ = GetWindowRect(hwnd, &mut card);
                    state.drag = Some((pointer.x - card.left, pointer.y - card.top));
                    let _ = SetCapture(hwnd);
                }
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            if let Some(state) = state_of(hwnd) {
                if state.kind == Kind::Power {
                    if let Some(mut press) = state.power_press {
                        let mut pointer = POINT::default();
                        unsafe { let _ = GetCursorPos(&mut pointer); }
                        let threshold = (4.0 * state.dpi.max(1.0)).ceil() as i32;
                        if (pointer.x as i64 - press.x as i64).abs() > threshold as i64 || (pointer.y as i64 - press.y as i64).abs() > threshold as i64 {
                            press.moved = true;
                            state.power_press = Some(press);
                            if !state.prefs.locked { state.drag = Some((press.grab_x, press.grab_y)); }
                        }
                    }
                }
                if let Some((grab_x, grab_y)) = state.drag {
                    let mut pointer = POINT::default();
                    unsafe {
                        let _ = GetCursorPos(&mut pointer);
                    }
                    let (w, h) = state.size();
                    let (x, y) = crate::desktop_snap_windows::during_drag(hwnd,
                        pointer.x - grab_x, pointer.y - grab_y, w, h, state.monitor, state.dpi);
                    unsafe {
                        let _ = SetWindowPos(hwnd, None, x, y, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
                    }
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            if state_of(hwnd).is_some_and(|s| s.kind == Kind::Power) {
                let action = power_release(hwnd);
                if let Some(action) = action {
                    let delay = unsafe { windows::Win32::UI::Input::KeyboardAndMouse::GetDoubleClickTime() }.max(300).saturating_add(50);
                    if unsafe { windows::Win32::UI::WindowsAndMessaging::SetTimer(Some(hwnd), POWER_CONFIRM_TIMER, delay, None) } != 0 {
                        if let Some(state) = state_of(hwnd) { state.power_pending = Some(action); }
                    }
                }
                return LRESULT(0);
            }
            if let Some(state) = state_of(hwnd) {
                if state.drag.take().is_some() {
                    unsafe {
                        let _ = ReleaseCapture();
                    }
                    let mut rect = RECT::default();
                    let _ = unsafe { GetWindowRect(hwnd, &mut rect) };
                    state.prefs.pos = Some((rect.left, rect.top));
                    state.place();
                    // The panel owns the settings: tell it where the card was left.
                    unsafe {
                        let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                            Some(state.dock),
                            state.kind.moved_message(),
                            WPARAM(rect.left as isize as usize),
                            LPARAM(rect.top as isize),
                        );
                    }
                }
            }
            LRESULT(0)
        }
        windows::Win32::UI::WindowsAndMessaging::WM_TIMER if wparam.0 == POWER_CONFIRM_TIMER => {
            let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::KillTimer(Some(hwnd), POWER_CONFIRM_TIMER) };
            let action = state_of(hwnd).and_then(|state| state.power_pending.take());
            if let Some(action) = action { power_confirm(action, hwnd); }
            LRESULT(0)
        }
        windows::Win32::UI::WindowsAndMessaging::WM_CAPTURECHANGED | windows::Win32::UI::WindowsAndMessaging::WM_CANCELMODE => {
            if let Some(state) = state_of(hwnd) {
                if state.kind == Kind::Power { state.power_press = None; state.drag = None; }
            }
            unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
        }
        _ => unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
    }
}

/// Consume the captured gesture before releasing capture, which can reenter the window proc.
fn power_release(hwnd: HWND) -> Option<crate::desktop_power_policy::Action> {
    let action = {
        let state = state_of(hwnd)?;
        let press = state.power_press.take()?;
        let moved_window = state.drag.take().is_some();
        let mut p = POINT::default();
        let mut rect = RECT::default();
        unsafe { let _ = GetCursorPos(&mut p); let _ = GetWindowRect(hwnd, &mut rect); }
        let threshold = (4.0 * state.dpi.max(1.0)).ceil() as i64;
        let moved = press.moved || (p.x as i64 - press.x as i64).abs() > threshold || (p.y as i64 - press.y as i64).abs() > threshold;
        if moved_window {
            state.prefs.pos = Some((rect.left, rect.top));
            unsafe { let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(Some(state.dock), state.kind.moved_message(), WPARAM(rect.left as isize as usize), LPARAM(rect.top as isize)); }
            None
        } else if !moved && p.x >= rect.left && p.x < rect.right && p.y >= rect.top && p.y < rect.bottom {
            let target = { let (x,y)=state.point(p.x-rect.left,p.y-rect.top); crate::desktop_power_policy::hit(x,y) };
            if target != press.target { None } else {
                let now = state.power_epoch.elapsed().as_millis().min(u64::MAX as u128) as u64;
                let gap = unsafe { windows::Win32::UI::Input::KeyboardAndMouse::GetDoubleClickTime() } as u64;
                state.power_guard.click(target, now, gap)
            }
        } else { None }
    };
    unsafe { let _ = ReleaseCapture(); }
    action
}

fn power_confirm(action: crate::desktop_power_policy::Action, hwnd: HWND) {
    use crate::desktop_power_policy::Action;
    use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_YESNO, MB_ICONWARNING, MB_DEFBUTTON2, MB_SETFOREGROUND, MB_OK, MB_ICONERROR};
    let ru = crate::strings::russian();
    let message = match (action, ru) {
        (Action::SignOut, true) => "Выйти из системы? Несохранённые данные могут быть потеряны.",
        (Action::Restart, true) => "Перезагрузить компьютер? Несохранённые данные могут быть потеряны.",
        (Action::ShutDown, true) => "Выключить компьютер? Несохранённые данные могут быть потеряны.",
        (Action::SignOut, false) => "Sign out? Unsaved work may be lost.",
        (Action::Restart, false) => "Restart the computer? Unsaved work may be lost.",
        (Action::ShutDown, false) => "Shut down the computer? Unsaved work may be lost.",
    };
    let wide: Vec<u16> = message.encode_utf16().chain(Some(0)).collect();
    let yes = unsafe { MessageBoxW(Some(hwnd), windows::core::PCWSTR(wide.as_ptr()), w!("AuraUI"), MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2 | MB_SETFOREGROUND).0 == 6 };
    if !yes { return; }
    let accepted = match action { Action::SignOut => laminar_sys::power::sign_out(), Action::Restart => laminar_sys::power::restart(), Action::ShutDown => laminar_sys::power::shut_down() };
    if !accepted {
        let error = if ru { "Windows не приняла команду." } else { "Windows did not accept the command." };
        let wide: Vec<u16> = error.encode_utf16().chain(Some(0)).collect();
        unsafe { let _ = MessageBoxW(Some(hwnd), windows::core::PCWSTR(wide.as_ptr()), w!("AuraUI"), MB_OK | MB_ICONERROR | MB_SETFOREGROUND); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn network_readings_distinguish_unknown_from_idle() {
        let mut s = laminar_sys::stats::Stats::default();
        assert_eq!(network_meters(&s, false)[0].text, "нет данных");
        s.net_valid = true;
        assert_eq!(network_meters(&s, true)[0].text, "нет данных");
        assert_eq!(network_meters(&s, false)[0].text, "0 Б/с");
        s.net_down_bps = 2_000_000.0;
        assert_eq!(network_meters(&s, false)[0].text, "2.0 МБ/с");
    }

    #[test]
    fn meters_distinguish_unavailable_from_a_real_zero() {
        let mut s = laminar_sys::stats::Stats::default();
        let unknown = meters(&s, false);
        assert_eq!(unknown[0].text, "нет данных");
        assert_eq!(unknown[1].text, "нет данных");
        assert_eq!(unknown[2].text, "нет данных");
        s.cpu_valid = true;
        s.disk_c_free_gb = Some(100.0);
        let measured = meters(&s, false);
        assert_eq!(measured[0].text, "0%");
        assert_eq!(measured[2].text, "свободно 100,0 ГБ");
        assert_eq!(meters(&s, true)[0].text, "…");
    }

    #[test]
    fn the_card_keeps_a_widget_shape() {
        assert!(CARD_W > CARD_H);
        assert!(CARD_W / CARD_H < 2.5);
        // Three rows fit inside the card with the title above them.
        assert!(ROWS[2] + 26.0 < CARD_H);
    }

    #[test]
    fn network_tiles_stay_inside_card_and_do_not_overlap_at_supported_scales() {
        for scale in [0.75_f32, 1.0, 1.25, 1.5, 2.0] {
            let left_end = (NETWORK_TILE_X[0] + NETWORK_TILE_W) * scale;
            let right_start = NETWORK_TILE_X[1] * scale;
            assert!(left_end < right_start);
            assert!((NETWORK_TILE_X[1] + NETWORK_TILE_W) * scale <= CARD_W * scale);
            assert!((NETWORK_TILE_Y + NETWORK_TILE_H) * scale <= CARD_H * scale);
            // Separate directional arrow and title stay inside their tile.
            assert!((12.0 + 14.0) * scale < 29.0 * scale);
            assert!((29.0 + 75.0) * scale <= NETWORK_TILE_W * scale);
            assert!((12.0 + 91.0) * scale <= NETWORK_TILE_W * scale);
        }
    }

    #[test]
    fn unavailable_battery_tile_keeps_message_within_card_at_supported_scales() {
        for k in [0.75_f32, 1.0, 1.25, 1.5, 2.0, 3.0] {
            assert!(BATTERY_EMPTY_X*k > 0.0 && (BATTERY_EMPTY_X + BATTERY_EMPTY_W)*k <= CARD_W*k);
            assert!(BATTERY_EMPTY_Y*k > 48.0*k && (BATTERY_EMPTY_Y + BATTERY_EMPTY_H)*k <= CARD_H*k);
            assert!(30.0*k >= BATTERY_EMPTY_X*k && (30.0 + 208.0)*k <= (BATTERY_EMPTY_X + BATTERY_EMPTY_W)*k);
            assert!(82.0*k > BATTERY_EMPTY_Y*k && (82.0 + 20.0)*k <= (BATTERY_EMPTY_Y + BATTERY_EMPTY_H)*k);
        }
    }

    #[test]
    fn a_meter_prints_a_whole_percent() {
        assert_eq!(percent(0.0), "0%");
        assert_eq!(percent(0.234), "23%");
        assert_eq!(percent(1.0), "100%");
    }

    #[test]
    fn decimals_read_the_russian_way() {
        assert_eq!(decimal(15.9375), "15,9");
        assert_eq!(decimal(0.0), "0,0");
    }

    #[test]
    fn the_four_corners_are_inside_the_monitor() {
        let monitor = RECT { left: 0, top: 0, right: 1920, bottom: 1080 };
        let places: std::collections::BTreeSet<(i32, i32)> = ClockCorner::ALL
            .iter()
            .map(|corner| corner_origin(*corner, monitor, 268, 168, 24))
            .collect();
        assert_eq!(places.len(), 4);
        for (x, y) in places {
            assert!(x >= monitor.left && x + 268 <= monitor.right);
            assert!(y >= monitor.top && y + 168 <= monitor.bottom);
        }
    }
}

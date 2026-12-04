//! AuraGallery — standalone Wallhaven wallpaper browser built on GPUI Kit.
//!
//! Three-pane layout: filter sidebar, card grid, detail panel. Network work
//! runs on the background executor; the UI thread only renders state.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]


use std::collections::HashSet;
use std::sync::mpsc;
use std::time::Duration;

use gpui_kit::base::{h_flex, v_flex};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::{Icon, IconName, Sizable};
use gpui_kit::*;
use laminar_sys::wallhaven_catalog as wh;
use wh::{Category, Order, Ratio, Resolution, Wallpaper};

// ---- palette ------------------------------------------------------------
const PAGE: u32 = 0x16171f;
const SIDEBAR: u32 = 0x1d1e28;
const CARD: u32 = 0x242531;
const CARD_ALT: u32 = 0x2c2d3c;
const ROW_ACTIVE: u32 = 0x2e3040;
const HOVER: u32 = 0x262733;
const BORDER: u32 = 0x3f4152;
const FG: u32 = 0xf5f5f7;
const MUTED: u32 = 0xa8a9b5;
const ACCENT: u32 = 0xff841a;
const ACCENT_HI: u32 = 0xff9a45;
const WHITE: u32 = 0xffffff;

const SIDEBAR_W: f32 = 224.0;
const DETAIL_W: f32 = 300.0;
const CARD_W: f32 = 208.0;
const CARD_H: f32 = 117.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sid {
    NavBrowse,
    NavFav,
    CatAll,
    CatGeneral,
    CatAnime,
    CatPeople,
    Res1080,
    Res1440,
    Res4k,
    Ratio169,
    Ratio219,
    Ratio1610,
}

#[derive(Clone, Copy, Debug)]
enum Act {
    Apply,
    Download,
    Favorite,
    Tags,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum View {
    Browse,
    Favorites,
}

struct Gallery {
    input: Entity<InputState>,
    _input_subscription: Subscription,
    ru: bool,
    category: Category,
    resolution: Option<Resolution>,
    ratio: Option<Ratio>,
    order: Order,
    page: u32,
    items: Vec<Wallpaper>,
    selected: Option<usize>,
    favorites: Vec<Wallpaper>,
    view: View,
    status: String,
    status_err: bool,
    busy: bool,
    generation: u64,
    thumb_ok: HashSet<String>,
    thumb_rx: Option<mpsc::Receiver<(String, bool)>>,
    thumb_pending: usize,
    thumb_gen: u64,
    dl_rx: Option<mpsc::Receiver<u64>>,
    dl: Option<(String, u64, u64)>,
}

impl Gallery {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let args: Vec<String> = std::env::args().collect();
        let ru = !args.iter().any(|a| a == "--en");
        let placeholder = if ru { "Поиск обоев…" } else { "Search wallpapers…" };
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let _input_subscription =
            cx.subscribe_in(&input, window, |this, _state, event, _window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.search(1, cx);
                }
            });
        Self {
            input,
            _input_subscription,
            ru,
            category: Category::All,
            resolution: None,
            ratio: None,
            order: Order::Recent,
            page: 1,
            items: Vec::new(),
            selected: None,
            favorites: load_favorites(),
            view: View::Browse,
            status: String::new(),
            status_err: false,
            busy: false,
            generation: 0,
            thumb_ok: HashSet::new(),
            thumb_rx: None,
            thumb_pending: 0,
            thumb_gen: 0,
            dl_rx: None,
            dl: None,
        }
    }

    fn set_status(&mut self, text: String, err: bool, cx: &mut Context<Self>) {
        self.status = text;
        self.status_err = err;
        cx.notify();
    }

    /// Download the thumbnails of the current results into the local cache and
    /// re-render as each one lands. Rendering always reads the cache, never the
    /// network: gpui's own URL loader is unreliable, WinHTTP is not.
    fn start_thumbs(&mut self, cx: &mut Context<Self>) {
        self.thumb_ok.clear();
        self.thumb_gen += 1;
        let gen = self.thumb_gen;
        let items = self.items.clone();
        self.thumb_pending = items.len();
        if items.is_empty() {
            self.thumb_rx = None;
            return;
        }
        let (tx, rx) = mpsc::channel();
        self.thumb_rx = Some(rx);
        std::thread::spawn(move || {
            let _ = laminar_sys::com_init_sta();
            let dir = gallery_data_dir().join("thumbs");
            let _ = std::fs::create_dir_all(&dir);
            for it in &items {
                let dest = dir.join(format!("{}.jpg", it.id()));
                if !dest.exists() {
                    if let Ok(resp) = laminar_sys::http::get_no_redirect(&it.thumbnail_url(), &[]) {
                        if resp.ok() && resp.body.len() > 1024 && resp.body.starts_with(&[0xff, 0xd8]) {
                            let _ = std::fs::write(&dest, &resp.body);
                        }
                    }
                }
                if tx.send((it.id().to_string(), dest.exists())).is_err() {
                    break;
                }
            }
        });
        cx.spawn(async move |this, cx| {
            loop {
                let more = this
                    .update(cx, |this, cx| {
                        if this.thumb_gen != gen {
                            return false;
                        }
                        let mut notify = false;
                        if let Some(rx) = &this.thumb_rx {
                            while let Ok((id, ok)) = rx.try_recv() {
                                if ok {
                                    this.thumb_ok.insert(id);
                                }
                                this.thumb_pending = this.thumb_pending.saturating_sub(1);
                                notify = true;
                            }
                        }
                        if notify {
                            cx.notify();
                        }
                        this.thumb_pending > 0
                    })
                    .unwrap_or(false);
                if !more {
                    break;
                }
                cx.background_executor().timer(Duration::from_millis(120)).await;
            }
        })
        .detach();
    }

    /// Pump download progress from the worker channel into the detail-pane bar.
    fn watch_dl(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                let more = this
                    .update(cx, |this, cx| {
                        let mut notify = false;
                        let mut alive = false;
                        if let Some(rx) = &this.dl_rx {
                            loop {
                                match rx.try_recv() {
                                    Ok(done) => {
                                        if let Some(dl) = &mut this.dl {
                                            dl.1 = done;
                                        }
                                        notify = true;
                                    }
                                    Err(mpsc::TryRecvError::Empty) => {
                                        alive = true;
                                        break;
                                    }
                                    Err(mpsc::TryRecvError::Disconnected) => break,
                                }
                            }
                        }
                        if notify {
                            cx.notify();
                        }
                        alive
                    })
                    .unwrap_or(false);
                if !more {
                    break;
                }
                cx.background_executor().timer(Duration::from_millis(100)).await;
            }
        })
        .detach();
    }

    fn search(&mut self, page: u32, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.view = View::Browse;
        self.busy = true;
        self.status_err = false;
        self.status = if self.ru {
            "Загрузка галереи…".into()
        } else {
            "Loading gallery…".into()
        };
        self.generation += 1;
        let gen = self.generation;
        let query = self.input.read(cx).value().to_string();
        let category = self.category;
        let order = self.order;
        let resolution = self.resolution;
        let ratio = self.ratio;
        let ru = self.ru;
        let fetch = cx.background_executor().spawn(async move {
            laminar_sys::com_init_sta();
            wh::search(&query, category, order, page, resolution, ratio)
        });
        cx.spawn(async move |this, cx| {
            let result = fetch.await;
            this.update(cx, |this, cx| {
                if this.generation != gen {
                    return;
                }
                this.busy = false;
                match result {
                    Ok(items) => {
                        let n = items.len();
                        this.page = page;
                        this.items = items;
                        this.selected = None;
                        this.start_thumbs(cx);
                        this.status = if ru {
                            format!("Страница {page} · {n} результатов")
                        } else {
                            format!("Page {page} · {n} results")
                        };
                    }
                    Err(e) => {
                        this.status = e;
                        this.status_err = true;
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn apply_wallpaper(&mut self, cx: &mut Context<Self>) {
        let Some(item) = self.selected.and_then(|i| self.items.get(i)).cloned() else {
            self.set_status(
                if self.ru {
                    "Сначала выберите обои".into()
                } else {
                    "Select a wallpaper first".into()
                },
                false,
                cx,
            );
            return;
        };
        if self.busy {
            return;
        }
        self.busy = true;
        self.set_status(
            if self.ru {
                "Скачивание обоев…".into()
            } else {
                "Downloading wallpaper…".into()
            },
            false,
            cx,
        );
        let ru = self.ru;
        let dest = cache_path(&item);
        let id = item.id().to_string();
        let total = item.file_size.max(1);
        let (tx, rx) = mpsc::channel::<u64>();
        self.dl = Some((id, 0, total));
        self.dl_rx = Some(rx);
        self.watch_dl(cx);
        let task = cx.background_executor().spawn(async move {
            laminar_sys::com_init_sta();
            (|| -> Result<(), String> {
                let path = wh::fetch_original(&item, &dest, &mut |done| {
                    let _ = tx.send(done);
                })?;
                if !laminar_sys::connectors::apply_wallpaper(&path.to_string_lossy()) {
                    return Err(if ru {
                        "Windows не смог установить обои".into()
                    } else {
                        "Windows could not set the wallpaper".into()
                    });
                }
                Ok(())
            })()
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.busy = false;
                this.dl = None;
                this.dl_rx = None;
                match result {
                    Ok(()) => {
                        this.set_status(
                            if ru { "Обои установлены".into() } else { "Wallpaper applied".into() },
                            false,
                            cx,
                        );
                    }
                    Err(e) => this.set_status(e, true, cx),
                }
            })
            .ok();
        })
        .detach();
    }

    fn download_wallpaper(&mut self, cx: &mut Context<Self>) {
        let Some(item) = self.selected.and_then(|i| self.items.get(i)).cloned() else {
            self.set_status(
                if self.ru {
                    "Сначала выберите обои".into()
                } else {
                    "Select a wallpaper first".into()
                },
                false,
                cx,
            );
            return;
        };
        if self.busy {
            return;
        }
        self.busy = true;
        self.set_status(
            if self.ru { "Скачивание…".into() } else { "Downloading…".into() },
            false,
            cx,
        );
        let ru = self.ru;
        let dest = cache_path(&item);
        let id = item.id().to_string();
        let total = item.file_size.max(1);
        let (tx, rx) = mpsc::channel::<u64>();
        self.dl = Some((id, 0, total));
        self.dl_rx = Some(rx);
        self.watch_dl(cx);
        let task = cx.background_executor().spawn(async move {
            laminar_sys::com_init_sta();
            (|| -> Result<String, String> {
                wh::fetch_original(&item, &dest, &mut |done| {
                    let _ = tx.send(done);
                })?;
                let path = wh::import_cached(&item, &dest)?;
                Ok(path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default())
            })()
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.busy = false;
                this.dl = None;
                this.dl_rx = None;
                match result {
                    Ok(name) => {
                        let text = if ru {
                            format!("Сохранено: {name}")
                        } else {
                            format!("Saved: {name}")
                        };
                        this.set_status(text, false, cx);
                    }
                    Err(e) => this.set_status(e, true, cx),
                }
            })
            .ok();
        })
        .detach();
    }

    fn toggle_favorite(&mut self, cx: &mut Context<Self>) {
        let Some(item) = self.selected.and_then(|i| self.items.get(i)).cloned() else {
            self.set_status(
                if self.ru {
                    "Сначала выберите обои".into()
                } else {
                    "Select a wallpaper first".into()
                },
                false,
                cx,
            );
            return;
        };
        let text = if let Some(pos) = self.favorites.iter().position(|f| f.id() == item.id()) {
            self.favorites.remove(pos);
            if self.view == View::Favorites {
                self.items.retain(|f| f.id() != item.id());
                self.selected = None;
            }
            if self.ru {
                "Убрано из избранного"
            } else {
                "Removed from favorites"
            }
        } else {
            self.favorites.push(item);
            if self.ru {
                "Добавлено в избранное"
            } else {
                "Added to favorites"
            }
        };
        save_favorites(&self.favorites);
        self.set_status(text.into(), false, cx);
    }

    fn sidebar_row(&mut self, cx: &mut Context<Self>, label: &str, selected: bool, action: Sid) -> impl IntoElement + 'static {
        let bg = if selected { rgb(ROW_ACTIVE) } else { rgb(SIDEBAR) };
        let fg = if selected { rgb(FG) } else { rgb(MUTED) };
        div()
            .w_full()
            .h(px(30.))
            .px_3()
            .flex()
            .items_center()
            .rounded_md()
            .bg(bg)
            .hover(|style| style.bg(rgb(HOVER)))
            .text_size(px(13.))
            .text_color(fg)
            .cursor_pointer()
            .child(label.to_string())
            .id(format!("row-{:?}", action))
            .on_click(cx.listener(move |this, _, _, cx| this.on_row(action, cx)))
    }



    fn on_row(&mut self, row: Sid, cx: &mut Context<Self>) {
        let ru = self.ru;
        let mut restart = false;
        match row {
            Sid::NavBrowse => {
                if self.view == View::Favorites {
                    restart = true;
                }
            }
            Sid::NavFav => {
                self.view = View::Favorites;
                self.items = self.favorites.clone();
                self.selected = None;
                self.page = 1;
                self.status = if ru {
                    format!("Избранное: {}", self.items.len())
                } else {
                    format!("Favorites: {}", self.items.len())
                };
                self.status_err = false;
                self.start_thumbs(cx);
                cx.notify();
                return;
            }
            Sid::CatAll => {
                self.category = Category::All;
                restart = true;
            }
            Sid::CatGeneral => {
                self.category = Category::General;
                restart = true;
            }
            Sid::CatAnime => {
                self.category = Category::Anime;
                restart = true;
            }
            Sid::CatPeople => {
                self.category = Category::People;
                restart = true;
            }
            Sid::Res1080 => {
                let v = Resolution::R1920x1080;
                self.resolution = if self.resolution == Some(v) { None } else { Some(v) };
                restart = true;
            }
            Sid::Res1440 => {
                let v = Resolution::R2560x1440;
                self.resolution = if self.resolution == Some(v) { None } else { Some(v) };
                restart = true;
            }
            Sid::Res4k => {
                let v = Resolution::R3840x2160;
                self.resolution = if self.resolution == Some(v) { None } else { Some(v) };
                restart = true;
            }
            Sid::Ratio169 => {
                let v = Ratio::R16x9;
                self.ratio = if self.ratio == Some(v) { None } else { Some(v) };
                restart = true;
            }
            Sid::Ratio219 => {
                let v = Ratio::R21x9;
                self.ratio = if self.ratio == Some(v) { None } else { Some(v) };
                restart = true;
            }
            Sid::Ratio1610 => {
                let v = Ratio::R16x10;
                self.ratio = if self.ratio == Some(v) { None } else { Some(v) };
                restart = true;
            }
        }
        if restart {
            self.search(1, cx);
        } else {
            cx.notify();
        }
    }

    fn sort_pill(&mut self, cx: &mut Context<Self>, label: &str, order: Order) -> impl IntoElement + 'static {
        let active = self.order == order;
        div()
            .px_2()
            .py_1()
            .rounded_md()
            .border_1()
            .border_color(if active { rgb(ACCENT) } else { rgb(BORDER) })
            .bg(if active { rgb(CARD_ALT) } else { rgb(CARD) })
            .text_size(px(11.))
            .text_color(if active { rgb(FG) } else { rgb(MUTED) })
            .cursor_pointer()
            .hover(|style| style.bg(rgb(HOVER)))
            .child(label.to_string())
            .id(format!("sort-{:?}", order))
            .on_click(cx.listener(move |this, _, _, cx| {
                if this.view == View::Favorites {
                    return;
                }
                this.order = order;
                this.search(1, cx);
            }))
    }

    fn action_button(&self, cx: &mut Context<Self>, label: &str, kind: Act, primary: bool) -> impl IntoElement + 'static {
        let enabled = !matches!(kind, Act::Tags);
        let bg = if !enabled {
            rgb(CARD)
        } else if primary {
            rgb(ACCENT)
        } else {
            rgb(CARD_ALT)
        };
        let border = if primary && enabled { rgb(ACCENT_HI) } else { rgb(BORDER) };
        let fg = if !enabled {
            rgb(MUTED)
        } else if primary {
            rgb(WHITE)
        } else {
            rgb(FG)
        };
        let base = div()
            .w_full()
            .h(px(38.))
            .rounded_lg()
            .flex()
            .items_center()
            .justify_center()
            .border_1()
            .border_color(border)
            .bg(bg)
            .text_size(px(13.))
            .text_color(fg)
            .child(label.to_string());
        let base = if enabled {
            base.cursor_pointer()
                .hover(|style| style.bg(rgb(if primary { ACCENT_HI } else { HOVER })))
        } else {
            base
        };
        let el = base.id(format!("act-{:?}", kind));
        if enabled {
            el.on_click(cx.listener(move |this, _, _, cx| match kind {
                Act::Apply => this.apply_wallpaper(cx),
                Act::Download => this.download_wallpaper(cx),
                Act::Favorite => this.toggle_favorite(cx),
                Act::Tags => {}
            }))
        } else {
            el
        }
    }

    fn meta_row(label: &str, value: &str) -> impl IntoElement {
        div()
            .w_full()
            .flex()
            .items_center()
            .justify_between()
            .text_size(px(12.))
            .child(div().text_color(rgb(MUTED)).child(label.to_string()))
            .child(div().text_color(rgb(FG)).child(value.to_string()))
    }

    fn card(&mut self, index: usize, cx: &mut Context<Self>) -> impl IntoElement + 'static {
        let item = self.items[index].clone();
        let item = &item;
        let selected = self.selected == Some(index);
        let fav = self.favorites.iter().any(|f| f.id() == item.id());
        let cat = category_label(item.category.as_str(), self.ru);
        let views = fmt_views(item.views);

        let image = div()
            .relative()
            .w(px(CARD_W))
            .h(px(CARD_H))
            .rounded_lg()
            .overflow_hidden()
            .border_1()
            .border_color(if selected { rgb(ACCENT) } else { rgb(BORDER) })
            .child(if self.thumb_ok.contains(item.id()) {
                img(thumb_path(item.id()))
                    .id(format!("thumb-{}", item.id()))
                    .size_full()
                    .object_fit(ObjectFit::Cover)
                    .into_any_element()
            } else {
                div()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(rgb(CARD_ALT))
                    .text_size(px(16.))
                    .text_color(rgb(MUTED))
                    .child("…".to_string())
                    .into_any_element()
            })
            .child(
                // category chip, top-left
                div()
                    .absolute()
                    .top(px(8.))
                    .left(px(8.))
                    .px_2()
                    .py(px(1.))
                    .rounded_md()
                    .bg(hsla(0.0, 0.0, 0.0, 0.62))
                    .text_size(px(10.))
                    .text_color(rgb(WHITE))
                    .child(cat),
            )
            .child(
                // meta strip, bottom
                div()
                    .absolute()
                    .bottom(px(0.))
                    .left(px(0.))
                    .right(px(0.))
                    .h(px(26.))
                    .px_2()
                    .flex()
                    .items_center()
                    .justify_between()
                    .bg(hsla(0.0, 0.0, 0.0, 0.55))
                    .text_size(px(10.))
                    .text_color(rgb(WHITE))
                    .child(div().child(format!("{}×{}", item.width, item.height)))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .child(Icon::new(IconName::Eye).xsmall())
                            .child(views),
                    )
                    .child(
                        Icon::new(if fav { IconName::Heart } else { IconName::HeartOff })
                            .xsmall()
                            .text_color(if fav { rgb(ACCENT) } else { rgb(WHITE) }),
                    ),
            );

        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .cursor_pointer()
            .child(image)
            .child(
                div()
                    .w(px(CARD_W))
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_size(px(11.))
                    .text_color(if selected { rgb(FG) } else { rgb(MUTED) })
                    .child(item.id().to_uppercase())
                    .child(if fav {
                        Icon::new(IconName::Heart).xsmall().text_color(rgb(ACCENT))
                    } else {
                        Icon::new(IconName::HeartOff).xsmall().text_color(rgb(MUTED))
                    }),
            )
            .id(format!("card-{index}"))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.selected = Some(index);
                cx.notify();
            }))
    }

    fn render_sidebar(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let cat_all = self.category == Category::All;
        let cat_general = self.category == Category::General;
        let cat_anime = self.category == Category::Anime;
        let cat_people = self.category == Category::People;
        let res1080 = self.resolution == Some(Resolution::R1920x1080);
        let res1440 = self.resolution == Some(Resolution::R2560x1440);
        let res4k = self.resolution == Some(Resolution::R3840x2160);
        let r169 = self.ratio == Some(Ratio::R16x9);
        let r219 = self.ratio == Some(Ratio::R21x9);
        let r1610 = self.ratio == Some(Ratio::R16x10);
        let ru = self.ru;

        div()
            .size_full()
            .w(px(SIDEBAR_W))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap_1()
            .px_3()
            .py_4()
            .bg(rgb(SIDEBAR))
            .border_r_1()
            .border_color(rgb(BORDER))
            .child(section_title(if ru { "НАВИГАЦИЯ" } else { "NAVIGATION" }))
            .child(self.sidebar_row(
                cx,
                &nav(ru, "Обзор"),
                self.view == View::Browse,
                Sid::NavBrowse,
            ))
            .child(self.sidebar_row(
                cx,
                &nav(ru, "Избранное"),
                self.view == View::Favorites,
                Sid::NavFav,
            ))
            .child(section_title(if ru { "КАТЕГОРИИ" } else { "CATEGORIES" }))
            .child(self.sidebar_row(cx, &catl(ru, "Все"), cat_all, Sid::CatAll))
            .child(self.sidebar_row(cx, &catl(ru, "Общие"), cat_general, Sid::CatGeneral))
            .child(self.sidebar_row(cx, &catl(ru, "Аниме"), cat_anime, Sid::CatAnime))
            .child(self.sidebar_row(cx, &catl(ru, "Люди"), cat_people, Sid::CatPeople))
            .child(section_title(if ru { "РАЗРЕШЕНИЕ" } else { "RESOLUTION" }))
            .child(self.sidebar_row(cx, "1920 × 1080", res1080, Sid::Res1080))
            .child(self.sidebar_row(cx, "2560 × 1440", res1440, Sid::Res1440))
            .child(self.sidebar_row(cx, "3840 × 2160 (4K)", res4k, Sid::Res4k))
            .child(section_title(if ru { "СООТНОШЕНИЕ СТОРОН" } else { "ASPECT RATIO" }))
            .child(self.sidebar_row(cx, "16:9", r169, Sid::Ratio169))
            .child(self.sidebar_row(cx, "21:9", r219, Sid::Ratio219))
            .child(self.sidebar_row(cx, "16:10", r1610, Sid::Ratio1610))
    }

    fn render_center(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ru = self.ru;
        let page = self.page;
        let status = self.status.clone();
        let status_err = self.status_err;
        let n = self.items.len();
        let count = self.items.len();

        let header = div()
            .w_full()
            .flex()
            .items_center()
            .gap_3()
            .px_4()
            .pt_4()
            .child(
                div()
                    .flex_1()
                    .min_w(px(220.))
                    .h(px(36.))
                    .px_3()
                    .flex()
                    .items_center()
                    .gap_2()
                    .rounded_lg()
                    .border_1()
                    .border_color(rgb(BORDER))
                    .bg(rgb(CARD))
                    .child(Icon::new(IconName::Search).small().text_color(rgb(MUTED)))
                    .child(Input::new(&self.input).appearance(false).flex_1()),
            )
            .child(self.sort_pill(cx, if ru { "По дате" } else { "Date" }, Order::Recent))
            .child(self.sort_pill(cx, if ru { "Просмотры" } else { "Views" }, Order::Views))
            .child(self.sort_pill(cx, if ru { "Избранное" } else { "Top" }, Order::Favorites))
            .child(self.sort_pill(cx, if ru { "Случайно" } else { "Random" }, Order::Random));

        let status_line = div()
            .w_full()
            .px_4()
            .pt_1()
            .pb_2()
            .text_size(px(11.))
            .text_color(if status_err { rgb(ACCENT) } else { rgb(MUTED) })
            .child(if status.is_empty() {
                if ru {
                    format!("{n} результатов")
                } else {
                    format!("{n} results")
                }
            } else {
                status
            });

        let grid = div()
            .id("grid")
            .flex_1()
            .min_h(px(0.))
            .min_w(px(0.))
            .px_4()
            .pb_4()
            .overflow_y_scrollbar()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .content_start()
                    .gap(px(16.))
                    .children((0..count).map(|i| self.card(i, cx))),
            );

        let footer = div()
            .w_full()
            .flex()
            .items_center()
            .gap_2()
            .px_4()
            .py_3()
            .child(self.nav_button(cx, if ru { "Назад" } else { "Back" }, page > 1, true))
            .child(self.nav_button(cx, if ru { "Далее" } else { "Next" }, true, false));

        let _ = window;
        v_flex()
            .size_full()
            .flex_1()
            .min_w(px(0.))
            .child(header)
            .child(status_line)
            .child(grid)
            .child(footer)
    }

    fn nav_button(&mut self, cx: &mut Context<Self>, label: &str, enabled: bool, back: bool) -> impl IntoElement + 'static {
        let base = div()
            .px_4()
            .py(px(7.))
            .rounded_lg()
            .border_1()
            .border_color(rgb(BORDER))
            .bg(rgb(CARD))
            .text_size(px(12.))
            .text_color(if enabled { rgb(FG) } else { rgb(MUTED) })
            .child(label.to_string());
        let base = if enabled {
            base.cursor_pointer().hover(|style| style.bg(rgb(HOVER)))
        } else {
            base
        };
        let el = base.id(format!("nav-{}", if back { "prev" } else { "next" }));
        if enabled {
            el.on_click(cx.listener(move |this, _, _, cx| {
                if back {
                    if this.page > 1 {
                        let p = this.page - 1;
                        this.search(p, cx);
                    }
                } else {
                    let p = this.page + 1;
                    this.search(p, cx);
                }
            }))
        } else {
            el
        }
    }

    fn render_detail(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let ru = self.ru;
        let selected = self.selected.and_then(|i| self.items.get(i));
        let panel = div()
            .size_full()
            .w(px(DETAIL_W))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap_3()
            .px_4()
            .py_4()
            .bg(rgb(CARD))
            .border_l_1()
            .border_color(rgb(BORDER));

        let preview = match selected {
            Some(item) => div()
                .w_full()
                .h(px(150.))
                .rounded_lg()
                .overflow_hidden()
                .border_1()
                .border_color(rgb(BORDER))
                .child(if self.thumb_ok.contains(item.id()) {
                    img(thumb_path(item.id()))
                        .id(format!("preview-{}", item.id()))
                        .size_full()
                        .object_fit(ObjectFit::Cover)
                        .into_any_element()
                } else {
                    div()
                        .size_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .bg(rgb(CARD_ALT))
                        .text_size(px(12.))
                        .text_color(rgb(MUTED))
                        .child(if ru { "Загрузка обложки…" } else { "Loading…" }.to_string())
                        .into_any_element()
                }),
            None => div()
                .w_full()
                .h(px(150.))
                .rounded_lg()
                .border_1()
                .border_color(rgb(BORDER))
                .bg(rgb(CARD_ALT))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(12.))
                .text_color(rgb(MUTED))
                .child(if ru { "Выберите обои" } else { "Select a wallpaper" }),
        };

        let title = div()
            .text_size(px(20.))
            .text_color(rgb(FG))
            .child(selected.map(|i| i.id().to_uppercase()).unwrap_or_else(|| "—".into()));

        let meta = div().w_full().flex().flex_col().gap(px(2.)).children(match selected {
            Some(item) => vec![
                Self::meta_row(
                    if ru { "Загрузил" } else { "Uploader" },
                    if item.uploader.is_empty() { "—" } else { &item.uploader },
                ),
                Self::meta_row(
                    if ru { "Разрешение" } else { "Resolution" },
                    &format!("{} × {}", item.width, item.height),
                ),
                Self::meta_row(
                    if ru { "Соотношение" } else { "Aspect Ratio" },
                    &aspect_ratio(item.width, item.height),
                ),
                Self::meta_row(if ru { "Просмотры" } else { "Views" }, &fmt_views(item.views)),
                Self::meta_row(
                    if ru { "В избранном" } else { "Favorites" },
                    &fmt_views(item.favorites),
                ),
                Self::meta_row(if ru { "Размер" } else { "Size" }, &fmt_size(item.file_size)),
            ],
            None => vec![],
        });

        let tags_label = div()
            .text_size(px(12.))
            .text_color(rgb(MUTED))
            .child(if ru { "Теги" } else { "Tags" }.to_string());
        let tags: Vec<String> = selected.map(|i| i.tags.clone()).unwrap_or_default();
        let tags_row = if tags.is_empty() {
            div()
                .w_full()
                .text_size(px(12.))
                .text_color(rgb(FG))
                .child("—")
        } else {
            div()
                .w_full()
                .flex()
                .flex_wrap()
                .gap_2()
                .children(tags.iter().take(8).map(|t| {
                    div()
                        .px_2()
                        .py(px(2.))
                        .rounded_md()
                        .border_1()
                        .border_color(rgb(BORDER))
                        .bg(rgb(CARD_ALT))
                        .text_size(px(11.))
                        .text_color(rgb(FG))
                        .child(t.clone())
                }))
        };

        let fav_active = selected
            .map(|i| self.favorites.iter().any(|f| f.id() == i.id()))
            .unwrap_or(false);
        let fav_label = if fav_active {
            if ru {
                "В избранном ♥"
            } else {
                "In Favorites ♥"
            }
        } else if ru {
            "В избранное"
        } else {
            "Add to Favorites"
        };

        let (bar_w, prog_label) = match (&self.dl, selected) {
            (Some((id, done, total)), Some(item)) if item.id() == id.as_str() => {
                let pct = (*done as f32 / (*total).max(1) as f32).clamp(0.0, 1.0);
                let text = format!("{:.0}% · {} / {}", pct * 100.0, fmt_size(*done), fmt_size(*total));
                (pct, text)
            }
            _ => (0.0, String::new()),
        };
        let progress = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(
                div()
                    .w_full()
                    .h(px(6.))
                    .rounded_full()
                    .bg(rgb(CARD_ALT))
                    .overflow_hidden()
                    .child(
                        div()
                            .h_full()
                            .rounded_full()
                            .bg(rgb(ACCENT))
                            .w(px(268.0 * bar_w)),
                    ),
            )
            .child(
                div()
                    .text_size(px(10.))
                    .text_color(rgb(MUTED))
                    .child(prog_label),
            );

        panel
            .child(preview)
            .child(progress)
            .child(title)
            .child(meta)
            .child(tags_label)
            .child(tags_row)
            .child(div().h(px(6.)))
            .child(self.action_button(cx, if ru { "Установить обои" } else { "Set as Wallpaper" }, Act::Apply, true))
            .child(self.action_button(cx, if ru { "Скачать" } else { "Download" }, Act::Download, false))
            .child(self.action_button(cx, fav_label, Act::Favorite, false))
            .child(self.action_button(cx, if ru { "Изменить теги" } else { "Edit Tags" }, Act::Tags, false))
    }
}

impl Render for Gallery {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        h_flex()
            .size_full()
            .bg(rgb(PAGE))
            .child(self.render_sidebar(cx))
            .child(self.render_center(window, cx))
            .child(self.render_detail(cx))
    }
}

// ---- helpers ------------------------------------------------------------

fn nav(ru: bool, l: &str) -> String {
    if ru {
        l.to_string()
    } else {
        match l {
            "Обзор" => "Browse",
            "Избранное" => "Favorites",
            "Загрузки" => "Uploads",
            _ => "Settings",
        }
        .to_string()
    }
}

fn catl(ru: bool, l: &str) -> String {
    if ru {
        l.to_string()
    } else {
        match l {
            "Все" => "All",
            "Общие" => "General",
            "Аниме" => "Anime",
            _ => "People",
        }
        .to_string()
    }
}

fn gallery_data_dir() -> std::path::PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("AuraGallery")))
        .or_else(|| {
            std::env::var_os("LOCALAPPDATA")
                .map(|base| std::path::PathBuf::from(base).join("AuraGallery"))
        })
        .unwrap_or_else(|| std::env::temp_dir().join("AuraGallery"))
}

fn thumb_path(id: &str) -> std::path::PathBuf {
    gallery_data_dir().join("thumbs").join(format!("{id}.jpg"))
}

fn cache_path(item: &Wallpaper) -> std::path::PathBuf {
    gallery_data_dir()
        .join("cache")
        .join(format!("{}.{}", item.id(), item.extension()))
}

fn favorites_path() -> Option<std::path::PathBuf> {
    std::env::current_exe()
        .ok()
        .map(|exe| exe.with_file_name("gallery-favorites.json"))
}

fn load_favorites() -> Vec<Wallpaper> {
    favorites_path()
        .and_then(|path| std::fs::read(path).ok())
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

fn save_favorites(items: &[Wallpaper]) {
    if let Some(path) = favorites_path() {
        if let Ok(json) = serde_json::to_string_pretty(items) {
            let _ = std::fs::write(path, json);
        }
    }
}

fn section_title(text: &str) -> impl IntoElement {
    div()
        .mt_3()
        .mb_1()
        .px_3()
        .text_size(px(10.))
        .text_color(rgb(MUTED))
        .child(text.to_string())
}

fn category_label(cat: &str, ru: bool) -> &'static str {
    match cat {
        "general" => {
            if ru {
                "Общие"
            } else {
                "General"
            }
        }
        "anime" => {
            if ru {
                "Аниме"
            } else {
                "Anime"
            }
        }
        "people" => {
            if ru {
                "Люди"
            } else {
                "People"
            }
        }
        _ => {
            if ru {
                "Общие"
            } else {
                "General"
            }
        }
    }
}

fn fmt_views(v: u64) -> String {
    if v >= 1_000_000 {
        format!("{:.1}M", v as f64 / 1_000_000.0)
    } else if v >= 1_000 {
        format!("{:.1}k", v as f64 / 1_000.0)
    } else {
        v.to_string()
    }
}

fn fmt_size(bytes: u64) -> String {
    if bytes >= 1 << 30 {
        format!("{:.1} GB", bytes as f64 / (1 << 30) as f64)
    } else if bytes >= 1 << 20 {
        format!("{:.1} MB", bytes as f64 / (1 << 20) as f64)
    } else if bytes >= 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else if bytes == 0 {
        "—".into()
    } else {
        format!("{bytes} B")
    }
}

fn aspect_ratio(w: u32, h: u32) -> String {
    let gcd = |mut a: u32, mut b: u32| {
        while b != 0 {
            let t = a % b;
            a = b;
            b = t;
        }
        a
    };
    let g = gcd(w.max(1), h.max(1));
    format!("{}:{}", w / g, h / g)
}

fn main() {
    application().with_assets(assets::Assets).run(|cx| {
        init(cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(1360.), px(780.)),
                cx,
            ))),
            titlebar: Some(TitlebarOptions {
                title: Some("Галерея обоев — AuraDock".into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        open_window(options, cx, |window, cx| {
            let entity = cx.new(|cx| Gallery::new(window, cx));
            entity.update(cx, |this, cx| this.search(1, cx));
            entity
        })
        .expect("Failed to open the gallery window");
    });
}

//! Modeless wallpaper gallery in three columns: filter sidebar, card grid,
//! detail panel. Network and WIC decoding happen on a worker; only bounded
//! pixel buffers cross to the window thread. Nothing is applied until the
//! user explicitly presses Apply.
use std::collections::HashSet;
use std::sync::{Arc, atomic::{AtomicBool,AtomicIsize,AtomicU64,Ordering}, mpsc::{self,Sender,Receiver}};
use windows::core::{w,PCWSTR,PWSTR,HSTRING};
use windows::Win32::Foundation::{HWND,LPARAM,LRESULT,WPARAM,GENERIC_READ,COLORREF,RECT,POINT,SIZE};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::{CoCreateInstance,CLSCTX_INPROC_SERVER};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::*;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{SetFocus,GetKeyState,EnableWindow,VK_TAB,VK_SHIFT};
use windows::Win32::UI::WindowsAndMessaging::*;
use laminar_sys::wallhaven_catalog::{self as wallhaven,Wallpaper,Category,Order,Resolution,Ratio};

static OPEN: AtomicBool=AtomicBool::new(false);
static WINDOW: AtomicIsize=AtomicIsize::new(0);
// Painting can be re-entered synchronously by a child control while State is
// being updated. Keep immutable theme values separate from the mutable State.
thread_local! { static PALETTE: std::cell::Cell<Palette> = const { std::cell::Cell::new(Palette::zero()) }; }
const CLASS: PCWSTR=w!("AuraDock.WallpaperGallery");
const SEARCH:usize=101; const SORT:usize=102; const LIST:usize=103;
const APPLY:usize=106; const PREV:usize=108; const NEXT:usize=109;
const DOWNLOAD:usize=110; const FAVORITES:usize=111; const EDITTAGS:usize=112;
// Tile geometry: a 16:9 card that fits two to three columns in the centre.
const TW:u32=208; const TH:u32=117; const TILE_RADIUS:u32=16;
const SPX:u32=232; const SPY:u32=160;

#[derive(Clone,Copy)]
struct Palette { bg_top:COLORREF, bg_bottom:COLORREF, card:COLORREF, card_alt:COLORREF, border:COLORREF, fg:COLORREF, muted:COLORREF, accent:COLORREF, high:bool }
impl Palette {
    const fn zero()->Self { Self { bg_top:COLORREF(0), bg_bottom:COLORREF(0), card:COLORREF(0), card_alt:COLORREF(0), border:COLORREF(0), fg:COLORREF(0), muted:COLORREF(0), accent:COLORREF(0), high:false } }
    fn dark()->Self { fn c(r:u8,g:u8,b:u8)->COLORREF { COLORREF((r as u32)|((g as u32)<<8)|((b as u32)<<16)) } Self { bg_top:c(32,32,43), bg_bottom:c(19,20,28), card:c(36,37,49), card_alt:c(43,44,58), border:c(63,65,82), fg:c(245,245,247), muted:c(168,169,181), accent:c(255,132,26), high:false } }
    fn light()->Self { fn c(r:u8,g:u8,b:u8)->COLORREF { COLORREF((r as u32)|((g as u32)<<8)|((b as u32)<<16)) } Self { bg_top:c(252,252,255), bg_bottom:c(236,238,247), card:c(255,255,255), card_alt:c(246,247,252), border:c(225,227,236), fg:c(28,30,39), muted:c(104,108,124), accent:c(255,132,26), high:false } }
    fn high_contrast()->Self { unsafe { Self { bg_top:COLORREF(GetSysColor(COLOR_WINDOW)), bg_bottom:COLORREF(GetSysColor(COLOR_WINDOW)), card:COLORREF(GetSysColor(COLOR_WINDOW)), card_alt:COLORREF(GetSysColor(COLOR_BTNFACE)), border:COLORREF(GetSysColor(COLOR_WINDOWFRAME)), fg:COLORREF(GetSysColor(COLOR_WINDOWTEXT)), muted:COLORREF(GetSysColor(COLOR_GRAYTEXT)), accent:COLORREF(GetSysColor(COLOR_HIGHLIGHT)), high:true } } }
}
fn palette()->Palette { PALETTE.with(|v|v.get()) }

/// Sidebar destinations. Rows are painted chrome; clicks are hit-tested.
#[derive(Clone,Copy,PartialEq,Eq)]
enum Row{NavBrowse,NavFav,NavUploads,NavSettings,CatAll,CatGeneral,CatAnime,CatPeople,PurSfw,PurSketchy,PurNsfw,Res1080,Res1440,Res4k,ResCustom,Ratio169,Ratio219,Ratio1610}
const ROWS:[Row;18]=[Row::NavBrowse,Row::NavFav,Row::NavUploads,Row::NavSettings,Row::CatAll,Row::CatGeneral,Row::CatAnime,Row::CatPeople,Row::PurSfw,Row::PurSketchy,Row::PurNsfw,Row::Res1080,Row::Res1440,Row::Res4k,Row::ResCustom,Row::Ratio169,Row::Ratio219,Row::Ratio1610];

fn rr_rect(dc: HDC, r: RECT, fill: COLORREF, border: COLORREF, radius: i32) {
    let brush = unsafe { CreateSolidBrush(fill) };
    let pen = unsafe { CreatePen(PS_SOLID, 1, border) };
    let old_brush = unsafe { SelectObject(dc, brush.into()) };
    let old_pen = unsafe { SelectObject(dc, pen.into()) };
    unsafe {
        let _ = RoundRect(dc, r.left, r.top, r.right, r.bottom, radius, radius);
        let _ = SelectObject(dc, old_brush);
        let _ = SelectObject(dc, old_pen);
        let _ = DeleteObject(brush.into());
        let _ = DeleteObject(pen.into());
    }
}
fn fill_rect(dc: HDC, r: RECT, fill: COLORREF) {
    let brush = unsafe { CreateSolidBrush(fill) };
    unsafe { let _ = FillRect(dc, &r, brush); let _ = DeleteObject(brush.into()); }
}
fn stroke_ellipse(dc: HDC, r: RECT, color: COLORREF, width: i32) {
    let pen = unsafe { CreatePen(PS_SOLID, width, color) };
    let old_pen = unsafe { SelectObject(dc, pen.into()) };
    let old_brush = unsafe { SelectObject(dc, GetStockObject(NULL_PEN).into()) };
    unsafe {
        let _ = Ellipse(dc, r.left, r.top, r.right, r.bottom);
        let _ = SelectObject(dc, old_brush);
        let _ = SelectObject(dc, old_pen);
        let _ = DeleteObject(pen.into());
    }
}
fn fill_ellipse(dc: HDC, r: RECT, color: COLORREF) {
    let brush = unsafe { CreateSolidBrush(color) };
    let old_brush = unsafe { SelectObject(dc, brush.into()) };
    let old_pen = unsafe { SelectObject(dc, GetStockObject(NULL_PEN).into()) };
    unsafe {
        let _ = Ellipse(dc, r.left, r.top, r.right, r.bottom);
        let _ = SelectObject(dc, old_pen);
        let _ = SelectObject(dc, old_brush);
        let _ = DeleteObject(brush.into());
    }
}
fn fill_polygon(dc: HDC, pts: &[POINT], color: COLORREF) {
    let brush = unsafe { CreateSolidBrush(color) };
    let old_brush = unsafe { SelectObject(dc, brush.into()) };
    let old_pen = unsafe { SelectObject(dc, GetStockObject(NULL_PEN).into()) };
    unsafe {
        let _ = Polygon(dc, pts);
        let _ = SelectObject(dc, old_pen);
        let _ = SelectObject(dc, old_brush);
        let _ = DeleteObject(brush.into());
    }
}
fn draw_text(dc: HDC, font: HFONT, value: &str, rect: &mut RECT, color: COLORREF, flags: DRAW_TEXT_FORMAT) {
    let mut wide: Vec<u16> = value.encode_utf16().collect();
    let old = unsafe { SelectObject(dc, font.into()) };
    unsafe {
        let _ = SetTextColor(dc, color);
        let _ = SetBkMode(dc, TRANSPARENT);
        let mut rect = *rect;
        let _ = DrawTextW(dc, &mut wide, &mut rect, flags);
        let _ = SelectObject(dc, old);
    }
}
fn text_width(dc: HDC, font: HFONT, value: &str) -> i32 {
    let wide: Vec<u16> = value.encode_utf16().collect();
    let old = unsafe { SelectObject(dc, font.into()) };
    let mut size = SIZE::default();
    unsafe { let _ = GetTextExtentPoint32W(dc, &wide, &mut size); let _ = SelectObject(dc, old); }
    size.cx
}

/// Rounded-tile raster pipeline: signed-distance coverage, border blend,
/// straight alpha until a final premultiply (image lists and AlphaBlend both
/// expect premultiplied 32-bit pixels).
fn cover_rounded(x: f32, y: f32, w: u32, h: u32, radius: u32) -> (f32, f32) {
    let px = x + 0.5;
    let py = y + 0.5;
    let hw = w as f32 / 2.0;
    let hh = h as f32 / 2.0;
    let r = radius as f32;
    let qx = (px - hw).abs() - (hw - r);
    let qy = (py - hh).abs() - (hh - r);
    let d = qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - r;
    ((0.5 - d).clamp(0.0, 1.0), d)
}
fn blend(base: (u8,u8,u8), top: (u8,u8,u8), amount: f32) -> (u8,u8,u8) {
    let mix = |a: u8, b: u8| a as f32 + (b as f32 - a as f32) * amount;
    (mix(base.0, top.0) as u8, mix(base.1, top.1) as u8, mix(base.2, top.2) as u8)
}
fn put_bgra(pixels: &mut [u8], x: usize, y: usize, b: u8, g: u8, r: u8, a: u8) {
    let i = (y * TW as usize + x) * 4;
    pixels[i] = b; pixels[i + 1] = g; pixels[i + 2] = r; pixels[i + 3] = a;
}
fn round_tile<F: Fn(f32, f32) -> (u8, u8, u8)>(border: (u8, u8, u8), fill: F) -> Vec<u8> {
    let mut pixels = vec![0; (TW * TH * 4) as usize];
    for y in 0..TH {
        for x in 0..TW {
            let (coverage, distance) = cover_rounded(x as f32, y as f32, TW, TH, TILE_RADIUS);
            if coverage <= 0.0 { continue; }
            let mut rgb = fill(x as f32, y as f32);
            if distance > -1.25 { rgb = blend(rgb, border, 0.26 * (distance + 1.25).clamp(0.0, 1.0)); }
            put_bgra(&mut pixels, x as usize, y as usize, rgb.2, rgb.1, rgb.0, (coverage * 255.0).round() as u8);
        }
    }
    pixels
}
fn premultiply(pixels: &mut [u8]) {
    for px in pixels.chunks_exact_mut(4) {
        let a = px[3] as u32;
        if a == 255 { continue; }
        px[0] = ((px[0] as u32 * a) / 255) as u8;
        px[1] = ((px[1] as u32 * a) / 255) as u8;
        px[2] = ((px[2] as u32 * a) / 255) as u8;
    }
}
fn point_tri(x: f32, y: f32, ax: f32, ay: f32, bx: f32, by: f32, cx: f32, cy: f32) -> bool {
    let cross = |x1: f32, y1: f32, x2: f32, y2: f32| (x - x1) * (y2 - y1) - (y - y1) * (x2 - x1);
    let d1 = cross(ax, ay, bx, by);
    let d2 = cross(bx, by, cx, cy);
    let d3 = cross(cx, cy, ax, ay);
    !((d1 < 0.0 || d2 < 0.0 || d3 < 0.0) && (d1 > 0.0 || d2 > 0.0 || d3 > 0.0))
}
fn tile_base(x: f32, y: f32, light: bool) -> (u8, u8, u8) {
    let _ = x;
    let t = y / (TH - 1) as f32;
    let mix = |a: u8, b: u8| a as f32 + (b as f32 - a as f32) * t;
    if light {
        (mix(241, 220) as u8, mix(243, 226) as u8, mix(249, 239) as u8)
    } else {
        (mix(63, 38) as u8, mix(65, 41) as u8, mix(84, 54) as u8)
    }
}
fn placeholder_tile(light: bool) -> Vec<u8> {
    let border = if light { (28, 30, 39) } else { (255, 255, 255) };
    let (tw, th) = (TW as f32, TH as f32);
    let mut pixels = round_tile(border, |x, y| {
        let mut rgb = tile_base(x, y, light);
        let sun_dx = x - 0.73 * tw;
        let sun_dy = y - 0.30 * th;
        if sun_dx * sun_dx + sun_dy * sun_dy < (0.065 * tw) * (0.065 * tw) { rgb = (255, 154, 63); }
        else if point_tri(x, y, 0.086*tw, 0.837*th, 0.457*tw, 0.399*th, 0.821*tw, 0.837*th) { rgb = if light { (180, 188, 208) } else { (77, 96, 124) }; }
        else if point_tri(x, y, 0.414*tw, 0.861*th, 0.643*tw, 0.278*th, 0.964*tw, 0.861*th) { rgb = if light { (127, 145, 178) } else { (101, 122, 157) }; }
        rgb
    });
    premultiply(&mut pixels);
    pixels
}
fn dpi_scale(hwnd:HWND)->f32 { (unsafe{GetDpiForWindow(hwnd)}.max(96) as f32 / 96.0).clamp(1.0, 4.0) }
fn wide(s:&str)->Vec<u16>{s.encode_utf16().chain(Some(0)).collect()}
fn send(h:HWND,m:u32,w:usize,l:isize)->isize{unsafe{SendMessageW(h,m,Some(WPARAM(w)),Some(LPARAM(l))).0}}
fn text(h:HWND,s:&str){let x=wide(s);unsafe{let _=SetWindowTextW(h,PCWSTR(x.as_ptr()));}}
fn stock_font() -> HFONT { HFONT(unsafe { GetStockObject(DEFAULT_GUI_FONT) }.0) }
fn create_font(name: &str, height: i32, weight: i32) -> HFONT {
    let face = wide(name);
    unsafe { CreateFontW(height, 0, 0, 0, weight, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, CLEARTYPE_QUALITY, DEFAULT_PITCH.0 as u32, PCWSTR(face.as_ptr())) }
}
fn lerp_color(a:COLORREF,b:COLORREF,t:f32)->COLORREF{
    let t=t.clamp(0.0,1.0);
    let mix=|s:u32|{let x=((a.0>>s)&0xff) as f32;let y=((b.0>>s)&0xff) as f32;(((x+(y-x)*t) as u32)&0xff)<<s};
    COLORREF(mix(0)|mix(8)|mix(16))
}
fn fmt_views(v:u64)->String{
    if v>=1_000_000 {format!("{:.1}M",v as f64/1_000_000.0)}
    else if v>=1_000 {format!("{:.1}k",v as f64/1_000.0)}
    else {v.to_string()}
}
fn fmt_size(bytes:u64)->String{
    if bytes>=1<<30 {format!("{:.1} GB",bytes as f64/(1<<30) as f64)}
    else if bytes>=1<<20 {format!("{:.1} MB",bytes as f64/(1<<20) as f64)}
    else if bytes>=1024 {format!("{:.1} KB",bytes as f64/1024.0)}
    else if bytes==0 {"—".into()} else {format!("{bytes} B")}
}
fn aspect_ratio(w:u32,h:u32)->String{
    let gcd=|mut a:u32,mut b:u32|{while b!=0{let t=a%b;a=b;b=t;}a};
    let g=gcd(w.max(1),h.max(1));
    format!("{}:{}",w/g,h/g)
}
fn state(h:HWND)->Option<&'static mut State>{unsafe{(GetWindowLongPtrW(h,GWLP_USERDATA) as *mut State).as_mut()}}
fn point_from_lparam(lp:LPARAM)->(i32,i32){(((lp.0&0xffff) as i16) as i32,(((lp.0>>16)&0xffff) as i16) as i32)}

#[derive(Clone,Copy)]
struct Layout{
    sidebar:RECT, rows:[(Row,RECT);18],
    search:RECT, sort:RECT, status:RECT,
    grid:RECT, list:RECT, prev:RECT, next:RECT,
    panel:RECT, preview:RECT,
    b_apply:RECT, b_download:RECT, b_fav:RECT, b_tags:RECT,
}
fn px(k: f32, v: f32) -> i32 { (v * k).round() as i32 }
/// Sidebar rows: five labelled sections packed to fit a 630px-tall client area.
fn sidebar_rows(k: f32) -> [(Row,RECT);18] {
    let x0=px(k,12.0); let x1=px(k,212.0); let h=px(k,24.0);
    let ys=[28,54,80,106, 160,186,212,238, 292,318,344, 398,424,450,476, 530,556,582];
    let mut out=[(Row::NavBrowse,RECT::default());18];
    for (i,row) in ROWS.iter().enumerate(){
        let top=px(k,ys[i] as f32);
        out[i]=(*row,RECT{left:x0,top,right:x1,bottom:top+h});
    }
    out
}
fn layout(k: f32, client: RECT) -> Layout {
    let w=client.right; let h=client.bottom;
    let rows=sidebar_rows(k);
    let sidebar=RECT{left:0,top:0,right:px(k,224.0),bottom:h};
    let content_left=px(k,240.0);
    let panel_w=px(k,300.0);
    let panel=RECT{left:w-panel_w-px(k,24.0),top:px(k,20.0),right:w-px(k,24.0),bottom:h-px(k,20.0)};
    let center_right=panel.left-px(k,16.0);
    let search=RECT{left:content_left,top:px(k,20.0),right:content_left+px(k,360.0),bottom:px(k,56.0)};
    let sort=RECT{left:center_right-px(k,150.0),top:px(k,20.0),right:center_right,bottom:px(k,56.0)};
    let status=RECT{left:search.right+px(k,14.0),top:px(k,24.0),right:sort.left-px(k,14.0),bottom:px(k,52.0)};
    let grid=RECT{left:content_left,top:px(k,72.0),right:center_right,bottom:h-px(k,64.0)};
    let list=RECT{left:grid.left+px(k,14.0),top:grid.top+px(k,14.0),right:grid.right-px(k,14.0),bottom:grid.bottom-px(k,14.0)};
    let fy=h-px(k,52.0);
    let prev=RECT{left:content_left,top:fy,right:content_left+px(k,78.0),bottom:fy+px(k,36.0)};
    let next=RECT{left:prev.right+px(k,8.0),top:fy,right:prev.right+px(k,86.0),bottom:fy+px(k,36.0)};
    let inner_l=panel.left+px(k,16.0); let inner_r=panel.right-px(k,16.0);
    let preview_h=(inner_r-inner_l)*9/16;
    let preview=RECT{left:inner_l,top:panel.top+px(k,16.0),right:inner_r,bottom:panel.top+px(k,16.0)+preview_h};
    // Button group pinned to the panel bottom, in reference order.
    let total=px(k,40.0)+px(k,34.0)*3+px(k,8.0)*3;
    let mut top=panel.bottom-px(k,16.0)-total;
    let b_apply=RECT{left:inner_l,top,right:inner_r,bottom:top+px(k,40.0)}; top=b_apply.bottom+px(k,8.0);
    let b_download=RECT{left:inner_l,top,right:inner_r,bottom:top+px(k,34.0)}; top=b_download.bottom+px(k,8.0);
    let b_fav=RECT{left:inner_l,top,right:inner_r,bottom:top+px(k,34.0)}; top=b_fav.bottom+px(k,8.0);
    let b_tags=RECT{left:inner_l,top,right:inner_r,bottom:top+px(k,34.0)};
    Layout{sidebar,rows,search,sort,status,grid,list,prev,next,panel,preview,b_apply,b_download,b_fav,b_tags}
}

struct Thumb { pixels:Vec<u8> }
enum Reply { Search(u64,Result<Vec<Wallpaper>,String>,u32,Order), Thumb(u64,usize,Option<Thumb>), Applied(Result<(),String>), Downloaded(Result<std::path::PathBuf,String>) }
struct State {
    owner:HWND, search:HWND, sort:HWND, list:HWND, apply:HWND, download:HWND, favorites:HWND, edit_tags:HWND, prev:HWND, next:HWND,
    images:HIMAGELIST, panel:HBRUSH, title_font:HFONT, body_font:HFONT,
    items:Vec<Wallpaper>, thumbs:Vec<Option<Vec<u8>>>, page:u32, order:Order, busy:bool, ru:bool,
    category:Category, resolution:Option<Resolution>, ratio:Option<Ratio>,
    favorites_set:HashSet<String>, status:String, status_err:bool,
    thumb_done:usize, thumb_failed:usize,
    alive:Arc<AtomicBool>, generation:Arc<AtomicU64>, tx:Sender<Reply>, rx:Receiver<Reply>,
}
impl State {
    fn set_status(&mut self, s:String, err:bool){
        self.status=s; self.status_err=err;
        let h=WINDOW.load(Ordering::Acquire);
        if h!=0 { unsafe{let _=InvalidateRect(Some(HWND(h as *mut _)),None,false);} }
    }
    fn query(&self)->String {let mut buf=[0u16;257];let n=unsafe{GetWindowTextW(self.search,&mut buf)}.max(0) as usize;String::from_utf16_lossy(&buf[..n.min(buf.len())]).replace('\r',"").replace('\n',"")}
    fn selected(&self)->Option<Wallpaper>{let i=usize::try_from(send(self.list,LVM_GETNEXTITEM,usize::MAX,LVNI_SELECTED as isize)).ok()?;self.items.get(i).cloned()}
    fn search(&mut self,page:u32,order:Order) {
        if self.busy {return;}
        self.busy=true; self.set_status(if self.ru {"Загрузка галереи…".into()} else {"Loading gallery…".into()},false);
        let q=self.query();let category=self.category;let tx=self.tx.clone();let alive=self.alive.clone();let gen=self.generation.clone();
        let res=self.resolution;let ratio=self.ratio;let ru=self.ru;
        let id=gen.fetch_add(1,Ordering::AcqRel)+1;
        if std::thread::Builder::new().name("wallpaper-gallery".into()).spawn(move||{
            let result=wallhaven::search(&q,category,order,page,res,ratio);
            let items=result.as_ref().ok().cloned().unwrap_or_default();
            if tx.send(Reply::Search(id,result,page,order)).is_err(){return;}
            // One bounded request at a time; cancellation and stale generation are
            // checked before every request and before delivering its result.
            laminar_sys::com_init_sta();
            for (i,item) in items.iter().enumerate() {
                if !alive.load(Ordering::Acquire)||gen.load(Ordering::Acquire)!=id {break;}
                let ov=Overlay{
                    w:item.width,h:item.height,views:item.views,
                    category:match (item.category.as_str(),ru){
                        (c,_) if c=="general" => if ru {"Общие"} else {"General"},
                        (c,_) if c=="anime" => if ru {"Аниме"} else {"Anime"},
                        (c,_) if c=="people" => if ru {"Люди"} else {"People"},
                        _ => if ru {"Общие"} else {"General"},
                    },
                };
                let image=wallhaven::thumbnail(item).ok().and_then(|bytes|decode_thumb(&bytes,&ov));
                if !alive.load(Ordering::Acquire)||gen.load(Ordering::Acquire)!=id {break;}
                if tx.send(Reply::Thumb(id,i,image)).is_err(){break;}
            }
        }).is_err(){self.busy=false;self.set_status(if self.ru {"Не удалось запустить загрузку".into()} else {"Cannot start download".into()},true);}
    }
    fn apply(&mut self,item:Wallpaper) {
        if self.busy{return;} self.busy=true;self.set_status(if self.ru {"Подготовка обоев…".into()} else {"Preparing wallpaper…".into()},false);
        let tx=self.tx.clone();let alive=self.alive.clone();
        if std::thread::Builder::new().name("wallpaper-apply".into()).spawn(move||{
            laminar_sys::com_init_sta();
            let result=(|| {
                if !alive.load(Ordering::Acquire){return Err("Cancelled".into());}
                let path=wallhaven::download(&item)?;
                if !valid_image(&path){return Err("Windows could not decode the image".into());}
                if !alive.load(Ordering::Acquire){return Err("Cancelled".into());}
                if !laminar_sys::connectors::apply_wallpaper(&path.to_string_lossy()){return Err("Windows could not set the wallpaper".into());}
                Ok(())
            })();let _=tx.send(Reply::Applied(result));
        }).is_err(){self.busy=false;self.set_status(if self.ru {"Не удалось запустить загрузку".into()} else {"Cannot start download".into()},true);}
    }
    fn download(&mut self,item:Wallpaper) {
        if self.busy{return;} self.busy=true;self.set_status(if self.ru {"Скачивание…".into()} else {"Downloading…".into()},false);
        let tx=self.tx.clone();let alive=self.alive.clone();
        if std::thread::Builder::new().name("wallpaper-download".into()).spawn(move||{
            laminar_sys::com_init_sta();
            let result=(||->Result<std::path::PathBuf,String>{
                if !alive.load(Ordering::Acquire){return Err("Cancelled".into());}
                let path=wallhaven::download(&item)?;
                if !valid_image(&path){return Err("Windows could not decode the image".into());}
                Ok(path)
            })();let _=tx.send(Reply::Downloaded(result));
        }).is_err(){self.busy=false;self.set_status(if self.ru {"Не удалось запустить загрузку".into()} else {"Cannot start download".into()},true);}
    }
    fn populate(&mut self) {
        let _=send(self.list,LVM_DELETEALLITEMS,0,0);
        unsafe {let _=ImageList_Remove(self.images,-1);}
        let light=crate::ui::theme::light();
        let placeholder=placeholder_tile(light);
        self.thumbs=vec![None;self.items.len()];
        for (i,item) in self.items.iter().enumerate() {
            self.thumbs[i]=Some(placeholder.clone());
            let image=bitmap(&placeholder).map(|b|unsafe{let n=ImageList_Add(self.images,b,None);let _=DeleteObject(b.into());n}).unwrap_or(-1);
            let mut label=wide(item.id());
            let lv=LVITEMW{mask:LVIF_TEXT|LVIF_IMAGE,iItem:i as i32,pszText:PWSTR(label.as_mut_ptr()),iImage:image,..Default::default()};
            let _=send(self.list,LVM_INSERTITEMW,0,&lv as *const _ as isize);
        }
        if !self.items.is_empty(){let lv=LVITEMW{state:LIST_VIEW_ITEM_STATE_FLAGS(LVIS_SELECTED.0|LVIS_FOCUSED.0),stateMask:LIST_VIEW_ITEM_STATE_FLAGS(LVIS_SELECTED.0|LVIS_FOCUSED.0),..Default::default()};let _=send(self.list,LVM_SETITEMSTATE,0,&lv as *const _ as isize);}
    }
    fn poll(&mut self) {
        while let Ok(reply)=self.rx.try_recv(){
            match reply {
                Reply::Search(id,result,page,order) if self.generation.load(Ordering::Acquire)==id=>{
                    self.busy=false;
                    match result {
                        Ok(items)=>{let n=items.len();self.page=page;self.order=order;self.items=items;self.thumb_done=0;self.thumb_failed=0;self.populate();
                            self.set_status(format!("{} {} · {} {}",if self.ru {"Страница"}else{"Page"},page,n,if self.ru {"результатов"}else{"results"}),false);}
                        Err(e)=>self.set_status(format!("{e}"),true),
                    }
                }
                Reply::Thumb(id,i,thumb) if self.generation.load(Ordering::Acquire)==id && i<self.items.len()=>{
                    let mut rendered=false;
                    if let Some(t)=thumb{
                        if let Some(b)=bitmap(&t.pixels){
                            rendered=unsafe{let ok=ImageList_Replace(self.images,i as i32,b,None).as_bool();let _=DeleteObject(b.into());ok};
                            self.thumbs[i]=Some(t.pixels);
                            let _=send(self.list,LVM_REDRAWITEMS,i,i as isize);
                        }
                    }
                    self.thumb_done+=1;if !rendered{self.thumb_failed+=1;}
                    if self.thumb_done==self.items.len() && self.thumb_failed>0 {
                        self.set_status(format!("{}: {}",if self.ru{"Не загружены миниатюры"}else{"Thumbnails unavailable"},self.thumb_failed),true);
                    } else {
                        let h=WINDOW.load(Ordering::Acquire);
                        if h!=0 { unsafe{let _=InvalidateRect(Some(HWND(h as *mut _)),None,false);} }
                    }
                }
                Reply::Applied(result)=>{self.busy=false;match result{Ok(())=>self.set_status(if self.ru {"Обои установлены".into()} else {"Wallpaper applied".into()},false),Err(e)=>self.set_status(format!("{e}"),true)}}
                Reply::Downloaded(result)=>{self.busy=false;match result{
                    Ok(p)=>self.set_status(format!("{}: {}",if self.ru {"Сохранено"}else{"Saved"},p.file_name().map(|n|n.to_string_lossy().into_owned()).unwrap_or_default()),false),
                    Err(e)=>self.set_status(format!("{e}"),true)}}
                _=>{}
            }
        }
    }
}
/// Card artwork baked into each tile: scrim, category chip, meta row, icons.
struct Overlay { w:u32, h:u32, views:u64, category:&'static str }
fn overlays(pixels:&mut Vec<u8>, ov:&Overlay){
    // Scrim under the meta row: pure pixel blend, straight alpha untouched.
    let scrim_top=(TH as usize).saturating_sub(34);
    for y in scrim_top..TH as usize {
        let t=(y-scrim_top) as f32/34.0;
        let a=(t*t*175.0) as i32;
        for x in 0..TW as usize {
            let i=(y*TW as usize+x)*4;
            for c in 0..3 { pixels[i+c]=(((pixels[i+c] as i32)*(255-a))/255) as u8; }
        }
    }
    unsafe{
        let info=BITMAPINFO{bmiHeader:BITMAPINFOHEADER{biSize:std::mem::size_of::<BITMAPINFOHEADER>() as u32,biWidth:TW as i32,biHeight:-(TH as i32),biPlanes:1,biBitCount:32,biCompression:BI_RGB.0,..Default::default()},..Default::default()};
        let mut bits=std::ptr::null_mut();
        let Ok(bmp)=CreateDIBSection(None,&info,DIB_RGB_COLORS,&mut bits,None,0) else{return};
        if bits.is_null(){let _=DeleteObject(bmp.into());return;}
        std::ptr::copy_nonoverlapping(pixels.as_ptr(),bits.cast::<u8>(),pixels.len());
        let dc=CreateCompatibleDC(None);
        let old=SelectObject(dc,bmp.into());
        let font=create_font("Segoe UI",-11,400);
        let oldf=SelectObject(dc,font.into());
        let white=COLORREF(0x00ffffff);
        // Category chip, top-left.
        let chip_w=text_width(dc,font,ov.category)+px(1.0,14.0);
        let chip=RECT{left:8,top:8,right:8+chip_w,bottom:24};
        let chip_brush=CreateSolidBrush(COLORREF(0x00161620));
        let oldb=SelectObject(dc,chip_brush.into());
        let oldp=SelectObject(dc,GetStockObject(NULL_PEN));
        let _=RoundRect(dc,chip.left,chip.top,chip.right,chip.bottom,16,16);
        let _=SelectObject(dc,oldp);let _=SelectObject(dc,oldb);let _=DeleteObject(chip_brush.into());
        let mut chip_text=chip;
        let _=SetTextColor(dc,white);let _=SetBkMode(dc,TRANSPARENT);
        let _=DrawTextW(dc,&mut wide(ov.category),&mut chip_text,DT_CENTER|DT_VCENTER|DT_SINGLELINE);
        // Meta row: resolution, eye + views, heart on the right.
        let row=RECT{left:10,top:TH as i32-28,right:TW as i32-10,bottom:TH as i32-6};
        let res=format!("{} \u{d7} {}",ov.w,ov.h);
        let mut res_rect=RECT{left:row.left,top:row.top,right:row.left+px(1.0,90.0),bottom:row.bottom};
        let _=DrawTextW(dc,&mut wide(&res),&mut res_rect,DT_LEFT|DT_VCENTER|DT_SINGLELINE);
        let res_w=text_width(dc,font,&res);
        // Eye: outline ring plus pupil.
        let eye_l=row.left+res_w+8;
        let cy=(row.top+row.bottom)/2;
        stroke_ellipse(dc,RECT{left:eye_l,top:cy-5,right:eye_l+14,bottom:cy+5},white,1);
        fill_ellipse(dc,RECT{left:eye_l+5,top:cy-2,right:eye_l+9,bottom:cy+2},white);
        let views=fmt_views(ov.views);
        let mut v_rect=RECT{left:eye_l+18,top:row.top,right:eye_l+px(1.0,70.0),bottom:row.bottom};
        let _=DrawTextW(dc,&mut wide(&views),&mut v_rect,DT_LEFT|DT_VCENTER|DT_SINGLELINE);
        // Heart: two lobes and a tip, all in the row's right corner.
        let hx=row.right-14;
        fill_ellipse(dc,RECT{left:hx,top:cy-6,right:hx+8,bottom:cy+2},white);
        fill_ellipse(dc,RECT{left:hx+6,top:cy-6,right:hx+14,bottom:cy+2},white);
        fill_polygon(dc,&[POINT{x:hx,y:cy-1},POINT{x:hx+14,y:cy-1},POINT{x:hx+7,y:cy+8}],white);
        let _=SelectObject(dc,oldf);
        let _=DeleteObject(font.into());
        let _=SelectObject(dc,old);
        let _=DeleteDC(dc);
        std::ptr::copy_nonoverlapping(bits.cast::<u8>(),pixels.as_mut_ptr(),pixels.len());
        let _=DeleteObject(bmp.into());
    }
}
/// Create a top-down 32-bit bitmap; the image list takes a copy of its pixels.
fn bitmap(pixels:&[u8])->Option<HBITMAP>{
    if pixels.len()!=(TW*TH*4) as usize{return None;}
    let info=BITMAPINFO{bmiHeader:BITMAPINFOHEADER{biSize:std::mem::size_of::<BITMAPINFOHEADER>() as u32,biWidth:TW as i32,biHeight:-(TH as i32),biPlanes:1,biBitCount:32,biCompression:BI_RGB.0,..Default::default()},..Default::default()};
    let mut bits=std::ptr::null_mut();
    let bmp=unsafe{CreateDIBSection(None,&info,DIB_RGB_COLORS,&mut bits,None,0)}.ok()?;
    if bits.is_null(){unsafe{let _=DeleteObject(bmp.into());}return None;}
    unsafe{std::ptr::copy_nonoverlapping(pixels.as_ptr(),bits.cast::<u8>(),pixels.len());}Some(bmp)
}
/// Decode into a fixed, rounded card, with input dimensions and memory bounded.
fn decode_thumb(bytes:&[u8], ov:&Overlay)->Option<Thumb>{unsafe{
    let wic=CoCreateInstance::<_,IWICImagingFactory>(&CLSID_WICImagingFactory,None,CLSCTX_INPROC_SERVER).ok()?;
    let stream=wic.CreateStream().ok()?;stream.InitializeFromMemory(bytes).ok()?;
    let dec=wic.CreateDecoderFromStream(&stream,std::ptr::null(),WICDecodeMetadataCacheOnLoad).ok()?;let frame=dec.GetFrame(0).ok()?;
    let (mut w,mut h)=(0u32,0u32);frame.GetSize(&mut w,&mut h).ok()?;
    if w==0||h==0||w>8192||h>8192||u64::from(w)*u64::from(h)>16_000_000{return None;}
    let scale=(TW as f64/w as f64).min(TH as f64/h as f64);
    let nw=((w as f64*scale).round() as u32).clamp(1,TW);let nh=((h as f64*scale).round() as u32).clamp(1,TH);
    let scaler=wic.CreateBitmapScaler().ok()?;scaler.Initialize(&frame,nw,nh,WICBitmapInterpolationModeFant).ok()?;
    let conv=wic.CreateFormatConverter().ok()?;conv.Initialize(&scaler,&GUID_WICPixelFormat32bppPBGRA,WICBitmapDitherTypeNone,None,0.0,WICBitmapPaletteTypeCustom).ok()?;
    let mut resized=vec![0u8;(nw*nh*4) as usize];conv.CopyPixels(std::ptr::null(),nw*4,&mut resized).ok()?;
    let off_x=(TW-nw)/2;let off_y=(TH-nh)/2;
    let light=crate::ui::theme::light();
    let border=if light {(28,30,39)} else {(255,255,255)};
    let mut pixels=round_tile(border, |x,y| {
        let xi=x as u32;let yi=y as u32;
        if xi>=off_x&&xi<off_x+nw&&yi>=off_y&&yi<off_y+nh {
            let source_x=(xi-off_x) as usize;let source_y=(yi-off_y) as usize;let i=(source_y*nw as usize+source_x)*4;
            (resized[i+2],resized[i+1],resized[i])
        } else { tile_base(x,y,light) }
    });
    overlays(&mut pixels,ov);
    premultiply(&mut pixels);
    Some(Thumb{pixels})
}}
/// Probe one decoded pixel before applying; it is not full-file validation.
fn valid_image(path:&std::path::Path)->bool {unsafe{
    let Ok(wic)=CoCreateInstance::<_,IWICImagingFactory>(&CLSID_WICImagingFactory,None,CLSCTX_INPROC_SERVER) else{return false};
    let Some(p)=path.to_str() else{return false};let Ok(dec)=wic.CreateDecoderFromFilename(&HSTRING::from(p),None,GENERIC_READ,WICDecodeMetadataCacheOnLoad) else{return false};
    let Ok(frame)=dec.GetFrame(0) else{return false};let (mut w,mut h)=(0u32,0u32);
    if frame.GetSize(&mut w,&mut h).is_err()||w==0||h==0||w>100_000_000||h>100_000_000 {return false;}
    let Ok(scaler)=wic.CreateBitmapScaler() else{return false};if scaler.Initialize(&frame,1,1,WICBitmapInterpolationModeNearestNeighbor).is_err(){return false;}
    let Ok(conv)=wic.CreateFormatConverter() else{return false};if conv.Initialize(&scaler,&GUID_WICPixelFormat32bppPBGRA,WICBitmapDitherTypeNone,None,0.0,WICBitmapPaletteTypeCustom).is_err(){return false;}
    conv.CopyPixels(std::ptr::null(),4,&mut [0u8;4]).is_ok()
}}

fn sidebar_bg(p: &Palette) -> COLORREF { lerp_color(p.bg_top, p.bg_bottom, 0.45) }
fn row_selected(st: &State, row: Row) -> bool {
    match row {
        Row::NavBrowse => true,
        Row::CatAll => st.category == Category::All,
        Row::CatGeneral => st.category == Category::General,
        Row::CatAnime => st.category == Category::Anime,
        Row::CatPeople => st.category == Category::People,
        Row::PurSfw => true,
        Row::Res1080 => st.resolution == Some(Resolution::R1920x1080),
        Row::Res1440 => st.resolution == Some(Resolution::R2560x1440),
        Row::Res4k => st.resolution == Some(Resolution::R3840x2160),
        _ => false,
    }
}
fn row_text(ru: bool, row: Row) -> &'static str {
    match (ru, row) {
        (false, Row::NavBrowse)=>"(Browse)", (true, Row::NavBrowse)=>"Обзор",
        (false, Row::NavFav)=>"(Favorites)", (true, Row::NavFav)=>"Избранное",
        (false, Row::NavUploads)=>"(Uploads)", (true, Row::NavUploads)=>"Загрузки",
        (false, Row::NavSettings)=>"(Settings)", (true, Row::NavSettings)=>"Настройки",
        (false, Row::CatAll)=>"(All)", (true, Row::CatAll)=>"Все",
        (false, Row::CatGeneral)=>"(General)", (true, Row::CatGeneral)=>"Общие",
        (false, Row::CatAnime)=>"(Anime)", (true, Row::CatAnime)=>"Аниме",
        (false, Row::CatPeople)=>"(People)", (true, Row::CatPeople)=>"Люди",
        (_, Row::PurSfw)=>"SFW", (_, Row::PurSketchy)=>"Sketchy", (_, Row::PurNsfw)=>"NSFW",
        (_, Row::Res1080)=>"1920 × 1080", (_, Row::Res1440)=>"2560 × 1440",
        (_, Row::Res4k)=>"3840 × 2160 (4K)",
        (false, Row::ResCustom)=>"(Custom)", (true, Row::ResCustom)=>"Пользовательское",
        (_, Row::Ratio169)=>"16:9", (_, Row::Ratio219)=>"21:9", (_, Row::Ratio1610)=>"16:10",
    }
}
fn section_label(ru: bool, idx: usize) -> &'static str {
    match (ru, idx) {
        (false,0)=>"(NAVIGATION)", (true,0)=>"НАВИГАЦИЯ",
        (false,1)=>"(CATEGORIES)", (true,1)=>"КАТЕГОРИИ",
        (false,2)=>"(PURITY)", (true,2)=>"ФИЛЬТР",
        (false,3)=>"(RESOLUTION)", (true,3)=>"РАЗРЕШЕНИЕ",
        _=> if ru {"СООТНОШЕНИЕ СТОРОН"} else {"(ASPECT RATIO)"},
    }
}
/// Everything visible is painted here: gradient page, sidebar, header wells,
/// grid frame, and the detail panel. Children paint over their own rects.
unsafe fn paint_chrome(hwnd: HWND) {
    let p = palette();
    let mut client = RECT::default();
    let _ = GetClientRect(hwnd, &mut client);
    let k = dpi_scale(hwnd);
    let l = layout(k, client);
    refresh_chrome_fonts(k);
    let body = l.body_dummy();
    let title_font = l.title_dummy();
    let ru = st_ru(hwnd);
    let mut ps = PAINTSTRUCT::default();
    let hdc = BeginPaint(hwnd, &mut ps);
    if hdc.0.is_null() { return; }
    let dc = hdc;
    let (top, bottom) = if p.high { (p.bg_top, p.bg_top) } else { (p.bg_top, p.bg_bottom) };
    let stops = [
        TRIVERTEX{x:0,y:0,Red:((top.0&0xff)<<8) as u16,Green:((top.0>>8&0xff)<<8) as u16,Blue:((top.0>>16&0xff)<<8) as u16,Alpha:0},
        TRIVERTEX{x:0,y:client.bottom,Red:((bottom.0&0xff)<<8) as u16,Green:((bottom.0>>8&0xff)<<8) as u16,Blue:((bottom.0>>16&0xff)<<8) as u16,Alpha:0},
    ];
    let mesh=[GRADIENT_RECT{UpperLeft:0,LowerRight:1}];
    let _ = GradientFill(dc, &stops, &mesh as *const _ as *const std::ffi::c_void, 1, GRADIENT_FILL_RECT_V);
    if !p.high {
        fill_ellipse(dc,RECT{left:client.right-px(k,220.0),top:px(k,40.0),right:client.right+px(k,60.0),bottom:px(k,320.0)},lerp_color(p.bg_top,p.card_alt,0.30));
        fill_ellipse(dc,RECT{left:px(k,180.0),top:client.bottom-px(k,180.0),right:px(k,460.0),bottom:client.bottom+px(k,60.0)},lerp_color(p.bg_top,p.card_alt,0.22));
    }
    // ---- Sidebar: section labels and painted rows ----
    let sbg = sidebar_bg(&p);
    fill_rect(dc, l.sidebar, sbg);
    let edge_pen = CreatePen(PS_SOLID, 1, p.border);
    let old_pen = SelectObject(dc, edge_pen.into());
    let _ = MoveToEx(dc, l.sidebar.right, 0, None);
    let _ = LineTo(dc, l.sidebar.right, client.bottom);
    let _ = SelectObject(dc, old_pen);
    let _ = DeleteObject(edge_pen.into());
    let sections = [0usize,4,8,11,15];
    for (si,&first) in sections.iter().enumerate() {
        let (_, r0) = l.rows[first];
        let label_rect = RECT{left:r0.left, top:r0.top-px(k,20.0), right:r0.right, bottom:r0.top-px(k,4.0)};
        let mut label_rect = label_rect;
        draw_text(dc, body, section_label(ru, si), &mut label_rect, p.muted, DT_LEFT|DT_VCENTER|DT_SINGLELINE);
        for (row, rect) in l.rows.iter() {
            let idx = ROWS.iter().position(|r|r==row).unwrap_or(0);
            let in_section = sections.get(si+1).map(|&n| idx>=first && idx<n).unwrap_or(idx>=first);
            if !in_section { continue; }
            let selected = state(hwnd).map(|st| row_selected(st,*row)).unwrap_or(false);
            if selected { rr_rect(dc, *rect, lerp_color(sbg,p.fg,0.14), lerp_color(sbg,p.fg,0.26), px(k,10.0)); }
            let mut tr=*rect;
            tr.left += px(k,10.0);
            draw_text(dc, body, row_text(ru, *row), &mut tr,
                      if selected {p.fg} else {p.muted},
                      DT_LEFT|DT_VCENTER|DT_SINGLELINE|DT_END_ELLIPSIS);
        }
    }
    // ---- Header: search well with magnifier, sort well, status line ----
    rr_rect(dc, l.search, p.card, p.border, px(k,13.0));
    let cx = l.search.left + px(k,17.0);
    let cy = (l.search.top + l.search.bottom)/2;
    stroke_ellipse(dc, RECT{left:cx-px(k,7.0),top:cy-px(k,7.0),right:cx+px(k,7.0),bottom:cy+px(k,7.0)}, p.muted, (2.0*k).round().max(1.0) as i32);
    let pen = CreatePen(PS_SOLID, (2.0*k).round().max(1.0) as i32, p.muted);
    let old_pen = SelectObject(dc, pen.into());
    let _ = MoveToEx(dc, cx+px(k,5.0), cy+px(k,5.0), None);
    let _ = LineTo(dc, cx+px(k,11.0), cy+px(k,11.0));
    let _ = SelectObject(dc, old_pen);
    let _ = DeleteObject(pen.into());
    rr_rect(dc, l.sort, p.card, p.border, px(k,13.0));
    if let Some(st) = state(hwnd) {
        let mut sr = l.status;
        let color = if st.status_err {p.accent} else {p.muted};
        let status = st.status.clone();
        draw_text(dc, body, &status, &mut sr, color, DT_LEFT|DT_VCENTER|DT_SINGLELINE|DT_END_ELLIPSIS);
    }
    // ---- Centre: grid frame; the listview paints itself inside ----
    rr_rect(dc, l.grid, p.card, p.border, px(k,22.0));
    // ---- Right: detail panel ----
    rr_rect(dc, l.panel, p.card, p.border, px(k,20.0));
    let inner_l = l.panel.left + px(k,16.0);
    let inner_r = l.panel.right - px(k,16.0);
    let sel_idx = state(hwnd).and_then(|st| usize::try_from(send(st.list, LVM_GETNEXTITEM, usize::MAX, LVNI_SELECTED as isize)).ok());
    let thumb = sel_idx.and_then(|i| state(hwnd).and_then(|st| st.thumbs.get(i).cloned())).flatten();
    if let Some(pix) = thumb {
        if let Some(bmp) = bitmap(&pix) {
            let sdc = CreateCompatibleDC(None);
            let old = SelectObject(sdc, bmp.into());
            let bf = BLENDFUNCTION{BlendOp:AC_SRC_OVER as u8,BlendFlags:0,SourceConstantAlpha:255,AlphaFormat:AC_SRC_ALPHA as u8};
            let _ = AlphaBlend(dc, l.preview.left, l.preview.top, l.preview.right-l.preview.left, l.preview.bottom-l.preview.top,
                               sdc, 0, 0, TW as i32, TH as i32, bf);
            let _ = SelectObject(sdc, old);
            let _ = DeleteDC(sdc);
            let _ = DeleteObject(bmp.into());
        }
    } else {
        fill_rect(dc, l.preview, p.card_alt);
        let mut hr = l.preview;
        draw_text(dc, body, if ru {"Выберите обои"} else {"Select a wallpaper"}, &mut hr, p.muted, DT_CENTER|DT_VCENTER|DT_SINGLELINE|DT_END_ELLIPSIS);
    }
    let item = state(hwnd).and_then(|st| st.selected());
    let mut y = l.preview.bottom + px(k,12.0);
    let mut tr = RECT{left:inner_l,top:y,right:inner_r,bottom:y+px(k,30.0)};
    let heading = item.as_ref().map(|i| i.id().to_uppercase()).unwrap_or_else(||"—".into());
    draw_text(dc, title_font, &heading, &mut tr, if item.is_some() {p.fg} else {p.muted}, DT_LEFT|DT_VCENTER|DT_SINGLELINE|DT_END_ELLIPSIS);
    y = tr.bottom + px(k,6.0);
    let meta: Vec<(&'static str, String)> = match &item {
        Some(it) => vec![
            (if ru {"Загрузил"} else {"Uploader"}, if it.uploader.is_empty() {"—".into()} else {it.uploader.clone()}),
            (if ru {"Разрешение"} else {"Resolution"}, format!("{} \u{d7} {}", it.width, it.height)),
            (if ru {"Соотношение"} else {"Aspect Ratio"}, aspect_ratio(it.width, it.height)),
            (if ru {"Просмотры"} else {"Views"}, fmt_views(it.views)),
            (if ru {"В избранном"} else {"Favorites"}, fmt_views(it.favorites)),
            (if ru {"Размер"} else {"Size"}, fmt_size(it.file_size)),
        ],
        None => vec![],
    };
    for (label, value) in &meta {
        let mut lr = RECT{left:inner_l,top:y,right:inner_l+px(k,130.0),bottom:y+px(k,24.0)};
        let mut vr = RECT{left:inner_l+px(k,100.0),top:y,right:inner_r,bottom:y+px(k,24.0)};
        draw_text(dc, body, label, &mut lr, p.muted, DT_LEFT|DT_VCENTER|DT_SINGLELINE|DT_END_ELLIPSIS);
        draw_text(dc, body, value, &mut vr, p.fg, DT_RIGHT|DT_VCENTER|DT_SINGLELINE|DT_END_ELLIPSIS);
        y += px(k,24.0);
    }
    let mut lr = RECT{left:inner_l,top:y,right:inner_r,bottom:y+px(k,24.0)};
    draw_text(dc, body, if ru {"Теги"} else {"Tags"}, &mut lr, p.muted, DT_LEFT|DT_VCENTER|DT_SINGLELINE);
    y = lr.bottom;
    let tags: Vec<String> = item.as_ref().map(|i| i.tags.clone()).unwrap_or_default();
    if tags.is_empty() {
        let mut vr = RECT{left:inner_l,top:y,right:inner_r,bottom:y+px(k,24.0)};
        draw_text(dc, body, "—", &mut vr, p.fg, DT_RIGHT|DT_VCENTER|DT_SINGLELINE);
    } else {
        let mut cx2 = inner_l;
        let mut cy2 = y + px(k,2.0);
        for tag in tags.iter().take(8) {
            let chip_w = text_width(dc, body, tag) + px(k,16.0);
            if cx2 + chip_w > inner_r { cx2 = inner_l; cy2 += px(k,26.0); }
            let chip = RECT{left:cx2,top:cy2,right:cx2+chip_w,bottom:cy2+px(k,22.0)};
            rr_rect(dc, chip, p.card_alt, p.border, px(k,11.0));
            let mut ctr = RECT{left:chip.left+px(k,8.0),top:chip.top,right:chip.right-px(k,8.0),bottom:chip.bottom};
            draw_text(dc, body, tag, &mut ctr, p.fg, DT_LEFT|DT_VCENTER|DT_SINGLELINE|DT_END_ELLIPSIS);
            cx2 = chip.right + px(k,6.0);
        }
    }
    let _ = EndPaint(hwnd, &ps);
}
// Cached chrome fonts (window thread only), rebuilt when DPI changes.
thread_local! {
    static CHROME_FONTS: std::cell::RefCell<Option<(f32,HFONT,HFONT)>> = const { std::cell::RefCell::new(None) };
}
fn chrome_body() -> HFONT { CHROME_FONTS.with(|f| f.borrow().map(|(_,b,_)|b).unwrap_or(HFONT(std::ptr::null_mut()))) }
fn chrome_title() -> HFONT { CHROME_FONTS.with(|f| f.borrow().map(|(_,_,t)|t).unwrap_or(HFONT(std::ptr::null_mut()))) }
impl Layout {
    fn body_dummy(&self) -> HFONT { chrome_body() }
    fn title_dummy(&self) -> HFONT { chrome_title() }
}
fn st_ru(hwnd: HWND) -> bool { state(hwnd).map(|s| s.ru).unwrap_or(false) }
fn refresh_chrome_fonts(k: f32) {
    CHROME_FONTS.with(|f| {
        let mut f = f.borrow_mut();
        if let Some((k0,b,t)) = *f {
            if (k0-k).abs() < 0.01 { return; }
            let _ = unsafe { DeleteObject(b.into()) };
            let _ = unsafe { DeleteObject(t.into()) };
        }
        let body = create_font("Segoe UI", -(13.0*k).round() as i32, 400);
        let title = create_font("Segoe UI", -(19.0*k).round() as i32, 600);
        *f = Some((k,body,title));
    });
}
fn handle_row(hwnd: HWND, st: &mut State, row: Row) {
    let ru = st.ru;
    let mut restart = false;
    match row {
        Row::NavBrowse => {}
        Row::NavFav | Row::NavUploads | Row::NavSettings => st.set_status(if ru {"Раздел появится позже".into()} else {"Coming soon".into()}, false),
        Row::CatAll => { st.category = Category::All; restart = true; }
        Row::CatGeneral => { st.category = Category::General; restart = true; }
        Row::CatAnime => { st.category = Category::Anime; restart = true; }
        Row::CatPeople => { st.category = Category::People; restart = true; }
        Row::PurSfw => {}
        Row::PurSketchy | Row::PurNsfw => st.set_status(if ru {"Галерея только SFW".into()} else {"SFW wallpapers only".into()}, false),
        Row::Res1080 => { let v=Resolution::R1920x1080; st.resolution = if st.resolution==Some(v){None}else{Some(v)}; restart = true; }
        Row::Res1440 => { let v=Resolution::R2560x1440; st.resolution = if st.resolution==Some(v){None}else{Some(v)}; restart = true; }
        Row::Res4k => { let v=Resolution::R3840x2160; st.resolution = if st.resolution==Some(v){None}else{Some(v)}; restart = true; }
        Row::ResCustom => { st.resolution = None; restart = true; }
        Row::Ratio169 => { let v=Ratio::R16x9; st.ratio = if st.ratio==Some(v){None}else{Some(v)}; restart = true; }
        Row::Ratio219 => { let v=Ratio::R21x9; st.ratio = if st.ratio==Some(v){None}else{Some(v)}; restart = true; }
        Row::Ratio1610 => { let v=Ratio::R16x10; st.ratio = if st.ratio==Some(v){None}else{Some(v)}; restart = true; }
    }
    if restart { st.search(1, st.order); }
    unsafe { let _ = InvalidateRect(Some(hwnd), None, false); }
}
/// Reposition every child: the window is a pure function of its client size.
unsafe fn resize(hwnd: HWND) {
    let Some(st)=state(hwnd) else{return;};
    let mut client=RECT::default();let _=GetClientRect(hwnd,&mut client);
    let k=dpi_scale(hwnd);
    let l=layout(k,client);
    let mv=|h:HWND,r:RECT|{let _=MoveWindow(h,r.left,r.top,(r.right-r.left).max(1),(r.bottom-r.top).max(1),true);};
    mv(st.search,l.search);
    let font=if st.body_font.0.is_null(){stock_font()}else{st.body_font};
    let dc=GetDC(Some(st.search));let oldf=SelectObject(dc,font.into());
    let mut tm=TEXTMETRICW::default();let _=GetTextMetricsW(dc,&mut tm);
    let _=SelectObject(dc,oldf);let _=ReleaseDC(Some(st.search),dc);
    let text_h=(tm.tmHeight+tm.tmExternalLeading).max(1);
    let eh=l.search.bottom-l.search.top;
    if eh>text_h{
        // Inset past the magnifier strip; the rect top centres the single line.
        let fr=RECT{left:px(k,34.0),top:(eh-text_h)/2,right:(l.search.right-l.search.left).max(1),bottom:eh};
        let _=send(st.search,EM_SETRECT,1,&fr as *const RECT as isize);
    }
    let box_h=text_h+px(k,5.0);
    let well_h=l.sort.bottom-l.sort.top;
    let pad=((well_h-box_h)/2).max(0);
    mv(st.sort,RECT{left:l.sort.left,top:l.sort.top+pad,right:l.sort.right,bottom:l.sort.top+pad+box_h+px(k,170.0)});
    let _=send(st.sort,CB_SETITEMHEIGHT,usize::MAX,box_h as isize);
    mv(st.list,l.list);
    mv(st.prev,l.prev);mv(st.next,l.next);
    mv(st.apply,l.b_apply);mv(st.download,l.b_download);mv(st.favorites,l.b_fav);mv(st.edit_tags,l.b_tags);
    let _=InvalidateRect(Some(hwnd),None,false);
}
/// Owner-drawn pill buttons (page gradient or panel card beneath) and the
/// sort combo: no modern theme paints this palette correctly, so we do.
unsafe extern "system" fn proc(hwnd:HWND,msg:u32,wp:WPARAM,lp:LPARAM)->LRESULT{
    match msg{
        WM_DRAWITEM=>{
            if lp.0==0{return LRESULT(0);}
            let item=&*(lp.0 as *const DRAWITEMSTRUCT);
            let p=palette();
            let rc=item.rcItem;
            let h=(rc.bottom-rc.top).max(1);
            if item.CtlType==ODT_BUTTON{
                let mut client=RECT::default();let _=GetClientRect(hwnd,&mut client);
                let on_panel=matches!(item.CtlID as usize,APPLY|DOWNLOAD|FAVORITES|EDITTAGS);
                let disabled=(item.itemState.0 & ODS_DISABLED.0)!=0;
                let mut face=if on_panel{p.card_alt}else{
                    let t=(rc.top.max(0) as f32/client.bottom.max(1) as f32).clamp(0.0,1.0);
                    lerp_color(p.bg_top,p.bg_bottom,t)};
                if disabled{face=lerp_color(face,p.card,0.55);}
                let border=if item.CtlID as usize==APPLY&&!disabled{lerp_color(p.accent,p.fg,0.25)}else{p.border};
                rr_rect(item.hDC,rc,face,border,(h/2).max(1));
                let color=if disabled{p.muted}else if item.CtlID as usize==APPLY{COLORREF(0x00ffffff)}else{p.fg};
                let mut buf=[0u16;128];
                let n=GetWindowTextW(item.hwndItem,&mut buf);
                let n2=(n.max(0) as usize).min(buf.len());
                let label=String::from_utf16_lossy(&buf[..n2]);
                let mut tr=RECT{left:rc.left+px(1.0,10.0),top:rc.top,right:rc.right-px(1.0,10.0),bottom:rc.bottom};
                draw_text(item.hDC, chrome_body(), &label, &mut tr, color, DT_CENTER|DT_VCENTER|DT_SINGLELINE|DT_END_ELLIPSIS);
                if (item.itemState.0 & ODS_FOCUS.0)!=0{
                    let fr=RECT{left:rc.left+4,top:rc.top+3,right:rc.right-4,bottom:rc.bottom-3};
                    let _=DrawFocusRect(item.hDC,&fr);
                }
                return LRESULT(1);
            }
            if item.CtlType==ODT_COMBOBOX{
                let count=send(item.hwndItem,CB_GETCOUNT,0,0);
                let iid=item.itemID as i32;
                let closed=iid<0||iid as isize>=count;
                let idx=if closed{send(item.hwndItem,CB_GETCURSEL,0,0)}else{iid as isize};
                let selected=!closed&&(item.itemState.0 & ODS_SELECTED.0)!=0;
                let face=if selected{lerp_color(p.card,p.accent,0.45)}else{p.card};
                rr_rect(item.hDC,rc,face,p.border,(h/2).max(2));
                if idx>=0{
                    let mut buf=[0u16;128];
                    let n=send(item.hwndItem,CB_GETLBTEXT,idx as usize,buf.as_mut_ptr() as isize);
                    if n>0&&(n as usize)<buf.len(){
                        let label=String::from_utf16_lossy(&buf[..n as usize]);
                        let mut tr=RECT{left:rc.left+px(1.0,10.0),top:rc.top,right:rc.right-px(1.0,26.0),bottom:rc.bottom};
                        draw_text(item.hDC, chrome_body(), &label, &mut tr, p.fg, DT_LEFT|DT_VCENTER|DT_SINGLELINE|DT_END_ELLIPSIS);
                    }
                }
                if closed{
                    let mut cr=RECT{left:rc.right-px(1.0,22.0),top:rc.top,right:rc.right-px(1.0,8.0),bottom:rc.bottom};
                    draw_text(item.hDC, chrome_body(), "\u{25be}", &mut cr, p.muted, DT_RIGHT|DT_VCENTER|DT_SINGLELINE);
                    if (item.itemState.0 & ODS_FOCUS.0)!=0{
                        let fr=RECT{left:rc.left+3,top:rc.top+2,right:rc.right-3,bottom:rc.bottom-2};
                        let _=DrawFocusRect(item.hDC,&fr);
                    }
                }
                return LRESULT(1);
            }
            LRESULT(0)
        }
        WM_COMMAND=>{
            let id=(wp.0&0xffff) as usize;
            let hi=(wp.0>>16)&0xffff;
            let Some(st)=state(hwnd) else{return LRESULT(0);};
            let ru=st.ru;
            let no_selection=if ru {"Сначала выберите обои"} else {"Select a wallpaper first"};
            match id{
                APPLY=>{if let Some(item)=st.selected(){st.apply(item);}else{st.set_status(no_selection.into(),false);}}
                DOWNLOAD=>{if let Some(item)=st.selected(){st.download(item);}else{st.set_status(no_selection.into(),false);}}
                FAVORITES=>{if let Some(item)=st.selected(){
                    let key=item.id().to_string();
                    if st.favorites_set.contains(&key){
                        st.favorites_set.remove(&key);
                        text(st.favorites,if ru {"В избранное"}else{"Add to Favorites"});
                        st.set_status(if ru {"Убрано из избранного"}else{"Removed from favorites"}.into(),false);
                    }else{
                        st.favorites_set.insert(key);
                        text(st.favorites,if ru {"В избранном \u{2665}"}else{"In Favorites \u{2665}"});
                        st.set_status(if ru {"Добавлено в избранное"}else{"Added to favorites"}.into(),false);
                    }
                }else{st.set_status(no_selection.into(),false);}}
                PREV=>{if st.page>1{st.search(st.page-1,st.order);}}
                NEXT=>{st.search(st.page+1,st.order);}
                SORT if hi==CBN_SELCHANGE as usize=>{
                    let idx=send(st.sort,CB_GETCURSEL,0,0);
                    let order=match idx{1=>Order::Views,2=>Order::Favorites,3=>Order::Random,_=>Order::Recent};
                    st.order=order;st.search(1,order);
                }
                _=>{}
            }
            LRESULT(0)
        }
        WM_NOTIFY=>{
            if lp.0!=0{
                let hdr=&*(lp.0 as *const NMHDR);
                if hdr.code==LVN_ITEMCHANGED{
                    let _=InvalidateRect(Some(hwnd),None,false);
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONUP=>{
            let (x,y)=point_from_lparam(lp);
            if let Some(st)=state(hwnd){
                let k=dpi_scale(hwnd);
                let mut client=RECT::default();let _=GetClientRect(hwnd,&mut client);
                let l=layout(k,client);
                let inside=|r:RECT| x>=r.left&&x<r.right&&y>=r.top&&y<r.bottom;
                if inside(l.search)&&x<l.search.left+px(k,34.0){
                    let _=SetFocus(Some(st.search));
                }else{
                    for (row,rect) in l.rows.iter(){
                        if inside(*rect){handle_row(hwnd,st,*row);break;}
                    }
                }
            }
            LRESULT(0)
        }
        WM_MOUSEWHEEL=>{
            let delta=(((wp.0>>16)&0xffff) as u16) as i16 as i32;
            let (sx,sy)=point_from_lparam(lp);
            let mut pt=POINT{x:sx,y:sy};
            let _=ScreenToClient(hwnd,&mut pt);
            let mut client=RECT::default();let _=GetClientRect(hwnd,&mut client);
            let k=dpi_scale(hwnd);
            let l=layout(k,client);
            if pt.x>=l.grid.left&&pt.x<l.grid.right&&pt.y>=l.grid.top&&pt.y<l.grid.bottom{
                if let Some(st)=state(hwnd){
                    let dy=if delta>0{-(SPY as i32)}else{SPY as i32};
                    let _=send(st.list,LVM_SCROLL,0,dy as isize);
                    return LRESULT(0);
                }
            }
            unsafe{DefWindowProcW(hwnd,msg,wp,lp)}
        }
        WM_PAINT=>{unsafe{paint_chrome(hwnd);}LRESULT(0)}
        WM_SIZE=>{resize(hwnd);LRESULT(0)}
        WM_CLOSE=>{unsafe{let _=DestroyWindow(hwnd);}LRESULT(0)}
        WM_CTLCOLORSTATIC|WM_CTLCOLOREDIT|WM_CTLCOLORLISTBOX=>{
            let p=palette();
            let Some(st)=state(hwnd) else{return LRESULT(0);};
            unsafe{
                let hdc=HDC(wp.0 as *mut _);
                let _=SetTextColor(hdc,p.fg);
                let _=SetBkColor(hdc,p.card);
            }
            LRESULT(st.panel.0 as isize)
        }
        WM_GETMINMAXINFO=>{let m=unsafe{&mut *(lp.0 as *mut MINMAXINFO)};let k=dpi_scale(hwnd);
            m.ptMinTrackSize.x=px(k,1060.0);m.ptMinTrackSize.y=px(k,680.0);LRESULT(0)}
        WM_DPICHANGED=>{if lp.0!=0 {let r=unsafe{&*(lp.0 as *const RECT)};unsafe{let _=SetWindowPos(hwnd,None,r.left,r.top,r.right-r.left,r.bottom-r.top,SWP_NOZORDER|SWP_NOACTIVATE);}}LRESULT(0)}
        WM_TIMER=>{let owner=state(hwnd).map(|st|st.owner);
            if owner.is_some_and(|owner|!unsafe{IsWindow(Some(owner))}.as_bool()){unsafe{let _=DestroyWindow(hwnd);}}
            else if let Some(st)=state(hwnd){st.poll();}
            LRESULT(0)}
        WM_DESTROY=>{
            WINDOW.store(0,Ordering::Release);
            PALETTE.with(|v|v.set(Palette::zero()));
            let ptr=unsafe{GetWindowLongPtrW(hwnd,GWLP_USERDATA)} as *mut State;
            unsafe{
                SetWindowLongPtrW(hwnd,GWLP_USERDATA,0);
                if !ptr.is_null(){
                    let st=Box::from_raw(ptr);
                    st.alive.store(false,Ordering::Release);
                    let _=send(st.list,LVM_SETIMAGELIST,LVSIL_NORMAL as usize,0);
                    let _=ImageList_Destroy(Some(st.images));
                    let _=DeleteObject(st.panel.into());
                    for f in [st.title_font,st.body_font]{if !f.0.is_null(){let _=DeleteObject(f.into());}}
                    drop(st);
                }
                let _=KillTimer(Some(hwnd),1);
                PostQuitMessage(0);
            }
            LRESULT(0)
        }
        _=>unsafe{DefWindowProcW(hwnd,msg,wp,lp)},
    }
}
struct Guard;impl Drop for Guard {fn drop(&mut self){OPEN.store(false,Ordering::Release);}}
pub fn open(owner:HWND,ru:bool) {
    if OPEN.swap(true,Ordering::AcqRel){let h=WINDOW.load(Ordering::Acquire);if h!=0{unsafe{let h=HWND(h as *mut _);if IsIconic(h).as_bool(){let _=ShowWindow(h,SW_RESTORE);}let _=SetForegroundWindow(h);}}return;}
    let owner=owner.0 as usize;if std::thread::Builder::new().name("wallpaper-gallery-window".into()).spawn(move||{let _guard=Guard;run(HWND(owner as *mut _),ru);}).is_err(){OPEN.store(false,Ordering::Release);}
}
fn run(owner:HWND,ru:bool){unsafe {
    if !InitCommonControlsEx(&INITCOMMONCONTROLSEX{dwSize:std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32,dwICC:ICC_LISTVIEW_CLASSES}).as_bool(){return;}
    let Ok(instance)=GetModuleHandleW(None) else{return};
    let class=WNDCLASSW{lpfnWndProc:Some(proc),hInstance:instance.into(),lpszClassName:CLASS,hCursor:LoadCursorW(None,IDC_ARROW).unwrap_or_default(),hbrBackground:HBRUSH((COLOR_WINDOW.0+1) as usize as *mut _),..Default::default()};let _=RegisterClassW(&class);
    let title=wide(if ru{"Галерея обоев — AuraDock"}else{"Wallpaper gallery — AuraDock"});
    let Ok(hwnd)=CreateWindowExW(WS_EX_CONTROLPARENT,CLASS,PCWSTR(title.as_ptr()),WS_OVERLAPPEDWINDOW|WS_CLIPCHILDREN,CW_USEDEFAULT,CW_USEDEFAULT,1360,780,Some(owner),None,Some(instance.into()),None) else{return};
    WINDOW.store(hwnd.0 as isize,Ordering::Release);
    let create=|class:PCWSTR,label:&str,style:WINDOW_STYLE,id:usize|->Option<HWND>{let t=wide(label);let h=CreateWindowExW(WINDOW_EX_STYLE(0),class,PCWSTR(t.as_ptr()),WS_CHILD|WS_VISIBLE|style,0,0,100,25,Some(hwnd),Some(HMENU(id as *mut _)),Some(instance.into()),None).ok()?;let f=GetStockObject(DEFAULT_GUI_FONT);let _=SendMessageW(h,WM_SETFONT,Some(WPARAM(f.0 as usize)),Some(LPARAM(1)));Some(h)};
    macro_rules! control {($class:expr,$label:expr,$style:expr,$id:expr)=>{match create($class,$label,$style,$id){Some(h)=>h,None=>{let _=DestroyWindow(hwnd);return;}}}}
    let search=control!(w!("EDIT"),"",WS_TABSTOP|WINDOW_STYLE(ES_AUTOHSCROLL as u32|ES_MULTILINE as u32|ES_WANTRETURN as u32),SEARCH);
    let sort=control!(w!("COMBOBOX"),"",WS_TABSTOP|WS_VSCROLL|WINDOW_STYLE(CBS_DROPDOWNLIST as u32|CBS_OWNERDRAWFIXED as u32|CBS_HASSTRINGS as u32),SORT);
    let list=control!(w!("SysListView32"),"",WS_TABSTOP|WS_VSCROLL|WINDOW_STYLE(LVS_ICON|LVS_SINGLESEL|LVS_SHOWSELALWAYS),LIST);
    let prev=control!(w!("BUTTON"),if ru{"Назад"}else{"Back"},WS_TABSTOP|WINDOW_STYLE(BS_OWNERDRAW as u32),PREV);
    let next=control!(w!("BUTTON"),if ru{"Далее"}else{"Next"},WS_TABSTOP|WINDOW_STYLE(BS_OWNERDRAW as u32),NEXT);
    let apply=control!(w!("BUTTON"),if ru{"Установить обои"}else{"Set as Wallpaper"},WS_TABSTOP|WINDOW_STYLE(BS_OWNERDRAW as u32),APPLY);
    let download=control!(w!("BUTTON"),if ru{"Скачать"}else{"Download"},WS_TABSTOP|WINDOW_STYLE(BS_OWNERDRAW as u32),DOWNLOAD);
    let favorites=control!(w!("BUTTON"),if ru{"В избранное"}else{"Add to Favorites"},WS_TABSTOP|WINDOW_STYLE(BS_OWNERDRAW as u32),FAVORITES);
    let edit_tags=control!(w!("BUTTON"),if ru{"Изменить теги"}else{"Edit Tags"},WS_TABSTOP|WINDOW_STYLE(BS_OWNERDRAW as u32),EDITTAGS);
    let _=EnableWindow(edit_tags,false);
    let k=dpi_scale(hwnd);
    for s in if ru {["По дате","Просмотры","Избранное","Случайно"]}else{["Date added","Views","Favorites","Random"]}{let t=wide(s);let _=send(sort,CB_ADDSTRING,0,t.as_ptr() as isize);}
    let _=send(sort,CB_SETCURSEL,0,0);
    let _=send(sort,CB_SETDROPPEDWIDTH,0,px(k,170.0) as isize);
    let _=send(sort,CB_SETITEMHEIGHT,0,px(k,26.0) as isize);
    let images=ImageList_Create(TW as i32,TH as i32,ILC_COLOR32,24,4);if images.0==0{let _=DestroyWindow(hwnd);return;}
    let high=crate::desktop_environment::read(true).high_contrast;
    let p=if high{Palette::high_contrast()}else if crate::ui::theme::light(){Palette::light()}else{Palette::dark()};
    PALETTE.with(|v|v.set(p));
    let panel=CreateSolidBrush(p.card);if panel.0.is_null(){let _=ImageList_Destroy(Some(images));let _=DestroyWindow(hwnd);return;}
    let sel=lerp_color(p.card,p.accent,0.45);
    let _=send(list,LVM_SETBKCOLOR,0,p.card.0 as isize);let _=send(list,LVM_SETTEXTBKCOLOR,0,p.card.0 as isize);let _=send(list,LVM_SETTEXTCOLOR,0,p.fg.0 as isize);
    let _=send(list,0x1000+113,0,sel.0 as isize); // LVM_SETSELBKCOLOR
    let _=send(list,LVM_SETIMAGELIST,LVSIL_NORMAL as usize,images.0 as isize);
    let _=send(list,LVM_SETICONSPACING,0,((SPY<<16)|SPX) as isize);
    let title_font=create_font("Segoe UI",-(19.0*k).round() as i32,600);
    let body_font=create_font("Segoe UI",-(13.0*k).round() as i32,400);
    refresh_chrome_fonts(k);
    for h in [search,sort,list,prev,next,apply,download,favorites,edit_tags]{let _=SendMessageW(h,WM_SETFONT,Some(WPARAM(body_font.0 as usize)),Some(LPARAM(1)));}
    let (tx,rx)=mpsc::channel();
    let st=Box::new(State{
        owner,search,sort,list,apply,download,favorites,edit_tags,prev,next,
        images,panel,title_font,body_font,
        items:Vec::new(),thumbs:Vec::new(),page:1,order:Order::Recent,busy:false,ru,
        category:Category::All,resolution:None,ratio:None,
        favorites_set:HashSet::new(),
        status:if ru{"Запуск…".into()}else{"Starting…".into()},status_err:false,
        thumb_done:0,thumb_failed:0,
        alive:Arc::new(AtomicBool::new(true)),generation:Arc::new(AtomicU64::new(0)),tx,rx});
    SetWindowLongPtrW(hwnd,GWLP_USERDATA,Box::into_raw(st) as isize);
    let dpi=dpi_scale(hwnd);let _=SetWindowPos(hwnd,None,0,0,(1360.0*dpi) as i32,(780.0*dpi) as i32,SWP_NOMOVE|SWP_NOZORDER|SWP_NOACTIVATE);
    let mut rect=RECT::default();let _=GetClientRect(hwnd,&mut rect);let size=(rect.right as u32&0xffff)|((rect.bottom as u32&0xffff)<<16);let _=SendMessageW(hwnd,WM_SIZE,Some(WPARAM(0)),Some(LPARAM(size as isize)));
    let _=SetTimer(Some(hwnd),1,60,None);let _=ShowWindow(hwnd,SW_SHOW);let _=SetForegroundWindow(hwnd);let _=SetFocus(Some(search));
    if let Some(st)=state(hwnd){st.search(1,Order::Recent);}
    let mut msg=MSG::default();
    while GetMessageW(&mut msg,None,0,0).0>0{
        if msg.hwnd==search && msg.message==WM_KEYDOWN && msg.wParam.0==windows::Win32::UI::Input::KeyboardAndMouse::VK_RETURN.0 as usize {
            if let Some(st)=state(hwnd){st.search(1,st.order);} continue;
        }
        // The multiline search field reports DLGC_WANTALLKEYS, so Tab would
        // insert a tab char instead of moving focus; route it ourselves.
        if msg.hwnd==search && msg.message==WM_KEYDOWN && msg.wParam.0==VK_TAB.0 as usize {
            let back=GetKeyState(VK_SHIFT.0 as i32)<0;
            let _=SendMessageW(hwnd,WM_NEXTDLGCTL,Some(WPARAM(if back{1}else{0})),Some(LPARAM(0)));
            continue;
        }
        let _=TranslateMessage(&msg);let _=DispatchMessageW(&msg);
    }
}}

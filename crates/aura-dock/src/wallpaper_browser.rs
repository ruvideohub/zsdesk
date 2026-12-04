//! Modeless wallpaper gallery. Network and WIC decoding happen on a worker;
//! only bounded pixel buffers cross to the window thread. Nothing is applied
//! until the user explicitly presses Apply.
use std::sync::{Arc, atomic::{AtomicBool,AtomicIsize,AtomicU64,Ordering}, mpsc::{self,Sender,Receiver}};
use windows::core::{w,PCWSTR,PWSTR,HSTRING};
use windows::Win32::Foundation::{HWND,LPARAM,LRESULT,WPARAM,GENERIC_READ,COLORREF,RECT,POINT};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::{CoCreateInstance,CLSCTX_INPROC_SERVER};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::*;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{SetFocus,GetKeyState,VK_TAB,VK_SHIFT};
use windows::Win32::UI::WindowsAndMessaging::*;
use laminar_sys::wallhaven_catalog::{self as wallhaven,Wallpaper,Category,Order};

static OPEN: AtomicBool=AtomicBool::new(false);
static WINDOW: AtomicIsize=AtomicIsize::new(0);
// Painting can be re-entered synchronously by a child control while State is
// being updated. Keep immutable theme values separate from the mutable State.
thread_local! { static PALETTE: std::cell::Cell<Palette> = const { std::cell::Cell::new(Palette::zero()) }; }
const CLASS: PCWSTR=w!("AuraDock.WallpaperGallery");
const SEARCH:usize=101; const CATEGORY:usize=102; const LIST:usize=103;
const FIND:usize=104; const SOURCE:usize=105; const APPLY:usize=106;
const RANDOM:usize=107; const PREV:usize=108; const NEXT:usize=109;
const TW:u32=280; const TH:u32=158;
const TILE_RADIUS:u32=24;

#[derive(Clone,Copy)]
struct Palette { bg_top:COLORREF, bg_bottom:COLORREF, card:COLORREF, card_alt:COLORREF, border:COLORREF, fg:COLORREF, muted:COLORREF, accent:COLORREF, high:bool }
impl Palette {
    const fn zero()->Self { Self { bg_top:COLORREF(0), bg_bottom:COLORREF(0), card:COLORREF(0), card_alt:COLORREF(0), border:COLORREF(0), fg:COLORREF(0), muted:COLORREF(0), accent:COLORREF(0), high:false } }
    fn dark()->Self { fn c(r:u8,g:u8,b:u8)->COLORREF { COLORREF((r as u32)|((g as u32)<<8)|((b as u32)<<16)) } Self { bg_top:c(32,32,43), bg_bottom:c(19,20,28), card:c(36,37,49), card_alt:c(43,44,58), border:c(63,65,82), fg:c(245,245,247), muted:c(168,169,181), accent:c(255,132,26), high:false } }
    fn light()->Self { fn c(r:u8,g:u8,b:u8)->COLORREF { COLORREF((r as u32)|((g as u32)<<8)|((b as u32)<<16)) } Self { bg_top:c(252,252,255), bg_bottom:c(236,238,247), card:c(255,255,255), card_alt:c(246,247,252), border:c(225,227,236), fg:c(28,30,39), muted:c(104,108,124), accent:c(255,132,26), high:false } }
    fn high_contrast()->Self { unsafe { Self { bg_top:COLORREF(GetSysColor(COLOR_WINDOW)), bg_bottom:COLORREF(GetSysColor(COLOR_WINDOW)), card:COLORREF(GetSysColor(COLOR_WINDOW)), card_alt:COLORREF(GetSysColor(COLOR_BTNFACE)), border:COLORREF(GetSysColor(COLOR_WINDOWFRAME)), fg:COLORREF(GetSysColor(COLOR_WINDOWTEXT)), muted:COLORREF(GetSysColor(COLOR_GRAYTEXT)), accent:COLORREF(GetSysColor(COLOR_HIGHLIGHT)), high:true } } }
}
fn palette()->Palette { PALETTE.with(|v|v.get()) }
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
fn point_tri(x: f32, y: f32, ax: f32, ay: f32, bx: f32, by: f32, cx: f32, cy: f32) -> bool {
    let cross = |x1: f32, y1: f32, x2: f32, y2: f32| (x - x1) * (y2 - y1) - (y - y1) * (x2 - x1);
    let d1 = cross(ax, ay, bx, by);
    let d2 = cross(bx, by, cx, cy);
    let d3 = cross(cx, cy, ax, ay);
    !((d1 < 0.0 || d2 < 0.0 || d3 < 0.0) && (d1 > 0.0 || d2 > 0.0 || d3 > 0.0))
}
fn tile_base(_x: f32, y: f32, light: bool) -> (u8, u8, u8) {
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
    round_tile(border, |x, y| {
        let mut rgb = tile_base(x, y, light);
        let sun_dx = x - 204.0;
        let sun_dy = y - 48.0;
        if sun_dx * sun_dx + sun_dy * sun_dy < 18.0 * 18.0 { rgb = (255, 154, 63); }
        else if point_tri(x, y, 24.0, 132.0, 128.0, 63.0, 230.0, 132.0) { rgb = if light { (180, 188, 208) } else { (77, 96, 124) }; }
        else if point_tri(x, y, 116.0, 136.0, 180.0, 44.0, 270.0, 136.0) { rgb = if light { (127, 145, 178) } else { (101, 122, 157) }; }
        rgb
    })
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
/// Icon font that actually contains the Segoe glyph being asked for.
fn create_icon_font(height:i32)->HFONT{unsafe{
    for name in ["Segoe Fluent Icons","Segoe MDL2 Assets"]{
        let f=create_font(name,height,400);
        if f.0.is_null(){continue;}
        let dc=GetDC(None);
        if dc.0.is_null(){return f;}
        let old=SelectObject(dc,f.into());
        let mut buf=[0u16;64];
        let n=GetTextFaceW(dc,Some(&mut buf));
        let _=SelectObject(dc,old);let _=ReleaseDC(None,dc);
        let face=String::from_utf16_lossy(&buf[..n.max(0) as usize]);
        if face.eq_ignore_ascii_case(name){return f;}
        let _=DeleteObject(f.into());
    }
    stock_font()
}}
fn lerp_color(a:COLORREF,b:COLORREF,t:f32)->COLORREF{
    let t=t.clamp(0.0,1.0);
    let mix=|s:u32|{let x=((a.0>>s)&0xff) as f32;let y=((b.0>>s)&0xff) as f32;(((x+(y-x)*t) as u32)&0xff)<<s};
    COLORREF(mix(0)|mix(8)|mix(16))
}
fn state(h:HWND)->Option<&'static mut State>{unsafe{(GetWindowLongPtrW(h,GWLP_USERDATA) as *mut State).as_mut()}}

struct Thumb { pixels:Vec<u8> }
enum Reply { Search(u64,Result<Vec<Wallpaper>,String>,u32,Order), Thumb(u64,usize,Option<Thumb>), Applied(Result<(),String>) }
struct State {
    owner:HWND, search:HWND, search_icon:HWND, category:HWND,
    list:HWND, find:HWND, source:HWND, apply:HWND, random:HWND, prev:HWND, next:HWND, status:HWND,
    images:HIMAGELIST, panel:HBRUSH, title_font:HFONT, body_font:HFONT, icon_font:HFONT,
    items:Vec<Wallpaper>, page:u32, order:Order, busy:bool, ru:bool, thumb_done:usize, thumb_failed:usize,
    alive:Arc<AtomicBool>, generation:Arc<AtomicU64>, tx:Sender<Reply>, rx:Receiver<Reply>,
}
impl State {
    fn say(&self,ru:&str,en:&str){text(self.status,if self.ru {ru}else{en});}
    fn query(&self)->String {let mut buf=[0u16;257];let n=unsafe{GetWindowTextW(self.search,&mut buf)}.max(0) as usize;String::from_utf16_lossy(&buf[..n.min(buf.len())]).replace('\r',"").replace('\n',"")}
    fn category(&self)->Category {match send(self.category,CB_GETCURSEL,0,0){1=>Category::General,2=>Category::Anime,3=>Category::People,_=>Category::All}}
    fn selected(&self)->Option<Wallpaper>{let i=usize::try_from(send(self.list,LVM_GETNEXTITEM,usize::MAX,LVNI_SELECTED as isize)).ok()?;self.items.get(i).cloned()}
    fn search(&mut self,page:u32,order:Order) {
        if self.busy {return;}
        self.busy=true; self.say("Загрузка галереи…", "Loading gallery…");
        let q=self.query();let category=self.category();let tx=self.tx.clone();let alive=self.alive.clone();let gen=self.generation.clone();
        let id=gen.fetch_add(1,Ordering::AcqRel)+1;
        if std::thread::Builder::new().name("wallpaper-gallery".into()).spawn(move||{
            let result=wallhaven::search(&q,category,order,page);
            let items=result.as_ref().ok().cloned().unwrap_or_default();
            if tx.send(Reply::Search(id,result,page,order)).is_err(){return;}
            // One bounded request at a time; cancellation and stale generation are
            // checked before every request and before delivering its result.
            laminar_sys::com_init_sta();
            for (i,item) in items.iter().enumerate() {
                if !alive.load(Ordering::Acquire)||gen.load(Ordering::Acquire)!=id {break;}
                let image=wallhaven::thumbnail(item).ok().and_then(|bytes|decode_thumb(&bytes));
                if !alive.load(Ordering::Acquire)||gen.load(Ordering::Acquire)!=id {break;}
                if tx.send(Reply::Thumb(id,i,image)).is_err(){break;}
            }
        }).is_err(){self.busy=false;self.say("Не удалось запустить загрузку", "Cannot start download");}
    }
    fn apply(&mut self,item:Wallpaper) {
        if self.busy{return;} self.busy=true;self.say("Подготовка обоев…", "Preparing wallpaper…");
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
        }).is_err(){self.busy=false;self.say("Не удалось запустить загрузку", "Cannot start download");}
    }
    fn populate(&mut self) {
        let _=send(self.list,LVM_DELETEALLITEMS,0,0);
        unsafe {let _=ImageList_Remove(self.images,-1);}
        let light=crate::ui::theme::light();
        let placeholder=placeholder_tile(light);
        for (i,item) in self.items.iter().enumerate() {
            let image=bitmap(&placeholder).map(|b|unsafe{let n=ImageList_Add(self.images,b,None);let _=DeleteObject(b.into());n}).unwrap_or(-1);
            let mut label=wide(&format!("{} × {}",item.width,item.height));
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
                        Ok(items)=>{self.page=page;self.order=order;self.items=items;self.thumb_done=0;self.thumb_failed=0;self.populate();
                            text(self.status,&format!("Wallhaven · {} {} · {} {}",if self.ru {"страница"}else{"page"},page,self.items.len(),if self.ru {"результатов"}else{"results"}));}
                        Err(e)=>text(self.status,&format!("{}: {e}",if self.ru {"Ошибка загрузки"}else{"Loading error"})),
                    }
                }
                Reply::Thumb(id,i,thumb) if self.generation.load(Ordering::Acquire)==id && i<self.items.len()=>{
                    let mut rendered=false;
                    if let Some(b)=thumb.as_ref().and_then(|t|bitmap(&t.pixels)){
                        rendered=unsafe{let ok=ImageList_Replace(self.images,i as i32,b,None).as_bool();let _=DeleteObject(b.into());ok};
                        let _=send(self.list,LVM_REDRAWITEMS,i,i as isize);
                    }
                    self.thumb_done+=1;if !rendered{self.thumb_failed+=1;}
                    if self.thumb_done==self.items.len() && self.thumb_failed>0 {
                        text(self.status,&format!("{}: {}",if self.ru{"Не загружены миниатюры"}else{"Thumbnails unavailable"},self.thumb_failed));
                    }
                }
                Reply::Applied(result)=>{self.busy=false;match result{Ok(())=>self.say("Обои установлены", "Wallpaper applied"),Err(e)=>text(self.status,&format!("{}: {e}",if self.ru {"Ошибка"}else{"Error"}))}}
                _=>{}
            }
        }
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
/// Decode into a fixed, letterboxed tile, with input dimensions and memory bounded.
fn decode_thumb(bytes:&[u8])->Option<Thumb>{unsafe{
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
    let pixels=round_tile(border, |x,y| {
        let xi=x as u32;let yi=y as u32;
        if xi>=off_x&&xi<off_x+nw&&yi>=off_y&&yi<off_y+nh {
            let source_x=(xi-off_x) as usize;let source_y=(yi-off_y) as usize;let i=(source_y*nw as usize+source_x)*4;
            (resized[i+2],resized[i+1],resized[i])
        } else { tile_base(x,y,light) }
    });
    Some(Thumb{pixels})
}}
/// Probe one decoded pixel before applying; it is not full-file validation.
fn valid_image(path:&std::path::Path)->bool {unsafe{
    let Ok(wic)=CoCreateInstance::<_,IWICImagingFactory>(&CLSID_WICImagingFactory,None,CLSCTX_INPROC_SERVER) else{return false};
    let Some(p)=path.to_str() else{return false};let Ok(dec)=wic.CreateDecoderFromFilename(&HSTRING::from(p),None,GENERIC_READ,WICDecodeMetadataCacheOnLoad) else{return false};
    let Ok(frame)=dec.GetFrame(0) else{return false};let (mut w,mut h)=(0u32,0u32);
    if frame.GetSize(&mut w,&mut h).is_err()||w==0||h==0||u64::from(w)*u64::from(h)>100_000_000{return false;}
    let Ok(scaler)=wic.CreateBitmapScaler() else{return false};if scaler.Initialize(&frame,1,1,WICBitmapInterpolationModeNearestNeighbor).is_err(){return false;}
    let Ok(conv)=wic.CreateFormatConverter() else{return false};if conv.Initialize(&scaler,&GUID_WICPixelFormat32bppPBGRA,WICBitmapDitherTypeNone,None,0.0,WICBitmapPaletteTypeCustom).is_err(){return false;}
    conv.CopyPixels(std::ptr::null(),4,&mut [0u8;4]).is_ok()
}}
fn draw_ellipse(dc: HDC, r: RECT, fill: COLORREF) {
    let brush = unsafe { CreateSolidBrush(fill) };
    let old = unsafe { SelectObject(dc, brush.into()) };
    let old_pen = unsafe { SelectObject(dc, GetStockObject(NULL_PEN)) };
    unsafe {
        let _ = Ellipse(dc, r.left, r.top, r.right, r.bottom);
        let _ = SelectObject(dc, old_pen);
        let _ = SelectObject(dc, old);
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
#[derive(Clone, Copy)]
struct Layout { toolbar: RECT, gallery: RECT, search: RECT, find: RECT, category: RECT, random: RECT, list: RECT, prev: RECT, next: RECT, status: RECT, source: RECT, apply: RECT }
fn px(k: f32, v: f32) -> i32 { (v * k).round() as i32 }
fn layout(k: f32, client: RECT) -> Layout {
    let left = px(k, 24.0);
    let right = client.right - px(k, 24.0);
    let toolbar = RECT { left, top: px(k, 100.0), right, bottom: px(k, 184.0) };
    let gallery_bottom = (client.bottom - px(k, 92.0)).max(px(k, 320.0));
    let gallery = RECT { left, top: px(k, 204.0), right, bottom: gallery_bottom };
    let inner_left = px(k, 44.0);
    let inner_right = right - px(k, 20.0);
    let y = px(k, 124.0);
    let h = px(k, 36.0);
    let random_w = px(k, 96.0);
    let random = RECT { left: inner_right - random_w, top: y, right: inner_right, bottom: y + h };
    let category_w = px(k, 160.0);
    let category = RECT { left: random.left - px(k, 14.0) - category_w, top: y, right: random.left - px(k, 14.0), bottom: y + h };
    let find_w = px(k, 96.0);
    let find = RECT { left: category.left - px(k, 14.0) - find_w, top: y, right: category.left - px(k, 14.0), bottom: y + h };
    let search = RECT { left: inner_left, top: y, right: find.left - px(k, 14.0), bottom: y + h };
    let list = RECT { left: inner_left, top: px(k, 228.0), right: inner_right, bottom: gallery.bottom - px(k, 20.0) };
    let footer_y = (client.bottom - px(k, 60.0)).max(px(k, 300.0));
    let prev = RECT { left: px(k, 28.0), top: footer_y, right: px(k, 104.0), bottom: footer_y + px(k, 36.0) };
    let next = RECT { left: px(k, 116.0), top: footer_y, right: px(k, 192.0), bottom: footer_y + px(k, 36.0) };
    let apply_w = px(k, 122.0);
    let apply = RECT { left: client.right - px(k, 28.0) - apply_w, top: footer_y, right: client.right - px(k, 28.0), bottom: footer_y + px(k, 36.0) };
    let source_w = px(k, 110.0);
    let source = RECT { left: apply.left - px(k, 14.0) - source_w, top: footer_y, right: apply.left - px(k, 14.0), bottom: footer_y + px(k, 36.0) };
    let status = RECT { left: next.right + px(k, 18.0), top: footer_y, right: source.left - px(k, 18.0), bottom: footer_y + px(k, 36.0) };
    Layout { toolbar, gallery, search, find, category, random, list, prev, next, status, source, apply }
}

fn paint_chrome(hwnd: HWND) {
    let mut ps = PAINTSTRUCT::default();
    let dc = unsafe { BeginPaint(hwnd, &mut ps) };
    let mut client = RECT::default();
    unsafe { let _ = GetClientRect(hwnd, &mut client); }
    let p = palette();
    if p.high {
        unsafe { FillRect(dc, &client, HBRUSH(GetSysColor(COLOR_WINDOW) as *mut core::ffi::c_void)); }
    } else {
        let vertices = [
            TRIVERTEX { x: client.left, y: client.top, Red: ((p.bg_top.0 & 0xff) as u16 * 257), Green: (((p.bg_top.0 >> 8) & 0xff) as u16 * 257), Blue: (((p.bg_top.0 >> 16) & 0xff) as u16 * 257), Alpha: u16::MAX },
            TRIVERTEX { x: client.right, y: client.bottom, Red: ((p.bg_bottom.0 & 0xff) as u16 * 257), Green: (((p.bg_bottom.0 >> 8) & 0xff) as u16 * 257), Blue: (((p.bg_bottom.0 >> 16) & 0xff) as u16 * 257), Alpha: u16::MAX },
        ];
        let mesh = GRADIENT_RECT { UpperLeft: 0, LowerRight: 1 };
        unsafe { let _ = GradientFill(dc, &vertices, &mesh as *const _ as *const core::ffi::c_void, 1, GRADIENT_FILL_RECT_V); }
        let right = RECT { left: client.right - 330, top: -120, right: client.right + 80, bottom: 260 };
        let left = RECT { left: -180, top: client.bottom - 210, right: 250, bottom: client.bottom + 120 };
        if crate::ui::theme::light() {
            draw_ellipse(dc, right, COLORREF(rgb_raw(255, 235, 219)));
            draw_ellipse(dc, left, COLORREF(rgb_raw(231, 237, 252)));
        } else {
            draw_ellipse(dc, right, COLORREF(rgb_raw(45, 37, 48)));
            draw_ellipse(dc, left, COLORREF(rgb_raw(28, 43, 55)));
        }
    }
    let k = dpi_scale(hwnd);
    let l = layout(k, client);
    let (ru, title_font, body_font) = state(hwnd).map(|st| (st.ru, st.title_font, st.body_font)).unwrap_or((false, HFONT::default(), HFONT::default()));
    let (heading, subtitle) = if ru { ("Обои", "Найдите новый образ рабочего стола · Wallhaven") } else { ("Wallpapers", "Find a new mood for your desktop · Wallhaven") };
    // A small mark in the same visual language as the panel and Launchpad.
    let badge = RECT { left: (27.0 * k) as i32, top: (22.0 * k) as i32, right: (91.0 * k) as i32, bottom: (86.0 * k) as i32 };
    rr_rect(dc, badge, p.accent, p.accent, (18.0 * k) as i32);
    let ink = if p.high { unsafe { COLORREF(GetSysColor(COLOR_HIGHLIGHTTEXT)) } } else { COLORREF(rgb_raw(255, 255, 255)) };
    let sun = RECT { left: (51.0 * k) as i32, top: (36.0 * k) as i32, right: (67.0 * k) as i32, bottom: (52.0 * k) as i32 };
    draw_ellipse(dc, sun, ink);
    let back = [POINT { x: (36.0 * k) as i32, y: (70.0 * k) as i32 }, POINT { x: (55.0 * k) as i32, y: (48.0 * k) as i32 }, POINT { x: (74.0 * k) as i32, y: (70.0 * k) as i32 }];
    let front = [POINT { x: (49.0 * k) as i32, y: (70.0 * k) as i32 }, POINT { x: (66.0 * k) as i32, y: (43.0 * k) as i32 }, POINT { x: (80.0 * k) as i32, y: (70.0 * k) as i32 }];
    let brush = unsafe { CreateSolidBrush(ink) };
    let old = unsafe { SelectObject(dc, brush.into()) };
    let old_pen = unsafe { SelectObject(dc, GetStockObject(NULL_PEN)) };
    unsafe {
        let _ = Polygon(dc, &back);
        let _ = Polygon(dc, &front);
        let _ = SelectObject(dc, old_pen);
        let _ = SelectObject(dc, old);
        let _ = DeleteObject(brush.into());
    }
    let title_font = if title_font.0.is_null() { stock_font() } else { title_font };
    let body_font = if body_font.0.is_null() { stock_font() } else { body_font };
    let mut title = RECT { left: (112.0 * k) as i32, top: (18.0 * k) as i32, right: client.right - (170.0 * k) as i32, bottom: (58.0 * k) as i32 };
    draw_text(dc, title_font, heading, &mut title, p.fg, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
    let mut body = RECT { left: (113.0 * k) as i32, top: (53.0 * k) as i32, right: client.right - (170.0 * k) as i32, bottom: (78.0 * k) as i32 };
    draw_text(dc, body_font, subtitle, &mut body, p.muted, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
    if client.right > (620.0 * k) as i32 {
        let pill = RECT { left: client.right - (160.0 * k) as i32, top: (35.0 * k) as i32, right: client.right - (28.0 * k) as i32, bottom: (65.0 * k) as i32 };
        rr_rect(dc, pill, p.card_alt, p.border, (15.0 * k) as i32);
        let mut pill_text = pill;
        draw_text(dc, body_font, "WALLHAVEN", &mut pill_text, p.muted, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
    }
    rr_rect(dc, l.toolbar, p.card_alt, p.border, px(k, 20.0));
    // Field wells sit behind the transparent EDIT/COMBOBOX controls.
    rr_rect(dc, l.search, p.card, p.border, px(k, 13.0));
    rr_rect(dc, l.category, p.card, p.border, px(k, 13.0));
    rr_rect(dc, l.gallery, p.card, p.border, px(k, 22.0));
    let line_y = client.bottom - px(k, 76.0);
    let pen = unsafe { CreatePen(PS_SOLID, 1, p.border) };
    let old_pen = unsafe { SelectObject(dc, pen.into()) };
    unsafe {
        let _ = MoveToEx(dc, (24.0 * k) as i32, line_y, None);
        let _ = LineTo(dc, client.right - (24.0 * k) as i32, line_y);
        let _ = SelectObject(dc, old_pen);
        let _ = DeleteObject(pen.into());
    }
    unsafe { let _ = EndPaint(hwnd, &ps); }
}
fn rgb_raw(r: u8, g: u8, b: u8) -> u32 { (r as u32) | ((g as u32) << 8) | ((b as u32) << 16) }

unsafe extern "system" fn proc(hwnd:HWND,msg:u32,wp:WPARAM,lp:LPARAM)->LRESULT {
    match msg {
        WM_PAINT=>{paint_chrome(hwnd);LRESULT(0)}
        WM_COMMAND=>{let id=wp.0&0xffff;if let Some(st)=state(hwnd){match id{
            FIND=>st.search(1,Order::Recent), PREV if st.page>1=>st.search(st.page-1,st.order), NEXT if st.page<1000=>st.search(st.page+1,st.order),
            RANDOM=>st.search(1,Order::Random), APPLY=>if let Some(item)=st.selected(){st.apply(item)}, SOURCE=>if let Some(item)=st.selected(){crate::apps::launch(&item.source_url())}, _=>{}
        }}LRESULT(0)}
        WM_DRAWITEM if lp.0 != 0=>{
            let item=unsafe{&*(lp.0 as *const DRAWITEMSTRUCT)};
            if item.CtlType==ODT_BUTTON {
                let p=palette();unsafe{
                    let dc=item.hDC;let r=item.rcItem;
                    let pressed=item.itemState.0&ODS_SELECTED.0!=0;
                    let accent=item.CtlID as usize==APPLY;
                    let c=|r:u8,g:u8,b:u8|COLORREF((r as u32)|((g as u32)<<8)|((b as u32)<<16));
                    // The corners around the pill must match whatever sits under the
                    // button: the toolbar card for Find/Random, the page gradient for
                    // the footer row.
                    let parent=GetParent(item.hwndItem).unwrap_or(hwnd);
                    let k=dpi_scale(parent);
                    let mut cr=RECT::default();let _=GetClientRect(parent,&mut cr);
                    let mut pts=[POINT{x:r.left,y:r.top},POINT{x:r.right,y:r.bottom}];
                    let _=MapWindowPoints(Some(item.hwndItem),Some(parent),&mut pts);
                    let l=layout(k,cr);
                    let on_card=pts[0].y>=l.toolbar.top&&pts[1].y<=l.toolbar.bottom;
                    let under=if p.high {GetSysColor(COLOR_WINDOW)}
                        else if on_card {p.card_alt.0}
                        else {lerp_color(p.bg_top,p.bg_bottom,(pts[0].y-cr.top) as f32/((cr.bottom-cr.top).max(1) as f32)).0};
                    let bg=CreateSolidBrush(COLORREF(under));let _=FillRect(dc,&r,bg);let _=DeleteObject(bg.into());
                    let color=if p.high {COLORREF(GetSysColor(if accent {COLOR_HIGHLIGHT}else{COLOR_BTNFACE}))}
                        else if accent {if pressed {c(219,113,0)}else{p.accent}}
                        else if crate::ui::theme::light(){if pressed{c(216,216,223)}else{c(233,233,238)}}
                        else if pressed {c(85,85,96)}else{c(66,66,78)};
                    let rad=((r.bottom-r.top)/2).min(px(k,18.0));
                    let face=CreateSolidBrush(color);let oldb=SelectObject(dc,face.into());let oldp=SelectObject(dc,GetStockObject(NULL_PEN));
                    let _=RoundRect(dc,r.left,r.top,r.right,r.bottom,rad,rad);let _=SelectObject(dc,oldp);let _=SelectObject(dc,oldb);let _=DeleteObject(face.into());
                    let ink=if p.high {COLORREF(GetSysColor(if accent {COLOR_HIGHLIGHTTEXT}else{COLOR_BTNTEXT}))}else if accent{c(255,255,255)}else{p.fg};
                    let font=state(hwnd).map(|st|st.body_font).unwrap_or_else(stock_font);
                    let oldf=SelectObject(dc,font.into());
                    SetTextColor(dc,ink);SetBkMode(dc,TRANSPARENT);let mut label=[0u16;128];let n=GetWindowTextW(item.hwndItem,&mut label).max(0) as usize;
                    let mut rect=r;let _=DrawTextW(dc,&mut label[..n.min(127)],&mut rect,DT_CENTER|DT_VCENTER|DT_SINGLELINE|DT_END_ELLIPSIS);
                    let _=SelectObject(dc,oldf);
                    if item.itemState.0&ODS_FOCUS.0!=0 {let focus=RECT{left:r.left+4,top:r.top+4,right:r.right-4,bottom:r.bottom-4};let _=DrawFocusRect(dc,&focus);}
                }return LRESULT(1);}
            LRESULT(0)
        }
        // paint_chrome repaints the whole client; no separate erase pass.
        WM_ERASEBKGND=>LRESULT(1),
        WM_CTLCOLORSTATIC|WM_CTLCOLOREDIT|WM_CTLCOLORLISTBOX=>{let p=palette();if p.card.0!=0 {unsafe{
            let dc=HDC(wp.0 as *mut _);
            if msg==WM_CTLCOLORSTATIC {
                // Overlays (the search glyph) and the status line paint straight
                // over the parent chrome: transparent text, hollow brush.
                let muted=state(hwnd).map_or(false,|st|st.search_icon==hwnd);
                SetTextColor(dc,if muted{p.muted}else{p.fg});SetBkMode(dc,TRANSPARENT);
                return LRESULT(GetStockObject(NULL_BRUSH).0 as isize);
            }
            SetTextColor(dc,p.fg);SetBkColor(dc,p.card);
            if let Some(st)=state(hwnd){if !st.panel.0.is_null(){return LRESULT(st.panel.0 as isize);}}
        }}unsafe{DefWindowProcW(hwnd,msg,wp,lp)}}
        WM_TIMER=>{let owner=state(hwnd).map(|st|st.owner);if owner.is_some_and(|owner|!unsafe{IsWindow(Some(owner))}.as_bool()){unsafe{let _=DestroyWindow(hwnd);}}else if let Some(st)=state(hwnd){st.poll();}LRESULT(0)}
        WM_GETMINMAXINFO=>{let p=lp.0 as *mut MINMAXINFO;if !p.is_null(){let k=dpi_scale(hwnd);unsafe{(*p).ptMinTrackSize.x=(650.0*k) as i32;(*p).ptMinTrackSize.y=(430.0*k) as i32;}}LRESULT(0)}
        WM_DPICHANGED=>{if lp.0!=0 {let r=unsafe{&*(lp.0 as *const RECT)};unsafe{let _=SetWindowPos(hwnd,None,r.left,r.top,r.right-r.left,r.bottom-r.top,SWP_NOZORDER|SWP_NOACTIVATE);}}LRESULT(0)}
        WM_SIZE=>{if let Some(st)=state(hwnd){unsafe{
            let k=dpi_scale(hwnd);
            let mut client=RECT::default();let _=GetClientRect(hwnd,&mut client);
            let l=layout(k,client);
            let mv=|h:HWND,r:RECT|{let _=MoveWindow(h,r.left,r.top,(r.right-r.left).max(1),(r.bottom-r.top).max(1),true);};
            // The search field fills its well; the formatting rectangle is
            // inset past the glyph strip and pushed down so the single line
            // sits vertically centred (single-line edits top-align).
            mv(st.search,l.search);
            let font=if st.body_font.0.is_null(){stock_font()}else{st.body_font};
            let dc=GetDC(Some(st.search));let oldf=SelectObject(dc,font.into());
            let mut tm=TEXTMETRICW::default();let _=GetTextMetricsW(dc,&mut tm);
            let _=SelectObject(dc,oldf);let _=ReleaseDC(Some(st.search),dc);
            let text_h=(tm.tmHeight+tm.tmExternalLeading).max(1);
            let eh=l.search.bottom-l.search.top;
            if eh>text_h{
                let fr=RECT{left:px(k,34.0),top:(eh-text_h)/2,right:(l.search.right-l.search.left).max(1),bottom:eh};
                let _=send(st.search,EM_SETRECT,1,&fr as *const RECT as isize);
            }
            mv(st.search_icon,RECT{left:l.search.left+px(k,2.0),top:l.search.top,right:l.search.left+px(k,32.0),bottom:l.search.bottom});
            // The closed combo box is centred in its well; the rest of its
            // window (list space) hangs below, over the gallery, which sits
            // above it in z-order.
            let box_h=text_h+px(k,5.0);
            let pad=((l.category.bottom-l.category.top-box_h)/2).max(0);
            mv(st.category,RECT{left:l.category.left,top:l.category.top+pad,right:l.category.right,bottom:l.category.top+pad+box_h+px(k,170.0)});
            mv(st.find,l.find);mv(st.random,l.random);
            mv(st.list,l.list);
            mv(st.prev,l.prev);mv(st.next,l.next);mv(st.status,l.status);mv(st.source,l.source);mv(st.apply,l.apply);
        }}
        unsafe{let _=InvalidateRect(Some(hwnd),None,true);}
        LRESULT(0)}
        WM_CLOSE=>{unsafe{let _=DestroyWindow(hwnd);}LRESULT(0)}
        WM_DESTROY=>{WINDOW.store(0,Ordering::Release);PALETTE.with(|v|v.set(Palette::zero()));let ptr=unsafe{GetWindowLongPtrW(hwnd,GWLP_USERDATA)} as *mut State;unsafe{
            SetWindowLongPtrW(hwnd,GWLP_USERDATA,0);if !ptr.is_null(){let st=Box::from_raw(ptr);st.alive.store(false,Ordering::Release);let _=send(st.list,LVM_SETIMAGELIST,LVSIL_NORMAL as usize,0);let _=ImageList_Destroy(Some(st.images));let _=DeleteObject(st.panel.into());for f in [st.title_font,st.body_font,st.icon_font]{if !f.0.is_null(){let _=DeleteObject(f.into());}}drop(st);}PostQuitMessage(0);
        }LRESULT(0)}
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
    let Ok(hwnd)=CreateWindowExW(WS_EX_CONTROLPARENT,CLASS,PCWSTR(title.as_ptr()),WS_OVERLAPPEDWINDOW|WS_CLIPCHILDREN,CW_USEDEFAULT,CW_USEDEFAULT,900,680,Some(owner),None,Some(instance.into()),None) else{return};
    WINDOW.store(hwnd.0 as isize,Ordering::Release);
    let create=|class:PCWSTR,label:&str,style:WINDOW_STYLE,id:usize|->Option<HWND>{let t=wide(label);let h=CreateWindowExW(WINDOW_EX_STYLE(0),class,PCWSTR(t.as_ptr()),WS_CHILD|WS_VISIBLE|style,0,0,100,25,Some(hwnd),Some(HMENU(id as *mut _)),Some(instance.into()),None).ok()?;let f=GetStockObject(DEFAULT_GUI_FONT);let _=SendMessageW(h,WM_SETFONT,Some(WPARAM(f.0 as usize)),Some(LPARAM(1)));Some(h)};
    macro_rules! control {($class:expr,$label:expr,$style:expr,$id:expr)=>{match create($class,$label,$style,$id){Some(h)=>h,None=>{let _=DestroyWindow(hwnd);return;}}}}
    let search=control!(w!("EDIT"),"",WS_TABSTOP|WINDOW_STYLE(ES_AUTOHSCROLL as u32|ES_MULTILINE as u32),SEARCH);
    // Glyph plate over the search well; statics pass clicks through to the edit.
    let search_icon=control!(w!("STATIC"),"\u{E721}",WINDOW_STYLE(0x201),0);
    let find=control!(w!("BUTTON"),if ru{"Найти"}else{"Search"},WS_TABSTOP|WINDOW_STYLE(BS_OWNERDRAW as u32),FIND);
    let category=control!(w!("COMBOBOX"),"",WS_TABSTOP|WS_VSCROLL|WINDOW_STYLE(CBS_DROPDOWNLIST as u32),CATEGORY);
    for s in if ru {["Все","Общие","Аниме","Люди"]}else{["All","General","Anime","People"]}{let t=wide(s);let _=send(category,CB_ADDSTRING,0,t.as_ptr() as isize);}let _=send(category,CB_SETCURSEL,0,0);
    let list=control!(w!("SysListView32"),"",WS_TABSTOP|WS_VSCROLL|WINDOW_STYLE(LVS_ICON|LVS_SINGLESEL|LVS_SHOWSELALWAYS),LIST);
    let prev=control!(w!("BUTTON"),if ru{"Назад"}else{"Back"},WS_TABSTOP|WINDOW_STYLE(BS_OWNERDRAW as u32),PREV);let next=control!(w!("BUTTON"),if ru{"Далее"}else{"Next"},WS_TABSTOP|WINDOW_STYLE(BS_OWNERDRAW as u32),NEXT);
    let source=control!(w!("BUTTON"),if ru{"Источник"}else{"Source"},WS_TABSTOP|WINDOW_STYLE(BS_OWNERDRAW as u32),SOURCE);
    let apply=control!(w!("BUTTON"),if ru{"Установить"}else{"Apply"},WS_TABSTOP|WINDOW_STYLE(BS_OWNERDRAW as u32),APPLY);
    let random=control!(w!("BUTTON"),if ru{"Случайно"}else{"Random"},WS_TABSTOP|WINDOW_STYLE(BS_OWNERDRAW as u32),RANDOM);
    let status=control!(w!("STATIC"),if ru{"Загрузка…"}else{"Loading…"},WINDOW_STYLE(0x4200),0);
    let images=ImageList_Create(TW as i32,TH as i32,ILC_COLOR32,24,4);if images.0==0{let _=DestroyWindow(hwnd);return;}
    let high=crate::desktop_environment::read(true).high_contrast;
    let p=if high{Palette::high_contrast()}else if crate::ui::theme::light(){Palette::light()}else{Palette::dark()};
    PALETTE.with(|v|v.set(p));
    let panel=CreateSolidBrush(p.card);if panel.0.is_null(){let _=ImageList_Destroy(Some(images));let _=DestroyWindow(hwnd);return;}
    let _=send(list,LVM_SETBKCOLOR,0,p.card.0 as isize);let _=send(list,LVM_SETTEXTBKCOLOR,0,p.card.0 as isize);let _=send(list,LVM_SETTEXTCOLOR,0,p.fg.0 as isize);
    let _=send(list,LVM_SETIMAGELIST,LVSIL_NORMAL as usize,images.0 as isize);let _=send(list,LVM_SETICONSPACING,0,((202u32<<16)|304) as isize);
    let k=dpi_scale(hwnd);
    let title_font=create_font("Segoe UI",-(26.0*k).round() as i32,600);
    let body_font=create_font("Segoe UI",-(13.0*k).round() as i32,400);
    let icon_font=create_icon_font(-(16.0*k).round() as i32);
    for h in [search,find,category,list,prev,next,source,apply,random,status]{let _=SendMessageW(h,WM_SETFONT,Some(WPARAM(body_font.0 as usize)),Some(LPARAM(1)));}
    let _=SendMessageW(search_icon,WM_SETFONT,Some(WPARAM(icon_font.0 as usize)),Some(LPARAM(1)));
    let (tx,rx)=mpsc::channel();let st=Box::new(State{owner,search,search_icon,category,list,find,source,apply,random,prev,next,status,images,panel,title_font,body_font,icon_font,items:Vec::new(),page:1,order:Order::Recent,busy:false,ru,thumb_done:0,thumb_failed:0,alive:Arc::new(AtomicBool::new(true)),generation:Arc::new(AtomicU64::new(0)),tx,rx});
    SetWindowLongPtrW(hwnd,GWLP_USERDATA,Box::into_raw(st) as isize);
    let dpi=dpi_scale(hwnd);let _=SetWindowPos(hwnd,None,0,0,(900.0*dpi) as i32,(680.0*dpi) as i32,SWP_NOMOVE|SWP_NOZORDER|SWP_NOACTIVATE);
    let mut rect=RECT::default();let _=GetClientRect(hwnd,&mut rect);let size=(rect.right as u32&0xffff)|((rect.bottom as u32&0xffff)<<16);let _=SendMessageW(hwnd,WM_SIZE,Some(WPARAM(0)),Some(LPARAM(size as isize)));
    let _=SetTimer(Some(hwnd),1,120,None);let _=ShowWindow(hwnd,SW_SHOW);let _=SetForegroundWindow(hwnd);let _=SetFocus(Some(search));
    if let Some(st)=state(hwnd){st.search(1,Order::Recent);}
    let mut msg=MSG::default();while GetMessageW(&mut msg,None,0,0).0>0{
        if msg.hwnd==search && msg.message==WM_KEYDOWN && msg.wParam.0==windows::Win32::UI::Input::KeyboardAndMouse::VK_RETURN.0 as usize {
            if let Some(st)=state(hwnd){st.search(1,Order::Recent);} continue;
        }
        // The multiline search field reports DLGC_WANTALLKEYS, so Tab would
        // insert a tab char instead of moving focus; route it ourselves.
        if msg.hwnd==search && msg.message==WM_KEYDOWN && msg.wParam.0==VK_TAB.0 as usize {
            let back=GetKeyState(VK_SHIFT.0 as i32)<0;
            let _=SendMessageW(hwnd,WM_NEXTDLGCTL,Some(WPARAM(if back {1}else {0})),Some(LPARAM(0)));
            continue;
        }
        if !IsDialogMessageW(hwnd,&msg).as_bool(){let _=TranslateMessage(&msg);DispatchMessageW(&msg);}}
}}

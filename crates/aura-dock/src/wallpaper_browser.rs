//! Modeless wallpaper gallery. Network and WIC decoding happen on a worker;
//! only bounded pixel buffers cross to the window thread. Nothing is applied
//! until the user explicitly presses Apply.
use std::sync::{Arc, atomic::{AtomicBool,AtomicIsize,AtomicU64,Ordering}, mpsc::{self,Sender,Receiver}};
use windows::core::{w,PCWSTR,PWSTR,HSTRING};
use windows::Win32::Foundation::{HWND,LPARAM,LRESULT,WPARAM,GENERIC_READ,COLORREF,RECT};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::{CoCreateInstance,CLSCTX_INPROC_SERVER};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::*;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::SetFocus;
use windows::Win32::UI::WindowsAndMessaging::*;
use laminar_sys::wallhaven_catalog::{self as wallhaven,Wallpaper,Category,Order};

static OPEN: AtomicBool=AtomicBool::new(false);
static WINDOW: AtomicIsize=AtomicIsize::new(0);
// Painting can be re-entered synchronously by a child control while State is
// being updated. Keep immutable theme values separate from the mutable State.
thread_local! { static PALETTE: std::cell::Cell<(isize,u32,u32,bool)> = const { std::cell::Cell::new((0,0,0,false)) }; }
const CLASS: PCWSTR=w!("AuraDock.WallpaperGallery");
const SEARCH:usize=101; const CATEGORY:usize=102; const LIST:usize=103;
const FIND:usize=104; const SOURCE:usize=105; const APPLY:usize=106;
const RANDOM:usize=107; const PREV:usize=108; const NEXT:usize=109;
const TW:u32=280; const TH:u32=158;
fn dpi_scale(hwnd:HWND)->f32 { (unsafe{GetDpiForWindow(hwnd)}.max(96) as f32 / 96.0).clamp(1.0, 4.0) }
fn wide(s:&str)->Vec<u16>{s.encode_utf16().chain(Some(0)).collect()}
fn send(h:HWND,m:u32,w:usize,l:isize)->isize{unsafe{SendMessageW(h,m,Some(WPARAM(w)),Some(LPARAM(l))).0}}
fn text(h:HWND,s:&str){let x=wide(s);unsafe{let _=SetWindowTextW(h,PCWSTR(x.as_ptr()));}}
fn state(h:HWND)->Option<&'static mut State>{unsafe{(GetWindowLongPtrW(h,GWLP_USERDATA) as *mut State).as_mut()}}

struct Thumb { pixels:Vec<u8> }
enum Reply { Search(u64,Result<Vec<Wallpaper>,String>,u32,Order), Thumb(u64,usize,Option<Thumb>), Applied(Result<(),String>) }
struct State {
    owner:HWND, heading:HWND, subtitle:HWND, search_label:HWND, search:HWND, category_label:HWND, category:HWND,
    list:HWND, find:HWND, source:HWND, apply:HWND, random:HWND, prev:HWND, next:HWND, status:HWND,
    images:HIMAGELIST, panel:HBRUSH, title_font:HFONT,
    items:Vec<Wallpaper>, page:u32, order:Order, busy:bool, ru:bool, thumb_done:usize, thumb_failed:usize,
    alive:Arc<AtomicBool>, generation:Arc<AtomicU64>, tx:Sender<Reply>, rx:Receiver<Reply>,
}
impl State {
    fn say(&self,ru:&str,en:&str){text(self.status,if self.ru {ru}else{en});}
    fn query(&self)->String {let mut buf=[0u16;257];let n=unsafe{GetWindowTextW(self.search,&mut buf)}.max(0) as usize;String::from_utf16_lossy(&buf[..n.min(buf.len())])}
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
        let pixel=if crate::ui::theme::light(){[235,235,239,255]}else{[52,52,62,255]};
        let placeholder:Vec<u8>=pixel.into_iter().cycle().take((TW*TH*4) as usize).collect();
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
    let mut pixels:Vec<u8>=[40,40,48,255].into_iter().cycle().take((TW*TH*4) as usize).collect();
    let x=(TW-nw)/2;let y=(TH-nh)/2;
    for row in 0..nh {let src=(row*nw*4) as usize;let dst=(((y+row)*TW+x)*4) as usize;pixels[dst..dst+(nw*4) as usize].copy_from_slice(&resized[src..src+(nw*4) as usize]);}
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
unsafe extern "system" fn proc(hwnd:HWND,msg:u32,wp:WPARAM,lp:LPARAM)->LRESULT {
    match msg {
        WM_COMMAND=>{let id=wp.0&0xffff;if let Some(st)=state(hwnd){match id{
            FIND=>st.search(1,Order::Recent), PREV if st.page>1=>st.search(st.page-1,st.order), NEXT if st.page<1000=>st.search(st.page+1,st.order),
            RANDOM=>st.search(1,Order::Random), APPLY=>if let Some(item)=st.selected(){st.apply(item)}, SOURCE=>if let Some(item)=st.selected(){crate::apps::launch(&item.source_url())}, _=>{}
        }}LRESULT(0)}
        WM_DRAWITEM if lp.0 != 0=>{
            let item=unsafe{&*(lp.0 as *const DRAWITEMSTRUCT)};
            if item.CtlType==ODT_BUTTON {
                let (panel,_bg,fg,high)=PALETTE.with(|v|v.get());
                if panel!=0 {unsafe{
                    let dc=item.hDC;let r=item.rcItem;FillRect(dc,&r,HBRUSH(panel as *mut _));
                    let pressed=item.itemState.0&ODS_SELECTED.0!=0;
                    let accent=item.CtlID as usize==APPLY;
                    let color=if high {COLORREF(GetSysColor(if accent {COLOR_HIGHLIGHT}else{COLOR_BTNFACE}))}
                        else if accent {if pressed {COLORREF(0x00db7100)}else{COLORREF(0x00ff840a)}}
                        else if crate::ui::theme::light(){if pressed{COLORREF(0x00d8d8df)}else{COLORREF(0x00e9e9ee)}}
                        else if pressed {COLORREF(0x00555560)}else{COLORREF(0x0042424e)};
                    let brush=CreateSolidBrush(color);let oldb=SelectObject(dc,brush.into());let oldp=SelectObject(dc,GetStockObject(NULL_PEN));
                    let _=RoundRect(dc,r.left,r.top,r.right,r.bottom,14,14);let _=SelectObject(dc,oldp);let _=SelectObject(dc,oldb);let _=DeleteObject(brush.into());
                    let ink=if high {COLORREF(GetSysColor(if accent {COLOR_HIGHLIGHTTEXT}else{COLOR_BTNTEXT}))}else if accent{COLORREF(0x00ffffff)}else{COLORREF(fg)};
                    SetTextColor(dc,ink);SetBkMode(dc,TRANSPARENT);let mut label=[0u16;128];let n=GetWindowTextW(item.hwndItem,&mut label).max(0) as usize;
                    let mut rect=r;let _=DrawTextW(dc,&mut label[..n.min(127)],&mut rect,DT_CENTER|DT_VCENTER|DT_SINGLELINE|DT_END_ELLIPSIS);
                    if item.itemState.0&ODS_FOCUS.0!=0 {let focus=RECT{left:r.left+4,top:r.top+4,right:r.right-4,bottom:r.bottom-4};let _=DrawFocusRect(dc,&focus);}
                }return LRESULT(1);}
            }LRESULT(0)
        }
        WM_ERASEBKGND=>{let (panel,_,_,_)=PALETTE.with(|v|v.get());if panel!=0 {let mut r=RECT::default();unsafe{let _=GetClientRect(hwnd,&mut r);FillRect(HDC(wp.0 as *mut _),&r,HBRUSH(panel as *mut _));}return LRESULT(1);}LRESULT(0)}
        WM_CTLCOLORSTATIC|WM_CTLCOLOREDIT|WM_CTLCOLORLISTBOX=>{let (panel,bg,fg,_)=PALETTE.with(|v|v.get());if panel!=0 {unsafe{SetTextColor(HDC(wp.0 as *mut _),COLORREF(fg));SetBkColor(HDC(wp.0 as *mut _),COLORREF(bg));}return LRESULT(panel);}unsafe{DefWindowProcW(hwnd,msg,wp,lp)}}
        WM_TIMER=>{let owner=state(hwnd).map(|st|st.owner);if owner.is_some_and(|owner|!unsafe{IsWindow(Some(owner))}.as_bool()){unsafe{let _=DestroyWindow(hwnd);}}else if let Some(st)=state(hwnd){st.poll();}LRESULT(0)}
        WM_GETMINMAXINFO=>{let p=lp.0 as *mut MINMAXINFO;if !p.is_null(){let k=dpi_scale(hwnd);unsafe{(*p).ptMinTrackSize.x=(650.0*k) as i32;(*p).ptMinTrackSize.y=(430.0*k) as i32;}}LRESULT(0)}
        WM_DPICHANGED=>{if lp.0!=0 {let r=unsafe{&*(lp.0 as *const RECT)};unsafe{let _=SetWindowPos(hwnd,None,r.left,r.top,r.right-r.left,r.bottom-r.top,SWP_NOZORDER|SWP_NOACTIVATE);}}LRESULT(0)}
        WM_SIZE=>{let controls=state(hwnd).map(|s|(s.heading,s.subtitle,s.search_label,s.search,s.find,s.category_label,s.category,s.random,s.list,s.prev,s.next,s.status,s.source,s.apply));
            if let Some((heading,subtitle,search_label,search,find,category_label,category,random,list,prev,next,status,source,apply))=controls {
            let k=dpi_scale(hwnd);let w=((lp.0 as u32&0xffff) as f32/k) as i32;let h=(((lp.0 as u32>>16)&0xffff) as f32/k) as i32;unsafe{
            let mv=|hwnd,x:i32,y:i32,w:i32,h:i32| {let _=MoveWindow(hwnd,(x as f32*k).round() as i32,(y as f32*k).round() as i32,(w as f32*k).round() as i32,(h as f32*k).round() as i32,true);};
            // A calm header, a single search/filter row, a spacious gallery, and
            // separate navigation and action areas. Controls remain native/tabbable.
            mv(heading,28,20,(w-56).max(100),32);
            mv(subtitle,29,53,(w-56).max(100),20);
            mv(search_label,28,88,150,18);
            mv(category_label,(w-292).max(300),88,140,18);
            mv(search,28,110,(w-455).max(100),32);
            mv(find,(w-417).max(150),110,95,32);
            mv(category,(w-292).max(260),110,160,180);
            mv(random,(w-120).max(430),110,92,32);
            mv(list,28,160,(w-56).max(100),(h-250).max(80));
            let y=(h-72).max(260);mv(prev,28,y,76,34);mv(next,112,y,76,34);
            mv(status,202,y+7,(w-492).max(50),42);
            mv(source,(w-270).max(390),y,110,34);mv(apply,(w-150).max(510),y,122,34);
        }}LRESULT(0)}
        WM_CLOSE=>{unsafe{let _=DestroyWindow(hwnd);}LRESULT(0)}
        WM_DESTROY=>{WINDOW.store(0,Ordering::Release);PALETTE.with(|v|v.set((0,0,0,false)));let ptr=unsafe{GetWindowLongPtrW(hwnd,GWLP_USERDATA)} as *mut State;unsafe{
            SetWindowLongPtrW(hwnd,GWLP_USERDATA,0);if !ptr.is_null(){let st=Box::from_raw(ptr);st.alive.store(false,Ordering::Release);let _=send(st.list,LVM_SETIMAGELIST,LVSIL_NORMAL as usize,0);let _=ImageList_Destroy(Some(st.images));let _=DeleteObject(st.panel.into());if !st.title_font.0.is_null(){let _=DeleteObject(st.title_font.into());}drop(st);}PostQuitMessage(0);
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
    let heading=control!(w!("STATIC"),if ru{"Обои"}else{"Wallpapers"},WINDOW_STYLE(0),0);
    let subtitle=control!(w!("STATIC"),if ru{"Откройте новую картинку для рабочего стола · Wallhaven"}else{"Find a new look for your desktop · Wallhaven"},WINDOW_STYLE(0),0);
    let search_label=control!(w!("STATIC"),if ru{"ПОИСК"}else{"SEARCH"},WINDOW_STYLE(0),0);
    let search=control!(w!("EDIT"),"",WS_TABSTOP|WS_BORDER|WINDOW_STYLE(ES_AUTOHSCROLL as u32),SEARCH);
    let find=control!(w!("BUTTON"),if ru{"Найти"}else{"Search"},WS_TABSTOP|WINDOW_STYLE(BS_OWNERDRAW as u32),FIND);
    let category_label=control!(w!("STATIC"),if ru{"КАТЕГОРИЯ"}else{"CATEGORY"},WINDOW_STYLE(0),0);
    let category=control!(w!("COMBOBOX"),"",WS_TABSTOP|WS_VSCROLL|WINDOW_STYLE(CBS_DROPDOWNLIST as u32),CATEGORY);
    for s in if ru {["Все","Общие","Аниме","Люди"]}else{["All","General","Anime","People"]}{let t=wide(s);let _=send(category,CB_ADDSTRING,0,t.as_ptr() as isize);}let _=send(category,CB_SETCURSEL,0,0);
    let list=control!(w!("SysListView32"),"",WS_TABSTOP|WS_VSCROLL|WINDOW_STYLE(LVS_ICON|LVS_SINGLESEL|LVS_SHOWSELALWAYS),LIST);
    let prev=control!(w!("BUTTON"),if ru{"Назад"}else{"Back"},WS_TABSTOP|WINDOW_STYLE(BS_OWNERDRAW as u32),PREV);let next=control!(w!("BUTTON"),if ru{"Далее"}else{"Next"},WS_TABSTOP|WINDOW_STYLE(BS_OWNERDRAW as u32),NEXT);
    let source=control!(w!("BUTTON"),if ru{"Источник"}else{"Source"},WS_TABSTOP|WINDOW_STYLE(BS_OWNERDRAW as u32),SOURCE);
    let apply=control!(w!("BUTTON"),if ru{"Установить"}else{"Apply"},WS_TABSTOP|WINDOW_STYLE(BS_OWNERDRAW as u32),APPLY);
    let random=control!(w!("BUTTON"),if ru{"Случайно"}else{"Random"},WS_TABSTOP|WINDOW_STYLE(BS_OWNERDRAW as u32),RANDOM);
    let status=control!(w!("STATIC"),if ru{"Загрузка…"}else{"Loading…"},WINDOW_STYLE(0),0);
    let images=ImageList_Create(TW as i32,TH as i32,ILC_COLOR32,24,4);if images.0==0{let _=DestroyWindow(hwnd);return;}
    let high=crate::desktop_environment::read(true).high_contrast;
    let rgb=|r:u8,g:u8,b:u8|COLORREF((r as u32)|((g as u32)<<8)|((b as u32)<<16));
    let (bg,fg)=if high{(COLORREF(GetSysColor(COLOR_WINDOW)),COLORREF(GetSysColor(COLOR_WINDOWTEXT)))}else if crate::ui::theme::light(){(rgb(247,248,252),rgb(28,30,39))}else{(rgb(24,25,33),rgb(245,245,247))};
    let panel=CreateSolidBrush(bg);if panel.0.is_null(){let _=ImageList_Destroy(Some(images));let _=DestroyWindow(hwnd);return;}
    PALETTE.with(|v|v.set((panel.0 as isize,bg.0,fg.0,high)));
    let _=send(list,LVM_SETBKCOLOR,0,bg.0 as isize);let _=send(list,LVM_SETTEXTBKCOLOR,0,bg.0 as isize);let _=send(list,LVM_SETTEXTCOLOR,0,fg.0 as isize);
    let _=send(list,LVM_SETIMAGELIST,LVSIL_NORMAL as usize,images.0 as isize);let _=send(list,LVM_SETICONSPACING,0,((202u32<<16)|304) as isize);
    let title_font=CreateFontW(-(26.0*dpi_scale(hwnd)).round() as i32,0,0,0,600,0,0,0,DEFAULT_CHARSET,OUT_DEFAULT_PRECIS,CLIP_DEFAULT_PRECIS,CLEARTYPE_QUALITY,DEFAULT_PITCH.0 as u32,w!("Segoe UI"));
    if !title_font.0.is_null(){let _=SendMessageW(heading,WM_SETFONT,Some(WPARAM(title_font.0 as usize)),Some(LPARAM(1)));}
    let (tx,rx)=mpsc::channel();let st=Box::new(State{owner,heading,subtitle,search_label,search,category_label,category,list,find,source,apply,random,prev,next,status,images,panel,title_font,items:Vec::new(),page:1,order:Order::Recent,busy:false,ru,thumb_done:0,thumb_failed:0,alive:Arc::new(AtomicBool::new(true)),generation:Arc::new(AtomicU64::new(0)),tx,rx});
    SetWindowLongPtrW(hwnd,GWLP_USERDATA,Box::into_raw(st) as isize);
    let dpi=dpi_scale(hwnd);let _=SetWindowPos(hwnd,None,0,0,(900.0*dpi) as i32,(680.0*dpi) as i32,SWP_NOMOVE|SWP_NOZORDER|SWP_NOACTIVATE);
    let mut rect=RECT::default();let _=GetClientRect(hwnd,&mut rect);let size=(rect.right as u32&0xffff)|((rect.bottom as u32&0xffff)<<16);let _=SendMessageW(hwnd,WM_SIZE,Some(WPARAM(0)),Some(LPARAM(size as isize)));
    let _=SetTimer(Some(hwnd),1,120,None);let _=ShowWindow(hwnd,SW_SHOW);let _=SetForegroundWindow(hwnd);let _=SetFocus(Some(search));
    if let Some(st)=state(hwnd){st.search(1,Order::Recent);}
    let mut msg=MSG::default();while GetMessageW(&mut msg,None,0,0).0>0{
        if msg.hwnd==search && msg.message==WM_KEYDOWN && msg.wParam.0==windows::Win32::UI::Input::KeyboardAndMouse::VK_RETURN.0 as usize {
            if let Some(st)=state(hwnd){st.search(1,Order::Recent);} continue;
        }
        if !IsDialogMessageW(hwnd,&msg).as_bool(){let _=TranslateMessage(&msg);DispatchMessageW(&msg);}}
}}

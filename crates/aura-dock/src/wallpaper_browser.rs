//! Modeless Wallhaven chooser: network work never blocks the Dock or window loop.
//! A preview opens the source page; changing the desktop is always an explicit action.
use std::sync::{Arc, atomic::{AtomicBool,AtomicIsize,Ordering}, mpsc::{self,Sender,Receiver}};
use windows::core::{w,PCWSTR,HSTRING};
use windows::Win32::Foundation::{HWND,LPARAM,LRESULT,WPARAM,GENERIC_READ};
use windows::Win32::Graphics::Gdi::{GetStockObject,DEFAULT_GUI_FONT,HBRUSH,COLOR_WINDOW};
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::{CoCreateInstance,CLSCTX_INPROC_SERVER};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::SetFocus;
use windows::Win32::UI::WindowsAndMessaging::*;
use laminar_sys::wallhaven_catalog::{self as wallhaven,Wallpaper,Category,Order};

static OPEN: AtomicBool=AtomicBool::new(false);
static WINDOW: AtomicIsize=AtomicIsize::new(0);
const CLASS: PCWSTR=w!("AuraDock.WallpaperBrowser");
const SEARCH:usize=101; const CATEGORY:usize=102; const LIST:usize=103;
const FIND:usize=104; const PREVIEW:usize=105; const APPLY:usize=106;
const RANDOM:usize=107; const PREV:usize=108; const NEXT:usize=109;
fn wide(s:&str)->Vec<u16>{s.encode_utf16().chain(Some(0)).collect()}
fn send(h:HWND,m:u32,w:usize,l:isize)->isize{unsafe{SendMessageW(h,m,Some(WPARAM(w)),Some(LPARAM(l))).0}}
fn text(h:HWND,s:&str){let x=wide(s);unsafe{let _=SetWindowTextW(h,PCWSTR(x.as_ptr()));}}
fn add(h:HWND,s:&str){let x=wide(s);let _=send(h,LB_ADDSTRING,0,x.as_ptr() as isize);}
fn state(h:HWND)->Option<&'static mut State>{unsafe{(GetWindowLongPtrW(h,GWLP_USERDATA) as *mut State).as_mut()}}

enum Reply { Search(Result<Vec<Wallpaper>,String>,u32), Applied(Result<(),String>) }
struct State {
    owner:HWND, search_label:HWND, search:HWND, category_label:HWND, category:HWND,
    list:HWND, find:HWND, preview:HWND, apply:HWND, random:HWND, prev:HWND, next:HWND, status:HWND,
    list_items:Vec<Wallpaper>, page:u32, busy:bool, ru:bool, alive:Arc<AtomicBool>, tx:Sender<Reply>, rx:Receiver<Reply>,
}
impl State {
    fn say(&self,ru:&str,en:&str){text(self.status,if self.ru {ru}else{en});}
    fn query(&self)->String {let mut buf=[0u16;257];let n=unsafe{GetWindowTextW(self.search,&mut buf)}.max(0) as usize;String::from_utf16_lossy(&buf[..n.min(buf.len())])}
    fn category(&self)->Category {match send(self.category,CB_GETCURSEL,0,0){1=>Category::General,2=>Category::Anime,3=>Category::People,_=>Category::All}}
    fn selected(&self)->Option<Wallpaper>{let i=usize::try_from(send(self.list,LB_GETCURSEL,0,0)).ok()?; self.list_items.get(i).cloned()}
    fn launch(&mut self, job:impl FnOnce(Arc<AtomicBool>)->Reply+Send+'static) {
        if self.busy {return;}
        self.busy=true; self.say("Загрузка…", "Loading…");
        let tx=self.tx.clone();let alive=self.alive.clone();
        if std::thread::Builder::new().name("wallhaven-request".into()).spawn(move||{let r=job(alive);let _=tx.send(r);}).is_err(){self.busy=false;self.say("Не удалось запустить загрузку", "Cannot start download");}
    }
    fn search(&mut self,page:u32) {
        let q=self.query();let category=self.category();
        self.launch(move |_|Reply::Search(wallhaven::search(&q,category,Order::Recent,page),page));
    }
    fn apply(&mut self, item:Option<Wallpaper>) {
        let q=self.query();let category=self.category();
        self.launch(move |alive|{
            laminar_sys::com_init_sta();
            let result=(|| {
                let item=match item {Some(x)=>x,None=>wallhaven::search(&q,category,Order::Random,1)?.into_iter().next().ok_or("No wallpapers found")?};
                if !alive.load(Ordering::Acquire){return Err("Cancelled".into());}
                let path=wallhaven::download(&item)?;
                if !valid_image(&path){return Err("Windows could not decode the image".into());}
                if !alive.load(Ordering::Acquire){return Err("Cancelled".into());}
                if !laminar_sys::connectors::apply_wallpaper(&path.to_string_lossy()){return Err("Windows could not set the wallpaper".into());}
                Ok(())
            })(); Reply::Applied(result)
        });
    }
    fn poll(&mut self) {
        while let Ok(reply)=self.rx.try_recv(){
            self.busy=false;
            match reply {
                Reply::Search(Ok(items),page)=>{
                    self.page=page;self.list_items=items;
                    let _=send(self.list,LB_RESETCONTENT,0,0);
                    for i in &self.list_items {add(self.list,&format!("{}    {} × {}    {}",i.id(),i.width,i.height,i.category));}
                    if !self.list_items.is_empty(){let _=send(self.list,LB_SETCURSEL,0,0);}
                    text(self.status,&format!("{} {} · {} {}",if self.ru {"Страница"}else{"Page"},page,self.list_items.len(),if self.ru {"результатов"}else{"results"}));
                }
                Reply::Search(Err(e),_)|Reply::Applied(Err(e))=>{text(self.status,&format!("{}: {e}",if self.ru {"Ошибка"}else{"Error"}));}
                Reply::Applied(Ok(()))=>self.say("Обои установлены", "Wallpaper applied"),
            }
        }
    }
}
/// Decode a small pixel via WIC before changing the current wallpaper. This also
/// bounds dimensions; it is not a claim that all compressed pixels were validated.
fn valid_image(path:&std::path::Path)->bool {
    unsafe {
        let Ok(wic)=CoCreateInstance::<_,IWICImagingFactory>(&CLSID_WICImagingFactory,None,CLSCTX_INPROC_SERVER) else{return false};
        let Some(p)=path.to_str() else{return false};
        let Ok(dec)=wic.CreateDecoderFromFilename(&HSTRING::from(p),None,GENERIC_READ,WICDecodeMetadataCacheOnLoad) else{return false};
        let Ok(frame)=dec.GetFrame(0) else{return false};
        let (mut w,mut h)=(0u32,0u32);
        if frame.GetSize(&mut w,&mut h).is_err() || w==0 || h==0 || u64::from(w)*u64::from(h)>100_000_000{return false;}
        let Ok(scaler)=wic.CreateBitmapScaler() else{return false};
        if scaler.Initialize(&frame,1,1,WICBitmapInterpolationModeNearestNeighbor).is_err(){return false;}
        let Ok(conv)=wic.CreateFormatConverter() else{return false};
        if conv.Initialize(&scaler,&GUID_WICPixelFormat32bppPBGRA,WICBitmapDitherTypeNone,None,0.0,WICBitmapPaletteTypeCustom).is_err(){return false;}
        conv.CopyPixels(std::ptr::null(),4,&mut [0u8;4]).is_ok()
    }
}
unsafe extern "system" fn proc(hwnd:HWND,msg:u32,wp:WPARAM,lp:LPARAM)->LRESULT {
    match msg {
        WM_COMMAND=>{
            let id=wp.0&0xffff;let event=(wp.0>>16)&0xffff;
            if let Some(st)=state(hwnd) {
                match id {
                    FIND=>st.search(1),
                    PREV if st.page>1=>st.search(st.page-1),
                    NEXT if st.page<1000=>st.search(st.page+1),
                    RANDOM=>st.apply(None),
                    APPLY=>if let Some(item)=st.selected(){st.apply(Some(item));},
                    PREVIEW=>if let Some(item)=st.selected(){crate::apps::launch(&item.source_url());},
                    LIST if event==LBN_DBLCLK as usize=>if let Some(item)=st.selected(){crate::apps::launch(&item.source_url());},
                    _=>{}
                }
            }
            LRESULT(0)
        }
        WM_TIMER=>{
            if let Some(st)=state(hwnd){if !unsafe{IsWindow(Some(st.owner))}.as_bool(){unsafe{let _=DestroyWindow(hwnd);}}else{st.poll();}}
            LRESULT(0)
        }
        WM_GETMINMAXINFO=>{
            let p=lp.0 as *mut MINMAXINFO;
            if !p.is_null(){unsafe{(*p).ptMinTrackSize.x=590;(*p).ptMinTrackSize.y=330;}}
            LRESULT(0)
        }
        WM_SIZE=>{
            if let Some(st)=state(hwnd){
                let w=(lp.0 as u32&0xffff) as i32;let h=((lp.0 as u32>>16)&0xffff) as i32;
                unsafe {
                    let _=MoveWindow(st.search_label,16,10,140,19,true);let _=MoveWindow(st.search,16,30,(w-170).max(30),26,true);
                    let _=MoveWindow(st.find,(w-140).max(50),30,124,26,true);
                    let _=MoveWindow(st.category_label,16,63,130,19,true);let _=MoveWindow(st.category,16,83,(w-32).max(30),180,true);
                    let _=MoveWindow(st.list,16,120,(w-32).max(30),(h-225).max(40),true);
                    let y=(h-96).max(165);let _=MoveWindow(st.prev,16,y,65,28,true);let _=MoveWindow(st.next,86,y,65,28,true);
                    let _=MoveWindow(st.preview,156,y,120,28,true);let _=MoveWindow(st.apply,281,y,120,28,true);let _=MoveWindow(st.random,406,y,140,28,true);
                    let _=MoveWindow(st.status,16,y+38,(w-32).max(30),40,true);
                }
            } LRESULT(0)
        }
        WM_CLOSE=>{unsafe{let _=DestroyWindow(hwnd);}LRESULT(0)}
        WM_DESTROY=>{
            WINDOW.store(0,Ordering::Release);
            let ptr=unsafe{GetWindowLongPtrW(hwnd,GWLP_USERDATA)} as *mut State;
            unsafe {SetWindowLongPtrW(hwnd,GWLP_USERDATA,0);if !ptr.is_null(){(*ptr).alive.store(false,Ordering::Release);drop(Box::from_raw(ptr));}PostQuitMessage(0);}
            LRESULT(0)
        }
        _=>unsafe{DefWindowProcW(hwnd,msg,wp,lp)},
    }
}
struct Guard;impl Drop for Guard {fn drop(&mut self){OPEN.store(false,Ordering::Release);}}
pub fn open(owner:HWND,ru:bool) {
    if OPEN.swap(true,Ordering::AcqRel){let h=WINDOW.load(Ordering::Acquire);if h!=0{unsafe{let h=HWND(h as *mut _);if IsIconic(h).as_bool(){let _=ShowWindow(h,SW_RESTORE);}let _=SetForegroundWindow(h);}}return;}
    let owner=owner.0 as usize;
    if std::thread::Builder::new().name("wallpaper-browser".into()).spawn(move||{let _guard=Guard;run(HWND(owner as *mut _),ru);}).is_err(){OPEN.store(false,Ordering::Release);}
}
fn run(owner:HWND,ru:bool){unsafe {
    let Ok(instance)=GetModuleHandleW(None) else{return};
    let class=WNDCLASSW{lpfnWndProc:Some(proc),hInstance:instance.into(),lpszClassName:CLASS,hCursor:LoadCursorW(None,IDC_ARROW).unwrap_or_default(),hbrBackground:HBRUSH((COLOR_WINDOW.0+1) as usize as *mut _),..Default::default()};let _=RegisterClassW(&class);
    let title=wide(if ru{"Обои — Wallhaven"}else{"Wallpapers — Wallhaven"});
    let Ok(hwnd)=CreateWindowExW(WS_EX_CONTROLPARENT,CLASS,PCWSTR(title.as_ptr()),WS_OVERLAPPEDWINDOW|WS_CLIPCHILDREN,CW_USEDEFAULT,CW_USEDEFAULT,620,540,Some(owner),None,Some(instance.into()),None) else{return};
    WINDOW.store(hwnd.0 as isize,Ordering::Release);
    let create=|class:PCWSTR,label:&str,style:WINDOW_STYLE,id:usize|->Option<HWND>{let t=wide(label);let h=CreateWindowExW(WINDOW_EX_STYLE(0),class,PCWSTR(t.as_ptr()),WS_CHILD|WS_VISIBLE|style,0,0,100,25,Some(hwnd),Some(HMENU(id as *mut _)),Some(instance.into()),None).ok()?;let f=GetStockObject(DEFAULT_GUI_FONT);let _=SendMessageW(h,WM_SETFONT,Some(WPARAM(f.0 as usize)),Some(LPARAM(1)));Some(h)};
    macro_rules! control {($class:expr,$label:expr,$style:expr,$id:expr)=>{match create($class,$label,$style,$id){Some(h)=>h,None=>{let _=DestroyWindow(hwnd);return;}}}}
    let search_label=control!(w!("STATIC"),if ru{"Поиск"}else{"Search"},WINDOW_STYLE(0),0);
    let search=control!(w!("EDIT"),"",WS_TABSTOP|WS_BORDER|WINDOW_STYLE(ES_AUTOHSCROLL as u32),SEARCH);
    let find=control!(w!("BUTTON"),if ru{"Найти"}else{"Search"},WS_TABSTOP,FIND);
    let category_label=control!(w!("STATIC"),if ru{"Категория"}else{"Category"},WINDOW_STYLE(0),0);
    let category=control!(w!("COMBOBOX"),"",WS_TABSTOP|WS_VSCROLL|WINDOW_STYLE(CBS_DROPDOWNLIST as u32),CATEGORY);
    for s in if ru {["Все","Общие","Аниме","Люди"]} else {["All","General","Anime","People"]} {let t=wide(s);let _=send(category,CB_ADDSTRING,0,t.as_ptr() as isize);}let _=send(category,CB_SETCURSEL,0,0);
    let list=control!(w!("LISTBOX"),"",WS_TABSTOP|WS_BORDER|WS_VSCROLL|WINDOW_STYLE((LBS_NOTIFY|LBS_NOINTEGRALHEIGHT) as u32),LIST);
    let prev=control!(w!("BUTTON"),"‹",WS_TABSTOP,PREV);let next=control!(w!("BUTTON"),"›",WS_TABSTOP,NEXT);
    let preview=control!(w!("BUTTON"),if ru{"Просмотр"}else{"Preview"},WS_TABSTOP,PREVIEW);
    let apply=control!(w!("BUTTON"),if ru{"Установить"}else{"Apply"},WS_TABSTOP,APPLY);
    let random=control!(w!("BUTTON"),if ru{"Случайные"}else{"Random"},WS_TABSTOP,RANDOM);
    let status=control!(w!("STATIC"),if ru{"Просмотр открывается на сайте Wallhaven"}else{"Preview opens on Wallhaven"},WINDOW_STYLE(0),0);
    let (tx,rx)=mpsc::channel();let st=Box::new(State{owner,search_label,search,category_label,category,list,find,preview,apply,random,prev,next,status,list_items:Vec::new(),page:1,busy:false,ru,alive:Arc::new(AtomicBool::new(true)),tx,rx});
    SetWindowLongPtrW(hwnd,GWLP_USERDATA,Box::into_raw(st) as isize);
    let mut rect=windows::Win32::Foundation::RECT::default();let _=GetClientRect(hwnd,&mut rect);let size=(rect.right as u32&0xffff)|((rect.bottom as u32&0xffff)<<16);let _=SendMessageW(hwnd,WM_SIZE,Some(WPARAM(0)),Some(LPARAM(size as isize)));
    let _=SetTimer(Some(hwnd),1,200,None);let _=ShowWindow(hwnd,SW_SHOW);let _=SetForegroundWindow(hwnd);let _=SetFocus(Some(search));
    if let Some(st)=state(hwnd){st.search(1);}
    let mut msg=MSG::default();while GetMessageW(&mut msg,None,0,0).0>0{if !IsDialogMessageW(hwnd,&msg).as_bool(){let _=TranslateMessage(&msg);DispatchMessageW(&msg);}}
}}

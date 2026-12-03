//! A modeless native station browser. It owns a snapshot, never the player.
//! Selection is posted back with a URL fingerprint so stale lists cannot choose
//! a different station after a playlist import/reload.
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicBool,AtomicIsize,Ordering};
use windows::core::{w,PCWSTR};
use windows::Win32::Foundation::{HWND,LPARAM,LRESULT,WPARAM};
use windows::Win32::Graphics::Gdi::{GetStockObject,DEFAULT_GUI_FONT,HBRUSH,COLOR_WINDOW};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::SetFocus;
use windows::Win32::UI::WindowsAndMessaging::*;
use crate::radio_playlist::Station;

static OPEN: AtomicBool = AtomicBool::new(false);
static WINDOW: AtomicIsize = AtomicIsize::new(0);
const CLASS: PCWSTR = w!("AuraDock.RadioBrowser");
const FILTER: u32 = WM_APP + 210;
const PICK: u32 = WM_APP + 211;
const STALE: u32 = WM_APP + 212;
const SEARCH: usize = 101;
const CATEGORY: usize = 102;
const LIST: usize = 103;
const PLAY: usize = 104;
fn wide(s: &str) -> Vec<u16> { s.encode_utf16().chain(Some(0)).collect() }
pub fn fingerprint(url: &str) -> u64 { let mut h=std::collections::hash_map::DefaultHasher::new(); url.hash(&mut h); h.finish() }
struct State { owner: HWND, stations: Vec<Station>, categories: Vec<Option<String>>, filtered: Vec<usize>, search_label: HWND, search: HWND, category_label: HWND, category: HWND, list: HWND, button: HWND, russian: bool }
fn state(hwnd: HWND) -> Option<&'static mut State> { unsafe { (GetWindowLongPtrW(hwnd,GWLP_USERDATA) as *mut State).as_mut() } }
fn send(hwnd: HWND, msg: u32, wp: usize, lp: isize) -> isize { unsafe { SendMessageW(hwnd,msg,Some(WPARAM(wp)),Some(LPARAM(lp))).0 } }
fn add(hwnd: HWND, msg: u32, text: &str) { let text=wide(text); let _=send(hwnd,msg,0,text.as_ptr() as isize); }
fn refresh(hwnd: HWND) {
    let Some(st)=state(hwnd) else {return};
    let mut text=[0u16;257];
    let n=unsafe { GetWindowTextW(st.search,&mut text) }.max(0) as usize;
    let needle=String::from_utf16_lossy(&text[..n.min(text.len())]).to_lowercase();
    let sel=send(st.category,CB_GETCURSEL,0,0);
    let group=usize::try_from(sel).ok().and_then(|i| st.categories.get(i)).cloned().flatten();
    st.filtered=st.stations.iter().enumerate().filter(|(_,s)| {
        group.as_ref().is_none_or(|g| if g.is_empty() { s.group.is_none() } else { s.group.as_ref()==Some(g) }) && (needle.is_empty() || s.name.to_lowercase().contains(&needle))
    }).map(|(i,_)| i).collect();
    let _=send(st.list,LB_RESETCONTENT,0,0);
    for &i in &st.filtered { add(st.list,LB_ADDSTRING,&st.stations[i].name); }
    if !st.filtered.is_empty() { let _=send(st.list,LB_SETCURSEL,0,0); }
    else { add(st.list,LB_ADDSTRING,if st.stations.is_empty() { if st.russian {"Не удалось загрузить станции. Закройте окно и повторите попытку."} else {"Could not load stations. Close this window and try again."} } else if st.russian {"Ничего не найдено"} else {"No stations found"}); }
}
unsafe extern "system" fn proc(hwnd: HWND,msg:u32,wp:WPARAM,lp:LPARAM)->LRESULT {
    match msg {
        WM_COMMAND => {
            let id=wp.0 & 0xffff; let event=(wp.0 >> 16) & 0xffff;
            if (id==SEARCH && event==EN_CHANGE as usize) || (id==CATEGORY && event==CBN_SELCHANGE as usize) {
                unsafe { let _=PostMessageW(Some(hwnd),FILTER,WPARAM(0),LPARAM(0)); }
            } else if id==PLAY || (id==LIST && event==LBN_DBLCLK as usize) {
                unsafe { let _=PostMessageW(Some(hwnd),PICK,WPARAM(0),LPARAM(0)); }
            }
            LRESULT(0)
        }
        FILTER => { refresh(hwnd); LRESULT(0) }
        PICK => {
            let choice=state(hwnd).and_then(|st| {
                let n=send(st.list,LB_GETCURSEL,0,0);
                let i=usize::try_from(n).ok().and_then(|n| st.filtered.get(n)).copied()?;
                Some((st.owner,i,fingerprint(&st.stations.get(i)?.url)))
            });
            if let Some((owner,i,token))=choice { unsafe { let _=PostMessageW(Some(owner),crate::dock::WM_APP_RADIO_BROWSER_SELECT,WPARAM(i),LPARAM(token as isize)); } }
            LRESULT(0)
        }
        WM_SIZE => {
            if let Some(st)=state(hwnd) {
                let w=(lp.0 as u32 & 0xffff) as i32; let h=((lp.0 as u32 >> 16)&0xffff) as i32;
                unsafe {
                    let _=MoveWindow(st.search_label,16,10,(w-32).max(10),20,true);
                    let _=MoveWindow(st.search,16,32,(w-32).max(10),27,true);
                    let _=MoveWindow(st.category_label,16,65,(w-32).max(10),20,true);
                    let _=MoveWindow(st.category,16,87,(w-32).max(10),250,true);
                    let _=MoveWindow(st.list,16,123,(w-32).max(10),(h-183).max(30),true);
                    let _=MoveWindow(st.button,16,(h-48).max(158),140,30,true);
                }
            }
            LRESULT(0)
        }
        STALE => {
            let russian=state(hwnd).is_some_and(|s|s.russian);
            let text=wide(if russian {"Список станций изменился. Закройте окно и откройте его заново."} else {"The station list has changed. Close this window and open it again."});
            unsafe { let _=MessageBoxW(Some(hwnd),PCWSTR(text.as_ptr()),w!("AuraDock"),MB_OK|MB_ICONINFORMATION); }
            LRESULT(0)
        }
        WM_TIMER if wp.0 == 1 => {
            if state(hwnd).is_some_and(|s| !unsafe { IsWindow(Some(s.owner)) }.as_bool()) { unsafe { let _=DestroyWindow(hwnd); } }
            LRESULT(0)
        }
        WM_CLOSE => { unsafe { let _=DestroyWindow(hwnd); } LRESULT(0) }
        WM_DESTROY => {
            WINDOW.store(0,Ordering::Release);
            let ptr=unsafe { GetWindowLongPtrW(hwnd,GWLP_USERDATA) } as *mut State;
            unsafe { SetWindowLongPtrW(hwnd,GWLP_USERDATA,0); if !ptr.is_null() {drop(Box::from_raw(ptr));} PostQuitMessage(0); }
            LRESULT(0)
        }
        _ => unsafe {DefWindowProcW(hwnd,msg,wp,lp)},
    }
}
struct OpenGuard;
impl Drop for OpenGuard { fn drop(&mut self) { OPEN.store(false,Ordering::Release); } }
pub fn open(owner: HWND, stations: Vec<Station>, russian: bool) {
    if OPEN.swap(true,Ordering::AcqRel) {
        let h=WINDOW.load(Ordering::Acquire);
        if h!=0 { unsafe { let hwnd=HWND(h as *mut _); if IsIconic(hwnd).as_bool() { let _=ShowWindow(hwnd,SW_RESTORE); } let _=SetForegroundWindow(hwnd); } }
        return;
    }
    let owner=owner.0 as usize;
    if std::thread::Builder::new().name("radio-browser".into()).spawn(move || { let _guard=OpenGuard; run(HWND(owner as *mut _),stations,russian); }).is_err() { OPEN.store(false,Ordering::Release); }
}
pub fn notify_stale() {
    let h=WINDOW.load(Ordering::Acquire);
    if h!=0 { unsafe { let _=PostMessageW(Some(HWND(h as *mut _)),STALE,WPARAM(0),LPARAM(0)); } }
}
fn run(owner: HWND, stations: Vec<Station>, russian: bool) {
    unsafe {
        let Ok(instance)=GetModuleHandleW(None) else {return};
        let class=WNDCLASSW {lpfnWndProc:Some(proc),hInstance:instance.into(),lpszClassName:CLASS,hCursor:LoadCursorW(None,IDC_ARROW).unwrap_or_default(),hbrBackground:HBRUSH((COLOR_WINDOW.0+1) as usize as *mut _),..Default::default()};
        let _=RegisterClassW(&class);
        let title=wide(if russian {"Радиостанции"} else {"Radio stations"});
        let Ok(hwnd)=CreateWindowExW(WS_EX_CONTROLPARENT,CLASS,PCWSTR(title.as_ptr()),WS_OVERLAPPEDWINDOW|WS_CLIPCHILDREN,CW_USEDEFAULT,CW_USEDEFAULT,570,600,Some(owner),None,Some(instance.into()),None) else {return};
        WINDOW.store(hwnd.0 as isize,Ordering::Release);
        let create=|class:PCWSTR, text:&str, style:WINDOW_STYLE, id:usize| -> Option<HWND> {
            let label=wide(text);
            let h=CreateWindowExW(WINDOW_EX_STYLE(0),class,PCWSTR(label.as_ptr()),WS_CHILD|WS_VISIBLE|style,0,0,100,25,Some(hwnd),Some(HMENU(id as *mut _)),Some(instance.into()),None).ok()?;
            let font=GetStockObject(DEFAULT_GUI_FONT); let _=SendMessageW(h,WM_SETFONT,Some(WPARAM(font.0 as usize)),Some(LPARAM(1))); Some(h)
        };
        let Some(search_label)=create(w!("STATIC"),if russian {"Поиск станции"} else {"Search stations"},WINDOW_STYLE(0),0) else {let _=DestroyWindow(hwnd);return};
        let Some(search)=create(w!("EDIT"),"",WS_TABSTOP|WS_BORDER|WINDOW_STYLE(ES_AUTOHSCROLL as u32),SEARCH) else {let _=DestroyWindow(hwnd);return};
        let Some(category_label)=create(w!("STATIC"),if russian {"Категория"} else {"Category"},WINDOW_STYLE(0),0) else {let _=DestroyWindow(hwnd);return};
        let Some(category)=create(w!("COMBOBOX"),"",WS_TABSTOP|WINDOW_STYLE(CBS_DROPDOWNLIST as u32)|WS_VSCROLL,CATEGORY) else {let _=DestroyWindow(hwnd);return};
        let Some(list)=create(w!("LISTBOX"),"",WS_TABSTOP|WS_BORDER|WS_VSCROLL|WINDOW_STYLE((LBS_NOTIFY|LBS_NOINTEGRALHEIGHT) as u32),LIST) else {let _=DestroyWindow(hwnd);return};
        let Some(button)=create(w!("BUTTON"),if russian {"Слушать"} else {"Play"},WS_TABSTOP|WINDOW_STYLE(BS_PUSHBUTTON as u32),PLAY) else {let _=DestroyWindow(hwnd);return};
        let mut groups:Vec<String>=stations.iter().filter_map(|s|s.group.clone()).collect(); groups.sort_by(|a,b|a.to_lowercase().cmp(&b.to_lowercase()).then_with(||a.cmp(b))); groups.dedup();
        add(category,CB_ADDSTRING,if russian {"Все категории"} else {"All categories"});
        let mut categories=vec![None];
        for group in groups {add(category,CB_ADDSTRING,&group);categories.push(Some(group));}
        if stations.iter().any(|s| s.group.is_none()) { add(category,CB_ADDSTRING,if russian {"Без категории"} else {"Uncategorized"}); categories.push(Some(String::new())); }
        let _=send(category,CB_SETCURSEL,0,0);
        let st=Box::new(State {owner,stations,categories,filtered:Vec::new(),search_label,search,category_label,category,list,button,russian});
        SetWindowLongPtrW(hwnd,GWLP_USERDATA,Box::into_raw(st) as isize);
        refresh(hwnd);
        let mut rect=windows::Win32::Foundation::RECT::default();let _=GetClientRect(hwnd,&mut rect);
        let size=(rect.right as u32 & 0xffff)|((rect.bottom as u32 & 0xffff)<<16);let _=SendMessageW(hwnd,WM_SIZE,Some(WPARAM(0)),Some(LPARAM(size as isize)));
        let _=SetTimer(Some(hwnd),1,1000,None);
        let _=ShowWindow(hwnd,SW_SHOW); let _=SetForegroundWindow(hwnd); let _=SetFocus(Some(search));
        let mut msg=MSG::default();
        while GetMessageW(&mut msg,None,0,0).0>0 {
            if !IsDialogMessageW(hwnd,&msg).as_bool() {let _=TranslateMessage(&msg); DispatchMessageW(&msg);}
        }
    }
}

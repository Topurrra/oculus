// SPDX-License-Identifier: GPL-3.0-only
//! Local semantic actions only. No cursor injection, screen capture or clipboard.
// Fail closed at the actual OS dispatch boundary, after every provider round trip.
fn authorize(still_allowed:&dyn Fn()->bool)->Result<(),String>{
    if still_allowed(){Ok(())}else{Err("Input expired or was cancelled before dispatch".into())}
}
#[cfg(target_os = "macos")]
#[path = "desktop_macos.rs"]
mod backend;

#[cfg(windows)]
mod backend {
    use std::{cell::RefCell, marker::PhantomData, rc::Rc};
    use windows::{core::{w, BSTR, Interface}, Win32::{
        Foundation::{COLORREF, HANDLE, HWND, POINT, RPC_E_CHANGED_MODE},
        System::{Com::*, Ole::*, StationsAndDesktops::*},
        UI::{Accessibility::*, HiDpi::*, WindowsAndMessaging::*},
    }};
    type R<T> = Result<T,String>;
    fn werr(e: windows::core::Error) -> String { format!("Windows accessibility: {e}") }

    struct Apartment(bool);
    impl Drop for Apartment { fn drop(&mut self) { if self.0 { unsafe { CoUninitialize() }; } } }
    struct Client { u: IUIAutomation, _apartment: Apartment }
    thread_local! { static CLIENT: RefCell<Option<Client>> = const { RefCell::new(None) }; }
    fn client() -> R<IUIAutomation> {
        CLIENT.with(|c| {
            let mut c = c.try_borrow_mut().map_err(|_| "Accessibility busy")?;
            if let Some(c) = c.as_ref() { return Ok(c.u.clone()); }
            unsafe {
                let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
                if hr != RPC_E_CHANGED_MODE { hr.ok().map_err(werr)?; }
                let apartment = Apartment(hr.is_ok());
                let u: IUIAutomation = CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER).map_err(werr)?;
                let limits: IUIAutomation2 = u.cast().map_err(werr)?;
                limits.SetConnectionTimeout(300).map_err(werr)?;
                limits.SetTransactionTimeout(350).map_err(werr)?;
                *c = Some(Client { u:u.clone(), _apartment:apartment });
                Ok(u)
            }
        })
    }

    struct Dpi(DPI_AWARENESS_CONTEXT);
    impl Dpi { fn enter() -> R<Self> { let p = unsafe {SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)};
        if p.0.is_null() {Err("Cannot establish physical screen coordinates".into())} else {Ok(Self(p))} } }
    impl Drop for Dpi { fn drop(&mut self) {unsafe { let _ = SetThreadDpiAwarenessContext(self.0); } } }
    pub fn screen_rect() -> R<[f64;4]> { let _scope = Dpi::enter()?;
        let (w,h) = unsafe {(GetSystemMetrics(SM_CXSCREEN),GetSystemMetrics(SM_CYSCREEN))};
        if w<1 || h<1 { Err("No primary screen".into()) } else { Ok([0.,0.,w as f64,h as f64]) }
    }
    fn foreground() -> R<(isize,i32)> { unsafe {
        let desk = OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0),false,DESKTOP_READOBJECTS).map_err(werr)?;
        let mut name = [0u16;64]; let mut bytes=0;
        let res=GetUserObjectInformationW(HANDLE(desk.0), UOI_NAME,Some(name.as_mut_ptr().cast()),128,Some(&mut bytes));
        let _ = CloseDesktop(desk); res.map_err(werr)?;
        if !String::from_utf16_lossy(&name[..name.iter().position(|&n| n==0).unwrap_or(name.len())]).eq_ignore_ascii_case("Default") {
            return Err("Only the normal interactive desktop is supported".into());
        }
        let hwnd=GetForegroundWindow(); let mut pid=0;
        if hwnd.0.is_null() || GetWindowThreadProcessId(hwnd, Some(&mut pid))==0 || pid==0 || pid==std::process::id() {
            return Err("Focus an external application".into());
        }
        Ok((hwnd.0 as isize, pid as i32))
    } }
    #[derive(Clone,Debug)]
    pub struct Target { pub label:String, pub rect:[f64;4], hwnd:isize,pid:i32,kind:i32,id:Vec<i32>,point:(i32,i32) }
    impl Target { pub fn same_identity(&self, b:&Target) -> bool {
        self.hwnd==b.hwnd && self.pid==b.pid && self.kind==b.kind && self.id==b.id
    }}
    struct Array(*mut SAFEARRAY);
    impl Drop for Array { fn drop(&mut self) { unsafe { let _=SafeArrayDestroy(self.0); } } }
    unsafe fn id(e:&IUIAutomationElement)->R<Vec<i32>> { unsafe {
        let ptr=e.GetRuntimeId().map_err(werr)?;
        if ptr.is_null() {return Err("Target has no stable runtime identity".into())}
        let a=Array(ptr);
        if SafeArrayGetDim(a.0)!=1 || SafeArrayGetElemsize(a.0)!=4 {return Err("Unexpected runtime identity type".into())}
        let lo=SafeArrayGetLBound(a.0,1).map_err(werr)?; let hi=SafeArrayGetUBound(a.0,1).map_err(werr)?;
        if !(1..=64).contains(&(i64::from(hi)-i64::from(lo)+1)) {return Err("Invalid runtime identity".into())}
        let mut out=Vec::new(); for i in lo..=hi { let mut v=0i32; SafeArrayGetElement(a.0,&i,(&mut v as *mut i32).cast()).map_err(werr)?; out.push(v) }
        Ok(out)
    } }
    fn inside(r:[f64;4],x:f64,y:f64)->bool {x>=r[0]&&y>=r[1]&&x<r[2]&&y<r[3]}
    fn action_role(k:UIA_CONTROLTYPE_ID)->bool {
        [UIA_ButtonControlTypeId,UIA_CheckBoxControlTypeId,UIA_RadioButtonControlTypeId,UIA_HyperlinkControlTypeId,
         UIA_ListItemControlTypeId,UIA_MenuItemControlTypeId,UIA_TabItemControlTypeId,UIA_TreeItemControlTypeId,
         UIA_EditControlTypeId,UIA_ComboBoxControlTypeId,UIA_ScrollBarControlTypeId,UIA_DocumentControlTypeId,
         UIA_ListControlTypeId].contains(&k)
    }
    unsafe fn inspect(u:&IUIAutomation,x:i32,y:i32,fg:(isize,i32))->R<Option<(Target,IUIAutomationElement)>> { unsafe {
        let p=POINT{x,y};
        if GetAncestor(WindowFromPhysicalPoint(p),GA_ROOT).0 as isize!=fg.0 {return Ok(None)}
        let mut e=u.ElementFromPoint(p).map_err(werr)?; let walk=u.ControlViewWalker().map_err(werr)?;
        for _ in 0..6 {
            if e.CurrentProcessId().map_err(werr)? != fg.1 || e.CurrentIsPassword().map_err(werr)?.as_bool()
                || !e.CurrentIsEnabled().map_err(werr)?.as_bool() || e.CurrentIsOffscreen().map_err(werr)?.as_bool() {return Ok(None)}
            let k=e.CurrentControlType().map_err(werr)?;
            if action_role(k) {
                let r=e.CurrentBoundingRectangle().map_err(werr)?;
                let rect=[r.left as f64,r.top as f64,r.right as f64,r.bottom as f64];
                if !inside(rect,x as f64,y as f64) { return Ok(None); }
                let name=e.CurrentName().map_err(werr)?.to_string().chars().filter(|c| !c.is_control()).take(96).collect::<String>();
                let label=if name.is_empty() { e.CurrentLocalizedControlType().map_err(werr)?.to_string() } else { name };
                let t=Target {label,rect,hwnd:fg.0,pid:fg.1,kind:k.0,id:id(&e)?,point:(x,y)};
                if foreground()?!=fg {return Ok(None)}
                return Ok(Some((t,e)));
            }
            if k==UIA_WindowControlTypeId {break}
            match walk.GetParentElement(&e) {Ok(v)=>e=v, Err(_)=>break}
        }
        Ok(None)
    } }
    pub fn target_at(x:f64,y:f64)->R<Option<Target>> { let _scope=Dpi::enter()?;
        if !inside(screen_rect()?,x,y) {return Ok(None)}
        let u=client()?; let fg=foreground()?;
        Ok(unsafe {inspect(&u,x.floor() as i32,y.floor() as i32,fg)?}.map(|(t,_)|t))
    }
    pub fn focused_target()->R<Option<Target>> {
        let _scope=Dpi::enter()?; let u=client()?; let fg=foreground()?;
        unsafe {
            let f=u.GetFocusedElement().map_err(werr)?;
            if f.CurrentIsPassword().map_err(werr)?.as_bool() || f.CurrentProcessId().map_err(werr)?!=fg.1 {return Ok(None)}
            let r=f.CurrentBoundingRectangle().map_err(werr)?;
            if r.right<=r.left||r.bottom<=r.top{return Ok(None)}
            let x=(r.left as f64+r.right as f64)*0.5; let y=(r.top as f64+r.bottom as f64)*0.5;
            let Some(t)=target_at(x,y)? else{return Ok(None)};
            let latest=u.GetFocusedElement().map_err(werr)?;
            if t.id!=id(&f)? || t.id!=id(&latest)? || foreground()?!=fg {return Ok(None)}
            Ok(Some(t))
        }
    }
    fn fresh(t:&Target)->R<(IUIAutomation,IUIAutomationElement)> { let _scope=Dpi::enter()?;
        let fg=foreground()?; if (t.hwnd,t.pid)!=fg {return Err("Foreground window changed".into())}
        let u=client()?;
        let (v,e)=unsafe {inspect(&u,t.point.0,t.point.1,fg)?}.ok_or("Target no longer under the preview")?;
        if !t.same_identity(&v) || v.rect!=t.rect {return Err("Target moved or changed".into())}
        Ok((u,e))
    }
    pub fn activate_guarded(t:&Target,live:&dyn Fn()->bool)->R<()> { let (_,e)=fresh(t)?; unsafe {
        if let Ok(v)=e.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId) {
            fresh(t)?; super::authorize(live)?; return v.Invoke().map_err(werr)
        }
        if let Ok(v)=e.GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId) {
            fresh(t)?; super::authorize(live)?; return v.Toggle().map_err(werr)
        }
        if let Ok(v)=e.GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId) {
            fresh(t)?; super::authorize(live)?; return v.Select().map_err(werr)
        }
        Err("Control does not expose a supported activation action".into())
    } }
    pub fn focus_target_guarded(t:&Target,live:&dyn Fn()->bool)->R<()> { let (_,e)=fresh(t)?; unsafe {
        if !e.CurrentIsKeyboardFocusable().map_err(werr)?.as_bool() {return Err("Control is not keyboard focusable".into())}
        fresh(t)?; super::authorize(live)?; e.SetFocus().map_err(werr)
    } }
    pub fn scroll_guarded(t:&Target,delta:i32,live:&dyn Fn()->bool)->R<()> { if delta==0 {return Err("Empty scroll intent".into())}
        let (u,mut e)=fresh(t)?; unsafe {
            let walk=u.ControlViewWalker().map_err(werr)?;
            for _ in 0..8 {
                if e.CurrentProcessId().map_err(werr)?!=t.pid || e.CurrentIsPassword().map_err(werr)?.as_bool() {break}
                if let Ok(v)=e.GetCurrentPatternAs::<IUIAutomationScrollPattern>(UIA_ScrollPatternId) {
                    if v.CurrentVerticallyScrollable().map_err(werr)?.as_bool() {fresh(t)?;
                        super::authorize(live)?; return v.Scroll(ScrollAmount_NoAmount, if delta>0 {ScrollAmount_SmallDecrement} else {ScrollAmount_SmallIncrement}).map_err(werr)}
                }
                if e.CurrentControlType().map_err(werr)?==UIA_WindowControlTypeId {break}
                match walk.GetParentElement(&e) {Ok(p)=>e=p,Err(_)=>break}
            }
        } Err("No accessible vertical scroll area".into())
    }
    fn focused(t:&Target)->R<IUIAutomationElement> { let (u,e)=fresh(t)?; unsafe {
        let f=u.GetFocusedElement().map_err(werr)?;
        if f.CurrentProcessId().map_err(werr)? != t.pid || id(&f)?!=t.id || !e.CurrentHasKeyboardFocus().map_err(werr)?.as_bool() {
            Err("The selected edit field does not have keyboard focus".into())
        } else {Ok(e)}
    } }
    pub fn type_text_guarded(t:&Target,text:&str,live:&dyn Fn()->bool)->R<()> {
        if t.kind!=UIA_EditControlTypeId.0 || text.is_empty() || text.len()>4096 || text.chars().any(char::is_control) {
            return Err("Dictation requires plain text and a normal edit field".into())
        }
        unsafe {
            let e=focused(t)?; let v=e.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId).map_err(werr)?;
            if v.CurrentIsReadOnly().map_err(werr)?.as_bool() {return Err("Read-only edit field".into())}
            let old=v.CurrentValue().map_err(werr)?.to_string();
            if old.len()>32768 {return Err("Edit field is too large for bounded dictation".into())}
            let caret_at_end=|| -> R<()> {
                if old.is_empty() {return Ok(())}
                let p=e.GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId).map_err(werr)?;
                let ranges=p.GetSelection().map_err(werr)?;
                if ranges.Length().map_err(werr)?!=1 {return Err("Need one caret at the end".into())}
                let a=ranges.GetElement(0).map_err(werr)?; let doc=p.DocumentRange().map_err(werr)?;
                for endpoint in [TextPatternRangeEndpoint_Start,TextPatternRangeEndpoint_End] {
                    if a.CompareEndpoints(endpoint,&doc,TextPatternRangeEndpoint_End).map_err(werr)?!=0 {
                        return Err("Place the caret at the end before dictating".into());
                    }
                }
                Ok(())
            };
            let new=BSTR::from(format!("{old}{text}").as_str());
            focused(t)?; caret_at_end()?;
            if v.CurrentValue().map_err(werr)?.to_string()!=old {return Err("Text changed; dictate again".into())}
            if foreground()? != (t.hwnd,t.pid) {return Err("Focus changed".into())}
            super::authorize(live)?; v.SetValue(&new).map_err(werr)
        }
    }

    /// Eight narrow native strips leave the control itself uncovered.
    pub struct Highlight { strips:Vec<HWND>, rect:Option<[i32;4]>, _thread:PhantomData<Rc<()>> }
    impl Highlight {
        pub fn new()->Self { Self {strips:Vec::new(),rect:None,_thread:PhantomData} }
        fn hide(&mut self) { for &w in &self.strips {unsafe {let _=ShowWindow(w,SW_HIDE);}} self.rect=None; }
        pub fn show(&mut self,t:Option<&Target>)->R<()> {
            let Some(t)=t else {self.hide();return Ok(())};
            let _dpi=match Dpi::enter(){Ok(x)=>x,Err(e)=>{self.hide();return Err(e)}};
            if foreground().ok()!=Some((t.hwnd,t.pid)) {self.hide();return Ok(())}
            let r=t.rect.map(|v| v.clamp(-100_000.,100_000.) as i32);
            if self.rect==Some(r) {return Ok(())}
            let result=(|| -> R<()> { unsafe {
                while self.strips.len()<8 {
                    let color=if self.strips.len()<4 {4} else {6}; // STATIC: SS_BLACKRECT / SS_WHITERECT.
                    let h=CreateWindowExW(WS_EX_NOACTIVATE|WS_EX_TOOLWINDOW|WS_EX_TRANSPARENT|WS_EX_LAYERED|WS_EX_TOPMOST,
                       w!("STATIC"),w!(""),WS_POPUP|WINDOW_STYLE(color),0,0,1,1,None,None,None,None).map_err(werr)?;
                    self.strips.push(h); SetLayeredWindowAttributes(h,COLORREF(0),255,LWA_ALPHA).map_err(werr)?;
                }
                let [l,t,r,b]=r;
                for (layer,(gap,thick)) in [(1,3),(2,1)].into_iter().enumerate() {
                    let [x,y,ex,ey]=[l-gap-thick,t-gap-thick,r+gap+thick,b+gap+thick];
                    for (i,(a,c,w,h)) in [(x,y,ex-x,thick),(x,ey-thick,ex-x,thick),(x,y+thick,thick,ey-y-2*thick),
                        (ex-thick,y+thick,thick,ey-y-2*thick)].into_iter().enumerate() {
                        SetWindowPos(self.strips[layer*4+i],Some(HWND_TOPMOST),a,c,w.max(1),h.max(1),SWP_NOACTIVATE|SWP_SHOWWINDOW).map_err(werr)?;
                    }
                }
                Ok(())
            }})();
            if result.is_err(){self.hide()} else {self.rect=Some(r)} result
        }
    }
    impl Drop for Highlight {fn drop(&mut self){for w in self.strips.drain(..){unsafe {let _=DestroyWindow(w);}}}}
}

#[cfg(not(any(windows,target_os="macos")))]
mod backend {
    type R<T>=Result<T,String>;
    fn no<T>()->R<T>{Err("Native desktop controls are unsupported on this platform".into())}
    #[derive(Clone,Debug)] pub struct Target {pub label:String,pub rect:[f64;4]}
    impl Target {pub fn same_identity(&self,_:&Self)->bool {false}}
    pub fn focused_target()->R<Option<Target>>{no()} pub fn target_at(_:f64,_:f64)->R<Option<Target>>{no()} pub fn activate_guarded(_:&Target,_:&dyn Fn()->bool)->R<()>{no()}
    pub fn focus_target_guarded(_:&Target,_:&dyn Fn()->bool)->R<()>{no()} pub fn scroll_guarded(_:&Target,_:i32,_:&dyn Fn()->bool)->R<()>{no()}
    pub fn type_text_guarded(_:&Target,_:&str,_:&dyn Fn()->bool)->R<()>{no()} pub fn screen_rect()->R<[f64;4]>{no()}
    pub struct Highlight; impl Highlight {pub fn new()->Self{Self} pub fn show(&mut self,t:Option<&Target>)->R<()>{if t.is_some(){no()}else{Ok(())}}}
}
pub use backend::*;

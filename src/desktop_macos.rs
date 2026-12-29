// SPDX-License-Identifier: GPL-3.0-only
//! macOS Accessibility client. No AppleScript, synthesized input, pasteboard or CGEvent tap.
use std::{ffi::{c_char,c_void},fmt,marker::PhantomData,ptr,rc::Rc,sync::Arc};
type R<T> = Result<T,String>;
type P = *const c_void;
type Id = *mut c_void;
const UTF8:u32=0x08000100;
const NO_VALUE:i32=-25212;
const UNSUPPORTED:i32=-25205;

#[repr(C)] #[derive(Clone,Copy,Default)] struct Point{x:f64,y:f64}
#[repr(C)] #[derive(Clone,Copy,Default)] struct Size{w:f64,h:f64}
#[repr(C)] #[derive(Clone,Copy,Default)] struct Rect{origin:Point,size:Size}

#[link(name="ApplicationServices",kind="framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted()->u8;
    fn AXUIElementCreateSystemWide()->P;
    fn AXUIElementGetPid(e:P,p:*mut i32)->i32;
    fn AXUIElementGetTypeID()->usize;
    fn AXUIElementSetMessagingTimeout(e:P,seconds:f32)->i32;
    fn AXUIElementCopyElementAtPosition(e:P,x:f32,y:f32,result:*mut P)->i32;
    fn AXUIElementCopyAttributeValue(e:P,name:P,result:*mut P)->i32;
    fn AXUIElementSetAttributeValue(e:P,name:P,v:P)->i32;
    fn AXUIElementIsAttributeSettable(e:P,name:P,result:*mut u8)->i32;
    fn AXUIElementCopyActionNames(e:P,result:*mut P)->i32;
    fn AXUIElementPerformAction(e:P,name:P)->i32;
    fn AXValueGetTypeID()->usize;
    fn AXValueGetValue(v:P,ty:u32,result:*mut c_void)->u8;
}
#[link(name="CoreFoundation",kind="framework")]
unsafe extern "C" {
    fn CFRelease(v:P);
    fn CFEqual(a:P,b:P)->u8;
    fn CFGetTypeID(v:P)->usize;
    fn CFStringGetTypeID()->usize;
    fn CFStringCreateWithBytes(a:P,p:*const u8,n:isize,encoding:u32,external:u8)->P;
    fn CFStringGetCString(s:P,buf:*mut c_char,size:isize,encoding:u32)->u8;
    fn CFStringGetLength(s:P)->isize;
    fn CFDictionaryGetValue(d:P,key:P)->P;
    fn CFArrayGetTypeID()->usize;
    fn CFArrayGetCount(a:P)->isize;
    fn CFArrayGetValueAtIndex(a:P,i:isize)->P;
    static kCFBooleanTrue:P;
    static kCFBooleanFalse:P;
}
#[link(name="CoreGraphics",kind="framework")]
unsafe extern "C" {
    fn CGMainDisplayID()->u32;
    fn CGDisplayBounds(d:u32)->Rect;
    fn CGSessionCopyCurrentDictionary()->P;
}
struct Owned(P);
impl Owned {
    fn new(p:P)->R<Self>{if p.is_null(){Err("Accessibility information is unavailable".into())}else{Ok(Self(p))}}
    fn key(s:&str)->R<Self>{Self::new(unsafe{CFStringCreateWithBytes(ptr::null(),s.as_ptr(),s.len() as isize,UTF8,0)})}
}
impl Drop for Owned{fn drop(&mut self){unsafe{CFRelease(self.0)}}}
fn ok(code:i32,op:&str)->R<()> {if code==0{Ok(())}else{Err(format!("{op} unavailable (AX {code})"))}}
fn str_ref(p:P)->Option<String>{unsafe{
    if p.is_null() || CFGetTypeID(p)!=CFStringGetTypeID(){return None}
    let n=CFStringGetLength(p); if !(0..=1024).contains(&n){return None}
    let mut buf=vec![0u8;4*n as usize+1];
    if CFStringGetCString(p,buf.as_mut_ptr().cast(),buf.len() as isize,UTF8)==0{return None}
    let end=buf.iter().position(|&b|b==0)?; String::from_utf8(buf[..end].to_vec()).ok()
}}
fn attr(e:P,key:&str)->R<Option<Owned>>{
    let name=Owned::key(key)?; let mut out=ptr::null();
    let code=unsafe{AXUIElementCopyAttributeValue(e,name.0,&mut out)};
    if code==UNSUPPORTED || code==NO_VALUE{return Ok(None)}
    ok(code,key)?; Ok(Some(Owned::new(out)?))
}
fn required(e:P,key:&str)->R<Owned>{attr(e,key)?.ok_or_else(||format!("Missing {key}"))}
fn ax(e:Owned)->R<Owned>{if unsafe{CFGetTypeID(e.0)==AXUIElementGetTypeID()}{Ok(e)}else{Err("Unexpected AX object type".into())}}
fn text_attr(e:P,k:&str)->R<Option<String>>{Ok(attr(e,k)?.and_then(|v|str_ref(v.0)))}
fn equal(a:P,b:P)->bool{!a.is_null()&&!b.is_null()&&unsafe{CFEqual(a,b)!=0}}
fn bool_attr(e:P,k:&str)->R<Option<bool>>{
    match attr(e,k)? {None=>Ok(None),Some(v) if equal(v.0,unsafe{kCFBooleanTrue})=>Ok(Some(true)),
        Some(v) if equal(v.0,unsafe{kCFBooleanFalse})=>Ok(Some(false)),Some(_)=>Err("Unexpected AX boolean".into())}
}
fn actions(e:P)->R<Vec<String>> {
    let mut a=ptr::null();ok(unsafe{AXUIElementCopyActionNames(e,&mut a)},"Action list")?;
    let a=Owned::new(a)?; unsafe {
        if CFGetTypeID(a.0)!=CFArrayGetTypeID(){return Err("Unexpected action list".into())}
        let n=CFArrayGetCount(a.0); if !(0..=128).contains(&n){return Err("Unexpected action count".into())}
        Ok((0..n).filter_map(|i|str_ref(CFArrayGetValueAtIndex(a.0,i))).collect())
    }
}
fn can_set(e:P,k:&str)->R<bool>{let k=Owned::key(k)?;let mut b=0;
    let code=unsafe{AXUIElementIsAttributeSettable(e,k.0,&mut b)}; if code==UNSUPPORTED{return Ok(false)}
    ok(code,"Attribute permission")?;Ok(b!=0)}
fn set(e:P,k:&str,v:P,live:&dyn Fn()->bool)->R<()>{let k=Owned::key(k)?;super::authorize(live)?;ok(unsafe{AXUIElementSetAttributeValue(e,k.0,v)},"Set attribute")}
fn perform(e:P,k:&str,live:&dyn Fn()->bool)->R<()>{let k=Owned::key(k)?;super::authorize(live)?;ok(unsafe{AXUIElementPerformAction(e,k.0)},"Action")}
fn secure(e:P)->R<bool>{
    Ok(matches!(text_attr(e,"AXSubrole")?.as_deref(),Some("AXSecureTextField"))
        ||bool_attr(e,"AXProtectedContent")?==Some(true))
}
fn pid(e:P)->R<i32>{let mut p=0;ok(unsafe{AXUIElementGetPid(e,&mut p)},"Process identity")?;Ok(p)}
fn permitted_session()->R<()>{
    if unsafe{AXIsProcessTrusted()}==0{return Err("Allow Oculus in System Settings > Privacy & Security > Accessibility".into())}
    let d=Owned::new(unsafe{CGSessionCopyCurrentDictionary()})?;
    for (k,want) in [("kCGSSessionOnConsoleKey",true),("kCGSessionLoginDoneKey",true),("CGSSessionScreenIsLocked",false)]{
        let key=Owned::key(k)?;let p=unsafe{CFDictionaryGetValue(d.0,key.0)};
        if want && !equal(p,unsafe{kCFBooleanTrue}) || !want && !p.is_null() && !equal(p,unsafe{kCFBooleanFalse}) {
            return Err("An unlocked console session is required".into());
        }
    }
    Ok(())
}
fn context()->R<(Owned,Owned,Owned,i32)> {
    permitted_session()?;
    let sys=Owned::new(unsafe{AXUIElementCreateSystemWide()})?;
    ok(unsafe{AXUIElementSetMessagingTimeout(sys.0,0.35)},"Provider timeout")?;
    let app=ax(required(sys.0,"AXFocusedApplication")?)?;let p=pid(app.0)?;
    if p<=0 || p as u32==std::process::id(){return Err("Focus an external application".into())}
    let win=ax(required(app.0,"AXFocusedWindow")?)?;
    Ok((sys,app,win,p))
}
pub fn screen_rect()->R<[f64;4]> {let r=unsafe{CGDisplayBounds(CGMainDisplayID())};
    let out=[r.origin.x,r.origin.y,r.origin.x+r.size.w,r.origin.y+r.size.h];
    if !out.iter().all(|v|v.is_finite()) || r.size.w<=0. || r.size.h<=0. {Err("No primary screen".into())}else{Ok(out)}
}
fn bbox(e:P)->R<[f64;4]> {
    let pos=required(e,"AXPosition")?;let size=required(e,"AXSize")?;
    let (mut p,mut s)=(Point::default(),Size::default());
    if unsafe{CFGetTypeID(pos.0)!=AXValueGetTypeID()||CFGetTypeID(size.0)!=AXValueGetTypeID()||
        AXValueGetValue(pos.0,1,(&mut p as *mut Point).cast())==0||AXValueGetValue(size.0,2,(&mut s as *mut Size).cast())==0}
        {return Err("Cannot read target bounds".into())}
    let r=[p.x,p.y,p.x+s.w,p.y+s.h];
    if r.iter().any(|n|!n.is_finite()) || s.w<=0. || s.h<=0. {return Err("Invalid target bounds".into())}
    Ok(r)
}
// These immutable CF AX references are retained solely as equality tokens. Methods dispatch
// to newly resolved elements; no UI object, mutable attribute or AppKit view is shared.
struct Identity(Owned);
unsafe impl Send for Identity {}
unsafe impl Sync for Identity {}
#[derive(Clone)] pub struct Target {pub label:String,pub rect:[f64;4],element:Arc<Identity>,window:Arc<Identity>,pid:i32,role:String,point:[f64;2]}
impl fmt::Debug for Target{fn fmt(&self,f:&mut fmt::Formatter<'_>)->fmt::Result{
    f.debug_struct("Target").field("role",&self.role).field("rect",&self.rect).finish_non_exhaustive()
}}
impl Target {pub fn same_identity(&self,b:&Self)->bool{self.pid==b.pid && self.role==b.role &&
    equal(self.element.0.0,b.element.0.0) && equal(self.window.0.0,b.window.0.0)}}
fn within(r:[f64;4],x:f64,y:f64)->bool{x>=r[0]&&y>=r[1]&&x<r[2]&&y<r[3]}
fn eligible(role:&str)->bool{matches!(role,"AXButton"|"AXCheckBox"|"AXRadioButton"|"AXLink"|"AXPopUpButton"|
    "AXMenuButton"|"AXTabButton"|"AXDisclosureTriangle"|"AXTextField"|"AXTextArea"|"AXComboBox"|"AXScrollArea"|"AXScrollBar")}
fn hit(x:f64,y:f64)->R<Option<Target>>{
    if !within(screen_rect()?,x,y){return Ok(None)}
    let (sys,_,win,p)=context()?;
    let mut raw=ptr::null();ok(unsafe{AXUIElementCopyElementAtPosition(sys.0,x as f32,y as f32,&mut raw)},"Hit test")?;
    let mut e=ax(Owned::new(raw)?)?;
    for _ in 0..7{
        if pid(e.0)?!=p || secure(e.0)? || bool_attr(e.0,"AXEnabled")?==Some(false){return Ok(None)}
        let role=text_attr(e.0,"AXRole")?.ok_or("Missing control role")?;
        if eligible(&role){
            let parent_win=ax(required(e.0,"AXWindow")?)?; if !equal(parent_win.0,win.0){return Ok(None)}
            let rect=bbox(e.0)?;if !within(rect,x,y){return Ok(None)}
            let name=text_attr(e.0,"AXTitle")?.unwrap_or_default();
            let label=if name.trim().is_empty(){role.trim_start_matches("AX").to_owned()}
                else{name.chars().filter(|c|!c.is_control()).take(96).collect()};
            return Ok(Some(Target{label,rect,element:Arc::new(Identity(e)),window:Arc::new(Identity(win)),pid:p,role,point:[x,y]}))
        }
        if matches!(role.as_str(),"AXWindow"|"AXApplication"){break}
        match attr(e.0,"AXParent")?{Some(v)=>e=ax(v)?,None=>break}
    }
    Ok(None)
}
pub fn target_at(x:f64,y:f64)->R<Option<Target>>{hit(x,y)}
// Voice-only: bind to the exact focused control; never substitute the center's neighbor.
pub fn focused_target()->R<Option<Target>> {
    let (_,app,win,p)=context()?;
    let Some(value)=attr(app.0,"AXFocusedUIElement")? else{return Ok(None)};
    let e=ax(value)?;
    if pid(e.0)?!=p || secure(e.0)? {return Ok(None)}
    let r=bbox(e.0)?; let Some(t)=hit((r[0]+r[2])*0.5,(r[1]+r[3])*0.5)? else{return Ok(None)};
    if !equal(t.element.0.0,e.0)||!equal(t.window.0.0,win.0){return Ok(None)}
    let (_,a,w,q)=context()?;
    if p!=q || !equal(win.0,w.0)||!equal(ax(required(a.0,"AXFocusedUIElement")?)?.0,e.0){return Ok(None)}
    Ok(Some(t))
}
fn fresh(t:&Target)->R<Target>{
    let now=hit(t.point[0],t.point[1])?.ok_or("The preview no longer identifies a control")?;
    if !t.same_identity(&now) || t.rect!=now.rect {return Err("Focus, position or target changed".into())}
    Ok(now)
}
fn front(t:&Target)->R<()>{
    let (_,_,w,p)=context()?; if p!=t.pid || !equal(w.0,t.window.0.0){Err("Focused window changed".into())}else{Ok(())}
}
pub fn activate_guarded(t:&Target,live:&dyn Fn()->bool)->R<()>{
    let now=fresh(t)?;let e=now.element.0.0;
    if !actions(e)?.iter().any(|s|s=="AXPress"){return Err("Control does not provide AXPress".into())}
    front(t)?;perform(e,"AXPress",live)
}
pub fn focus_target_guarded(t:&Target,live:&dyn Fn()->bool)->R<()>{
    let now=fresh(t)?;let e=now.element.0.0;
    if !can_set(e,"AXFocused")?{return Err("Control cannot take explicit keyboard focus".into())}
    front(t)?;set(e,"AXFocused",unsafe{kCFBooleanTrue},live)
}
pub fn scroll_guarded(t:&Target,delta:i32,live:&dyn Fn()->bool)->R<()>{
    if delta==0{return Err("Empty scroll intent".into())}
    let now=fresh(t)?;let mut parent:Option<Owned>=None;
    let direction=if delta>0{"AXScrollUpByPage"}else{"AXScrollDownByPage"};
    for _ in 0..8 {
        let e=parent.as_ref().map(|v|v.0).unwrap_or(now.element.0.0);
        if pid(e)?!=t.pid || secure(e)? {break}
        let role=text_attr(e,"AXRole")?.unwrap_or_default();
        if matches!(role.as_str(),"AXWindow"|"AXApplication"){break}
        if actions(e)?.iter().any(|a|a==direction){fresh(t)?;front(t)?;return perform(e,direction,live)}
        if role=="AXScrollArea" {
            if let Some(bar)=attr(e,"AXVerticalScrollBar")?{
                let bar=ax(bar)?; let win=ax(required(bar.0,"AXWindow")?)?;
                let step=if delta>0{"AXDecrement"}else{"AXIncrement"};
                if pid(bar.0)?==t.pid && equal(win.0,t.window.0.0) && actions(bar.0)?.iter().any(|a|a==step){
                    fresh(t)?;front(t)?;return perform(bar.0,step,live)
                }
            }
        }
        parent=match attr(e,"AXParent")?{Some(p)=>Some(ax(p)?),None=>break};
    }
    Err("No vertical accessibility scroll action".into())
}
pub fn type_text_guarded(t:&Target,text:&str,live:&dyn Fn()->bool)->R<()>{
    if !matches!(t.role.as_str(),"AXTextField"|"AXTextArea") || text.is_empty() || text.len()>4096 || text.chars().any(char::is_control){
        return Err("Dictation requires plain text and a normal edit field".into())
    }
    let now=fresh(t)?;let e=now.element.0.0;
    if !can_set(e,"AXSelectedText")?{return Err("This field cannot insert selected text through Accessibility".into())}
    let content=Owned::key(text)?;let (_,app,w,p)=context()?;
    if p!=t.pid || !equal(w.0,t.window.0.0) || !equal(ax(required(app.0,"AXFocusedUIElement")?)?.0,e)
        || secure(e)? {return Err("The selected edit field does not have safe keyboard focus".into())}
    set(e,"AXSelectedText",content.0,live)
}

#[link(name="AppKit",kind="framework")] unsafe extern "C" {}
#[link(name="objc")] unsafe extern "C" {
    fn objc_getClass(name:*const c_char)->Id;
    fn sel_registerName(name:*const c_char)->Id;
    fn objc_msgSend();
}
unsafe extern "C"{fn pthread_main_np()->i32;}
fn class(s:&'static [u8])->Id{unsafe{objc_getClass(s.as_ptr().cast())}}
fn sel(s:&'static [u8])->Id{unsafe{sel_registerName(s.as_ptr().cast())}}
// Every call uses the exact selector ABI at the site. Never send struct-return messages.
macro_rules! msg {($ret:ty; $o:expr,$s:expr $(,$v:expr=>$ty:ty)*)=>{{
    let f:unsafe extern "C" fn(Id,Id $(,$ty)*)->$ret=std::mem::transmute(objc_msgSend as *const ());
    f($o,sel($s) $(,$v)*)
}}}
/// Nonactivating, mouse-transparent NSPanel strips. Must be constructed/used on the main AppKit thread.
pub struct Highlight{panels:Vec<Id>,rect:Option<[f64;4]>,_thread:PhantomData<Rc<()>>}
impl Highlight{
    pub fn new()->Self{Self{panels:Vec::new(),rect:None,_thread:PhantomData}}
    fn hide(&mut self){for &p in &self.panels{unsafe{msg!(() ;p,b"orderOut:\0",ptr::null_mut()=>Id)}}self.rect=None}
    pub fn show(&mut self,t:Option<&Target>)->R<()>{
        if unsafe{pthread_main_np()}==0{return Err("Draw highlights on the AppKit main thread".into())}
        let Some(t)=t else{self.hide();return Ok(())};
        // Hover detection runs on the worker. Never call a remote AX provider from AppKit.
        self.draw(t.rect)
    }
    /// Center of an explicit calibration cue, in global top-left display points.
    pub fn calibration_marker(&mut self,point:[f64;2])->R<()>{
        if unsafe{pthread_main_np()}==0{return Err("Draw calibration on the AppKit main thread".into())}
        let [x,y]=point; let display=screen_rect()?;
        if !within(display,x,y){self.hide();return Err("Calibration marker outside primary screen".into())}
        self.draw([x-4.,y-4.,x+4.,y+4.])
    }
    fn draw(&mut self,rectangle:[f64;4])->R<()>{
        if self.rect==Some(rectangle){return Ok(())}
        let primary=screen_rect()?;let [left,top,right,bottom]=rectangle;
        unsafe{
            while self.panels.len()<8 {
                let allocated=msg!(Id;class(b"NSPanel\0"),b"alloc\0");
                let p=msg!(Id;allocated,b"initWithContentRect:styleMask:backing:defer:\0",
                    Rect{origin:Point::default(),size:Size{w:1.,h:1.}}=>Rect,128usize=>usize,2usize=>usize,0i8=>i8);
                if p.is_null(){self.hide();return Err("Could not allocate a preview outline".into())}
                self.panels.push(p);
                msg!(() ;p,b"setReleasedWhenClosed:\0",0i8=>i8);
                msg!(() ;p,b"setIgnoresMouseEvents:\0",1i8=>i8);
                if msg!(i8;p,b"respondsToSelector:\0",sel(b"setAccessibilityElement:\0")=>Id)!=0 {msg!(() ;p,b"setAccessibilityElement:\0",0i8=>i8);}
                msg!(() ;p,b"setHasShadow:\0",0i8=>i8);
                msg!(() ;p,b"setHidesOnDeactivate:\0",0i8=>i8);
                msg!(() ;p,b"setLevel:\0",3isize=>isize);
                let color=if self.panels.len()<=4{msg!(Id;class(b"NSColor\0"),b"blackColor\0")}else{msg!(Id;class(b"NSColor\0"),b"whiteColor\0")};
                msg!(() ;p,b"setBackgroundColor:\0",color=>Id);
            }
            for (layer,(gap,thick)) in [(1.,3.),(2.,1.)].into_iter().enumerate() {
                let [x,y,ex,ey]=[left-gap-thick,top-gap-thick,right+gap+thick,bottom+gap+thick];
                for (i,(a,b,w,h)) in [(x,y,ex-x,thick),(x,ey-thick,ex-x,thick),(x,y+thick,thick,ey-y-2.*thick),
                    (ex-thick,y+thick,thick,ey-y-2.*thick)].into_iter().enumerate(){
                    // AppKit uses bottom-left; AX uses top-left on this same primary display.
                    let r=Rect{origin:Point{x:a,y:primary[3]-b-h},size:Size{w:w.max(1.),h:h.max(1.)}};
                    let p=self.panels[layer*4+i];msg!(() ;p,b"setFrame:display:\0",r=>Rect,1i8=>i8);
                    msg!(() ;p,b"orderFrontRegardless\0");
                }
            }
        }
        self.rect=Some(rectangle);Ok(())
    }
}
impl Drop for Highlight{fn drop(&mut self){if unsafe{pthread_main_np()}!=0 {for p in self.panels.drain(..){
    unsafe{msg!(() ;p,b"orderOut:\0",ptr::null_mut()=>Id);msg!(() ;p,b"close\0");msg!(() ;p,b"release\0");}
}}}}

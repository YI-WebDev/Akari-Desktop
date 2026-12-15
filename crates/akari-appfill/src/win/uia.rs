//! UI Automation on a dedicated thread (docs/APP-FILL.md §3).
//!
//! Microsoft's threading rules for clients ask for a thread that owns no
//! window and sits in the COM multithreaded apartment; calling from a UI
//! thread can stall or deadlock. So one worker thread makes every call, and
//! the elements (COM references) never leave it: callers get facts and
//! runtime ids only.
//!
//! Every request has a budget. When the target does not answer in time the
//! caller gets `Timeout` at once, that worker is written off, and the next
//! request starts a fresh one; the stuck worker ends by itself when its call
//! returns. No event handlers are registered and focus is never watched.

use super::to_window_id;
use crate::field::{cheap_candidate, EditFacts, EditScan, MAX_EDITS};
use crate::ports::{ReadBack, Uia, UiaError};
use crate::secret::{wipe_wide, Secret};
use crate::snapshot::{ControlKind, ElementProbe, FocusRecord, Rect, RuntimeId, WindowId};
use crate::web::{AncestryProbe, DocScheme, DocumentProbe, MAX_ANCESTOR_DEPTH, MAX_URL_CHARS};
use core::ffi::c_void;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::core::{Error, BSTR, HRESULT};
use windows::Win32::Foundation::{E_POINTER, HWND, LPARAM, WPARAM};
use windows::Win32::System::Com::{
    CoCreateInstance, CoIncrementMTAUsage, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};
use windows::Win32::System::Ole::{
    SafeArrayAccessData, SafeArrayDestroy, SafeArrayGetLBound, SafeArrayGetUBound, SafeArrayUnaccessData,
};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Accessibility::{
    CUIAutomation8, IUIAutomation2, IUIAutomationElement, IUIAutomationValuePattern, TreeScope_Descendants,
    UIA_AutomationIdPropertyId, UIA_BoundingRectanglePropertyId, UIA_ControlTypePropertyId, UIA_DocumentControlTypeId,
    UIA_EditControlTypeId, UIA_IsEnabledPropertyId, UIA_IsOffscreenPropertyId, UIA_IsPasswordPropertyId,
    UIA_IsValuePatternAvailablePropertyId, UIA_ProcessIdPropertyId, UIA_ValuePatternId, UIA_E_ELEMENTNOTAVAILABLE,
    UIA_E_ELEMENTNOTENABLED, UIA_E_TIMEOUT,
};
use windows::Win32::UI::WindowsAndMessaging::{GetAncestor, SendMessageTimeoutW, GA_ROOT, SMTO_ABORTIFHUNG, WM_NULL};

/// §3.3: wait this long for an element, and this long for its properties.
/// The defaults (2 s and 20 s) are far too long for an interactive action.
const CONNECTION_TIMEOUT_MS: u32 = 1000;
const TRANSACTION_TIMEOUT_MS: u32 = 3000;

/// `GetFocusedElement` can hit an element that is just going away; the
/// documentation asks to try again (§3.3).
const FOCUS_RETRIES: u32 = 2;
const FOCUS_RETRY_WAIT: Duration = Duration::from_millis(50);

/// How long the target window gets to answer the "are you there" message
/// that precedes every `SetValue`.
const ALIVE_TIMEOUT_MS: u32 = 250;

/// Only for closing an idle session. A hung provider must never block exit.
const SHUTDOWN_LIMIT: Duration = Duration::from_secs(1);

enum Request {
    Focused { window: isize, focus_override: Option<FocusOverride> },
    Edits { window: isize, focused: FocusRecord },
    SetValue { window: isize, target: RuntimeId, value: Secret, read_back: bool },
}

enum Reply {
    Focused(ElementProbe),
    Edits(EditScan),
    Set(ReadBack),
}

struct Job {
    request: Request,
    deadline: Instant,
    reply: Sender<Result<Reply, UiaError>>,
}

struct Live {
    jobs: Sender<Job>,
    stopped: Receiver<()>,
    /// Set when a request timed out: the worker must stop and, above all,
    /// must not start a `SetValue` any more.
    abandoned: Arc<AtomicBool>,
}

/// Tests only: what stands in for "the element that has the keyboard focus".
#[derive(Clone)]
#[cfg_attr(not(feature = "test-seams"), allow(dead_code))]
enum FocusOverride {
    /// A control that has a window handle of its own.
    Control(isize),
    /// The first element under the target window with this AutomationId
    /// (frameworks whose controls have no window handles).
    AutomationId(String),
}

pub struct UiaWorker {
    live: Mutex<Option<Live>>,
    #[cfg(feature = "test-seams")]
    focus_override: Mutex<Option<FocusOverride>>,
}

impl UiaWorker {
    /// The thread is started by the first request.
    pub fn new() -> Self {
        UiaWorker {
            live: Mutex::new(None),
            #[cfg(feature = "test-seams")]
            focus_override: Mutex::new(None),
        }
    }

    /// Tests only: treat this control as "the focused element" instead of
    /// asking the system, so a test never depends on (or disturbs) the real
    /// keyboard focus. Everything after that is the production path.
    #[cfg(feature = "test-seams")]
    pub fn set_focus_override(&self, control: Option<WindowId>) {
        *self.focus_override.lock().unwrap() = control.map(|w| FocusOverride::Control(w.0));
    }

    /// Tests only: like [`UiaWorker::set_focus_override`], for controls
    /// without a window handle (WPF): the element is looked up by its
    /// AutomationId under the target window.
    #[cfg(feature = "test-seams")]
    pub fn set_focus_override_by_automation_id(&self, automation_id: &str) {
        *self.focus_override.lock().unwrap() = Some(FocusOverride::AutomationId(automation_id.to_string()));
    }

    fn focus_override(&self) -> Option<FocusOverride> {
        #[cfg(feature = "test-seams")]
        {
            self.focus_override.lock().unwrap().clone()
        }
        #[cfg(not(feature = "test-seams"))]
        {
            None
        }
    }

    fn call(&self, request: Request, budget: Duration) -> Result<Reply, UiaError> {
        let (reply, answer) = mpsc::channel();
        let job = Job { request, deadline: Instant::now() + budget, reply };
        let abandoned = {
            let mut live = self.live.lock().unwrap_or_else(|e| e.into_inner());
            let worker = live.get_or_insert_with(spawn_worker);
            let abandoned = worker.abandoned.clone();
            if let Err(mpsc::SendError(job)) = worker.jobs.send(job) {
                // The worker died (it could not initialise COM, for example).
                let worker = live.insert(spawn_worker());
                worker.jobs.send(job).map_err(|_| UiaError::Failed(0))?;
                worker.abandoned.clone()
            } else {
                abandoned
            }
        };
        match answer.recv_timeout(budget) {
            Ok(result) => result,
            Err(_) => {
                abandoned.store(true, Ordering::SeqCst);
                let mut live = self.live.lock().unwrap_or_else(|e| e.into_inner());
                // Only forget the worker that timed out, not a newer one.
                if live.as_ref().is_some_and(|w| Arc::ptr_eq(&w.abandoned, &abandoned)) {
                    *live = None;
                }
                Err(UiaError::Timeout)
            }
        }
    }
}

impl Default for UiaWorker {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for UiaWorker {
    fn drop(&mut self) {
        // At the last owner's exit, let the idle worker release its elements
        // and leave COM before process teardown. Timed-out workers have
        // already been detached in call(); never wait on the request path.
        if let Some(worker) = self.live.get_mut().unwrap_or_else(|e| e.into_inner()).take() {
            drop(worker.jobs);
            if worker.stopped.recv_timeout(SHUTDOWN_LIMIT).is_err() {
                // As on a request timeout, leave a stalled worker to exit
                // on its own and forbid any further work.
                worker.abandoned.store(true, Ordering::SeqCst);
            }
        }
    }
}

impl Uia for UiaWorker {
    fn focused(&self, window: WindowId, budget: Duration) -> Result<ElementProbe, UiaError> {
        match self.call(Request::Focused { window: window.0, focus_override: self.focus_override() }, budget)? {
            Reply::Focused(probe) => Ok(probe),
            _ => Err(UiaError::Failed(0)),
        }
    }

    fn edits(&self, window: WindowId, focused: &FocusRecord, budget: Duration) -> Result<EditScan, UiaError> {
        match self.call(Request::Edits { window: window.0, focused: focused.clone() }, budget)? {
            Reply::Edits(scan) => Ok(scan),
            _ => Err(UiaError::Failed(0)),
        }
    }

    fn set_value(
        &self,
        window: WindowId,
        target: &RuntimeId,
        value: &Secret,
        read_back: bool,
        budget: Duration,
    ) -> Result<ReadBack, UiaError> {
        // The worker gets its own copy; it is wiped there when the job ends.
        let value = Secret::new(value.expose().to_string());
        match self.call(Request::SetValue { window: window.0, target: target.clone(), value, read_back }, budget)? {
            Reply::Set(read) => Ok(read),
            _ => Err(UiaError::Failed(0)),
        }
    }
}

fn spawn_worker() -> Live {
    let (jobs, inbox) = mpsc::channel::<Job>();
    let (done, stopped) = mpsc::channel();
    let abandoned = Arc::new(AtomicBool::new(false));
    let flag = abandoned.clone();
    std::thread::Builder::new()
        .name("akari-uia".into())
        .spawn(move || {
            worker_main(inbox, flag);
            // No receiver remains if the caller abandoned this worker.
            let _ = done.send(());
        })
        .expect("could not start the UI Automation thread");
    Live { jobs, stopped, abandoned }
}

fn worker_main(inbox: Receiver<Job>, abandoned: Arc<AtomicBool>) {
    // SAFETY: this thread owns no window and is used for nothing else; COM is
    // left again after every COM reference created here has been dropped.
    unsafe {
        let init = CoInitializeEx(None, COINIT_MULTITHREADED);
        if init.is_err() {
            reject_first(inbox, init);
            return;
        }
        match Session::new(abandoned.clone()) {
            Ok(mut session) => {
                while let Ok(job) = inbox.recv() {
                    if abandoned.load(Ordering::SeqCst) {
                        break;
                    }
                    let result = session.handle(job.request, job.deadline);
                    // The caller may have stopped waiting; that is fine.
                    let _ = job.reply.send(result);
                    if abandoned.load(Ordering::SeqCst) {
                        break;
                    }
                }
                drop(session);
            }
            Err(e) => reject_first(inbox, e.code()),
        }
        CoUninitialize();
    }
}

/// The worker could not start. The request that started it gets the reason;
/// the worker then ends, so the next request tries again with a new one.
fn reject_first(inbox: Receiver<Job>, why: HRESULT) {
    if let Ok(job) = inbox.recv() {
        let _ = job.reply.send(Err(UiaError::Failed(why.0)));
    }
}

fn uia_error(e: Error) -> UiaError {
    match e.code().0 as u32 {
        UIA_E_ELEMENTNOTAVAILABLE => UiaError::NotAvailable,
        UIA_E_ELEMENTNOTENABLED => UiaError::NotEnabled,
        UIA_E_TIMEOUT => UiaError::Timeout,
        code => UiaError::Failed(code as i32),
    }
}

/// Overwrites a string that held a value before it is freed: `BSTR` does not
/// clear its memory on drop (§10.1).
fn wipe_bstr(text: &mut BSTR) {
    let len = text.len();
    if len > 0 {
        // SAFETY: a non-empty BSTR owns `len` writable UTF-16 units.
        unsafe { std::ptr::write_bytes(text.as_ptr() as *mut u16, 0, len) };
    }
}

fn runtime_id(element: &IUIAutomationElement) -> Result<RuntimeId, UiaError> {
    // SAFETY: the array returned by GetRuntimeId is a one-dimensional
    // SAFEARRAY of i32 that this function owns and destroys.
    unsafe {
        let array = element.GetRuntimeId().map_err(uia_error)?;
        if array.is_null() {
            return Err(UiaError::NotAvailable);
        }
        let read = || -> windows::core::Result<Vec<i32>> {
            let lower = SafeArrayGetLBound(array, 1)?;
            let upper = SafeArrayGetUBound(array, 1)?;
            let mut data: *mut c_void = std::ptr::null_mut();
            SafeArrayAccessData(array, &mut data)?;
            let len = (upper - lower + 1).max(0) as usize;
            let ids = std::slice::from_raw_parts(data as *const i32, len).to_vec();
            SafeArrayUnaccessData(array)?;
            Ok(ids)
        };
        let ids = read();
        let _ = SafeArrayDestroy(array);
        match ids {
            // Without an id the element could never be recognised again.
            Ok(ids) if !ids.is_empty() => Ok(RuntimeId(ids)),
            Ok(_) => Err(UiaError::NotAvailable),
            Err(e) => Err(uia_error(e)),
        }
    }
}

/// The one UI Automation client object of the process.
struct SharedAutomation(IUIAutomation2);

// SAFETY: the object is created in the multithreaded apartment and is only
// ever used by worker threads that have joined that apartment, where COM
// allows calls from any thread.
unsafe impl Send for SharedAutomation {}

static AUTOMATION: Mutex<Option<SharedAutomation>> = Mutex::new(None);

/// Every worker uses the same client object, created once and kept for the
/// life of the process. A worker that timed out is replaced while it is
/// still winding down; when each had a client object of its own, releasing
/// the old one made calls on the new one fail now and then (seen on a real
/// machine: about 3 % of reads with eight workers starting and ending side by
/// side).
///
/// # Safety
/// Must be called on a thread that has entered the multithreaded apartment.
unsafe fn shared_automation() -> windows::core::Result<IUIAutomation2> {
    let mut shared = AUTOMATION.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(existing) = shared.as_ref() {
        return Ok(existing.0.clone());
    }
    unsafe {
        // Keeps the apartment (and with it the object) alive even while no
        // worker thread exists. Never given back: it is needed until exit.
        let _keep = CoIncrementMTAUsage()?;
        let automation: IUIAutomation2 = CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER)?;
        automation.SetConnectionTimeout(CONNECTION_TIMEOUT_MS)?;
        automation.SetTransactionTimeout(TRANSACTION_TIMEOUT_MS)?;
        *shared = Some(SharedAutomation(automation.clone()));
        Ok(automation)
    }
}

/// Everything that lives on the worker thread.
struct Session {
    automation: IUIAutomation2,
    abandoned: Arc<AtomicBool>,
    /// Elements seen since the last `Focused` request, by runtime id. Only
    /// these can be the target of a `SetValue`.
    seen: HashMap<Vec<i32>, IUIAutomationElement>,
}

impl Session {
    unsafe fn new(abandoned: Arc<AtomicBool>) -> windows::core::Result<Self> {
        unsafe { Ok(Session { automation: shared_automation()?, abandoned, seen: HashMap::new() }) }
    }

    fn out_of_time(&self, deadline: Instant) -> bool {
        Instant::now() >= deadline || self.abandoned.load(Ordering::SeqCst)
    }

    fn handle(&mut self, request: Request, deadline: Instant) -> Result<Reply, UiaError> {
        // SAFETY: all COM calls happen on this (MTA) thread with live
        // references created on it.
        unsafe {
            match request {
                Request::Focused { window, focus_override } => {
                    self.focused(HWND(window as *mut c_void), focus_override, deadline).map(Reply::Focused)
                }
                Request::Edits { window, focused } => {
                    self.edits(HWND(window as *mut c_void), &focused, deadline).map(Reply::Edits)
                }
                Request::SetValue { window, target, value, read_back } => {
                    self.set_value(HWND(window as *mut c_void), &target, &value, read_back, deadline).map(Reply::Set)
                }
            }
        }
    }

    unsafe fn focused_element(&self) -> Result<IUIAutomationElement, UiaError> {
        let mut tries = 0;
        loop {
            match unsafe { self.automation.GetFocusedElement() } {
                Ok(element) => return Ok(element),
                Err(e) => match uia_error(e) {
                    UiaError::NotAvailable if tries < FOCUS_RETRIES => {
                        tries += 1;
                        std::thread::sleep(FOCUS_RETRY_WAIT);
                    }
                    // "Nothing has the focus" is a success with a null element,
                    // which the bindings turn into an error without a code.
                    UiaError::Failed(code) if code == 0 || code == E_POINTER.0 => return Err(UiaError::NotAvailable),
                    other => return Err(other),
                },
            }
        }
    }

    unsafe fn focused(
        &mut self,
        window: HWND,
        focus_override: Option<FocusOverride>,
        deadline: Instant,
    ) -> Result<ElementProbe, UiaError> {
        unsafe {
            self.seen.clear();
            let automation = &self.automation;
            let element = match focus_override {
                None => self.focused_element()?,
                Some(FocusOverride::Control(control)) => {
                    automation.ElementFromHandle(HWND(control as *mut c_void)).map_err(uia_error)?
                }
                Some(FocusOverride::AutomationId(id)) => {
                    let root = automation.ElementFromHandle(window).map_err(uia_error)?;
                    let has_id = automation
                        .CreatePropertyCondition(UIA_AutomationIdPropertyId, &VARIANT::from(id.as_str()))
                        .map_err(uia_error)?;
                    root.FindFirst(TreeScope_Descendants, &has_id).map_err(|_| UiaError::NotAvailable)?
                }
            };
            let id = runtime_id(&element)?;
            let pid = element.CurrentProcessId().map_err(uia_error)? as u32;
            let control = match element.CurrentControlType().map_err(uia_error)? {
                t if t == UIA_EditControlTypeId => ControlKind::Edit,
                t if t == UIA_DocumentControlTypeId => ControlKind::Document,
                _ => ControlKind::Other,
            };
            // A missing pattern comes back as a null pointer, which is an error here.
            let pattern: Option<IUIAutomationValuePattern> = element.GetCurrentPatternAs(UIA_ValuePatternId).ok();
            let is_read_only = pattern.as_ref().and_then(|p| p.CurrentIsReadOnly().ok()).map(|b| b.as_bool());
            let rect = element.CurrentBoundingRectangle().map_err(uia_error)?;
            let (root_hwnd, ancestry) = self.walk_up(&element, window, deadline)?;
            let probe = ElementProbe {
                runtime_id: id.clone(),
                pid,
                control,
                is_password: element.CurrentIsPassword().map_err(uia_error)?.as_bool(),
                is_enabled: element.CurrentIsEnabled().map_err(uia_error)?.as_bool(),
                is_offscreen: element.CurrentIsOffscreen().map_err(uia_error)?.as_bool(),
                has_value_pattern: pattern.is_some(),
                is_read_only,
                automation_id: element.CurrentAutomationId().map_err(uia_error)?.to_string(),
                class_name: element.CurrentClassName().map_err(uia_error)?.to_string(),
                framework_id: element.CurrentFrameworkId().map_err(uia_error)?.to_string(),
                rect: Rect { left: rect.left, top: rect.top, right: rect.right, bottom: rect.bottom },
                root_hwnd,
                ancestry,
            };
            self.seen.insert(id.0, element);
            Ok(probe)
        }
    }

    /// From an element up to the target window (§6.8 steps 1–3 and 7): the
    /// top-level window the element belongs to, and every Document on the
    /// way with its URL already reduced to a scheme.
    unsafe fn walk_up(
        &self,
        element: &IUIAutomationElement,
        window: HWND,
        deadline: Instant,
    ) -> Result<(Option<WindowId>, AncestryProbe), UiaError> {
        unsafe {
            let walker = self.automation.RawViewWalker().map_err(uia_error)?;
            let own = element.CurrentNativeWindowHandle().unwrap_or_default();
            let mut nearest_window = (!own.0.is_null()).then_some(own);
            let mut documents = Vec::new();
            // The window itself has nothing above it to look at.
            let mut reached_window = own == window;
            let mut current = element.clone();
            let mut depth = 0;
            while !reached_window && depth < MAX_ANCESTOR_DEPTH {
                depth += 1;
                if self.out_of_time(deadline) {
                    return Err(UiaError::Timeout);
                }
                // The parent of the desktop is null, which is an error here.
                let Ok(parent) = walker.GetParentElement(&current) else { break };
                let handle = parent.CurrentNativeWindowHandle().unwrap_or_default();
                if nearest_window.is_none() && !handle.0.is_null() {
                    nearest_window = Some(handle);
                }
                if handle == window {
                    reached_window = true;
                } else if parent.CurrentControlType().map_err(uia_error)? == UIA_DocumentControlTypeId {
                    documents
                        .push(DocumentProbe { runtime_id: runtime_id(&parent)?, scheme: document_scheme(&parent) });
                }
                current = parent;
            }
            let root = nearest_window.map(|h| GetAncestor(h, GA_ROOT)).filter(|h| !h.0.is_null()).map(to_window_id);
            Ok((root, AncestryProbe { documents, reached_window }))
        }
    }

    unsafe fn edits(&mut self, window: HWND, focused: &FocusRecord, deadline: Instant) -> Result<EditScan, UiaError> {
        unsafe {
            let automation = &self.automation;
            let root = automation.ElementFromHandle(window).map_err(uia_error)?;
            let is_edit = automation
                .CreatePropertyCondition(UIA_ControlTypePropertyId, &VARIANT::from(UIA_EditControlTypeId.0))
                .map_err(uia_error)?;
            let in_control_view = automation.ControlViewCondition().map_err(uia_error)?;
            let condition = automation.CreateAndCondition(&is_edit, &in_control_view).map_err(uia_error)?;
            // One round trip for all the cheap properties.
            let cache = automation.CreateCacheRequest().map_err(uia_error)?;
            for property in [
                UIA_ProcessIdPropertyId,
                UIA_IsPasswordPropertyId,
                UIA_IsEnabledPropertyId,
                UIA_IsOffscreenPropertyId,
                UIA_IsValuePatternAvailablePropertyId,
                UIA_BoundingRectanglePropertyId,
            ] {
                cache.AddProperty(property).map_err(uia_error)?;
            }
            let found = root.FindAllBuildCache(TreeScope_Descendants, &condition, &cache).map_err(uia_error)?;
            let count = found.Length().map_err(uia_error)?.max(0) as usize;
            if count > MAX_EDITS {
                return Ok(EditScan { edits: Vec::new(), focused_index: None, truncated: true });
            }

            let mut edits = Vec::with_capacity(count);
            let mut focused_index = None;
            for index in 0..count {
                if self.out_of_time(deadline) {
                    return Err(UiaError::Timeout);
                }
                let element = found.GetElement(index as i32).map_err(uia_error)?;
                let id = runtime_id(&element)?;
                let rect = element.CachedBoundingRectangle().map_err(uia_error)?;
                let has_value_pattern = element
                    .GetCachedPropertyValue(UIA_IsValuePatternAvailablePropertyId)
                    .ok()
                    .and_then(|v| bool::try_from(&v).ok())
                    .unwrap_or(false);
                let mut facts = EditFacts {
                    runtime_id: id.clone(),
                    pid: element.CachedProcessId().map_err(uia_error)? as u32,
                    is_password: element.CachedIsPassword().map_err(uia_error)?.as_bool(),
                    is_enabled: element.CachedIsEnabled().map_err(uia_error)?.as_bool(),
                    is_offscreen: element.CachedIsOffscreen().map_err(uia_error)?.as_bool(),
                    has_value_pattern,
                    rect: Rect { left: rect.left, top: rect.top, right: rect.right, bottom: rect.bottom },
                    ancestry: None,
                };
                if id == focused.runtime_id {
                    focused_index = Some(index);
                }
                // The walk is the expensive part; only password candidates need it.
                if cheap_candidate(&facts, focused.pid) {
                    facts.ancestry = Some(self.walk_up(&element, window, deadline)?.1);
                }
                self.seen.insert(id.0, element);
                edits.push(facts);
            }
            Ok(EditScan { edits, focused_index, truncated: false })
        }
    }

    unsafe fn set_value(
        &mut self,
        window: HWND,
        target: &RuntimeId,
        value: &Secret,
        read_back: bool,
        deadline: Instant,
    ) -> Result<ReadBack, UiaError> {
        unsafe {
            let element = self.seen.get(&target.0).ok_or(UiaError::UnknownElement)?.clone();

            // A SetValue sent to an app that has stopped answering would sit
            // in its queue and land whenever it wakes up, long after the
            // caller gave up. So first see that the window answers at all.
            // WM_NULL does nothing in the target; it is not input.
            let mut ignored = 0usize;
            let answered = SendMessageTimeoutW(
                window,
                WM_NULL,
                WPARAM(0),
                LPARAM(0),
                SMTO_ABORTIFHUNG,
                ALIVE_TIMEOUT_MS,
                Some(&mut ignored),
            );
            if answered.0 == 0 {
                return Err(UiaError::Timeout);
            }

            // The state right now decides, not what was true a moment ago.
            if !element.CurrentIsEnabled().map_err(uia_error)?.as_bool() {
                return Err(UiaError::NotEnabled);
            }
            let pattern: IUIAutomationValuePattern =
                element.GetCurrentPatternAs(UIA_ValuePatternId).map_err(|_| UiaError::NotEnabled)?;
            if pattern.CurrentIsReadOnly().map_err(uia_error)?.as_bool() {
                return Err(UiaError::NotEnabled);
            }
            let is_password = element.CurrentIsPassword().map_err(uia_error)?.as_bool();

            // Last look at the clock: the checks above wait on the target,
            // and once the caller has given up a value must not arrive later
            // behind its back.
            if self.out_of_time(deadline) {
                return Err(UiaError::Timeout);
            }
            let wide = value.to_wide();
            let mut text = BSTR::from_wide(&wide);
            let set = pattern.SetValue(&text);
            wipe_bstr(&mut text);
            drop(text);
            set.map_err(uia_error)?;

            if !read_back {
                return Ok(ReadBack::NotRequested);
            }
            // A password field's value is never read, whoever asks (§10.5).
            if is_password {
                return Ok(ReadBack::Unreadable);
            }
            match pattern.CurrentValue() {
                Ok(mut now) => {
                    let same = value.eq_wide(&now);
                    wipe_bstr(&mut now);
                    Ok(if same { ReadBack::Match } else { ReadBack::Mismatch })
                }
                Err(_) => Ok(ReadBack::Unreadable),
            }
        }
    }
}

/// §6.8 step 3: the Value of a Document is expected to be its URL. Only the
/// scheme survives this function; the text is wiped.
unsafe fn document_scheme(document: &IUIAutomationElement) -> DocScheme {
    unsafe {
        let Ok(pattern) = document.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId) else {
            return DocScheme::Unreadable;
        };
        let Ok(mut value) = pattern.CurrentValue() else { return DocScheme::Unreadable };
        let mut head: Vec<u16> = value.iter().copied().take(MAX_URL_CHARS).collect();
        wipe_bstr(&mut value);
        let mut text = String::from_utf16_lossy(&head);
        wipe_wide(&mut head);
        let scheme = DocScheme::from_value(&text);
        zeroize::Zeroize::zeroize(&mut text);
        scheme
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dropping_an_idle_worker_waits_for_its_session_to_close() {
        let uia = UiaWorker::new();
        // Only an initialized session can reject an unseen id. This check
        // happens before any window lookup and does not read the focus.
        let result = uia.set_value(
            WindowId(0),
            &RuntimeId(vec![]),
            &Secret::new("dummy".into()),
            false,
            Duration::from_secs(10),
        );
        assert_eq!(result, Err(UiaError::UnknownElement));
        let session = Arc::downgrade(&uia.live.lock().unwrap().as_ref().unwrap().abandoned);
        drop(uia);
        assert!(session.upgrade().is_none(), "the UI Automation thread still owns the session");
    }

    #[test]
    fn a_stalled_provider_cannot_block_shutdown_indefinitely() {
        let uia = UiaWorker::new();
        let (jobs, inbox) = mpsc::channel();
        let (_stalled, stopped) = mpsc::channel();
        let abandoned = Arc::new(AtomicBool::new(false));
        *uia.live.lock().unwrap() = Some(Live { jobs, stopped, abandoned: abandoned.clone() });
        let (ended, completion) = mpsc::channel();
        let thread = std::thread::spawn(move || {
            drop(uia);
            ended.send(()).unwrap();
        });
        completion.recv_timeout(SHUTDOWN_LIMIT + Duration::from_secs(3)).expect("shutdown blocked");
        assert!(abandoned.load(Ordering::SeqCst));
        assert!(matches!(inbox.try_recv(), Err(mpsc::TryRecvError::Disconnected)));
        thread.join().unwrap();
    }
}

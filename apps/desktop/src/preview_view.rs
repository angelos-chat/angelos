//! Native macOS `WKWebView` embedded via `gpui::NativeView` (D2, D3, D4, D5).
//!
//! Safety & lifecycle guarantees:
//! - Composites below GPUI's Metal layer via `gpui::NativeView`, reserving host escape-hatch actions.
//! - Uses `WKWebsiteDataStore::nonPersistentDataStore()`, empty `WKUserContentController`,
//!   `javaScriptCanOpenWindowsAutomatically = false`, and `WKUIDelegate` returning `None`.
//! - Registers `angelos-preview` `WKURLSchemeHandler` ONLY on file-preview views.
//! - Tracks live `WKURLSchemeTask`s strictly on the main thread with an ABA sequence guard;
//!   `teardown()` sets `closed = true` BEFORE cancelling tasks so late post-teardown requests get
//!   a CSP 410 without registering in `LIVE_SCHEME_TASKS` or hitting the gateway.
//! - Applies `preview_file_csp()`, `X-Content-Type-Options: nosniff`, and `Cache-Control: no-store`
//!   on every scheme response; error responses carry generic bodies only (never gateway host paths).
//! - Every `WebViewEvent` carries the owning `PreviewOwner` and `view_id`.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    ptr::NonNull,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use block2::DynBlock;
use dispatch2::DispatchQueue;
use gpui::{App, NativeView, Rgba, Window};
use hermes_core::{
    PREVIEW_SCHEME, PreviewNavigationDecision, PreviewRoot, preview_file_csp,
    preview_navigation_decision,
};
use objc2::{
    AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send,
    rc::Retained,
    runtime::{NSObjectProtocol, ProtocolObject},
};
use objc2_core_foundation::CGRect;
use objc2_foundation::{
    NSData, NSDictionary, NSError, NSHTTPURLResponse, NSNumber, NSObject, NSString, NSURL,
    NSURLRequest,
};
use objc2_web_kit::{
    WKNavigation, WKNavigationAction, WKNavigationActionPolicy, WKNavigationDelegate,
    WKNavigationResponse, WKNavigationResponsePolicy, WKNavigationType, WKUIDelegate,
    WKURLSchemeHandler, WKURLSchemeTask, WKWebView, WKWebViewConfiguration, WKWebsiteDataStore,
    WKWindowFeatures,
};
use tokio::sync::{mpsc::UnboundedSender, oneshot};

use crate::{
    gateway::{PreviewReadError, Request},
    preview_model::{
        LoadBudget, MAX_LOAD_TOTAL_BYTES, PreviewOwner, WebViewEventKind, scheme_content_type,
    },
};

const NS_URL_ERROR_CANCELLED: isize = -999;

static NEXT_VIEW_ID: AtomicU64 = AtomicU64::new(1);
static NEXT_HANDLER_ID: AtomicU64 = AtomicU64::new(1);
static NEXT_TASK_SEQ: AtomicU64 = AtomicU64::new(1);

/// Event pushed from WebKit delegates back into the GPUI preview controller, tagged with full
/// chat/tab/generation ownership and live view instance ID.
#[derive(Clone, Debug)]
pub struct WebViewEvent {
    pub owner: PreviewOwner,
    pub view_id: u64,
    pub kind: WebViewEventKind,
}

/// Native-memory binding for a file tab's `angelos-preview://<token>` scheme handler.
#[derive(Clone)]
pub struct FileSchemeBinding {
    pub owner: PreviewOwner,
    pub token: String,
    pub entry_host_path: String,
    pub root: PreviewRoot,
    pub requests: UnboundedSender<Request>,
    pub events: UnboundedSender<WebViewEvent>,
    pub semaphore: Arc<tokio::sync::Semaphore>,
    pub budget: Arc<LoadBudget>,
}

struct LiveSchemeTask {
    seq: u64,
    task: Retained<ProtocolObject<dyn WKURLSchemeTask>>,
    cancel: Option<oneshot::Sender<()>>,
}

thread_local! {
    /// Live `WKURLSchemeTask`s tracked strictly on the main thread so a stopped task NEVER
    /// receives `didReceiveResponse:` / `didReceiveData:` / `didFinish` / `didFailWithError:`.
    static LIVE_SCHEME_TASKS: RefCell<HashMap<(u64, usize), LiveSchemeTask>> =
        RefCell::new(HashMap::new());
}

fn take_live_task(handler_id: u64, task_ptr: usize, seq: u64) -> Option<LiveSchemeTask> {
    LIVE_SCHEME_TASKS.with(|slot| {
        let mut map = slot.borrow_mut();
        map.get(&(handler_id, task_ptr))
            .is_some_and(|live| live.seq == seq)
            .then(|| map.remove(&(handler_id, task_ptr)))
            .flatten()
    })
}

fn cancel_handler_tasks(handler_id: u64) {
    LIVE_SCHEME_TASKS.with(|slot| {
        let mut tasks = slot.borrow_mut();
        let keys: Vec<_> = tasks.keys().copied().filter(|(id, _)| *id == handler_id).collect();
        for key in keys {
            if let Some(mut live) = tasks.remove(&key)
                && let Some(cancel) = live.cancel.take()
            {
                let _ = cancel.send(());
            }
        }
    });
}

fn fail_task(task: &ProtocolObject<dyn WKURLSchemeTask>, code: isize) {
    let domain = NSString::from_str("AngelosPreview");
    let err = NSError::new(code, &domain);
    unsafe { task.didFailWithError(&err) };
}

fn reply_scheme_http(
    task: &ProtocolObject<dyn WKURLSchemeTask>,
    url: &NSURL,
    status: isize,
    content_type: &str,
    body: &[u8],
    is_head: bool,
) {
    let (k_ct, k_csp, k_nosniff, k_cache, k_len) = (
        NSString::from_str("Content-Type"),
        NSString::from_str("Content-Security-Policy"),
        NSString::from_str("X-Content-Type-Options"),
        NSString::from_str("Cache-Control"),
        NSString::from_str("Content-Length"),
    );
    let (v_ct, v_csp, v_nosniff, v_cache, v_len) = (
        NSString::from_str(content_type),
        NSString::from_str(&preview_file_csp()),
        NSString::from_str("nosniff"),
        NSString::from_str("no-store"),
        NSString::from_str(&body.len().to_string()),
    );
    let headers = NSDictionary::from_slices(
        &[&*k_ct, &*k_csp, &*k_nosniff, &*k_cache, &*k_len],
        &[&*v_ct, &*v_csp, &*v_nosniff, &*v_cache, &*v_len],
    );
    let http_version = NSString::from_str("HTTP/1.1");
    let response = NSHTTPURLResponse::initWithURL_statusCode_HTTPVersion_headerFields(
        NSHTTPURLResponse::alloc(),
        url,
        status,
        Some(&http_version),
        Some(&headers),
    );
    if let Some(response) = response {
        unsafe {
            task.didReceiveResponse(&response);
            if !is_head && !body.is_empty() {
                let data = NSData::with_bytes(body);
                task.didReceiveData(&data);
            }
            task.didFinish();
        }
    } else {
        fail_task(task, status);
    }
}

fn reply_text(
    task: &ProtocolObject<dyn WKURLSchemeTask>,
    url: &NSURL,
    status: isize,
    body: &[u8],
    is_head: bool,
) {
    reply_scheme_http(task, url, status, "text/plain; charset=utf-8", body, is_head);
}

struct SchemeHandlerIvars {
    handler_id: u64,
    view_id: u64,
    closed: Cell<bool>,
    entry_host_path: Rc<RefCell<String>>,
    binding: RefCell<FileSchemeBinding>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "AngelosPreviewSchemeHandler"]
    #[ivars = SchemeHandlerIvars]
    struct SchemeHandler;

    unsafe impl NSObjectProtocol for SchemeHandler {}

    unsafe impl WKURLSchemeHandler for SchemeHandler {
        #[unsafe(method(webView:startURLSchemeTask:))]
        fn start_url_scheme_task(
            &self,
            _web_view: &WKWebView,
            url_scheme_task: &ProtocolObject<dyn WKURLSchemeTask>,
        ) {
            let request = unsafe { url_scheme_task.request() };
            let Some(url) = request.URL() else {
                fail_task(url_scheme_task, if self.ivars().closed.get() { 410 } else { 400 });
                return;
            };
            let method = request.HTTPMethod().map(|m| m.to_string()).unwrap_or_else(|| "GET".into());
            let is_head = method.eq_ignore_ascii_case("HEAD");

            if self.ivars().closed.get() {
                reply_text(url_scheme_task, &url, 410, b"Gone", is_head);
                return;
            }
            if !method.eq_ignore_ascii_case("GET") && !is_head {
                reply_text(url_scheme_task, &url, 405, b"Method Not Allowed", false);
                return;
            }

            let url_str = url.absoluteString().map(|s| s.to_string()).unwrap_or_default();
            let binding = self.ivars().binding.borrow().clone();
            let Some(host_path) = binding.root.resolve_scheme_url(&binding.token, &url_str) else {
                reply_text(url_scheme_task, &url, 403, b"Forbidden", is_head);
                return;
            };

            let is_entry = host_path == *self.ivars().entry_host_path.borrow();
            let (handler_id, view_id) = (self.ivars().handler_id, self.ivars().view_id);
            let task_ptr = url_scheme_task as *const ProtocolObject<dyn WKURLSchemeTask> as usize;
            let task_seq = NEXT_TASK_SEQ.fetch_add(1, Ordering::Relaxed);
            let (cancel_tx, cancel_rx) = oneshot::channel();
            LIVE_SCHEME_TASKS.with(|slot| {
                slot.borrow_mut().insert(
                    (handler_id, task_ptr),
                    LiveSchemeTask {
                        seq: task_seq,
                        task: url_scheme_task.retain(),
                        cancel: Some(cancel_tx),
                    },
                );
            });

            let (budget, events, owner) = (binding.budget.clone(), binding.events.clone(), binding.owner.clone());
            let (host_path_done, url_done) = (host_path.clone(), url_str.clone());
            let send_ok = binding
                .requests
                .send(Request::PreviewRead {
                    gateway: binding.owner.gateway,
                    profile: binding.owner.profile,
                    session: binding.owner.session,
                    root: binding.root.confine_root().to_owned(),
                    path: host_path,
                    semaphore: binding.semaphore,
                    cancel: cancel_rx,
                    done: Box::new(move |result| {
                        DispatchQueue::main().exec_async(move || {
                            let Some(live) = take_live_task(handler_id, task_ptr, task_seq) else {
                                // `stopURLSchemeTask:` or teardown already ran — NEVER touch task.
                                return;
                            };
                            let req_url = unsafe { live.task.request() }
                                .URL()
                                .or_else(|| NSURL::URLWithString(&NSString::from_str(&url_done)));
                            let Some(req_url) = req_url else {
                                fail_task(&live.task, 500);
                                return;
                            };
                            let emit_err = |message: String| {
                                let _ = events.send(WebViewEvent {
                                    owner: owner.clone(),
                                    view_id,
                                    kind: WebViewEventKind::SchemeError { is_entry, message },
                                });
                            };
                            match result {
                                Ok(file) => {
                                    if !budget.try_charge(file.data.len() as u64) {
                                        reply_text(&live.task, &req_url, 413, b"Payload Too Large", is_head);
                                        emit_err("Preview load exceeded the 32 MB total asset limit.".into());
                                        return;
                                    }
                                    let ct = scheme_content_type(&host_path_done, &file.mime_type);
                                    reply_scheme_http(&live.task, &req_url, 200, &ct, &file.data, is_head);
                                }
                                Err(err) => {
                                    // Never expose gateway host paths in HTTP bodies sent to page JS.
                                    reply_text(&live.task, &req_url, err.status_code(), err.http_body(), is_head);
                                    if is_entry
                                        || matches!(err, PreviewReadError::TooLarge(_) | PreviewReadError::Unavailable(_))
                                    {
                                        emit_err(err.message().to_owned());
                                    }
                                }
                            }
                        });
                    }),
                })
                .is_ok();

            if !send_ok && let Some(live) = take_live_task(handler_id, task_ptr, task_seq) {
                reply_text(&live.task, &url, 503, b"Service Unavailable", is_head);
                let _ = binding.events.send(WebViewEvent {
                    owner: self.ivars().binding.borrow().owner.clone(),
                    view_id,
                    kind: WebViewEventKind::SchemeError {
                        is_entry,
                        message: "The gateway worker stopped.".into(),
                    },
                });
            }
        }

        #[unsafe(method(webView:stopURLSchemeTask:))]
        fn stop_url_scheme_task(
            &self,
            _web_view: &WKWebView,
            url_scheme_task: &ProtocolObject<dyn WKURLSchemeTask>,
        ) {
            let handler_id = self.ivars().handler_id;
            let task_ptr = url_scheme_task as *const ProtocolObject<dyn WKURLSchemeTask> as usize;
            LIVE_SCHEME_TASKS.with(|slot| {
                if let Some(mut live) = slot.borrow_mut().remove(&(handler_id, task_ptr))
                    && let Some(cancel) = live.cancel.take()
                {
                    let _ = cancel.send(());
                }
            });
        }
    }
);

impl SchemeHandler {
    fn new(
        view_id: u64,
        binding: FileSchemeBinding,
        entry_host_path: Rc<RefCell<String>>,
        mtm: MainThreadMarker,
    ) -> Retained<Self> {
        let handler_id = NEXT_HANDLER_ID.fetch_add(1, Ordering::Relaxed);
        let this = Self::alloc(mtm).set_ivars(SchemeHandlerIvars {
            handler_id,
            view_id,
            closed: Cell::new(false),
            entry_host_path,
            binding: RefCell::new(binding),
        });
        unsafe { msg_send![super(this), init] }
    }

    fn reset_for_reload(&self, new_generation: u64, url: &str) {
        cancel_handler_tasks(self.ivars().handler_id);
        let mut binding = self.ivars().binding.borrow_mut();
        binding.owner.generation = new_generation;
        binding.budget = Arc::new(LoadBudget::new(MAX_LOAD_TOTAL_BYTES));
        if let Some(host_path) = binding.root.resolve_scheme_url(&binding.token, url) {
            *self.ivars().entry_host_path.borrow_mut() = host_path;
        }
    }

    fn close(&self) {
        self.ivars().closed.set(true);
        cancel_handler_tasks(self.ivars().handler_id);
    }
}

struct NavigationDelegateIvars {
    owner: PreviewOwner,
    generation: Cell<u64>,
    view_id: u64,
    origin: String,
    events: UnboundedSender<WebViewEvent>,
    file_entry: Option<(PreviewRoot, String, Rc<RefCell<String>>)>,
}

impl NavigationDelegateIvars {
    fn emit(&self, kind: WebViewEventKind) {
        let mut owner = self.owner.clone();
        owner.generation = self.generation.get();
        let _ = self.events.send(WebViewEvent { owner, view_id: self.view_id, kind });
    }

    fn sync_file_entry(&self, url: &str) {
        if let Some((root, token, entry_host_path)) = &self.file_entry
            && let Some(host_path) = root.resolve_scheme_url(token, url)
        {
            *entry_host_path.borrow_mut() = host_path;
        }
    }
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "AngelosPreviewNavigationDelegate"]
    #[ivars = NavigationDelegateIvars]
    struct NavigationDelegate;

    unsafe impl NSObjectProtocol for NavigationDelegate {}

    unsafe impl WKNavigationDelegate for NavigationDelegate {
        #[unsafe(method(webView:decidePolicyForNavigationAction:decisionHandler:))]
        fn decide_policy_for_navigation_action(
            &self,
            _web_view: &WKWebView,
            navigation_action: &WKNavigationAction,
            decision_handler: &DynBlock<dyn Fn(WKNavigationActionPolicy)>,
        ) {
            if unsafe { navigation_action.shouldPerformDownload() } {
                self.ivars().emit(WebViewEventKind::DownloadBlocked);
                decision_handler.call((WKNavigationActionPolicy::Cancel,));
                return;
            }
            let url = unsafe { navigation_action.request() }
                .URL()
                .and_then(|u| u.absoluteString())
                .map(|s| s.to_string())
                .unwrap_or_default();
            let target_frame = unsafe { navigation_action.targetFrame() };
            let is_new_window = target_frame.is_none();
            let is_main_frame = target_frame.as_deref().is_none_or(|f| unsafe { f.isMainFrame() });
            let is_user_gesture =
                unsafe { navigation_action.navigationType() } == WKNavigationType::LinkActivated;
            let policy = match preview_navigation_decision(
                self.ivars().origin.clone(),
                url.clone(),
                is_main_frame,
                is_user_gesture,
            ) {
                PreviewNavigationDecision::Allow if !is_new_window => {
                    if is_main_frame {
                        self.ivars().sync_file_entry(&url);
                    }
                    WKNavigationActionPolicy::Allow
                }
                PreviewNavigationDecision::OpenInBrowser { url } => {
                    self.ivars().emit(WebViewEventKind::OpenExternal { url });
                    WKNavigationActionPolicy::Cancel
                }
                _ => WKNavigationActionPolicy::Cancel,
            };
            decision_handler.call((policy,));
        }

        #[unsafe(method(webView:decidePolicyForNavigationResponse:decisionHandler:))]
        fn decide_policy_for_navigation_response(
            &self,
            _web_view: &WKWebView,
            navigation_response: &WKNavigationResponse,
            decision_handler: &DynBlock<dyn Fn(WKNavigationResponsePolicy)>,
        ) {
            let policy = if unsafe { navigation_response.canShowMIMEType() } {
                WKNavigationResponsePolicy::Allow
            } else {
                self.ivars().emit(WebViewEventKind::DownloadBlocked);
                WKNavigationResponsePolicy::Cancel
            };
            decision_handler.call((policy,));
        }

        #[unsafe(method(webView:didStartProvisionalNavigation:))]
        fn did_start_provisional_navigation(
            &self,
            _web_view: &WKWebView,
            _navigation: Option<&WKNavigation>,
        ) {
            self.ivars().emit(WebViewEventKind::Started);
        }

        #[unsafe(method(webView:didFinishNavigation:))]
        fn did_finish_navigation(
            &self,
            web_view: &WKWebView,
            _navigation: Option<&WKNavigation>,
        ) {
            let url = unsafe { web_view.URL() }.and_then(|u| u.absoluteString()).map(|s| s.to_string());
            if let Some(url_str) = &url {
                self.ivars().sync_file_entry(url_str);
            }
            let title = unsafe { web_view.title() }.map(|s| s.to_string()).filter(|s| !s.trim().is_empty());
            let (can_go_back, can_go_forward) = unsafe { (web_view.canGoBack(), web_view.canGoForward()) };
            self.ivars().emit(WebViewEventKind::Finished { url, title, can_go_back, can_go_forward });
        }

        #[unsafe(method(webView:didFailProvisionalNavigation:withError:))]
        fn did_fail_provisional_navigation(
            &self,
            _web_view: &WKWebView,
            _navigation: Option<&WKNavigation>,
            error: &NSError,
        ) {
            if error.code() != NS_URL_ERROR_CANCELLED {
                self.ivars().emit(WebViewEventKind::Failed { message: error.localizedDescription().to_string() });
            }
        }

        #[unsafe(method(webView:didFailNavigation:withError:))]
        fn did_fail_navigation(
            &self,
            _web_view: &WKWebView,
            _navigation: Option<&WKNavigation>,
            error: &NSError,
        ) {
            if error.code() != NS_URL_ERROR_CANCELLED {
                self.ivars().emit(WebViewEventKind::Failed { message: error.localizedDescription().to_string() });
            }
        }

        #[unsafe(method(webViewWebContentProcessDidTerminate:))]
        fn web_content_process_did_terminate(&self, _web_view: &WKWebView) {
            self.ivars().emit(WebViewEventKind::ProcessTerminated);
        }
    }
);

impl NavigationDelegate {
    fn new(
        owner: PreviewOwner,
        view_id: u64,
        origin: String,
        events: UnboundedSender<WebViewEvent>,
        file_entry: Option<(PreviewRoot, String, Rc<RefCell<String>>)>,
        mtm: MainThreadMarker,
    ) -> Retained<Self> {
        let generation = Cell::new(owner.generation);
        let this = Self::alloc(mtm).set_ivars(NavigationDelegateIvars {
            owner,
            generation,
            view_id,
            origin,
            events,
            file_entry,
        });
        unsafe { msg_send![super(this), init] }
    }

    fn set_generation(&self, generation: u64) {
        self.ivars().generation.set(generation);
    }
}

struct UiDelegateIvars {
    owner: PreviewOwner,
    view_id: u64,
    origin: String,
    events: UnboundedSender<WebViewEvent>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "AngelosPreviewUiDelegate"]
    #[ivars = UiDelegateIvars]
    struct UiDelegate;

    unsafe impl NSObjectProtocol for UiDelegate {}

    unsafe impl WKUIDelegate for UiDelegate {
        #[unsafe(method_id(webView:createWebViewWithConfiguration:forNavigationAction:windowFeatures:))]
        fn create_web_view(
            &self,
            _web_view: &WKWebView,
            _configuration: &WKWebViewConfiguration,
            navigation_action: &WKNavigationAction,
            _window_features: &WKWindowFeatures,
        ) -> Option<Retained<WKWebView>> {
            if unsafe { navigation_action.navigationType() } == WKNavigationType::LinkActivated {
                let url = unsafe { navigation_action.request() }
                    .URL()
                    .and_then(|u| u.absoluteString())
                    .map(|s| s.to_string())
                    .unwrap_or_default();
                if let PreviewNavigationDecision::OpenInBrowser { url } =
                    preview_navigation_decision(self.ivars().origin.clone(), url, true, true)
                {
                    let _ = self.ivars().events.send(WebViewEvent {
                        owner: self.ivars().owner.clone(),
                        view_id: self.ivars().view_id,
                        kind: WebViewEventKind::OpenExternal { url },
                    });
                }
            }
            None
        }
    }
);

impl UiDelegate {
    fn new(
        owner: PreviewOwner,
        view_id: u64,
        origin: String,
        events: UnboundedSender<WebViewEvent>,
        mtm: MainThreadMarker,
    ) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(UiDelegateIvars { owner, view_id, origin, events });
        unsafe { msg_send![super(this), init] }
    }
}

/// One live `WKWebView` wrapped in a `gpui::NativeView`, plus its retained delegates and
/// optional file scheme handler.
pub struct PreviewWebView {
    view_id: u64,
    native_view: NativeView,
    web_view: Retained<WKWebView>,
    nav_delegate: Retained<NavigationDelegate>,
    _ui_delegate: Retained<UiDelegate>,
    scheme_handler: Option<Retained<SchemeHandler>>,
    torn_down: bool,
}

impl PreviewWebView {
    pub fn new_file(
        binding: FileSchemeBinding,
        origin: String,
        entry_url: &str,
        window: &mut Window,
        cx: &mut App,
    ) -> Result<Self, String> {
        let (owner, events) = (binding.owner.clone(), binding.events.clone());
        Self::build(owner, origin, entry_url, events, Some(binding), window, cx)
    }

    pub fn new_web(
        owner: PreviewOwner,
        origin: String,
        entry_url: &str,
        events: UnboundedSender<WebViewEvent>,
        window: &mut Window,
        cx: &mut App,
    ) -> Result<Self, String> {
        Self::build(owner, origin, entry_url, events, None, window, cx)
    }

    fn build(
        owner: PreviewOwner,
        origin: String,
        entry_url: &str,
        events: UnboundedSender<WebViewEvent>,
        file_binding: Option<FileSchemeBinding>,
        window: &mut Window,
        cx: &mut App,
    ) -> Result<Self, String> {
        let mtm = MainThreadMarker::new()
            .ok_or_else(|| "Preview web views must be created on the main thread.".to_owned())?;
        let view_id = NEXT_VIEW_ID.fetch_add(1, Ordering::Relaxed);
        let config = unsafe { WKWebViewConfiguration::new(mtm) };
        let store = unsafe { WKWebsiteDataStore::nonPersistentDataStore(mtm) };
        unsafe {
            config.setWebsiteDataStore(&store);
            config.preferences().setJavaScriptCanOpenWindowsAutomatically(false);
        }
        let mut file_entry = None;
        let scheme_handler = file_binding.map(|binding| {
            let entry_host_path = Rc::new(RefCell::new(binding.entry_host_path.clone()));
            file_entry = Some((binding.root.clone(), binding.token.clone(), entry_host_path.clone()));
            let handler = SchemeHandler::new(view_id, binding, entry_host_path, mtm);
            let scheme = NSString::from_str(PREVIEW_SCHEME);
            unsafe {
                config.setURLSchemeHandler_forURLScheme(Some(ProtocolObject::from_ref(&*handler)), &scheme);
            }
            handler
        });

        let web_view = unsafe {
            WKWebView::initWithFrame_configuration(WKWebView::alloc(mtm), CGRect::ZERO, &config)
        };
        let (draws_bg, key) = (NSNumber::new_bool(false), NSString::from_str("drawsBackground"));
        unsafe {
            let _: () = msg_send![&*web_view, setValue: &*draws_bg, forKey: &*key];
        }

        let nav_delegate = NavigationDelegate::new(owner.clone(), view_id, origin.clone(), events.clone(), file_entry, mtm);
        let ui_delegate = UiDelegate::new(owner, view_id, origin, events, mtm);
        unsafe {
            web_view.setNavigationDelegate(Some(ProtocolObject::from_ref(&*nav_delegate)));
            web_view.setUIDelegate(Some(ProtocolObject::from_ref(&*ui_delegate)));
        }

        let native_view = unsafe {
            NativeView::new(NonNull::from(&*web_view).cast(), window, cx).map_err(|e| e.to_string())?
        };
        native_view.set_background(crate::theme::surface(), cx);
        native_view.reserve_action::<crate::Quit>();
        native_view.reserve_action::<crate::window::ShowPalette>();
        native_view.reserve_action::<crate::window::ShowSettings>();
        native_view.reserve_action::<crate::window::StopReply>();

        Self::load_request(&web_view, entry_url);
        Ok(Self {
            view_id,
            native_view,
            web_view,
            nav_delegate,
            _ui_delegate: ui_delegate,
            scheme_handler,
            torn_down: false,
        })
    }

    fn load_request(web_view: &WKWebView, url: &str) {
        if let Some(ns_url) = NSURL::URLWithString(&NSString::from_str(url)) {
            let request = NSURLRequest::requestWithURL(&ns_url);
            unsafe { let _ = web_view.loadRequest(&request); }
        }
    }

    pub fn view_id(&self) -> u64 { self.view_id }
    pub fn native_view(&self) -> NativeView { self.native_view.clone() }
    pub fn set_background(&self, color: Rgba, cx: &mut App) { self.native_view.set_background(color, cx); }

    /// Reloads via `loadRequest` (so Reload still works after a failed initial provisional load
    /// where `WKWebView.URL` is `nil`).
    pub fn reload_url(&self, new_generation: u64, url: &str) {
        self.nav_delegate.set_generation(new_generation);
        if let Some(handler) = &self.scheme_handler {
            handler.reset_for_reload(new_generation, url);
        }
        Self::load_request(&self.web_view, url);
    }

    pub fn go_back(&self) { unsafe { let _ = self.web_view.goBack(); } }
    pub fn go_forward(&self) { unsafe { let _ = self.web_view.goForward(); } }

    pub fn teardown(&mut self) {
        if self.torn_down { return; }
        self.torn_down = true;
        if let Some(handler) = self.scheme_handler.take() {
            handler.close();
        }
        unsafe {
            self.web_view.stopLoading();
            self.web_view.setNavigationDelegate(None);
            self.web_view.setUIDelegate(None);
        }
    }
}

impl Drop for PreviewWebView {
    fn drop(&mut self) {
        self.teardown();
    }
}

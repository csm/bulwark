//! Isolated S1 prototype regressions. Requires the experimental Servo patch.
use super::{ORIGIN, Waker, drive_until, evaluate};
use anyhow::{Context, Result, ensure};
use servo::{
    BrowsingContextId, ConsoleLogLevel, CreateNewWebViewRequest, DocumentIdentity,
    DocumentJavaScriptResult, DocumentLifecycle, FailedFrame, FrameFailure,
    FramePath as EnginePath, FramePathResolution, FramePathStep, JSValue,
    JavaScriptEvaluationError, LoadStatus, Opts, PipelineId, RenderingContext, Servo, ServoBuilder,
    ServoDelegate, ServoError, SoftwareRenderingContext, TraversalId, WebResourceLoad,
    WebResourceResponse, WebView, WebViewBuilder, WebViewDelegate,
};
use std::{
    cell::{Cell, RefCell},
    io::{Read, Write},
    net::TcpListener,
    panic::{AssertUnwindSafe, catch_unwind},
    rc::Rc,
    sync::mpsc::{self, Receiver},
    thread,
    time::{Duration, Instant},
};

type Evaluation = Result<DocumentJavaScriptResult, JavaScriptEvaluationError>;

// Set while the load blocker case runs: `frame_path_failure` then fails the first error page of the
// `Initial` layout at once, before its load event.
static EARLY_ERROR_PAGE_FAILURE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

#[derive(Default)]
struct Delegate {
    loads: Cell<usize>,
    loopback_port: Cell<u16>,
    active: Cell<Option<DocumentIdentity>>,
    generation: Cell<u64>,
    allocations: Cell<usize>,
    events: RefCell<Vec<DocumentLifecycle>>,
    closed: Cell<bool>,
    released: Cell<bool>,
    traversals: RefCell<Vec<TraversalId>>,
    crashed: Cell<bool>,
    // A crash notice that arrived after the view's closed notice. No order may produce one.
    crashed_after_closed: Cell<bool>,
    crash_reasons: RefCell<Vec<String>>,
    // Engine notices of failures that stayed inside child frames. They revoke nothing.
    frame_failures: RefCell<Vec<FrameFailure>>,
    popups: RefCell<Vec<CreateNewWebViewRequest>>,
    // One-shot: panic after the host revokes local state for an inactive document.
    panic_on_revoke: Cell<bool>,
    // Page console messages order the interruption fixtures. They grant no host authority.
    console: RefCell<Vec<String>>,
    // Navigation responses withheld by the host. Their pipelines cannot construct a document.
    held: RefCell<Vec<WebResourceLoad>>,
    // Serve withheld paths as a counting script instead of holding them.
    serve_held: Cell<bool>,
    // Document paths that the host withholds while they are listed. Others are served.
    hold_documents: RefCell<Vec<String>>,
    // Markup for one fixture path that depends on run-time data, such as a loopback port.
    frame_markup: RefCell<Option<(String, String)>>,
    // For each intercepted request of the `javascript:` URL source page, whether it carried a
    // `Content-Type` request header.
    javascript_source_requests: RefCell<Vec<bool>>,
    // Requests for the `javascript:` URL parent layout's source page, or for the `about:blank`
    // parent layout's opener page. Only those layouts read it.
    parent_source_requests: Cell<usize>,
    // The path of each intercepted request to the cross-site frame origin, and whether it carried
    // a `Content-Type` request header. A crash fetch skips interception, so it is not listed.
    frame_requests: RefCell<Vec<(String, bool)>>,
    // The path of each intercepted request of the evicted `javascript:` URL entry fixture, and
    // whether it carried a `Content-Type` request header.
    evict_requests: RefCell<Vec<(String, bool)>>,
    // The path of each intercepted request of the `javascript:` URL at `about:blank` fixture.
    blank_requests: RefCell<Vec<String>>,
    // The path of each intercepted request of the `javascript:` URL result with a frame fixture,
    // and whether it carried a `Content-Type` request header. Only the source page and the
    // frame's page start with its prefix.
    nested_requests: RefCell<Vec<(String, bool)>>,
    // The path of each intercepted request of the `javascript:` URL result at a frame's initial
    // `about:blank` fixture. Only the source page and the result's image start with its prefix.
    frame_blank_requests: RefCell<Vec<String>>,
    // The path of each intercepted request of the `javascript:` URL result in a same-site frame's
    // history fixture. Only the parent, the frame's three pages, and the result's image start with
    // its prefix.
    frame_history_requests: RefCell<Vec<String>>,
    // The path of each intercepted request of the `javascript:` URL result at a same-site frame's
    // navigated `about:blank` fixture. Only the parent, the frame's first and last pages, and the
    // result's image start with its prefix.
    frame_about_requests: RefCell<Vec<String>>,
    // The path of each intercepted request of the primary origin that starts with `/js-cross-`.
    // Only the second page of a `javascript:` URL result's frame, which navigates cross-site,
    // starts with that prefix.
    cross_requests: RefCell<Vec<String>>,
    // The path of each intercepted request of the inner site (`INNER_ORIGIN`) that starts with
    // `/js-third-`. Only the second page of a `javascript:` URL result's frame, which navigates
    // to a third site, starts with that prefix.
    third_requests: RefCell<Vec<String>>,
    // The path of each intercepted request of the discarded top-level `javascript:` URL result
    // fixture, and whether it carried a `Content-Type` request header. Only the start, source,
    // and next pages and the result's image start with its prefix.
    top_discard_requests: RefCell<Vec<(String, bool)>>,
}

// Servo's request interceptor buffers a body until the load finishes, so it cannot stream.
// The partial-response fixtures use the real HTTP loader.
const PARTIAL_PATH: &str = "/partial-parse";
// Servo buffers this many body bytes for MIME sniffing before it creates the DOM.
const SNIFF_BYTES: usize = 1445;
const PARTIAL_SCRIPT: &str = "<script>window.marker='/partial-parse'</script>";
const PARTIAL_BLOCKED: &str = "<script src='/held-parser-script'></script><p id='after-script'>";
const PARTIAL_TAIL: &str = "<script>window.marker='late-body'</script>";
const PARTIAL_RELOAD: &str =
    "<!doctype html><h1>reloaded</h1><script>window.marker='/partial-parse'</script>";
// The parser-active open cases also stream their documents from the real HTTP loader.
const ACTIVE_OPEN_PATH: &str = "/parser-active-open";
const TIMER_OPEN_PATH: &str = "/parser-timer-open";
const CHILD_OPEN_PATH: &str = "/parser-child-open";
const CHILD_OPEN_PARENT_PATH: &str = "/parser-child-open-parent";
const ACTIVE_OPEN_TAIL: &str =
    "<p id='parser-tail'>late</p><script>window.lateBody = true</script>";
const TIMER_OPEN_SCRIPT: &str = r#"<script>
    const openTimer = setInterval(() => {
        if (window.openTimerArmed !== true) return;
        clearInterval(openTimer);
        window.stateBeforeTimerOpen = [
            document.readyState,
            document.getElementById('before-stall')?.textContent,
            document.getElementById('parser-tail') === null,
        ].join(':');
        window.timerOpenReturnedDocument = document.open() === document;
        document.write('<p id=reset>reset</p>');
        document.close();
        window.timerOpenFinished = true;
    }, 10);
</script>"#;

// Synchronous construction fixtures. Servo builds `about:blank` and `srcdoc` documents in
// the script thread without a fetch. Parser-inserted scripts from these paths stay withheld.
const SRCDOC_PARENT: &str = "/srcdoc-parent";
const WRITE_PARENT: &str = "/write-parent";
const OPEN_WRITE_SOURCE: &str = "/open-write-source";
const JS_SOURCE: &str = "/javascript-url-source";
const HELD_SERVED: &str = "window.heldServed = (window.heldServed || 0) + 1";
// Inserted scripts do not run in a document with the sandboxed-scripts flag.
const INSERTED_SCRIPT: &str = "(() => { const s = document.createElement('script'); s.text = 'window.inserted = true'; document.documentElement.append(s); return String(window.inserted); })()";

fn fixture_markup(path: &str) -> &'static str {
    match path {
        "/other" => "<iframe src='/child'></iframe>",
        "/parser-open" => {
            "<script src='/held-parser-open'></script><script>window.parserOpenRan = document.open() === document</script><p id='parser-tail'>original</p>"
        }
        "/parser-blocking-open" => {
            "<script id='blocking-script' src='/held-parser-blocking-open'></script><p id='parser-tail'>original</p>"
        }
        "/srcdoc-replacement" => r#"<iframe srcdoc="<p id='child'>first</p>"></iframe>"#,
        SRCDOC_PARENT => {
            "<iframe srcdoc=\"<script>window.marker='srcdoc-child'</script><script src='/held-srcdoc-script'></script><p id='after-srcdoc'>\"></iframe>"
        }
        WRITE_PARENT => {
            "<script>document.write(\"<script src='/held-write-script'><\\/script><p id='after-write'>\")</script>"
        }
        // A sandboxed frame opens its popup when its parent asks, and reports when it runs.
        INHERITED_FRAME => {
            "<script>addEventListener('message', event => { if (event.data === 'open') window.open('/inherited-sandbox-popup'); if (event.data === 'open-blank') window.open() }); parent.postMessage('ready', '*')</script>"
        }
        // The sandboxed frame follows a `target=_blank` link when its parent asks.
        INHERITED_LINK_FRAME => {
            "<a id='link' target='_blank' href='/inherited-sandbox-popup'>link</a><script>addEventListener('message', event => { if (event.data === 'open') document.getElementById('link').click() }); parent.postMessage('ready', '*')</script>"
        }
        // The second page of a `javascript:` URL result's frame logs once.
        JS_NESTED_FRAME_NEXT => "<script>console.log('js-nested-frame-next-ran')</script>",
        _ => "",
    }
}

// A second intercepted site for cross-site child frames. Its documents run in an event loop of
// their own, and each reports its path to its parent.
const FRAME_ORIGIN: &str = "https://frame-site.invalid";

const DELEGATE_PANIC: &str = "S1 probe delegate panic";
const CALLBACK_PANIC: &str = "S1 probe terminal callback panic";

#[derive(Clone, Copy)]
struct Ticket {
    document: DocumentIdentity,
    generation: u64,
    cancelled: bool,
}

impl Delegate {
    fn notify_document_lifecycle_without_view(&self, event: DocumentLifecycle) {
        if let DocumentLifecycle::Active(document) = event
            && self.active.replace(document) != document
        {
            self.generation
                .set(self.generation.get().checked_add(1).unwrap());
        }
        self.events.borrow_mut().push(event);
        // The host revokes before any fallible work. The engine must still deliver.
        if event == DocumentLifecycle::Active(None) && self.panic_on_revoke.replace(false) {
            panic!("{DELEGATE_PANIC}");
        }
    }

    fn ticket(&self, document: DocumentIdentity) -> Result<Ticket> {
        ensure!(
            self.active.get() == Some(document),
            "Admission before activation"
        );
        Ok(Ticket {
            document,
            generation: self.generation.get(),
            cancelled: false,
        })
    }

    // Model only the allocation boundary, not a production node registry. No page data
    // may update this state. Check both scope and activation before allocating a handle.
    fn deliver(&self, ticket: Ticket, result: Evaluation) -> bool {
        let Ok(result) = result else { return false };
        if ticket.cancelled
            || self.active.get() != Some(ticket.document)
            || self.generation.get() != ticket.generation
            || result.document != ticket.document
        {
            return false;
        }
        self.allocations.set(self.allocations.get() + 1);
        true
    }

    fn reject(&self, ticket: Ticket, result: Evaluation) -> Result<()> {
        let before = self.allocations.get();
        ensure!(
            !self.deliver(ticket, result),
            "Obsolete reply reached allocation"
        );
        ensure!(
            self.allocations.get() == before,
            "Rejection allocated a handle"
        );
        Ok(())
    }
}
impl WebViewDelegate for Delegate {
    fn notify_document_scope_released(&self) {
        self.released.set(true);
        self.notify_document_lifecycle_without_view(DocumentLifecycle::Active(None));
    }
    fn request_create_new(&self, _: WebView, request: CreateNewWebViewRequest) {
        self.popups.borrow_mut().push(request);
    }
    fn notify_document_lifecycle(&self, _: WebView, event: DocumentLifecycle) {
        self.notify_document_lifecycle_without_view(event);
    }
    fn notify_traversal_complete(&self, _: WebView, id: TraversalId) {
        self.traversals.borrow_mut().push(id);
    }
    fn notify_closed(&self, _: WebView) {
        self.closed.set(true);
    }
    fn notify_crashed(&self, _: WebView, reason: String, _: Option<String>) {
        self.crash_reasons.borrow_mut().push(reason);
        if self.closed.get() {
            self.crashed_after_closed.set(true);
        }
        self.crashed.set(true);
    }
    fn notify_frame_failure(&self, _: WebView, failure: FrameFailure) {
        // The view keeps its document, so host scope stays valid.
        self.frame_failures.borrow_mut().push(failure);
    }
    fn notify_load_status_changed(&self, _: WebView, status: LoadStatus) {
        if status == LoadStatus::Complete {
            self.loads.set(self.loads.get() + 1);
        }
    }
    fn notify_new_frame_ready(&self, view: WebView) {
        view.paint();
    }
    fn show_console_message(&self, _: WebView, _: ConsoleLogLevel, message: String) {
        self.console.borrow_mut().push(message);
    }
    fn load_web_resource(&self, _: WebView, load: WebResourceLoad) {
        let url = load.request().url.clone();
        if url.path().starts_with("/held") {
            if self.serve_held.get() {
                serve_counting_script(load);
            } else {
                self.held.borrow_mut().push(load);
            }
            return;
        }
        if self
            .hold_documents
            .borrow()
            .iter()
            .any(|path| path == url.path())
        {
            self.held.borrow_mut().push(load);
            return;
        }
        if url.host_str() == Some("127.0.0.1") && url.port() == Some(self.loopback_port.get()) {
            // Use the real HTTP loader for the redirect; interception skips that path.
            return;
        }
        if url.scheme() == "s1-failure" {
            // The default loader produces UnsupportedScheme without network access.
            return;
        }
        if url.origin().ascii_serialization() == INNER_ORIGIN {
            // A frame inside a cross-site frame, on a site of its own. It runs in an event loop
            // other than its parent's.
            if url.path().starts_with("/js-third-") {
                self.third_requests.borrow_mut().push(url.path().to_owned());
            }
            let mut response = WebResourceResponse::new(url.clone());
            response
                .headers
                .insert("content-type", "text/html; charset=utf-8".parse().unwrap());
            let mut intercepted = load.intercept(response);
            intercepted.send_body_data(
                format!(
                    "<!doctype html><h1>{}</h1><script>window.marker={:?}</script>",
                    url.path(),
                    url.path(),
                )
                .into_bytes(),
            );
            intercepted.finish();
            return;
        }
        if url.origin().ascii_serialization() == FRAME_ORIGIN {
            self.frame_requests.borrow_mut().push((
                url.path().to_owned(),
                load.request().headers.contains_key("content-type"),
            ));
            // A cross-site child document reports its path to its parent when it runs.
            let mut response = WebResourceResponse::new(url.clone());
            response
                .headers
                .insert("content-type", "text/html; charset=utf-8".parse().unwrap());
            let mut intercepted = load.intercept(response);
            // The outer frame of a nested group contains a frame of its own site.
            let inner = match url.path() {
                NESTED_OUTER => format!("<iframe src='{NESTED_INNER}'></iframe>"),
                NESTED_CROSS_OUTER | NESTED_DEEP_MIDDLE => {
                    format!("<iframe src='{INNER_ORIGIN}{NESTED_CROSS_INNER}'></iframe>")
                }
                NESTED_DEEP_OUTER => format!("<iframe src='{NESTED_DEEP_MIDDLE}'></iframe>"),
                // The child starts its own navigation when its parent asks.
                CHILD_NAV_CROSS => format!(
                    "<script>addEventListener('message', event => {{ if (event.data === 'navigate') location.href = {CHILD_NAV_CROSS_TARGET:?} }})</script>"
                ),
                CHILD_NAV_SAME => format!(
                    "<script>addEventListener('message', event => {{ if (event.data === 'navigate') location.href = {CHILD_NAV_SAME_TARGET:?} }})</script>"
                ),
                // The child navigates itself to a `javascript:` URL when its parent asks.
                JS_FRAME_CHILD => format!(
                    "<script>addEventListener('message', event => {{ if (event.data === 'navigate') location.href = {JS_FRAME_URL:?} }})</script>"
                ),
                // The first document pushes its successor when its parent asks. The successor
                // navigates itself to a `javascript:` URL when its parent asks.
                JS_ENTRY_FIRST => format!(
                    "<script>addEventListener('message', event => {{ if (event.data === 'next') location.href = {JS_ENTRY_SECOND:?} }})</script>"
                ),
                JS_ENTRY_SECOND => format!(
                    "<script>addEventListener('message', event => {{ if (event.data === 'navigate') location.href = {JS_FRAME_URL:?}; if (event.data === 'navigate-nested') location.href = {JS_NESTED_URL:?}; if (event.data === 'navigate-cross') location.href = {JS_CROSS_URL:?}; if (event.data === 'navigate-third') location.href = {JS_THIRD_URL:?} }})</script>"
                ),
                // A sandboxed frame's pages also report their origin and the number of pings that
                // they answered, in a second message, and again for each `ping` of the parent.
                SANDBOX_FIRST | SANDBOX_SECOND => SANDBOX_REPORT.to_owned(),
                // The discarded entry layout's first page also posts `unload` to its parent from
                // an `unload` listener. The listener makes the document unsalvageable, so the
                // engine discards it when the frame navigates on.
                SANDBOX_DISCARD_FIRST => format!(
                    "{SANDBOX_REPORT}<script>addEventListener('unload', () => parent.postMessage('unload', '*'))</script>"
                ),
                // The discarded result layout's first page navigates itself to a `javascript:` URL
                // whose result has an `unload` listener, when its parent asks.
                JS_DISCARD_FIRST => format!(
                    "<script>addEventListener('message', event => {{ if (event.data === 'navigate') location.href = {JS_DISCARD_URL:?} }})</script>"
                ),
                // The evicted result layout's first page navigates itself to a `javascript:` URL
                // whose result has no `unload` listener, when its parent asks.
                // The discarded result failure layout's second page answers each `ping` of its
                // parent with its path.
                JS_DISCARD_FAILURE_SECOND => "<script>addEventListener('message', event => { if (event.data === 'ping') parent.postMessage(location.pathname, '*') })</script>".to_owned(),
                JS_FEVICT_FIRST => format!(
                    "<script>addEventListener('message', event => {{ if (event.data === 'navigate') location.href = {JS_FEVICT_URL:?} }})</script>"
                ),
                _ => String::new(),
            };
            intercepted.send_body_data(
                format!(
                    "<!doctype html><h1>{}</h1><script>window.marker={:?};parent.postMessage(location.pathname, '*')</script>{inner}",
                    url.path(),
                    url.path(),
                )
                .into_bytes(),
            );
            intercepted.finish();
            return;
        }
        if url.origin().ascii_serialization() != ORIGIN {
            load.intercept(WebResourceResponse::new(url)).cancel();
            return;
        }
        if url.path().starts_with("/js-evict-") {
            self.evict_requests.borrow_mut().push((
                url.path().to_owned(),
                load.request().headers.contains_key("content-type"),
            ));
        }
        if url.path().starts_with("/js-blank-") {
            self.blank_requests.borrow_mut().push(url.path().to_owned());
        }
        if url.path().starts_with("/js-top-discard-") {
            self.top_discard_requests.borrow_mut().push((
                url.path().to_owned(),
                load.request().headers.contains_key("content-type"),
            ));
        }
        if url.path().starts_with("/js-frame-blank-") {
            self.frame_blank_requests
                .borrow_mut()
                .push(url.path().to_owned());
        }
        if url.path().starts_with("/js-frame-history-") {
            self.frame_history_requests
                .borrow_mut()
                .push(url.path().to_owned());
        }
        if url.path().starts_with("/js-frame-about-") {
            self.frame_about_requests
                .borrow_mut()
                .push(url.path().to_owned());
        }
        if url.path().starts_with("/js-cross-") {
            self.cross_requests.borrow_mut().push(url.path().to_owned());
        }
        if url.path().starts_with("/js-nested-") {
            self.nested_requests.borrow_mut().push((
                url.path().to_owned(),
                load.request().headers.contains_key("content-type"),
            ));
        }
        if url.path() == JS_PARENT_SOURCE || url.path() == BLANK_PARENT_OPENER {
            self.parent_source_requests
                .set(self.parent_source_requests.get() + 1);
        }
        if url.path() == JS_SOURCE {
            self.javascript_source_requests
                .borrow_mut()
                .push(load.request().headers.contains_key("content-type"));
        }
        let mut response = WebResourceResponse::new(url.clone());
        response
            .headers
            .insert("content-type", "text/html; charset=utf-8".parse().unwrap());
        if url.path() == INHERITED_CSP_OPENER {
            // The document's own sandboxing flags come from this header.
            response.headers.insert(
                "content-security-policy",
                "sandbox allow-scripts allow-popups".parse().unwrap(),
            );
        }
        let markup = match self.frame_markup.borrow().as_ref() {
            Some((path, markup)) if path == url.path() => markup.clone(),
            _ => fixture_markup(url.path()).to_owned(),
        };
        let mut intercepted = load.intercept(response);
        intercepted.send_body_data(
            format!(
                "<!doctype html><h1>{}</h1><script>window.marker={:?};window.mutations=0</script>{markup}",
                url.path(),
                url.path(),
            )
            .into_bytes(),
        );
        intercepted.finish();
    }
}

fn receive<T>(servo: &Servo, deadline: Instant, receiver: Receiver<T>) -> Result<T> {
    let mut reply = None;
    let mut disconnected = false;
    drive_until(servo, deadline, || match receiver.try_recv() {
        Ok(result) => {
            reply = Some(result);
            true
        }
        Err(mpsc::TryRecvError::Disconnected) => {
            disconnected = true;
            true
        }
        Err(mpsc::TryRecvError::Empty) => false,
    })?;
    ensure!(!disconnected, "Document callback dropped");
    Ok(reply.unwrap())
}

fn identity(servo: &Servo, view: &WebView, deadline: Instant) -> Result<DocumentIdentity> {
    let (sender, receiver) = mpsc::channel();
    view.request_document_identity(move |result| {
        let _ = sender.send(result);
    });
    receive(servo, deadline, receiver)?.map_err(|error| anyhow::anyhow!("Identity: {error:?}"))
}

fn queue(view: &WebView, document: DocumentIdentity, script: &str) -> Receiver<Evaluation> {
    let (sender, receiver) = mpsc::channel();
    view.evaluate_javascript_in_document(document, script, move |result| {
        let _ = sender.send(result);
    });
    receiver
}

fn scoped(
    servo: &Servo,
    view: &WebView,
    deadline: Instant,
    document: DocumentIdentity,
    script: &str,
) -> Result<Evaluation> {
    receive(servo, deadline, queue(view, document, script))
}

fn open_popup(
    servo: &Servo,
    view: &WebView,
    delegate: &Delegate,
    context: Rc<dyn RenderingContext>,
    deadline: Instant,
    document: DocumentIdentity,
) -> Result<(WebView, Rc<Delegate>, DocumentIdentity)> {
    let opened = queue(view, document, "window.open('about:blank');'opened'");
    drive_until(servo, deadline, || !delegate.popups.borrow().is_empty())?;
    let popup_delegate = Rc::new(Delegate::default());
    let popup = delegate
        .popups
        .borrow_mut()
        .pop()
        .unwrap()
        .builder(context)
        .delegate(popup_delegate.clone())
        .build();
    text(receive(servo, deadline, opened)?, document, "opened")?;
    let popup_document = identity(servo, &popup, deadline)?;
    ensure!(
        popup_document != document,
        "Popup reused its opener's scope"
    );
    Ok((popup, popup_delegate, popup_document))
}

// Cancel withheld navigation responses. Their pipelines may already be gone.
fn cancel_held(delegate: &Delegate) -> usize {
    let held = delegate.held.take();
    let count = held.len();
    for load in held {
        let url = load.request().url.clone();
        load.intercept(WebResourceResponse::new(url)).cancel();
    }
    count
}

// Servo's crash page embeds the failure reason. A request hook must not replace it.
// The reason text only orders the fixture; it grants no host authority.
fn crash_page(
    servo: &Servo,
    view: &WebView,
    deadline: Instant,
    document: DocumentIdentity,
    reason: &str,
) -> Result<()> {
    let script = format!(
        "document.documentElement.textContent.includes({reason:?}) ? 'crash-document' : String(location.href)"
    );
    text(
        scoped(servo, view, deadline, document, &script)?,
        document,
        "crash-document",
    )
}

fn stale(result: Evaluation) -> Result<()> {
    ensure!(
        matches!(result, Err(JavaScriptEvaluationError::StaleDocument)),
        "Expected stale-document denial, got {result:?}"
    );
    Ok(())
}

fn text(result: Evaluation, document: DocumentIdentity, expected: &str) -> Result<()> {
    let result = result.map_err(|error| anyhow::anyhow!("Scoped evaluation: {error:?}"))?;
    ensure!(
        result.document == document,
        "Result changed document identity"
    );
    ensure!(
        result.value == JSValue::String(expected.into()),
        "Unexpected result: {result:?}"
    );
    Ok(())
}

fn load(servo: &Servo, view: &WebView, deadline: Instant, path: &str) -> Result<()> {
    view.load(url::Url::parse(&format!("{ORIGIN}{path}"))?);
    wait_marker(servo, view, deadline, path)
}

fn wait_marker(servo: &Servo, view: &WebView, deadline: Instant, path: &str) -> Result<()> {
    wait_any_marker(servo, view, deadline, &[path]).map(|_| ())
}

// Wait for any of several markers, so a check after the wait can report the wrong page.
fn wait_any_marker(
    servo: &Servo,
    view: &WebView,
    deadline: Instant,
    markers: &[&str],
) -> Result<String> {
    // A fixture marker establishes test ordering only; it grants no host authority.
    loop {
        let (sender, receiver) = mpsc::channel();
        view.evaluate_javascript("String(window.marker)", move |result| {
            let _ = sender.send(result);
        });
        match receive(servo, deadline, receiver)? {
            Ok(JSValue::String(marker)) if markers.contains(&marker.as_str()) => {
                return Ok(marker);
            }
            Ok(JSValue::String(_))
            | Err(JavaScriptEvaluationError::StaleDocument)
            | Err(JavaScriptEvaluationError::WebViewNotReady)
            | Err(JavaScriptEvaluationError::DocumentNotFound) => {}
            other => anyhow::bail!("Unexpected navigation marker result: {other:?}"),
        }
        thread::park_timeout(Duration::from_millis(1));
    }
}

fn accept_loopback(listener: &TcpListener, deadline: Instant) -> Result<std::net::TcpStream> {
    loop {
        match listener.accept() {
            Ok((stream, _)) => {
                // Accepted sockets can inherit the listener's nonblocking mode on macOS.
                stream.set_nonblocking(false)?;
                stream.set_read_timeout(Some(Duration::from_secs(2)))?;
                stream.set_write_timeout(Some(Duration::from_secs(2)))?;
                return Ok(stream);
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                ensure!(
                    Instant::now() < deadline,
                    "Loopback fixture deadline exceeded"
                );
                thread::sleep(Duration::from_millis(1));
            }
            Err(error) => return Err(error.into()),
        }
    }
}

fn read_loopback_request(stream: &mut std::net::TcpStream) -> Result<String> {
    let mut request = Vec::new();
    while !request.ends_with(b"\r\n\r\n") {
        let mut byte = [0];
        stream.read_exact(&mut byte)?;
        request.push(byte[0]);
        ensure!(request.len() <= 16384, "Oversized loopback request");
    }
    Ok(String::from_utf8_lossy(&request).into_owned())
}

// Serve the parsing document twice. The first response sends its headers and a partial body,
// then waits for the release signal before it sends the rest. The second response is complete.
// The worker reports whether the socket accepted the held tail, not whether Servo read it.
fn partial_fixture(
    head: String,
) -> Result<(u16, mpsc::Sender<()>, thread::JoinHandle<Result<bool>>)> {
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let port = listener.local_addr()?.port();
    listener.set_nonblocking(true)?;
    let (release, released) = mpsc::channel();
    let worker = thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(60);
        let expected = format!("GET {PARTIAL_PATH} HTTP/1.1\r\n");
        let mut stream = accept_loopback(&listener, deadline)?;
        ensure!(
            read_loopback_request(&mut stream)?.starts_with(&expected),
            "Unexpected partial request"
        );
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{head}",
            head.len() + PARTIAL_TAIL.len()
        )?;
        stream.flush()?;
        released.recv_timeout(Duration::from_secs(30))?;
        let tail_delivered = stream
            .write_all(PARTIAL_TAIL.as_bytes())
            .and_then(|()| stream.flush())
            .is_ok();
        drop(stream);
        let mut stream = accept_loopback(&listener, deadline)?;
        ensure!(
            read_loopback_request(&mut stream)?.starts_with(&expected),
            "Unexpected reload request"
        );
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{PARTIAL_RELOAD}",
            PARTIAL_RELOAD.len()
        )?;
        Ok(tail_delivered)
    });
    Ok((port, release, worker))
}

// Serve an optional parent page, then the stalled document. The stalled response sends its
// headers and the head of its body, then waits for the release signal before it sends the tail.
// The worker reports whether the socket accepted the held tail, not whether Servo read it.
fn stalled_document_fixture(
    path: &'static str,
    head: String,
    parent: Option<(&'static str, String)>,
) -> Result<(u16, mpsc::Sender<()>, thread::JoinHandle<Result<bool>>)> {
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let port = listener.local_addr()?.port();
    listener.set_nonblocking(true)?;
    let (release, released) = mpsc::channel();
    let worker = thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(60);
        if let Some((parent_path, body)) = parent {
            let mut stream = accept_loopback(&listener, deadline)?;
            ensure!(
                read_loopback_request(&mut stream)?
                    .starts_with(&format!("GET {parent_path} HTTP/1.1\r\n")),
                "Unexpected parser-active open parent request"
            );
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )?;
            stream.flush()?;
        }
        let expected = format!("GET {path} HTTP/1.1\r\n");
        let mut stream = accept_loopback(&listener, deadline)?;
        ensure!(
            read_loopback_request(&mut stream)?.starts_with(&expected),
            "Unexpected parser-active open request"
        );
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{head}",
            head.len() + ACTIVE_OPEN_TAIL.len()
        )?;
        stream.flush()?;
        released.recv_timeout(Duration::from_secs(30))?;
        Ok(stream
            .write_all(ACTIVE_OPEN_TAIL.as_bytes())
            .and_then(|()| stream.flush())
            .is_ok())
    });
    Ok((port, release, worker))
}

#[derive(Clone, Copy)]
enum PartialFailure {
    BeforeParse,
    ParserBlocked,
}

impl PartialFailure {
    fn name(self) -> &'static str {
        match self {
            Self::BeforeParse => "headers-before-parse-failure",
            Self::ParserBlocked => "parser-blocked-failure",
        }
    }

    fn head(self) -> String {
        let head = format!("<!doctype html><h1>partial</h1>{PARTIAL_SCRIPT}");
        match self {
            Self::BeforeParse => {
                assert!(head.len() < SNIFF_BYTES);
                head
            }
            // Pad with a comment so the parser starts before the withheld script.
            Self::ParserBlocked => format!(
                "<!doctype html><!--{}--><h1>partial</h1>{PARTIAL_SCRIPT}{PARTIAL_BLOCKED}",
                "p".repeat(SNIFF_BYTES)
            ),
        }
    }
}

fn partial_failure(
    servo: &Servo,
    context: Rc<dyn RenderingContext>,
    deadline: Instant,
    engine_errors: &BackendErrors,
    variant: PartialFailure,
) -> Result<String> {
    let delegate = Rc::new(Delegate::default());
    let view = WebViewBuilder::new(servo, context)
        .url(url::Url::parse(&format!("{ORIGIN}/partial-source"))?)
        .delegate(delegate.clone())
        .build();
    drive_until(servo, deadline, || delegate.loads.get() > 0)?;
    let source = identity(servo, &view, deadline)?;
    let (port, release, worker) = partial_fixture(variant.head())?;
    delegate.loopback_port.set(port);
    let origin = format!("http://127.0.0.1:{port}");
    view.load(url::Url::parse(&format!("{origin}{PARTIAL_PATH}"))?);
    drive_until(servo, deadline, || {
        delegate.active.get().is_some_and(|id| id != source)
    })?;
    let expected_state = match variant {
        PartialFailure::BeforeParse => "null:undefined",
        PartialFailure::ParserBlocked => {
            wait_marker(servo, &view, deadline, PARTIAL_PATH)?;
            // Servo's prefetch tokenizer requests the script once, and the blocked parser
            // requests it again. Both requests stay withheld.
            drive_until(servo, deadline, || {
                delegate
                    .held
                    .borrow()
                    .iter()
                    .filter(|load| load.request().url.path() == "/held-parser-script")
                    .count()
                    == 2
            })?;
            "loading:true"
        }
    };
    let failed = identity(servo, &view, deadline)?;
    ensure!(
        failed != source && delegate.active.get() == Some(failed),
        "Partial response did not activate a new document"
    );
    // Before parsing there is no DOM and no script has run. A blocked parser has run the
    // first script but has not reached the element after the withheld script.
    let state = scoped(
        servo,
        &view,
        deadline,
        failed,
        match variant {
            PartialFailure::BeforeParse => {
                "String(document.documentElement) + ':' + String(window.marker)"
            }
            PartialFailure::ParserBlocked => {
                "document.readyState + ':' + (document.getElementById('after-script') === null)"
            }
        },
    )?;
    text(state, failed, expected_state)?;
    let ticket = delegate.ticket(failed)?;
    let reply = scoped(servo, &view, deadline, failed, "'before-partial-failure'")?;
    ensure!(reply.is_ok(), "Partial response control failed");
    // The constellation forwards both messages in order, so the unwind precedes these requests.
    view.crash_script_thread_for_document_scope_probe();
    let audit = CleanupAudit::queue(&view, Some(failed), &delegate, false);
    drive_until(servo, deadline, || audit.calls.get() == 8)?;
    audit.check()?;
    drive_until(servo, deadline, || delegate.crashed.get())?;
    ensure!(
        view.pending_evaluations_for_document_scope_probe() == 0,
        "Partial response failure retained callbacks"
    );
    delegate.reject(ticket, reply)?;
    drive_until(servo, deadline, || {
        delegate.active.get().is_some_and(|id| id != failed)
    })?;
    let crash = identity(servo, &view, deadline)?;
    crash_page(
        servo,
        &view,
        deadline,
        crash,
        "S1 probe actual script-thread panic",
    )?;
    // Late response data for the failed document must not reach any live document.
    let errors_before_release = engine_errors.0.borrow().len();
    let held = delegate.held.take();
    let expected_held = match variant {
        PartialFailure::BeforeParse => 0,
        PartialFailure::ParserBlocked => 2,
    };
    ensure!(
        held.len() == expected_held,
        "Unexpected withheld subresources: {:?}",
        held.iter()
            .map(|load| (load.request().url.to_string(), load.request().destination))
            .collect::<Vec<_>>()
    );
    for load in held {
        let url = load.request().url.clone();
        let mut late = load.intercept(WebResourceResponse::new(url));
        late.send_body_data(b"window.marker='late-script'".to_vec());
        late.finish();
    }
    release.send(())?;
    let settle = Instant::now() + Duration::from_millis(300);
    drive_until(servo, deadline, || Instant::now() >= settle)?;
    ensure!(
        identity(servo, &view, deadline)? == crash,
        "Late response data replaced the crash document"
    );
    crash_page(
        servo,
        &view,
        deadline,
        crash,
        "S1 probe actual script-thread panic",
    )?;
    ensure!(
        !delegate.events.borrow().iter().any(|event| matches!(
            event,
            DocumentLifecycle::DomReady(id) | DocumentLifecycle::LoadComplete(id) if *id == failed
        )),
        "The failed partial document reported readiness"
    );
    ensure!(
        delegate.crash_reasons.borrow().len() == 1,
        "Late response data caused another failure"
    );
    let late_errors = engine_errors.0.borrow()[errors_before_release..].to_vec();
    ensure!(
        late_errors.is_empty(),
        "Late response data raised engine errors: {late_errors:?}"
    );
    stale(scoped(servo, &view, deadline, failed, "'obsolete'")?)?;
    // Reload restores the failed load. The fixture's second response is complete.
    view.reload();
    drive_until(servo, deadline, || {
        delegate.active.get().is_some_and(|id| id != crash)
    })?;
    wait_marker(servo, &view, deadline, PARTIAL_PATH)?;
    let reloaded = identity(servo, &view, deadline)?;
    text(
        scoped(servo, &view, deadline, reloaded, "String(window.origin)")?,
        reloaded,
        &origin,
    )?;
    let tail_delivered = worker
        .join()
        .map_err(|_| anyhow::anyhow!("Partial fixture panicked"))??;
    delegate.loopback_port.set(0);
    load(servo, &view, deadline, "/after-partial-failure")?;
    let recovered = identity(servo, &view, deadline)?;
    text(
        scoped(servo, &view, deadline, recovered, "'partial-recovered'")?,
        recovered,
        "partial-recovered",
    )?;
    ensure!(
        audit.calls.get() == 8,
        "Partial failure recovery repeated callbacks"
    );
    Ok(format!(
        "active document unwound, 8 callbacks released, late data ignored, tail_delivered={tail_delivered}, reload and new URL recover"
    ))
}

// Poll a scoped evaluation until it returns the expected text. The script must not throw.
fn wait_text(
    servo: &Servo,
    view: &WebView,
    deadline: Instant,
    document: DocumentIdentity,
    script: &str,
    expected: &str,
) -> Result<()> {
    loop {
        let result = scoped(servo, view, deadline, document, script)?;
        if matches!(&result, Ok(reply) if reply.value == JSValue::String(expected.into())) {
            return text(result, document, expected);
        }
        ensure!(result.is_ok(), "Polled evaluation failed: {result:?}");
        thread::park_timeout(Duration::from_millis(1));
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Construction {
    // The view's initial `about:blank` document.
    AboutBlank,
    // `document.write` into that document opens a script-created parser.
    AboutBlankWrite,
    // A `srcdoc` child shares the parent's script thread and waits for a withheld script.
    Srcdoc,
    // A parser-inserted script writes a withheld script during the initial parse.
    DocumentWrite,
    // `document.open` resets a complete document, and the written script is withheld.
    OpenWrite,
}

impl Construction {
    fn name(self) -> &'static str {
        match self {
            Self::AboutBlank => "about-blank-failure",
            Self::AboutBlankWrite => "about-blank-write-failure",
            Self::Srcdoc => "srcdoc-parser-blocked-failure",
            Self::DocumentWrite => "document-write-parser-blocked-failure",
            Self::OpenWrite => "document-open-write-failure",
        }
    }

    fn blank(self) -> bool {
        matches!(self, Self::AboutBlank | Self::AboutBlankWrite)
    }

    fn source(self) -> String {
        match self {
            Self::AboutBlank | Self::AboutBlankWrite => "about:blank".into(),
            Self::Srcdoc => format!("{ORIGIN}{SRCDOC_PARENT}"),
            Self::DocumentWrite => format!("{ORIGIN}{WRITE_PARENT}"),
            Self::OpenWrite => format!("{ORIGIN}{OPEN_WRITE_SOURCE}"),
        }
    }

    // A script that resets the complete source document and leaves its parser blocked.
    fn reset(self) -> Option<String> {
        match self {
            // The opaque `about:blank` document has no base for a relative script URL.
            Self::AboutBlankWrite => Some(format!(
                "document.write(\"<h1>written</h1><script src='{ORIGIN}/held-blank-script'><\\/script><p id='after-script'>\");'written'"
            )),
            Self::OpenWrite => Some(
                "document.open();document.write(\"<h1>written</h1><script src='/held-open-script'><\\/script><p id='after-script'>\");'written'".into(),
            ),
            _ => None,
        }
    }

    // Lifecycle readiness events for the failed document before the unwind.
    fn readiness(self) -> &'static [&'static str] {
        match self {
            Self::AboutBlank => &["dom-ready", "load-complete"],
            // The parent finishes parsing, but its load event waits for the blocked child.
            Self::Srcdoc => &["dom-ready"],
            Self::AboutBlankWrite | Self::DocumentWrite | Self::OpenWrite => &[],
        }
    }

    fn held_path(self) -> Option<&'static str> {
        match self {
            Self::AboutBlank => None,
            Self::AboutBlankWrite => Some("/held-blank-script"),
            Self::Srcdoc => Some("/held-srcdoc-script"),
            Self::DocumentWrite => Some("/held-write-script"),
            Self::OpenWrite => Some("/held-open-script"),
        }
    }

    fn state(self) -> (&'static str, &'static str) {
        match self {
            Self::AboutBlank => (
                "String(location.href) + ':' + document.readyState",
                "about:blank:complete",
            ),
            Self::AboutBlankWrite | Self::OpenWrite => (
                "document.readyState + ':' + (document.getElementById('after-script') === null) + ':' + document.querySelector('h1').textContent",
                "loading:true:written",
            ),
            // Synchronous access to the child proves that it shares the parent's script thread.
            Self::Srcdoc => (
                "(() => { const child = frames[0]; return String(child.location.href) + ':' + child.document.readyState + ':' + (child.document.getElementById('after-srcdoc') === null) + ':' + child.marker; })()",
                "about:srcdoc:loading:true:srcdoc-child",
            ),
            Self::DocumentWrite => (
                "document.readyState + ':' + (document.getElementById('after-write') === null)",
                "loading:true",
            ),
        }
    }

    // The reloaded document must be the original load, not the reset or failed state.
    fn reloaded(self) -> (&'static str, &'static str) {
        match self {
            Self::AboutBlank | Self::AboutBlankWrite => (
                "String(location.href) + ':' + document.querySelector('h1') + ':' + String(window.heldServed)",
                "about:blank:null:undefined",
            ),
            Self::Srcdoc => (
                "(() => { try { const child = frames[0]; return String(child.document.getElementById('after-srcdoc') !== null) + ':' + child.heldServed; } catch (error) { return 'pending'; } })()",
                "true:1",
            ),
            Self::DocumentWrite => (
                "String(document.getElementById('after-write') !== null) + ':' + window.heldServed",
                "true:1",
            ),
            Self::OpenWrite => (
                "String(document.querySelector('h1') && document.querySelector('h1').textContent) + ':' + (document.getElementById('after-script') === null) + ':' + String(window.heldServed)",
                "/open-write-source:true:undefined",
            ),
        }
    }
}

fn construction_failure(
    servo: &Servo,
    context: Rc<dyn RenderingContext>,
    deadline: Instant,
    engine_errors: &BackendErrors,
    survivor: (&WebView, DocumentIdentity),
    variant: Construction,
) -> Result<String> {
    let reason = "S1 probe actual script-thread panic";
    let delegate = Rc::new(Delegate::default());
    let view = WebViewBuilder::new(servo, context)
        .url(url::Url::parse(&variant.source())?)
        .delegate(delegate.clone())
        .build();
    match variant {
        Construction::AboutBlank | Construction::AboutBlankWrite | Construction::OpenWrite => {
            drive_until(servo, deadline, || delegate.loads.get() > 0)?
        }
        // The load event waits for the blocked script, so wait for activation and the marker.
        // Before activation, the view has no top browsing context.
        Construction::Srcdoc | Construction::DocumentWrite => {
            drive_until(servo, deadline, || delegate.active.get().is_some())?;
            let marker = if variant == Construction::Srcdoc {
                SRCDOC_PARENT
            } else {
                WRITE_PARENT
            };
            wait_marker(servo, &view, deadline, marker)?
        }
    }
    let source = identity(servo, &view, deadline)?;
    if let Some(reset) = variant.reset() {
        // The reset allocates a fresh incarnation, so the engine rejects this result.
        stale(scoped(servo, &view, deadline, source, &reset)?)?;
    }
    let held_count = |delegate: &Delegate| {
        delegate
            .held
            .borrow()
            .iter()
            .filter(|load| Some(load.request().url.path()) == variant.held_path())
            .count()
    };
    if variant.held_path().is_some() {
        drive_until(servo, deadline, || held_count(&delegate) > 0)?;
    }
    let failed = identity(servo, &view, deadline)?;
    ensure!(
        delegate.active.get() == Some(failed),
        "Construction fixture did not activate its document"
    );
    ensure!(
        (failed != source) == variant.reset().is_some(),
        "Unexpected construction reset: source={source:?}, failed={failed:?}"
    );
    if variant.reset().is_some() {
        ensure!(
            failed.pipeline_id() == source.pipeline_id(),
            "Construction reset changed the pipeline"
        );
    }
    let (state, expected_state) = variant.state();
    text(
        scoped(servo, &view, deadline, failed, state)?,
        failed,
        expected_state,
    )?;
    let readiness = || -> Vec<&'static str> {
        delegate
            .events
            .borrow()
            .iter()
            .filter_map(|event| match event {
                DocumentLifecycle::DomReady(id) if *id == failed => Some("dom-ready"),
                DocumentLifecycle::LoadComplete(id) if *id == failed => Some("load-complete"),
                _ => None,
            })
            .collect()
    };
    // The parent's readiness event can follow the child's construction.
    drive_until(servo, deadline, || {
        readiness().len() >= variant.readiness().len()
    })?;
    ensure!(
        readiness() == variant.readiness(),
        "Unexpected readiness before the failure: {:?}",
        readiness()
    );
    let ticket = delegate.ticket(failed)?;
    let reply = scoped(
        servo,
        &view,
        deadline,
        failed,
        "'before-construction-failure'",
    )?;
    ensure!(reply.is_ok(), "Construction failure control failed");
    // The constellation forwards both messages in order, so the unwind precedes these requests.
    view.crash_script_thread_for_document_scope_probe();
    let audit = CleanupAudit::queue(&view, Some(failed), &delegate, false);
    drive_until(servo, deadline, || audit.calls.get() == 8)?;
    audit.check()?;
    drive_until(servo, deadline, || delegate.crashed.get())?;
    ensure!(
        view.pending_evaluations_for_document_scope_probe() == 0,
        "Construction failure retained callbacks"
    );
    delegate.reject(ticket, reply)?;
    drive_until(servo, deadline, || {
        delegate.active.get().is_some_and(|id| id != failed)
    })?;
    let crash = identity(servo, &view, deadline)?;
    let check_crash = || -> Result<()> {
        // Servo applies the crash page's sandboxing flags only on its error-page path.
        // It loads `about:blank` without the crash fetch, as an ordinary blank document
        // with an opaque origin that runs inserted scripts. The error page runs none.
        let (scripting, expected) = if variant.blank() {
            (
                format!(
                    "String(location.href) + '|' + String(window.origin) + '|' + document.documentElement.textContent.includes({reason:?}) + '|' + {INSERTED_SCRIPT}"
                ),
                "about:blank|null|false|true",
            )
        } else {
            crash_page(servo, &view, deadline, crash, reason)?;
            (
                format!("String(window.origin) + ':' + {INSERTED_SCRIPT}"),
                "null:undefined",
            )
        };
        text(
            scoped(servo, &view, deadline, crash, &scripting)?,
            crash,
            expected,
        )
    };
    check_crash()?;
    let errors_before_release = engine_errors.0.borrow().len();
    let held = delegate.held.take();
    ensure!(
        held.len() == usize::from(variant.held_path().is_some())
            && held
                .iter()
                .all(|load| Some(load.request().url.path()) == variant.held_path()),
        "Unexpected withheld requests: {:?}",
        held.iter()
            .map(|load| load.request().url.to_string())
            .collect::<Vec<_>>()
    );
    // Late script data for the failed document must not reach any live document.
    for load in held {
        let url = load.request().url.clone();
        let mut late = load.intercept(WebResourceResponse::new(url));
        late.send_body_data(b"window.marker='late-script'".to_vec());
        late.finish();
    }
    let settle = Instant::now() + Duration::from_millis(300);
    drive_until(servo, deadline, || Instant::now() >= settle)?;
    ensure!(
        identity(servo, &view, deadline)? == crash,
        "Late script data replaced the crash document"
    );
    check_crash()?;
    ensure!(
        readiness() == variant.readiness(),
        "The failed document reported readiness after the failure"
    );
    ensure!(
        delegate.crash_reasons.borrow().as_slice() == [reason],
        "Unexpected failure notifications: {:?}",
        delegate.crash_reasons.borrow()
    );
    let late_errors = engine_errors.0.borrow()[errors_before_release..].to_vec();
    ensure!(
        late_errors.is_empty(),
        "Late script data raised engine errors: {late_errors:?}"
    );
    stale(scoped(servo, &view, deadline, failed, "'obsolete'")?)?;
    stale(scoped(servo, &view, deadline, source, "'obsolete'")?)?;
    // Reload restores the original load. Withheld paths are now served.
    delegate.serve_held.set(true);
    view.reload();
    drive_until(servo, deadline, || {
        delegate.active.get().is_some_and(|id| id != crash)
    })?;
    let reloaded = identity(servo, &view, deadline)?;
    ensure!(
        reloaded != failed && reloaded != source,
        "Reload revived an obsolete scope"
    );
    if variant.blank() {
        text(
            scoped(
                servo,
                &view,
                deadline,
                reloaded,
                &format!("String(window.origin) + '|' + {INSERTED_SCRIPT}"),
            )?,
            reloaded,
            "null|true",
        )?;
    } else {
        text(
            scoped(servo, &view, deadline, reloaded, "String(window.origin)")?,
            reloaded,
            ORIGIN,
        )?;
    }
    // A fetched reload activates at its response headers, before the parser runs.
    // Wait for the original page's marker before the state check.
    match variant {
        Construction::Srcdoc => wait_marker(servo, &view, deadline, SRCDOC_PARENT)?,
        Construction::DocumentWrite => wait_marker(servo, &view, deadline, WRITE_PARENT)?,
        Construction::OpenWrite => wait_marker(servo, &view, deadline, OPEN_WRITE_SOURCE)?,
        Construction::AboutBlank | Construction::AboutBlankWrite => {}
    }
    let (reloaded_state, expected_reloaded) = variant.reloaded();
    wait_text(
        servo,
        &view,
        deadline,
        reloaded,
        reloaded_state,
        expected_reloaded,
    )?;
    load(servo, &view, deadline, "/after-construction-failure")?;
    let recovered = identity(servo, &view, deadline)?;
    text(
        scoped(
            servo,
            &view,
            deadline,
            recovered,
            "'construction-recovered'",
        )?,
        recovered,
        "construction-recovered",
    )?;
    let (survivor, survivor_document) = survivor;
    text(
        scoped(
            servo,
            survivor,
            deadline,
            survivor_document,
            "'construction-survivor'",
        )?,
        survivor_document,
        "construction-survivor",
    )?;
    ensure!(
        audit.calls.get() == 8,
        "Construction failure recovery repeated callbacks"
    );
    Ok(format!(
        "{}, 8 callbacks released, {}, reload and new URL recover, survivor usable",
        match variant {
            Construction::AboutBlank => "initial about:blank unwound",
            Construction::AboutBlankWrite => "about:blank parser blocked by document.write",
            Construction::Srcdoc => "srcdoc child parser blocked in the parent's thread",
            Construction::DocumentWrite => "parser blocked by a written script",
            Construction::OpenWrite => "document.open parser blocked by a written script",
        },
        match variant {
            Construction::AboutBlank => "blank crash document with origin null runs scripts",
            Construction::AboutBlankWrite =>
                "late script ignored, blank crash document with origin null runs scripts",
            _ => "late script ignored, sandboxed error page",
        }
    ))
}

// A `javascript:` URL result replaces the document in a new pipeline. Its load data keeps
// the result and the source document's URL. The experimental patch drops the result from the
// crash load, so crash recovery fetches the error page, and reload fetches the source URL.
fn javascript_url_failure(
    servo: &Servo,
    context: Rc<dyn RenderingContext>,
    deadline: Instant,
    survivor: (&WebView, DocumentIdentity),
) -> Result<String> {
    let reason = "S1 probe actual script-thread panic";
    let result_marker = "js-crash-source";
    let delegate = Rc::new(Delegate::default());
    let view = WebViewBuilder::new(servo, context)
        .url(url::Url::parse(&format!("{ORIGIN}{JS_SOURCE}"))?)
        .delegate(delegate.clone())
        .build();
    drive_until(servo, deadline, || delegate.loads.get() > 0)?;
    let source = identity(servo, &view, deadline)?;
    evaluate(
        servo,
        &view,
        deadline,
        "location.href=\"javascript:'<h1>JS crash source</h1><script>window.marker=\\\"js-crash-source\\\"</script>'\";'scheduled'",
    )?;
    wait_marker(servo, &view, deadline, result_marker)?;
    let failed = identity(servo, &view, deadline)?;
    ensure!(
        failed != source
            && failed.pipeline_id() != source.pipeline_id()
            && delegate.active.get() == Some(failed),
        "The JavaScript URL result did not replace the document in a new pipeline"
    );
    let ticket = delegate.ticket(failed)?;
    let reply = scoped(
        servo,
        &view,
        deadline,
        failed,
        "'before-javascript-url-failure'",
    )?;
    ensure!(reply.is_ok(), "JavaScript URL failure control failed");
    view.crash_script_thread_for_document_scope_probe();
    let audit = CleanupAudit::queue(&view, Some(failed), &delegate, false);
    drive_until(servo, deadline, || audit.calls.get() == 8)?;
    audit.check()?;
    drive_until(servo, deadline, || delegate.crashed.get())?;
    ensure!(
        delegate.crash_reasons.borrow().as_slice() == [reason],
        "Unexpected failure notifications: {:?}",
        delegate.crash_reasons.borrow()
    );
    ensure!(
        view.pending_evaluations_for_document_scope_probe() == 0,
        "JavaScript URL failure retained callbacks"
    );
    delegate.reject(ticket, reply)?;
    drive_until(servo, deadline, || {
        delegate.active.get().is_some_and(|id| id != failed)
    })?;
    let crash = identity(servo, &view, deadline)?;
    // The crash document is Servo's error page with the failure reason. It keeps the
    // document's URL, has an opaque origin, runs no scripts, and omits the JavaScript result.
    crash_page(servo, &view, deadline, crash, reason)?;
    let result_text = "JS crash source";
    text(
        scoped(
            servo,
            &view,
            deadline,
            crash,
            &format!(
                "String(location.href) + '|' + String(window.origin) + '|' + String(window.marker) + '|' + document.documentElement.textContent.includes({result_text:?}) + '|' + {INSERTED_SCRIPT}"
            ),
        )?,
        crash,
        &format!("{ORIGIN}{JS_SOURCE}|null|undefined|false|undefined"),
    )?;
    // The crash fetch skips interception. Only the initial load requested the source page.
    ensure!(
        delegate.javascript_source_requests.borrow().as_slice() == [false],
        "Unexpected source page requests before reload: {:?}",
        delegate.javascript_source_requests.borrow()
    );
    stale(scoped(servo, &view, deadline, failed, "'obsolete'")?)?;
    stale(scoped(servo, &view, deadline, source, "'obsolete'")?)?;
    // Reload fetches the document's URL, which is the source page's URL, as a script-thread
    // reload of the result would. A fetched reload activates at its response headers, so wait
    // for either page's marker before the check.
    view.reload();
    drive_until(servo, deadline, || {
        delegate.active.get().is_some_and(|id| id != crash)
    })?;
    wait_any_marker(servo, &view, deadline, &[JS_SOURCE, result_marker])?;
    let reloaded = identity(servo, &view, deadline)?;
    ensure!(
        reloaded != crash && reloaded != failed && reloaded != source,
        "Reload revived an obsolete scope"
    );
    text(
        scoped(
            servo,
            &view,
            deadline,
            reloaded,
            &format!(
                "String(location.href) + '|' + String(window.origin) + '|' + document.querySelector('h1').textContent + '|' + String(window.marker) + '|' + document.documentElement.textContent.includes({result_text:?}) + '|' + document.documentElement.textContent.includes({reason:?}) + '|' + {INSERTED_SCRIPT}"
            ),
        )?,
        reloaded,
        &format!("{ORIGIN}{JS_SOURCE}|{ORIGIN}|{JS_SOURCE}|{JS_SOURCE}|false|false|true"),
    )?;
    // The reload request omits the `Content-Type` header that described the JavaScript result.
    ensure!(
        delegate.javascript_source_requests.borrow().as_slice() == [false, false],
        "Unexpected source page requests after reload: {:?}",
        delegate.javascript_source_requests.borrow()
    );
    stale(scoped(servo, &view, deadline, crash, "'obsolete'")?)?;
    load(servo, &view, deadline, "/after-javascript-url-failure")?;
    let recovered = identity(servo, &view, deadline)?;
    text(
        scoped(
            servo,
            &view,
            deadline,
            recovered,
            "'javascript-url-recovered'",
        )?,
        recovered,
        "javascript-url-recovered",
    )?;
    let (survivor, survivor_document) = survivor;
    text(
        scoped(
            servo,
            survivor,
            deadline,
            survivor_document,
            "'javascript-url-survivor'",
        )?,
        survivor_document,
        "javascript-url-survivor",
    )?;
    ensure!(
        audit.calls.get() == 8,
        "JavaScript URL failure recovery repeated callbacks"
    );
    Ok("8 callbacks released, error page with origin null runs no scripts and omits the JavaScript result, reload fetches the source page with its origin and scripts and no result header, new URL recovers, survivor usable".into())
}

// A `javascript:` URL result replaces its source page's history entry. A later page then
// fails. Recovery would mark the result's entry for reload with load data that keeps the
// result. The experimental patch drops that entry, so back and forward never reach it.
fn javascript_url_history_failure(
    servo: &Servo,
    context: Rc<dyn RenderingContext>,
    deadline: Instant,
    survivor: (&WebView, DocumentIdentity),
) -> Result<String> {
    let reason = "S1 probe actual script-thread panic";
    let start = "/javascript-url-history-start";
    let source = "/javascript-url-history-source";
    let next = "/javascript-url-history-next";
    let result_marker = "js-history-result";
    let result_text = "JS history result";
    let delegate = Rc::new(Delegate::default());
    let view = WebViewBuilder::new(servo, context)
        .url(url::Url::parse(&format!("{ORIGIN}{start}"))?)
        .delegate(delegate.clone())
        .build();
    drive_until(servo, deadline, || delegate.loads.get() > 0)?;
    wait_marker(servo, &view, deadline, start)?;
    let first = identity(servo, &view, deadline)?;
    load(servo, &view, deadline, source)?;
    let source_document = identity(servo, &view, deadline)?;
    evaluate(
        servo,
        &view,
        deadline,
        "location.href=\"javascript:'<h1>JS history result</h1><script>window.marker=\\\"js-history-result\\\"</script>'\";'scheduled'",
    )?;
    wait_marker(servo, &view, deadline, result_marker)?;
    let result = identity(servo, &view, deadline)?;
    ensure!(
        result != source_document && result.pipeline_id() != source_document.pipeline_id(),
        "The JavaScript URL result did not replace the document in a new pipeline"
    );
    // The result replaces the source page's entry, as a `javascript:` URL navigation must.
    text(
        scoped(
            servo,
            &view,
            deadline,
            result,
            "String(history.length) + '|' + String(location.href)",
        )?,
        result,
        &format!("2|{ORIGIN}{source}"),
    )?;
    load(servo, &view, deadline, next)?;
    let failed = identity(servo, &view, deadline)?;
    text(
        scoped(servo, &view, deadline, failed, "String(history.length)")?,
        failed,
        "3",
    )?;
    // The result's document is now an inactive history entry in the failed event loop.
    view.crash_script_thread_for_document_scope_probe();
    drive_until(servo, deadline, || delegate.crashed.get())?;
    ensure!(
        delegate.crash_reasons.borrow().as_slice() == [reason],
        "Unexpected failure notifications: {:?}",
        delegate.crash_reasons.borrow()
    );
    drive_until(servo, deadline, || {
        delegate.active.get().is_some_and(|id| id != failed)
    })?;
    let crash = identity(servo, &view, deadline)?;
    crash_page(servo, &view, deadline, crash, reason)?;
    // Back must reach the start page. The result's entry is gone.
    let traversal = view.go_back(1);
    drive_until(servo, deadline, || {
        delegate.traversals.borrow().contains(&traversal)
    })?;
    let reached = wait_any_marker(servo, &view, deadline, &[start, source, result_marker])?;
    ensure!(
        reached == start,
        "Back after crash recovery reached {reached:?} instead of the start page"
    );
    let back = identity(servo, &view, deadline)?;
    ensure!(
        back != first && back != crash,
        "Back revived an obsolete scope"
    );
    let page = format!(
        "String(history.length) + '|' + String(location.href) + '|' + String(window.origin) + '|' + document.documentElement.textContent.includes({result_text:?})"
    );
    text(
        scoped(servo, &view, deadline, back, &page)?,
        back,
        &format!("2|{ORIGIN}{start}|{ORIGIN}|false"),
    )?;
    // Forward restores the crash page, not the result.
    let traversal = view.go_forward(1);
    drive_until(servo, deadline, || {
        delegate.traversals.borrow().contains(&traversal)
    })?;
    drive_until(servo, deadline, || {
        delegate.active.get().is_some_and(|id| id != back)
    })?;
    let forward = identity(servo, &view, deadline)?;
    ensure!(
        forward != crash && forward != back && forward != result,
        "Forward revived an obsolete scope"
    );
    crash_page(servo, &view, deadline, forward, reason)?;
    text(
        scoped(
            servo,
            &view,
            deadline,
            forward,
            &format!(
                "String(history.length) + '|' + String(window.marker) + '|' + document.documentElement.textContent.includes({result_text:?})"
            ),
        )?,
        forward,
        "2|undefined|false",
    )?;
    // Back once more reaches the start page again.
    let traversal = view.go_back(1);
    drive_until(servo, deadline, || {
        delegate.traversals.borrow().contains(&traversal)
    })?;
    let reached = wait_any_marker(servo, &view, deadline, &[start, source, result_marker])?;
    ensure!(
        reached == start,
        "Second back reached {reached:?} instead of the start page"
    );
    let again = identity(servo, &view, deadline)?;
    text(
        scoped(servo, &view, deadline, again, &page)?,
        again,
        &format!("2|{ORIGIN}{start}|{ORIGIN}|false"),
    )?;
    for obsolete in [first, source_document, result, failed, crash, back, forward] {
        if obsolete != again {
            stale(scoped(servo, &view, deadline, obsolete, "'obsolete'")?)?;
        }
    }
    load(
        servo,
        &view,
        deadline,
        "/after-javascript-url-history-failure",
    )?;
    let recovered = identity(servo, &view, deadline)?;
    text(
        scoped(
            servo,
            &view,
            deadline,
            recovered,
            "'javascript-url-history-recovered'",
        )?,
        recovered,
        "javascript-url-history-recovered",
    )?;
    ensure!(
        delegate.crash_reasons.borrow().len() == 1 && delegate.frame_failures.borrow().is_empty(),
        "History traversal caused another failure"
    );
    let (survivor, survivor_document) = survivor;
    text(
        scoped(
            servo,
            survivor,
            deadline,
            survivor_document,
            "'javascript-url-history-survivor'",
        )?,
        survivor_document,
        "javascript-url-history-survivor",
    )?;
    Ok("result replaced the source entry, a later page failed, recovery dropped the result's entry, history kept two entries, back reached the start page, forward restored the crash page, the result never rendered again, new URL recovers, survivor usable".into())
}

// A `javascript:` URL result that history eviction closes, outside crash recovery. The result
// replaces the first entry. A session history limit of one closes the oldest entry's pipeline
// when a third page loads, and back rebuilds it from the load data that eviction stored. The
// experimental patch drops the result from that load data, as it does for the crash load. The
// result's markup has a marker, an image of the fixture's site, and a console message. A new
// image request, marker, or message shows that the result rendered again.
const JS_EVICT_SOURCE: &str = "/js-evict-source";
const JS_EVICT_SECOND: &str = "/js-evict-second";
const JS_EVICT_THIRD: &str = "/js-evict-third";
const JS_EVICT_IMAGE: &str = "/js-evict-result-image";
const JS_EVICT_RESULT: &str = "js-evict-result";
const JS_EVICT_MESSAGE: &str = "js-evict-result-ran";
const JS_EVICT_TEXT: &str = "JS evict result";
// Whether back to the evicted entry renders the result again. The patch without the eviction drop
// stores the result in the entry's load data, and back renders it again (the recorded baseline of
// 2026-12-03). The owner decided on 2026-12-06 that eviction and discard drop the result, as
// crash recovery does, so the patch drops it and back fetches the entry's own URL.
const EVICTED_RESULT_RENDERS_AGAIN: bool = false;
const JS_EVICT_URL: &str = r#"javascript:'<h1>JS evict result</h1><img src=/js-evict-result-image><script>window.marker="js-evict-result";console.log("js-evict-result-ran")<\/script>'"#;

fn javascript_url_evicted_entry(
    servo: &Servo,
    context: Rc<dyn RenderingContext>,
    deadline: Instant,
    survivor: (&WebView, DocumentIdentity),
) -> Result<String> {
    let delegate = Rc::new(Delegate::default());
    let view = WebViewBuilder::new(servo, context)
        .url(url::Url::parse(&format!("{ORIGIN}{JS_EVICT_SOURCE}"))?)
        .delegate(delegate.clone())
        .build();
    drive_until(servo, deadline, || delegate.loads.get() > 0)?;
    wait_marker(servo, &view, deadline, JS_EVICT_SOURCE)?;
    let source = identity(servo, &view, deadline)?;
    evaluate(
        servo,
        &view,
        deadline,
        &format!("location.href = {JS_EVICT_URL:?}; 'scheduled'"),
    )?;
    wait_marker(servo, &view, deadline, JS_EVICT_RESULT)?;
    let result = identity(servo, &view, deadline)?;
    ensure!(
        result != source && result.pipeline_id() != source.pipeline_id(),
        "The JavaScript URL result did not replace the document in a new pipeline"
    );
    // The result renders once: its image is requested once, and its script logs once.
    drive_until(servo, deadline, || {
        delegate
            .evict_requests
            .borrow()
            .iter()
            .any(|(path, _)| path == JS_EVICT_IMAGE)
    })?;
    drive_until(servo, deadline, || {
        readiness(&delegate, result).contains(&"load-complete")
    })?;
    text(
        scoped(
            servo,
            &view,
            deadline,
            result,
            "String(history.length) + '|' + String(location.href) + '|' + document.querySelector('h1').textContent",
        )?,
        result,
        &format!("1|{ORIGIN}{JS_EVICT_SOURCE}|{JS_EVICT_TEXT}"),
    )?;
    ensure!(
        *delegate.evict_requests.borrow()
            == [
                (JS_EVICT_SOURCE.to_owned(), false),
                (JS_EVICT_IMAGE.to_owned(), false)
            ]
            && delegate.console.borrow().as_slice() == [JS_EVICT_MESSAGE],
        "The result did not render once: {:?} {:?}",
        delegate.evict_requests.borrow(),
        delegate.console.borrow()
    );

    // Keep one entry in the past. The third page's activation then evicts the result's entry.
    servo.set_preference("session_history_max_length", servo::PrefValue::Int(1));
    let observed = (|| -> Result<(String, String)> {
        let mut pages = vec![result];
        for path in [JS_EVICT_SECOND, JS_EVICT_THIRD] {
            load(servo, &view, deadline, path)?;
            pages.push(identity(servo, &view, deadline)?);
        }
        let (second, third) = (pages[1], pages[2]);
        ensure!(
            second != third && result != second && result != third,
            "A navigation kept the old scope"
        );
        let step_back = |document: DocumentIdentity| -> Result<DocumentIdentity> {
            let traversal = view.go_back(1);
            drive_until(servo, deadline, || {
                delegate.traversals.borrow().contains(&traversal)
            })?;
            drive_until(servo, deadline, || {
                delegate.active.get().is_some_and(|id| id != document)
            })?;
            identity(servo, &view, deadline)
        };
        // The second entry is live, so back to it fetches nothing.
        let back_second = step_back(third)?;
        wait_marker(servo, &view, deadline, JS_EVICT_SECOND)?;
        // The result's pipeline closed. Back rebuilds it from its stored load data.
        let rebuilt = step_back(back_second)?;
        ensure!(
            rebuilt != result && rebuilt != back_second,
            "Back kept an old scope"
        );
        let marker = wait_any_marker(servo, &view, deadline, &[JS_EVICT_SOURCE, JS_EVICT_RESULT])?;
        drive_until(servo, deadline, || {
            readiness(&delegate, rebuilt).contains(&"load-complete")
        })?;
        let state = scoped(
            servo,
            &view,
            deadline,
            rebuilt,
            &format!(
                "String(history.length) + '|' + String(location.href) + '|' + String(window.marker) + '|' + document.documentElement.textContent.includes({JS_EVICT_TEXT:?})"
            ),
        )?;
        let JSValue::String(state) = state
            .map_err(|error| anyhow::anyhow!("Scoped evaluation: {error:?}"))?
            .value
        else {
            anyhow::bail!("The rebuilt entry's state was not a string");
        };
        for old in [source, result, second, third, back_second] {
            stale(scoped(servo, &view, deadline, old, "'obsolete'")?)?;
        }
        Ok((marker, state))
    })();
    servo.set_preference("session_history_max_length", servo::PrefValue::Int(20));
    let (marker, state) = observed?;
    let again = EVICTED_RESULT_RENDERS_AGAIN;
    let mut requests = vec![
        (JS_EVICT_SOURCE.to_owned(), false),
        (JS_EVICT_IMAGE.to_owned(), false),
        (JS_EVICT_SECOND.to_owned(), false),
        (JS_EVICT_THIRD.to_owned(), false),
    ];
    // A rebuild that renders the result fetches nothing for the entry but the result's image.
    // A rebuild that does not render it fetches the entry's own URL, without the result's header.
    requests.push(if again {
        (JS_EVICT_IMAGE.to_owned(), false)
    } else {
        (JS_EVICT_SOURCE.to_owned(), false)
    });
    ensure!(
        marker
            == if again {
                JS_EVICT_RESULT
            } else {
                JS_EVICT_SOURCE
            }
            && state == format!("3|{ORIGIN}{JS_EVICT_SOURCE}|{marker}|{again}",)
            && *delegate.evict_requests.borrow() == requests
            && delegate.console.borrow().len() == 1 + usize::from(again),
        "Back to the evicted entry did not behave as recorded (renders the result again: {again}): {marker:?} {state:?} {:?} {:?}",
        delegate.evict_requests.borrow(),
        delegate.console.borrow()
    );
    ensure!(
        delegate.crash_reasons.borrow().is_empty() && delegate.frame_failures.borrow().is_empty(),
        "The rebuild raised a failure"
    );
    let (survivor, survivor_document) = survivor;
    text(
        scoped(
            servo,
            survivor,
            deadline,
            survivor_document,
            "'javascript-url-evicted-survivor'",
        )?,
        survivor_document,
        "javascript-url-evicted-survivor",
    )?;
    Ok(format!(
        "required by the owner's 2026-12-06 decision that eviction drops a javascript: URL result: the result replaced the first entry and rendered once, a session history limit of one closed its pipeline when a third page loaded without a failure, back kept the live second entry, back to the evicted entry {}, no crash notification or frame notice, limit restored, survivor usable",
        if again {
            "rendered the result again from the stored load data (the result's image requested a second time, its script logged a second time, no fetch of the entry's URL)"
        } else {
            "fetched the entry's own URL without the result and without its Content-Type header (no second image request or log)"
        }
    ))
}

// A top-level `javascript:` URL result that the engine discards, and a later failure of the
// view. The result has an `unload` listener, so it is unsalvageable, and the engine discards it
// when the view loads its next page. Discard stores the entry's load data without the result.
// Crash recovery drops only the entries whose load data still holds a result, so the entry
// stays, and back rebuilds it by fetching the entry's own URL. The result's markup has a marker,
// an image of the fixture's site, and a console message. A new image request, marker, or
// message shows that the result rendered again.
const JS_TOP_DISCARD_START: &str = "/js-top-discard-start";
const JS_TOP_DISCARD_SOURCE: &str = "/js-top-discard-source";
const JS_TOP_DISCARD_NEXT: &str = "/js-top-discard-next";
const JS_TOP_DISCARD_IMAGE: &str = "/js-top-discard-image";
const JS_TOP_DISCARD_RESULT: &str = "js-top-discard-result";
const JS_TOP_DISCARD_MESSAGE: &str = "js-top-discard-result-ran";
const JS_TOP_DISCARD_UNLOAD: &str = "js-top-discard-unload";
const JS_TOP_DISCARD_TEXT: &str = "JS top discard result";
const JS_TOP_DISCARD_URL: &str = r#"javascript:'<h1>JS top discard result</h1><img src=/js-top-discard-image><script>window.marker="js-top-discard-result";console.log("js-top-discard-result-ran");addEventListener("unload",()=>console.log("js-top-discard-unload"))<\/script>'"#;

fn javascript_url_discarded_failure(
    servo: &Servo,
    context: Rc<dyn RenderingContext>,
    deadline: Instant,
    survivor: (&WebView, DocumentIdentity),
) -> Result<String> {
    let reason = "S1 probe actual script-thread panic";
    ensure!(
        [
            JS_TOP_DISCARD_IMAGE,
            JS_TOP_DISCARD_RESULT,
            JS_TOP_DISCARD_MESSAGE,
            JS_TOP_DISCARD_UNLOAD,
            JS_TOP_DISCARD_TEXT,
        ]
        .iter()
        .all(|part| JS_TOP_DISCARD_URL.contains(part))
            && JS_TOP_DISCARD_URL.contains("addEventListener(\"unload\""),
        "The discarded result's markup does not match its constants"
    );
    let delegate = Rc::new(Delegate::default());
    let view = WebViewBuilder::new(servo, context)
        .url(url::Url::parse(&format!("{ORIGIN}{JS_TOP_DISCARD_START}"))?)
        .delegate(delegate.clone())
        .build();
    drive_until(servo, deadline, || delegate.loads.get() > 0)?;
    wait_marker(servo, &view, deadline, JS_TOP_DISCARD_START)?;
    let start = identity(servo, &view, deadline)?;
    load(servo, &view, deadline, JS_TOP_DISCARD_SOURCE)?;
    let source = identity(servo, &view, deadline)?;
    evaluate(
        servo,
        &view,
        deadline,
        &format!("location.href = {JS_TOP_DISCARD_URL:?}; 'scheduled'"),
    )?;
    wait_marker(servo, &view, deadline, JS_TOP_DISCARD_RESULT)?;
    let result = identity(servo, &view, deadline)?;
    ensure!(
        result != source && result.pipeline_id() != source.pipeline_id(),
        "The JavaScript URL result did not replace the document in a new pipeline"
    );
    // The result renders once: its image is requested once, and its script logs once.
    drive_until(servo, deadline, || {
        delegate
            .top_discard_requests
            .borrow()
            .iter()
            .any(|(path, _)| path == JS_TOP_DISCARD_IMAGE)
    })?;
    drive_until(servo, deadline, || {
        readiness(&delegate, result).contains(&"load-complete")
    })?;
    // The result replaces the source page's entry, as a `javascript:` URL navigation must.
    text(
        scoped(
            servo,
            &view,
            deadline,
            result,
            "String(history.length) + '|' + String(location.href) + '|' + document.querySelector('h1').textContent",
        )?,
        result,
        &format!("2|{ORIGIN}{JS_TOP_DISCARD_SOURCE}|{JS_TOP_DISCARD_TEXT}"),
    )?;
    let requests = |paths: &[&str]| -> Vec<(String, bool)> {
        paths
            .iter()
            .map(|path| ((*path).to_owned(), false))
            .collect()
    };
    ensure!(
        *delegate.top_discard_requests.borrow()
            == requests(&[
                JS_TOP_DISCARD_START,
                JS_TOP_DISCARD_SOURCE,
                JS_TOP_DISCARD_IMAGE
            ])
            && delegate.console.borrow().as_slice() == [JS_TOP_DISCARD_MESSAGE],
        "The result did not render once: {:?} {:?}",
        delegate.top_discard_requests.borrow(),
        delegate.console.borrow()
    );
    // The next page unloads the result. Its `unload` listener makes it unsalvageable, so the
    // engine discards it and closes its pipeline. The settle lets the discard reach the
    // constellation, because no probe reads a closed pipeline in history.
    load(servo, &view, deadline, JS_TOP_DISCARD_NEXT)?;
    let failed = identity(servo, &view, deadline)?;
    wait_console(servo, &delegate, deadline, JS_TOP_DISCARD_UNLOAD)?;
    settle(servo, deadline, 100)?;
    text(
        scoped(servo, &view, deadline, failed, "String(history.length)")?,
        failed,
        "3",
    )?;
    let after_result = [
        JS_TOP_DISCARD_START,
        JS_TOP_DISCARD_SOURCE,
        JS_TOP_DISCARD_IMAGE,
        JS_TOP_DISCARD_NEXT,
    ];
    let messages = [JS_TOP_DISCARD_MESSAGE, JS_TOP_DISCARD_UNLOAD];
    ensure!(
        *delegate.top_discard_requests.borrow() == requests(&after_result)
            && delegate.console.borrow().as_slice() == messages,
        "Unexpected requests or messages before the failure: {:?} {:?}",
        delegate.top_discard_requests.borrow(),
        delegate.console.borrow()
    );
    let read = |document: DocumentIdentity, script: &str| -> Result<String> {
        let value = scoped(servo, &view, deadline, document, script)?
            .map_err(|error| anyhow::anyhow!("Scoped evaluation: {error:?}"))?;
        ensure!(
            value.document == document,
            "Result changed document identity"
        );
        let JSValue::String(value) = value.value else {
            anyhow::bail!("The state was not a string");
        };
        Ok(value)
    };
    let page = format!(
        "String(history.length) + '|' + String(location.href) + '|' + String(window.origin) + '|' + String(window.marker) + '|' + document.documentElement.textContent.includes({JS_TOP_DISCARD_TEXT:?})"
    );
    // The start page and the next page share the failed event loop. The result's pipeline is
    // already closed.
    view.crash_script_thread_for_document_scope_probe();
    drive_until(servo, deadline, || delegate.crashed.get())?;
    ensure!(
        delegate.crash_reasons.borrow().as_slice() == [reason],
        "Unexpected failure notifications: {:?}",
        delegate.crash_reasons.borrow()
    );
    drive_until(servo, deadline, || {
        delegate.active.get().is_some_and(|id| id != failed)
    })?;
    let crash = identity(servo, &view, deadline)?;
    crash_page(servo, &view, deadline, crash, reason)?;
    // Recovery drops only the entries whose load data keeps a result. Discard already dropped
    // the result, so the discarded entry stays.
    let crash_state = read(
        crash,
        &format!(
            "String(history.length) + '|' + String(window.marker) + '|' + document.documentElement.textContent.includes({JS_TOP_DISCARD_TEXT:?})"
        ),
    )?;
    ensure!(
        crash_state == "3|undefined|false",
        "Crash recovery did not keep the discarded entry: {crash_state:?}"
    );
    let step = |traversal: TraversalId, from: DocumentIdentity| -> Result<DocumentIdentity> {
        drive_until(servo, deadline, || {
            delegate.traversals.borrow().contains(&traversal)
        })?;
        drive_until(servo, deadline, || {
            delegate.active.get().is_some_and(|id| id != from)
        })?;
        identity(servo, &view, deadline)
    };
    let markers = [
        JS_TOP_DISCARD_START,
        JS_TOP_DISCARD_SOURCE,
        JS_TOP_DISCARD_RESULT,
    ];
    let source_state =
        format!("3|{ORIGIN}{JS_TOP_DISCARD_SOURCE}|{ORIGIN}|{JS_TOP_DISCARD_SOURCE}|false");
    // Back rebuilds the discarded entry from its stored load data, which holds no result.
    let rebuilt = step(view.go_back(1), crash)?;
    let marker = wait_any_marker(servo, &view, deadline, &markers)?;
    drive_until(servo, deadline, || {
        readiness(&delegate, rebuilt).contains(&"load-complete")
    })?;
    let state = read(rebuilt, &page)?;
    let mut expected = requests(&after_result);
    expected.push((JS_TOP_DISCARD_SOURCE.to_owned(), false));
    ensure!(
        ![start, source, result, failed, crash].contains(&rebuilt)
            && marker == JS_TOP_DISCARD_SOURCE
            && state == source_state
            && *delegate.top_discard_requests.borrow() == expected
            && delegate.console.borrow().as_slice() == messages,
        "Back to the discarded entry after crash recovery did not fetch the source page: {marker:?} {state:?} {:?} {:?}",
        delegate.top_discard_requests.borrow(),
        delegate.console.borrow()
    );
    // Forward restores the crash page.
    let forward = step(view.go_forward(1), rebuilt)?;
    crash_page(servo, &view, deadline, forward, reason)?;
    let forward_state = read(
        forward,
        &format!(
            "String(history.length) + '|' + String(window.marker) + '|' + document.documentElement.textContent.includes({JS_TOP_DISCARD_TEXT:?})"
        ),
    )?;
    ensure!(
        forward_state == "3|undefined|false",
        "Forward did not restore the crash page: {forward_state:?}"
    );
    // Back reaches the rebuilt source page again, which is live, so it fetches nothing.
    let again = step(view.go_back(1), forward)?;
    let marker = wait_any_marker(servo, &view, deadline, &markers)?;
    let state = read(again, &page)?;
    ensure!(
        marker == JS_TOP_DISCARD_SOURCE
            && state == source_state
            && *delegate.top_discard_requests.borrow() == expected,
        "Second back to the discarded entry did not reach the rebuilt source page: {marker:?} {state:?} {:?}",
        delegate.top_discard_requests.borrow()
    );
    // Recovery closed the start page, so back rebuilds it.
    let first = step(view.go_back(1), again)?;
    let marker = wait_any_marker(servo, &view, deadline, &markers)?;
    let state = read(first, &page)?;
    expected.push((JS_TOP_DISCARD_START.to_owned(), false));
    ensure!(
        marker == JS_TOP_DISCARD_START
            && state
                == format!(
                    "3|{ORIGIN}{JS_TOP_DISCARD_START}|{ORIGIN}|{JS_TOP_DISCARD_START}|false"
                )
            && *delegate.top_discard_requests.borrow() == expected
            && delegate.console.borrow().as_slice() == messages,
        "Back to the start page after crash recovery did not rebuild it: {marker:?} {state:?} {:?} {:?}",
        delegate.top_discard_requests.borrow(),
        delegate.console.borrow()
    );
    for obsolete in [
        start, source, result, failed, crash, rebuilt, forward, again,
    ] {
        if obsolete != first {
            stale(scoped(servo, &view, deadline, obsolete, "'obsolete'")?)?;
        }
    }
    load(
        servo,
        &view,
        deadline,
        "/after-javascript-url-discarded-failure",
    )?;
    let recovered = identity(servo, &view, deadline)?;
    text(
        scoped(
            servo,
            &view,
            deadline,
            recovered,
            "'javascript-url-discarded-recovered'",
        )?,
        recovered,
        "javascript-url-discarded-recovered",
    )?;
    ensure!(
        delegate.crash_reasons.borrow().len() == 1
            && delegate.frame_failures.borrow().is_empty()
            && delegate.console.borrow().as_slice() == messages,
        "History traversal caused another failure or message: {:?} {:?}",
        delegate.crash_reasons.borrow(),
        delegate.console.borrow()
    );
    let (survivor, survivor_document) = survivor;
    text(
        scoped(
            servo,
            survivor,
            deadline,
            survivor_document,
            "'javascript-url-discarded-survivor'",
        )?,
        survivor_document,
        "javascript-url-discarded-survivor",
    )?;
    Ok("the result replaced the source entry and rendered once, the engine discarded it when the next page loaded (its unload listener ran), a later failure of the view kept the discarded entry because its load data held no result (history length 3 on the crash page), back rebuilt it by fetching the source page without the result and its Content-Type header (no second image request or message), forward restored the crash page, back reached the live rebuilt page, back rebuilt the start page, new URL recovers, survivor usable".into())
}

// A `javascript:` URL document at `about:blank`. A popup that `window.open()` opens with no URL
// has a script-created initial `about:blank`. A host evaluation navigates it to a `javascript:`
// URL, so the result's document keeps the URL `about:blank` and its load data keeps the result.
// The popup's document shares the opener's event loop, so a failure takes both views. The crash
// load of the popup takes Servo's synchronous `about:blank` path, which the owner's decision for
// failed views at `about:blank` covers: the crash document is blank. The result renders once,
// with an image, a marker, and a console message. A new image request or message, or any
// result text or marker in a later document, shows that the result rendered again.
const JS_BLANK_OPENER: &str = "/js-blank-opener";
const JS_BLANK_NEXT: &str = "/blank-next-page";
const JS_BLANK_IMAGE: &str = "/js-blank-result-image";
const JS_BLANK_RESULT: &str = "js-blank-result";
const JS_BLANK_MESSAGE: &str = "js-blank-result-ran";
const JS_BLANK_TEXT: &str = "JS blank result";
// Whether a popup's blank crash document keeps the origin that the popup inherited from its
// opener. A crash load at `about:blank` takes the script thread's synchronous load. The patch
// without the crash origin change aliases the creator's origin there, so the crash document has
// the opener's origin (the recorded baseline of 2026-12-03). The owner decided on 2026-12-06 that
// it must have an opaque origin, like the crash document of `about-blank-failure`, and that it may
// run scripts. The patch gives a crash load no source origin, so the crash document has the origin
// `null` and an inserted script still runs. The documents that reload and back give are ordinary
// `about:blank` loads and keep the opener's origin either way.
const BLANK_CRASH_KEEPS_OPENER_ORIGIN: bool = false;

fn javascript_url_blank_failure(
    servo: &Servo,
    context: Rc<dyn RenderingContext>,
    deadline: Instant,
    failure: ParseFailure,
    survivor: (&WebView, DocumentIdentity),
) -> Result<String> {
    ensure!(!failure.is_send(), "Only frame paths cover a failed send");
    let reason = failure.reason();
    let opener_delegate = Rc::new(Delegate::default());
    let opener = WebViewBuilder::new(servo, context.clone())
        .url(url::Url::parse(&format!("{ORIGIN}{JS_BLANK_OPENER}"))?)
        .delegate(opener_delegate.clone())
        .build();
    drive_until(servo, deadline, || opener_delegate.loads.get() > 0)?;
    wait_marker(servo, &opener, deadline, JS_BLANK_OPENER)?;
    let opener_document = identity(servo, &opener, deadline)?;
    let (popup, delegate) = open_inherited_popup(
        servo,
        context,
        deadline,
        (&opener, &*opener_delegate, opener_document),
        "window.open(); 'opening'",
    )?;
    let blank = identity(servo, &popup, deadline)?;
    let page = format!(
        "String(location.href) + '|' + String(window.origin) + '|' + String(window.marker) + '|' + document.documentElement.textContent.includes({JS_BLANK_TEXT:?}) + '|' + document.documentElement.textContent.includes({reason:?}) + '|' + {INSERTED_SCRIPT}"
    );
    text(
        scoped(servo, &popup, deadline, blank, &page)?,
        blank,
        &format!("about:blank|{ORIGIN}|undefined|false|false|true"),
    )
    .context("The popup's initial document")?;
    let javascript_url = format!(
        r#"javascript:'<h1>JS blank result</h1><img src={ORIGIN}{JS_BLANK_IMAGE}><script>window.marker="js-blank-result";console.log("js-blank-result-ran")<\/script>'"#
    );
    evaluate(
        servo,
        &popup,
        deadline,
        &format!("location.href = {javascript_url:?}; 'scheduled'"),
    )?;
    wait_marker(servo, &popup, deadline, JS_BLANK_RESULT)?;
    let result = identity(servo, &popup, deadline)?;
    ensure!(
        result != blank && delegate.active.get() == Some(result),
        "The JavaScript URL result did not replace the initial document's scope"
    );
    drive_until(servo, deadline, || {
        delegate
            .blank_requests
            .borrow()
            .iter()
            .any(|path| path == JS_BLANK_IMAGE)
    })?;
    drive_until(servo, deadline, || {
        readiness(&delegate, result).contains(&"load-complete")
    })?;
    text(
        scoped(
            servo,
            &popup,
            deadline,
            result,
            "String(history.length) + '|' + String(location.href) + '|' + document.querySelector('h1').textContent",
        )?,
        result,
        &format!("1|about:blank|{JS_BLANK_TEXT}"),
    )?;
    ensure!(
        delegate.blank_requests.borrow().as_slice() == [JS_BLANK_IMAGE]
            && delegate.console.borrow().as_slice() == [JS_BLANK_MESSAGE],
        "The result did not render once: {:?} {:?}",
        delegate.blank_requests.borrow(),
        delegate.console.borrow()
    );
    stale(scoped(servo, &popup, deadline, blank, "'obsolete'")?)?;

    // The popup's document shares the opener's event loop, so the failure takes both views.
    let popup_ticket = delegate.ticket(result)?;
    let popup_reply = scoped(servo, &popup, deadline, result, "'before-blank-failure'")?;
    ensure!(popup_reply.is_ok(), "Popup control failed");
    let opener_ticket = opener_delegate.ticket(opener_document)?;
    let opener_reply = scoped(
        servo,
        &opener,
        deadline,
        opener_document,
        "'before-blank-failure'",
    )?;
    ensure!(opener_reply.is_ok(), "Opener control failed");
    let queue_both = || {
        (
            CleanupAudit::queue(&popup, Some(result), &delegate, true),
            CleanupAudit::queue(&opener, Some(opener_document), &opener_delegate, true),
        )
    };
    let (audit, opener_audit) = match failure {
        ParseFailure::ScriptThread => {
            popup.crash_script_thread_for_document_scope_probe();
            queue_both()
        }
        ParseFailure::ProcessExit => {
            popup.with_terminating_content_process_for_document_scope_probe(queue_both)
        }
        ParseFailure::ProcessKill => {
            popup.with_killed_content_process_for_document_scope_probe(queue_both)
        }
        ParseFailure::Send | ParseFailure::DeadThreadSend | ParseFailure::DeadProcessSend => {
            unreachable!("Only frame paths cover a failed send")
        }
    };
    drive_until(servo, failure.wait(deadline), || {
        audit.calls.get() == 8 && opener_audit.calls.get() == 8
    })
    .map_err(|error| {
        anyhow::anyhow!(
            "The blank result's {} did not revoke both views: {error}; calls={} {}",
            failure.how(),
            audit.calls.get(),
            opener_audit.calls.get()
        )
    })?;
    audit.check()?;
    opener_audit.check()?;
    drive_until(servo, deadline, || {
        delegate.crashed.get() && opener_delegate.crashed.get()
    })?;
    for (name, view, view_delegate) in [
        ("popup", &popup, &delegate),
        ("opener", &opener, &opener_delegate),
    ] {
        ensure!(
            view_delegate.crash_reasons.borrow().as_slice() == [reason]
                && view_delegate.frame_failures.borrow().is_empty()
                && view.pending_evaluations_for_document_scope_probe() == 0,
            "Unexpected {name} failure notifications: {:?}",
            view_delegate.crash_reasons.borrow()
        );
    }
    delegate.reject(popup_ticket, popup_reply)?;
    opener_delegate.reject(opener_ticket, opener_reply)?;
    drive_until(servo, deadline, || {
        delegate.active.get().is_some_and(|id| id != result)
            && opener_delegate
                .active
                .get()
                .is_some_and(|id| id != opener_document)
    })?;
    let opener_crash = identity(servo, &opener, deadline)?;
    crash_page(servo, &opener, deadline, opener_crash, reason)?;
    let crash = identity(servo, &popup, deadline)?;
    // Servo loads `about:blank` without the crash fetch, so the crash document is blank. The
    // result's markup, marker, and image must not come back.
    let kept = BLANK_CRASH_KEEPS_OPENER_ORIGIN;
    // The crash document is blank and shows no result. Its origin is the opener's, or `null`.
    let crash_state = if kept {
        format!("about:blank|{ORIGIN}|undefined|false|false|true")
    } else {
        "about:blank|null|undefined|false|false|true".to_owned()
    };
    // The documents that reload and back give are ordinary blank loads with the opener's origin.
    let later_state = format!("about:blank|{ORIGIN}|undefined|false|false|true");
    text(
        scoped(servo, &popup, deadline, crash, &page)?,
        crash,
        &crash_state,
    )
    .context("The popup's crash document")?;
    stale(scoped(servo, &popup, deadline, result, "'obsolete'")?)?;
    let rendered_once = |when: &str| -> Result<()> {
        ensure!(
            delegate.blank_requests.borrow().as_slice() == [JS_BLANK_IMAGE]
                && delegate.console.borrow().as_slice() == [JS_BLANK_MESSAGE],
            "The result rendered again {when}: {:?} {:?}",
            delegate.blank_requests.borrow(),
            delegate.console.borrow()
        );
        Ok(())
    };
    rendered_once("in the crash document")?;

    // Reload of the crash page loads `about:blank` again, with no result.
    let reloaded = reload_crash_page(servo, (&popup, &delegate), deadline, crash)?;
    ensure!(
        reloaded != crash && reloaded != result,
        "Reload revived an obsolete scope"
    );
    text(
        scoped(servo, &popup, deadline, reloaded, &page)?,
        reloaded,
        &later_state,
    )
    .context("The popup after reload")?;
    stale(scoped(servo, &popup, deadline, crash, "'obsolete'")?)?;
    rendered_once("after reload")?;

    // A page after the reloaded document, then back and forward through the history.
    popup.load(url::Url::parse(&format!("{ORIGIN}{JS_BLANK_NEXT}"))?);
    wait_marker(servo, &popup, deadline, JS_BLANK_NEXT)?;
    let next = identity(servo, &popup, deadline)?;
    text(
        scoped(servo, &popup, deadline, next, "String(history.length)")?,
        next,
        "2",
    )?;
    let traversal = popup.go_back(1);
    drive_until(servo, deadline, || {
        delegate.traversals.borrow().contains(&traversal)
    })?;
    drive_until(servo, deadline, || {
        delegate.active.get().is_some_and(|id| id != next)
    })?;
    let back = identity(servo, &popup, deadline)?;
    ensure!(
        back != reloaded && back != next,
        "Back revived an obsolete scope"
    );
    text(
        scoped(servo, &popup, deadline, back, &page)?,
        back,
        &later_state,
    )
    .context("Back to the blank document")?;
    rendered_once("after back")?;
    let traversal = popup.go_forward(1);
    drive_until(servo, deadline, || {
        delegate.traversals.borrow().contains(&traversal)
    })?;
    drive_until(servo, deadline, || {
        delegate.active.get().is_some_and(|id| id != back)
    })?;
    let forward = identity(servo, &popup, deadline)?;
    ensure!(
        forward != next && forward != back,
        "Forward revived an obsolete scope"
    );
    text(
        scoped(
            servo,
            &popup,
            deadline,
            forward,
            "String(window.marker) + '|' + String(history.length)",
        )?,
        forward,
        &format!("{JS_BLANK_NEXT}|2"),
    )?;
    rendered_once("after forward")?;
    ensure!(
        delegate.crash_reasons.borrow().len() == 1
            && opener_delegate.crash_reasons.borrow().len() == 1
            && delegate.frame_failures.borrow().is_empty(),
        "Recovery caused another failure"
    );
    // The opener recovers from its own crash page.
    load(
        servo,
        &opener,
        deadline,
        "/after-javascript-url-blank-failure",
    )?;
    let recovered = identity(servo, &opener, deadline)?;
    text(
        scoped(
            servo,
            &opener,
            deadline,
            recovered,
            "'javascript-url-blank-recovered'",
        )?,
        recovered,
        "javascript-url-blank-recovered",
    )?;
    let (survivor, survivor_document) = survivor;
    text(
        scoped(
            servo,
            survivor,
            deadline,
            survivor_document,
            "'javascript-url-blank-survivor'",
        )?,
        survivor_document,
        "javascript-url-blank-survivor",
    )?;
    Ok(format!(
        "a popup from window.open() with no URL navigated its initial about:blank to a javascript: URL that rendered once, the popup's {} took its opener too (one shared event loop), the popup's crash document {}, reload, back, and forward never rendered the result again (no second image request or message), the opener's error page showed the reason and recovered, survivor usable. The crash document's opaque origin is required by the owner's 2026-12-06 decision on blank crash documents, which lets it run scripts",
        failure.how(),
        if kept {
            "was blank at about:blank with the opener's origin and a running inserted script, and had no result, marker, or failure text"
        } else {
            "was blank at about:blank with the origin null and a running inserted script, and had no result, marker, or failure text"
        }
    ))
}

// A top-level `javascript:` URL result that has a frame of its own. A host evaluation navigates
// a view to a `javascript:` URL whose markup holds an `<iframe src>` for a same-site path that the
// fixture serves, so the result's document has a live child frame in its own event loop. The
// view's script thread then fails, and the whole view fails with the frame inside it. The result
// renders once: a marker, a console message, and a frame whose page logs a message of its own.
// A new request for the frame's page, a new message, or any result text or frame in a later
// document shows that the result rendered again. Two variants: the result is the current
// document at the failure, or a later page makes it an inactive history entry first. The request
// prefix `/js-nested-` matches only the source page, the frame's page, and the frame's second
// page. The other pages of the case have names that do not match it.
// A second pair of variants has the host navigate the result's frame to a second page after it
// loads. That adds a history entry of the frame's browsing context between the result's entries,
// and the failure must still drop it with the whole view (the 2026-11-28 decision).
const JS_NESTED_SOURCE: &str = "/js-nested-source";
const JS_NESTED_FRAME: &str = "/js-nested-frame";
const JS_NESTED_START: &str = "/nested-result-start";
const JS_NESTED_NEXT: &str = "/nested-result-next";
const JS_NESTED_RESULT: &str = "js-nested-result";
const JS_NESTED_MESSAGE: &str = "js-nested-result-ran";
const JS_NESTED_FRAME_MESSAGE: &str = "js-nested-frame-ran";
const JS_NESTED_TEXT: &str = "JS nested result";
// The second page of a frame that navigates itself after it loads. Its path matches the request
// prefix too, so the navigated cases count it. The first two cases never request it.
const JS_NESTED_FRAME_NEXT: &str = "/js-nested-frame-next";
const JS_NESTED_FRAME_NEXT_MESSAGE: &str = "js-nested-frame-next-ran";

#[derive(Clone, Copy, PartialEq)]
enum NestedResult {
    // The result is the view's current document when its event loop fails.
    Current,
    // A later page follows the result, which is an inactive history entry when the event loop fails.
    Inactive,
}

// Whether the host navigates the result's frame after it loads, by setting its `src` in the
// result's document. The frame's second page adds a history entry between the result's entries.
#[derive(Clone, Copy, PartialEq)]
enum NestedFrame {
    Loads,
    Navigates,
}

#[allow(clippy::too_many_arguments)]
fn javascript_url_nested_frame_failure(
    servo: &Servo,
    context: Rc<dyn RenderingContext>,
    deadline: Instant,
    engine_errors: &BackendErrors,
    multiprocess: bool,
    failure: ParseFailure,
    (variant, frame): (NestedResult, NestedFrame),
    survivor: (&WebView, DocumentIdentity),
) -> Result<String> {
    ensure!(!failure.is_send(), "Only frame paths cover a failed send");
    let reason = failure.reason();
    let inactive = variant == NestedResult::Inactive;
    let navigates = frame == NestedFrame::Navigates;
    // The frame has navigated once the host's navigation has completed.
    let navigated = Cell::new(false);
    let delegate = Rc::new(Delegate::default());
    *delegate.frame_markup.borrow_mut() = Some((
        JS_NESTED_FRAME.into(),
        format!("<script>console.log({JS_NESTED_FRAME_MESSAGE:?})</script>"),
    ));
    let first_path = if inactive {
        JS_NESTED_START
    } else {
        JS_NESTED_SOURCE
    };
    let view = WebViewBuilder::new(servo, context)
        .url(url::Url::parse(&format!("{ORIGIN}{first_path}"))?)
        .delegate(delegate.clone())
        .build();
    drive_until(servo, deadline, || delegate.loads.get() > 0)?;
    wait_marker(servo, &view, deadline, first_path)?;
    let first = identity(servo, &view, deadline)?;
    let source = if inactive {
        load(servo, &view, deadline, JS_NESTED_SOURCE)?;
        identity(servo, &view, deadline)?
    } else {
        first
    };
    let javascript_url = format!(
        r#"javascript:'<h1>JS nested result</h1><iframe src={ORIGIN}{JS_NESTED_FRAME}></iframe><script>window.marker="js-nested-result";console.log("js-nested-result-ran")<\/script>'"#
    );
    evaluate(
        servo,
        &view,
        deadline,
        &format!("location.href = {javascript_url:?}; 'scheduled'"),
    )?;
    wait_marker(servo, &view, deadline, JS_NESTED_RESULT)?;
    let result = identity(servo, &view, deadline)?;
    ensure!(
        result != source && result.pipeline_id() != source.pipeline_id(),
        "The JavaScript URL result did not replace the document in a new pipeline"
    );
    // The frame's page loads into the result's document, which is its parent.
    wait_text(
        servo,
        &view,
        deadline,
        result,
        "String(document.querySelector('iframe')?.contentWindow?.marker)",
        JS_NESTED_FRAME,
    )?;
    drive_until(servo, deadline, || {
        readiness(&delegate, result).contains(&"load-complete")
    })?;
    let history_length = if inactive { 2 } else { 1 };
    text(
        scoped(
            servo,
            &view,
            deadline,
            result,
            "String(history.length) + '|' + String(location.href) + '|' + document.querySelector('h1').textContent + '|' + String(document.querySelector('iframe').contentWindow.location.href)",
        )?,
        result,
        &format!(
            "{history_length}|{ORIGIN}{JS_NESTED_SOURCE}|{JS_NESTED_TEXT}|{ORIGIN}{JS_NESTED_FRAME}"
        ),
    )?;
    // The result and its frame render once: the source page and the frame's page are each
    // requested once, and each script logs once. A frame that navigated also requested its second
    // page once, and that page logged once.
    let rendered_once = |when: &str| -> Result<()> {
        let requested = |path: &str| {
            delegate
                .nested_requests
                .borrow()
                .iter()
                .filter(|(requested, _)| requested == path)
                .count()
        };
        let console = delegate.console.borrow();
        let moved = usize::from(navigated.get());
        ensure!(
            requested(JS_NESTED_FRAME) == 1
                && requested(JS_NESTED_FRAME_NEXT) == moved
                && console.len() == 2 + moved
                && console.iter().any(|line| line == JS_NESTED_MESSAGE)
                && console.iter().any(|line| line == JS_NESTED_FRAME_MESSAGE)
                && (!navigated.get()
                    || console
                        .iter()
                        .any(|line| line == JS_NESTED_FRAME_NEXT_MESSAGE)),
            "The result or its frame rendered again {when}: {:?} {console:?}",
            delegate.nested_requests.borrow()
        );
        Ok(())
    };
    // The requests so far, in order, none with a `Content-Type` header, then any later ones.
    let requests = |later: &[&str]| -> Vec<(String, bool)> {
        let mut paths = vec![JS_NESTED_SOURCE, JS_NESTED_FRAME];
        if navigated.get() {
            paths.push(JS_NESTED_FRAME_NEXT);
        }
        paths
            .into_iter()
            .chain(later.iter().copied())
            .map(|path| (path.to_owned(), false))
            .collect()
    };
    ensure!(
        *delegate.nested_requests.borrow() == requests(&[]),
        "The result did not render once: {:?}",
        delegate.nested_requests.borrow()
    );
    rendered_once("before the failure")?;
    if navigates {
        // The host sets the frame's `src` in the result's document. The frame's second page is a
        // navigation of a loaded frame, so it adds a history entry to the parent's.
        text(
            scoped(
                servo,
                &view,
                deadline,
                result,
                &format!(
                    "document.querySelector('iframe').src = '{ORIGIN}{JS_NESTED_FRAME_NEXT}'; 'navigating'"
                ),
            )?,
            result,
            "navigating",
        )?;
        wait_text(
            servo,
            &view,
            deadline,
            result,
            "String(document.querySelector('iframe')?.contentWindow?.marker)",
            JS_NESTED_FRAME_NEXT,
        )?;
        drive_until(servo, deadline, || {
            delegate
                .console
                .borrow()
                .iter()
                .any(|line| line == JS_NESTED_FRAME_NEXT_MESSAGE)
        })?;
        navigated.set(true);
        text(
            scoped(
                servo,
                &view,
                deadline,
                result,
                "String(history.length) + '|' + String(location.href) + '|' + document.querySelectorAll('iframe').length + '|' + String(document.querySelector('iframe').contentWindow.location.href)",
            )?,
            result,
            &format!(
                "{}|{ORIGIN}{JS_NESTED_SOURCE}|1|{ORIGIN}{JS_NESTED_FRAME_NEXT}",
                history_length + 1
            ),
        )
        .context("The result after its frame navigated")?;
        ensure!(
            *delegate.nested_requests.borrow() == requests(&[]),
            "The frame's navigation requested other pages: {:?}",
            delegate.nested_requests.borrow()
        );
        rendered_once("after the frame navigated")?;
    }
    let before = child_frames(&view);
    ensure!(
        before.len() == 1
            && before[0].live
            && before[0].crash.is_none()
            && !before[0].pending
            && before[0].parent.is_some(),
        "The result's frame was not live before the failure: {before:?}"
    );
    if multiprocess {
        // A same-site frame shares its parent's event loop, so one process holds both.
        let host = std::process::id();
        let view_process = view.content_process_id_for_document_scope_probe();
        ensure!(
            view_process != host
                && view.frame_content_process_id_for_document_scope_probe() == view_process,
            "The result's frame did not share its parent's process"
        );
    }
    let failed = if inactive {
        // The result's document is now an inactive history entry, with its frame in history.
        load(servo, &view, deadline, JS_NESTED_NEXT)?;
        let next = identity(servo, &view, deadline)?;
        text(
            scoped(servo, &view, deadline, next, "String(history.length)")?,
            next,
            &(3 + usize::from(navigates)).to_string(),
        )?;
        next
    } else {
        result
    };

    // The view's own document runs in the failed event loop, so the view fails as a whole. The
    // frame's pipeline closes with its parent and no frame notice names it.
    let ticket = delegate.ticket(failed)?;
    let reply = scoped(servo, &view, deadline, failed, "'before-nested-failure'")?;
    ensure!(reply.is_ok(), "Nested result control failed");
    let queue = || CleanupAudit::queue(&view, Some(failed), &delegate, true);
    let audit = match failure {
        ParseFailure::ScriptThread => {
            view.crash_script_thread_for_document_scope_probe();
            queue()
        }
        ParseFailure::ProcessExit => {
            view.with_terminating_content_process_for_document_scope_probe(queue)
        }
        ParseFailure::ProcessKill => {
            view.with_killed_content_process_for_document_scope_probe(queue)
        }
        ParseFailure::Send | ParseFailure::DeadThreadSend | ParseFailure::DeadProcessSend => {
            unreachable!("Only frame paths cover a failed send")
        }
    };
    drive_until(servo, failure.wait(deadline), || {
        audit.calls.get() == 8 && delegate.crashed.get()
    })
    .map_err(|error| {
        anyhow::anyhow!(
            "The nested result's {} did not revoke the view: {error}; calls={}",
            failure.how(),
            audit.calls.get()
        )
    })?;
    audit.check()?;
    ensure!(
        delegate.crash_reasons.borrow().as_slice() == [reason]
            && view.pending_evaluations_for_document_scope_probe() == 0,
        "Unexpected failure notifications: {:?}",
        delegate.crash_reasons.borrow()
    );
    no_frame_notice("failed view", &delegate)?;
    delegate.reject(ticket, reply)?;
    drive_until(servo, deadline, || {
        delegate.active.get().is_some_and(|id| id != failed)
    })?;
    let crash = identity(servo, &view, deadline)?;
    crash_page(servo, &view, deadline, crash, reason)?;
    // The crash document is Servo's error page for the failed document's URL. It has no result,
    // no marker, and no frame, and it runs no scripts. The crash fetch skips interception.
    let crash_url = if inactive {
        JS_NESTED_NEXT
    } else {
        JS_NESTED_SOURCE
    };
    let page = format!(
        "String(location.href) + '|' + String(window.origin) + '|' + String(window.marker) + '|' + document.documentElement.textContent.includes({JS_NESTED_TEXT:?}) + '|' + document.querySelectorAll('iframe').length + '|' + {INSERTED_SCRIPT}"
    );
    text(
        scoped(servo, &view, deadline, crash, &page)?,
        crash,
        &format!("{ORIGIN}{crash_url}|null|undefined|false|0|undefined"),
    )
    .context("The nested result's crash document")?;
    ensure!(
        child_frames(&view).is_empty(),
        "The crash document has a child frame: {:?}",
        child_frames(&view)
    );
    ensure!(
        *delegate.nested_requests.borrow() == requests(&[]),
        "The crash page requested a page of the result: {:?}",
        delegate.nested_requests.borrow()
    );
    rendered_once("in the crash document")?;
    // A frame that navigated left a history entry of its own between the result's entries. The
    // crash document's history length shows which entries recovery dropped. The engine errors
    // from here on cover every traversal, and none may follow a closed frame pipeline.
    settle(servo, deadline, 300)?;
    let errors_before = engine_errors.0.borrow().len();
    // The whole-view drop (2026-11-28) removes the entries of the failed document's frames, so the
    // crash document replaces the result and the frame's entry alike.
    let crash_history: usize = if inactive { 2 } else { 1 };
    if navigates {
        text(
            scoped(servo, &view, deadline, crash, "String(history.length)")?,
            crash,
            &crash_history.to_string(),
        )
        .context("The history length of the crash document after the frame navigated")?;
    }
    for old in [first, source, result, failed] {
        if old != crash {
            stale(scoped(servo, &view, deadline, old, "'obsolete'")?)?;
        }
    }

    let traverse = |back: bool, from: DocumentIdentity| -> Result<DocumentIdentity> {
        let traversal = if back {
            view.go_back(1)
        } else {
            view.go_forward(1)
        };
        drive_until(servo, deadline, || {
            delegate.traversals.borrow().contains(&traversal)
        })?;
        drive_until(servo, deadline, || {
            delegate.active.get().is_some_and(|id| id != from)
        })?;
        identity(servo, &view, deadline)
    };
    let mut seen = vec![first, source, result, failed, crash];
    if inactive {
        // The result's entry is gone. Back must reach the start page, and forward the crash page.
        let start = |document: DocumentIdentity, when: &str| -> Result<()> {
            let reached = wait_any_marker(
                servo,
                &view,
                deadline,
                &[JS_NESTED_START, JS_NESTED_SOURCE, JS_NESTED_RESULT],
            )?;
            ensure!(
                reached == JS_NESTED_START,
                "{when} reached {reached:?} instead of the start page"
            );
            text(
                scoped(
                    servo,
                    &view,
                    deadline,
                    document,
                    "String(history.length) + '|' + String(location.href) + '|' + String(window.origin) + '|' + document.documentElement.textContent.includes('JS nested result') + '|' + document.querySelectorAll('iframe').length",
                )?,
                document,
                &format!("2|{ORIGIN}{JS_NESTED_START}|{ORIGIN}|false|0"),
            )
        };
        let back = traverse(true, crash)?;
        ensure!(!seen.contains(&back), "Back revived an obsolete scope");
        start(back, "Back after crash recovery")?;
        rendered_once("after back")?;
        let forward = traverse(false, back)?;
        ensure!(
            !seen.contains(&forward) && forward != back,
            "Forward revived an obsolete scope"
        );
        crash_page(servo, &view, deadline, forward, reason)?;
        text(
            scoped(
                servo,
                &view,
                deadline,
                forward,
                &format!(
                    "String(history.length) + '|' + String(window.marker) + '|' + document.documentElement.textContent.includes({JS_NESTED_TEXT:?}) + '|' + document.querySelectorAll('iframe').length"
                ),
            )?,
            forward,
            "2|undefined|false|0",
        )?;
        rendered_once("after forward")?;
        seen.extend([back, forward]);
        let again = traverse(true, forward)?;
        ensure!(
            !seen.contains(&again),
            "Second back revived an obsolete scope"
        );
        start(again, "Second back")?;
        rendered_once("after the second back")?;
        seen.push(again);
    } else {
        // Reload fetches the document's URL, which is the source page's, without the result's
        // header. The source page has no frame, so the frame's page is not requested again.
        view.reload();
        drive_until(servo, deadline, || {
            delegate.active.get().is_some_and(|id| id != crash)
        })?;
        wait_any_marker(
            servo,
            &view,
            deadline,
            &[JS_NESTED_SOURCE, JS_NESTED_RESULT],
        )?;
        let reloaded = identity(servo, &view, deadline)?;
        ensure!(
            !seen.contains(&reloaded),
            "Reload revived an obsolete scope"
        );
        drive_until(servo, deadline, || {
            readiness(&delegate, reloaded).contains(&"load-complete")
        })?;
        text(
            scoped(
                servo,
                &view,
                deadline,
                reloaded,
                &format!(
                    "String(location.href) + '|' + String(window.origin) + '|' + document.querySelector('h1').textContent + '|' + String(window.marker) + '|' + document.documentElement.textContent.includes({JS_NESTED_TEXT:?}) + '|' + document.querySelectorAll('iframe').length + '|' + String(history.length)"
                ),
            )?,
            reloaded,
            &format!(
                "{ORIGIN}{JS_NESTED_SOURCE}|{ORIGIN}|{JS_NESTED_SOURCE}|{JS_NESTED_SOURCE}|false|0|{crash_history}"
            ),
        )
        .context("The nested result's source page after reload")?;
        settle(servo, deadline, 300)?;
        ensure!(
            *delegate.nested_requests.borrow() == requests(&[JS_NESTED_SOURCE]),
            "Reload did not fetch only the source page: {:?}",
            delegate.nested_requests.borrow()
        );
        rendered_once("after reload")?;
        stale(scoped(servo, &view, deadline, crash, "'obsolete'")?)?;
        seen.push(reloaded);
        // A page after the reloaded source page, then back and forward.
        load(servo, &view, deadline, JS_NESTED_NEXT)?;
        let next = identity(servo, &view, deadline)?;
        text(
            scoped(servo, &view, deadline, next, "String(history.length)")?,
            next,
            &(crash_history + 1).to_string(),
        )?;
        let back = traverse(true, next)?;
        ensure!(!seen.contains(&back), "Back revived an obsolete scope");
        wait_marker(servo, &view, deadline, JS_NESTED_SOURCE)?;
        text(
            scoped(servo, &view, deadline, back, &page)?,
            back,
            &format!("{ORIGIN}{JS_NESTED_SOURCE}|{ORIGIN}|{JS_NESTED_SOURCE}|false|0|true"),
        )
        .context("Back to the reloaded source page")?;
        rendered_once("after back")?;
        let forward = traverse(false, back)?;
        ensure!(
            !seen.contains(&forward) && forward != next,
            "Forward revived an obsolete scope"
        );
        wait_marker(servo, &view, deadline, JS_NESTED_NEXT)?;
        rendered_once("after forward")?;
    }
    ensure!(
        delegate.crash_reasons.borrow().len() == 1 && delegate.frame_failures.borrow().is_empty(),
        "Recovery caused another failure"
    );
    ensure!(
        child_frames(&view).is_empty(),
        "A later document has a child frame"
    );
    let late_errors = engine_errors.0.borrow()[errors_before..].to_vec();
    ensure!(
        late_errors.is_empty(),
        "A traversal after recovery raised engine errors: {late_errors:?}"
    );
    load(
        servo,
        &view,
        deadline,
        "/after-javascript-url-nested-failure",
    )?;
    let recovered = identity(servo, &view, deadline)?;
    text(
        scoped(
            servo,
            &view,
            deadline,
            recovered,
            "'javascript-url-nested-recovered'",
        )?,
        recovered,
        "javascript-url-nested-recovered",
    )?;
    let (survivor, survivor_document) = survivor;
    text(
        scoped(
            servo,
            survivor,
            deadline,
            survivor_document,
            "'javascript-url-nested-survivor'",
        )?,
        survivor_document,
        "javascript-url-nested-survivor",
    )?;
    if navigates {
        return Ok(format!(
            "a javascript: URL result with a same-site frame of its own rendered once, then the host navigated the frame to a second page (history length {}, one request and one message for each page), {}, the {} took the whole view with its frame (one crash notification, no frame notice, 8 callbacks released), the crash document was Servo's error page for {} with the origin null, no result, no marker, no frame, and no running script, and its history length was {crash_history}, {}, no second request for either page of the frame or second message, no engine error after recovery, new URL recovers, survivor usable",
            history_length + 1,
            if inactive {
                "a later page made the result an inactive history entry"
            } else {
                "the result was the current document"
            },
            failure.how(),
            if inactive {
                "the later page"
            } else {
                "the source page"
            },
            if inactive {
                "recovery dropped the result's entry and the frame's (history length 2), back reached the start page, forward restored the crash page, and a second back reached the start page again"
            } else {
                "reload fetched the source page without the result and its frame (no Content-Type header), and back and forward through a later page never rendered the result"
            }
        ));
    }
    Ok(format!(
        "a javascript: URL result with a same-site frame of its own rendered once (one request for the frame's page, one message from each script), {}, the {} took the whole view with its frame (one crash notification, no frame notice, 8 callbacks released), the crash document was Servo's error page for {} with the origin null, no result, no marker, no frame, and no running script, {}, no second request for the frame's page or message, the frame never loaded again, new URL recovers, survivor usable",
        if inactive {
            "a later page made the result an inactive history entry"
        } else {
            "the result was the current document"
        },
        failure.how(),
        if inactive {
            "the later page"
        } else {
            "the source page"
        },
        if inactive {
            "recovery dropped the result's entry (history length 2), back reached the start page, forward restored the crash page, and a second back reached the start page again"
        } else {
            "reload fetched the source page without the result and its frame (no Content-Type header), and back and forward through a later page never rendered the result"
        }
    ))
}

// A `javascript:` URL result at a frame's initial `about:blank`. The parent's page has an
// `<iframe>` with no `src`, so the frame's document is a script-less initial `about:blank` that
// runs in its parent's event loop. A host evaluation in the parent sets `frames[0].location.href`
// to a `javascript:` URL, which the frame permits because it is same-origin with its parent. The
// result replaces the frame's document and keeps the URL `about:blank`. It renders once: an
// image, a marker, and a console message. The parent's script thread then fails. A frame
// inside a failed document is not contained (`contained_failed_frames` skips it), so the whole
// view fails with its frame, as in the nested frame cases. A new image request or message, or
// any result text or marker in a later document, shows that the result rendered again. The
// request prefix `/js-frame-blank-` matches only the source page and the result's image.
const JS_FRAME_BLANK_SOURCE: &str = "/js-frame-blank-source";
const JS_FRAME_BLANK_IMAGE: &str = "/js-frame-blank-image";
const JS_FRAME_BLANK_NEXT: &str = "/frame-blank-next-page";
const JS_FRAME_BLANK_RESULT: &str = "js-frame-blank-result";
const JS_FRAME_BLANK_MESSAGE: &str = "js-frame-blank-result-ran";
const JS_FRAME_BLANK_TEXT: &str = "JS frame blank result";

fn javascript_url_frame_blank_failure(
    servo: &Servo,
    context: Rc<dyn RenderingContext>,
    deadline: Instant,
    engine_errors: &BackendErrors,
    multiprocess: bool,
    survivor: (&WebView, DocumentIdentity),
) -> Result<String> {
    let failure = ParseFailure::ScriptThread;
    let reason = failure.reason();
    let delegate = Rc::new(Delegate::default());
    *delegate.frame_markup.borrow_mut() =
        Some((JS_FRAME_BLANK_SOURCE.into(), "<iframe></iframe>".into()));
    let view = WebViewBuilder::new(servo, context)
        .url(url::Url::parse(&format!(
            "{ORIGIN}{JS_FRAME_BLANK_SOURCE}"
        ))?)
        .delegate(delegate.clone())
        .build();
    drive_until(servo, deadline, || delegate.loads.get() > 0)?;
    wait_marker(servo, &view, deadline, JS_FRAME_BLANK_SOURCE)?;
    let source = identity(servo, &view, deadline)?;
    // The parent's view of its frame: history length, frame count, the frame's URL, its marker,
    // and whether it shows the result's text.
    let frame_view = format!(
        "String(history.length) + '|' + frames.length + '|' + String(frames[0].location.href) + '|' + String(frames[0].marker) + '|' + frames[0].document.documentElement.textContent.includes({JS_FRAME_BLANK_TEXT:?})"
    );
    wait_text(
        servo,
        &view,
        deadline,
        source,
        &frame_view,
        "1|1|about:blank|undefined|false",
    )
    .context("The frame's initial document")?;
    let before = child_frames(&view);
    ensure!(
        before.len() == 1
            && before[0].live
            && before[0].crash.is_none()
            && !before[0].pending
            && before[0].parent.is_some(),
        "The initial frame was not live: {before:?}"
    );
    if multiprocess {
        // The initial `about:blank` shares its parent's event loop, so one process holds both.
        let host = std::process::id();
        let view_process = view.content_process_id_for_document_scope_probe();
        ensure!(
            view_process != host
                && view.frame_content_process_id_for_document_scope_probe() == view_process,
            "The initial frame did not share its parent's process"
        );
    }
    let javascript_url = format!(
        r#"javascript:'<h1>JS frame blank result</h1><img src={ORIGIN}{JS_FRAME_BLANK_IMAGE}><script>window.marker="js-frame-blank-result";console.log("js-frame-blank-result-ran")<\/script>'"#
    );
    text(
        scoped(
            servo,
            &view,
            deadline,
            source,
            &format!("frames[0].location.href = {javascript_url:?}; 'scheduled'"),
        )?,
        source,
        "scheduled",
    )?;
    wait_text(
        servo,
        &view,
        deadline,
        source,
        &frame_view,
        &format!("1|1|about:blank|{JS_FRAME_BLANK_RESULT}|true"),
    )
    .context("The result in the frame")?;
    drive_until(servo, deadline, || {
        delegate
            .frame_blank_requests
            .borrow()
            .iter()
            .any(|path| path == JS_FRAME_BLANK_IMAGE)
            && !delegate.console.borrow().is_empty()
    })?;
    // The result replaced the frame's document, not the parent's.
    ensure!(
        identity(servo, &view, deadline)? == source && delegate.active.get() == Some(source),
        "The frame's result changed the parent's scope"
    );
    let after = child_frames(&view);
    ensure!(
        after.len() == 1
            && after[0].context == before[0].context
            && after[0].live
            && after[0].crash.is_none()
            && !after[0].pending
            && after[0].event_loop == before[0].event_loop,
        "The result's frame is not the live initial frame: before={before:?}, after={after:?}"
    );
    settle(servo, deadline, 300)?;
    // The result rendered once: its image was requested once, and its script logged once.
    let rendered_once = |when: &str| -> Result<()> {
        ensure!(
            delegate
                .frame_blank_requests
                .borrow()
                .iter()
                .filter(|path| *path == JS_FRAME_BLANK_IMAGE)
                .count()
                == 1
                && delegate.console.borrow().as_slice() == [JS_FRAME_BLANK_MESSAGE],
            "The result rendered again {when}: {:?} {:?}",
            delegate.frame_blank_requests.borrow(),
            delegate.console.borrow()
        );
        Ok(())
    };
    rendered_once("before the failure")?;
    ensure!(
        delegate.frame_blank_requests.borrow().as_slice()
            == [JS_FRAME_BLANK_SOURCE, JS_FRAME_BLANK_IMAGE],
        "Unexpected requests before the failure: {:?}",
        delegate.frame_blank_requests.borrow()
    );

    // The parent's own document runs in the failed event loop, so the view fails as a whole.
    let ticket = delegate.ticket(source)?;
    let reply = scoped(
        servo,
        &view,
        deadline,
        source,
        "'before-frame-blank-failure'",
    )?;
    ensure!(reply.is_ok(), "Frame blank result control failed");
    view.crash_script_thread_for_document_scope_probe();
    let audit = CleanupAudit::queue(&view, Some(source), &delegate, true);
    drive_until(servo, failure.wait(deadline), || {
        audit.calls.get() == 8 && delegate.crashed.get()
    })
    .map_err(|error| {
        anyhow::anyhow!(
            "The frame blank result's {} did not revoke the view: {error}; calls={} crash={:?} notices={:?}",
            failure.how(),
            audit.calls.get(),
            delegate.crash_reasons.borrow(),
            delegate.frame_failures.borrow()
        )
    })?;
    audit.check()?;
    ensure!(
        delegate.crash_reasons.borrow().as_slice() == [reason]
            && view.pending_evaluations_for_document_scope_probe() == 0,
        "Unexpected failure notifications: {:?}",
        delegate.crash_reasons.borrow()
    );
    no_frame_notice("failed view", &delegate)?;
    delegate.reject(ticket, reply)?;
    drive_until(servo, deadline, || {
        delegate.active.get().is_some_and(|id| id != source)
    })?;
    let crash = identity(servo, &view, deadline)?;
    crash_page(servo, &view, deadline, crash, reason)?;
    // The crash document is Servo's error page for the source page. It has no result, marker, or
    // frame, and it runs no scripts. The crash fetch skips interception.
    let page = format!(
        "String(location.href) + '|' + String(window.origin) + '|' + String(window.marker) + '|' + document.documentElement.textContent.includes({JS_FRAME_BLANK_TEXT:?}) + '|' + document.querySelectorAll('iframe').length + '|' + {INSERTED_SCRIPT}"
    );
    text(
        scoped(servo, &view, deadline, crash, &page)?,
        crash,
        &format!("{ORIGIN}{JS_FRAME_BLANK_SOURCE}|null|undefined|false|0|undefined"),
    )
    .context("The frame blank result's crash document")?;
    ensure!(
        child_frames(&view).is_empty(),
        "The crash document has a child frame: {:?}",
        child_frames(&view)
    );
    text(
        scoped(servo, &view, deadline, crash, "String(history.length)")?,
        crash,
        "1",
    )
    .context("The crash document's history length")?;
    stale(scoped(servo, &view, deadline, source, "'obsolete'")?)?;
    ensure!(
        delegate.frame_blank_requests.borrow().as_slice()
            == [JS_FRAME_BLANK_SOURCE, JS_FRAME_BLANK_IMAGE],
        "The crash page requested a page of the result: {:?}",
        delegate.frame_blank_requests.borrow()
    );
    rendered_once("in the crash document")?;
    // The engine errors from here on cover reload and every traversal.
    settle(servo, deadline, 300)?;
    let errors_before = engine_errors.0.borrow().len();

    // Reload fetches the source page, without the result's header. Its frame is at `about:blank`
    // again, with no result.
    view.reload();
    drive_until(servo, deadline, || {
        delegate.active.get().is_some_and(|id| id != crash)
    })?;
    wait_marker(servo, &view, deadline, JS_FRAME_BLANK_SOURCE)?;
    let reloaded = identity(servo, &view, deadline)?;
    ensure!(
        reloaded != crash && reloaded != source,
        "Reload revived an obsolete scope"
    );
    drive_until(servo, deadline, || {
        readiness(&delegate, reloaded).contains(&"load-complete")
    })?;
    let later = format!(
        "String(location.href) + '|' + String(window.origin) + '|' + String(window.marker) + '|' + {frame_view}"
    );
    wait_text(
        servo,
        &view,
        deadline,
        reloaded,
        &later,
        &format!("{ORIGIN}{JS_FRAME_BLANK_SOURCE}|{ORIGIN}|{JS_FRAME_BLANK_SOURCE}|1|1|about:blank|undefined|false"),
    )
    .context("The source page after reload")?;
    settle(servo, deadline, 300)?;
    ensure!(
        delegate.frame_blank_requests.borrow().as_slice()
            == [
                JS_FRAME_BLANK_SOURCE,
                JS_FRAME_BLANK_IMAGE,
                JS_FRAME_BLANK_SOURCE
            ],
        "Reload did not fetch only the source page: {:?}",
        delegate.frame_blank_requests.borrow()
    );
    rendered_once("after reload")?;
    stale(scoped(servo, &view, deadline, crash, "'obsolete'")?)?;

    // A page after the reloaded source page, then back and forward.
    load(servo, &view, deadline, JS_FRAME_BLANK_NEXT)?;
    let next = identity(servo, &view, deadline)?;
    text(
        scoped(servo, &view, deadline, next, "String(history.length)")?,
        next,
        "2",
    )?;
    let traverse = |back: bool, from: DocumentIdentity| -> Result<DocumentIdentity> {
        let traversal = if back {
            view.go_back(1)
        } else {
            view.go_forward(1)
        };
        drive_until(servo, deadline, || {
            delegate.traversals.borrow().contains(&traversal)
        })?;
        drive_until(servo, deadline, || {
            delegate.active.get().is_some_and(|id| id != from)
        })?;
        identity(servo, &view, deadline)
    };
    let seen = [source, crash, reloaded, next];
    let back = traverse(true, next)?;
    ensure!(!seen.contains(&back), "Back revived an obsolete scope");
    wait_marker(servo, &view, deadline, JS_FRAME_BLANK_SOURCE)?;
    wait_text(
        servo,
        &view,
        deadline,
        back,
        &later,
        &format!("{ORIGIN}{JS_FRAME_BLANK_SOURCE}|{ORIGIN}|{JS_FRAME_BLANK_SOURCE}|2|1|about:blank|undefined|false"),
    )
    .context("Back to the reloaded source page")?;
    rendered_once("after back")?;
    let forward = traverse(false, back)?;
    ensure!(
        !seen.contains(&forward) && forward != back,
        "Forward revived an obsolete scope"
    );
    wait_marker(servo, &view, deadline, JS_FRAME_BLANK_NEXT)?;
    rendered_once("after forward")?;
    ensure!(
        delegate.crash_reasons.borrow().len() == 1 && delegate.frame_failures.borrow().is_empty(),
        "Recovery caused another failure"
    );
    let late_errors = engine_errors.0.borrow()[errors_before..].to_vec();
    ensure!(
        late_errors.is_empty(),
        "Recovery raised engine errors: {late_errors:?}"
    );
    load(
        servo,
        &view,
        deadline,
        "/after-javascript-url-frame-blank-failure",
    )?;
    let recovered = identity(servo, &view, deadline)?;
    text(
        scoped(
            servo,
            &view,
            deadline,
            recovered,
            "'javascript-url-frame-blank-recovered'",
        )?,
        recovered,
        "javascript-url-frame-blank-recovered",
    )?;
    let (survivor, survivor_document) = survivor;
    text(
        scoped(
            servo,
            survivor,
            deadline,
            survivor_document,
            "'javascript-url-frame-blank-survivor'",
        )?,
        survivor_document,
        "javascript-url-frame-blank-survivor",
    )?;
    Ok(format!(
        "the parent's frame with no src navigated its initial about:blank to a javascript: URL that rendered once (one image request, one message, URL still about:blank, the parent's scope and history length unchanged), the parent's {} took the whole view with its frame (one crash notification, no frame notice, 8 callbacks released), the crash document was Servo's error page for the source page with the origin null, no result, no marker, no frame, and no running script, reload fetched the source page again with a frame at about:blank and no result, and back and forward through a later page never rendered the result again (no second image request or message), no engine error after recovery, new URL recovers, survivor usable",
        failure.how()
    ))
}

// A `javascript:` URL result that is an inactive entry of a same-site frame's history when the
// whole view fails. The parent's page has an `<iframe src>`. Host evaluations in the parent set
// `frames[0].location.href` to a second page, then to a `javascript:` URL whose result replaces
// the second entry and renders once (an image, a marker, and a console message), then to a last
// page, which makes the result an inactive entry of the frame's history. The frame is same-site,
// so it runs in its parent's event loop. The parent's script thread then fails and the whole view
// fails with its frame. `contained_failed_frames` skips a frame inside a failed document, so the
// frame's pipelines close with the parent's, and `close_browsing_context` should remove the
// frame's diffs. A surviving diff would render the result again on back or forward. The request
// prefix `/js-frame-history-` matches the parent, the frame's three pages, and the result's
// image.
const JS_FRAME_HISTORY_PARENT: &str = "/js-frame-history-parent";
const JS_FRAME_HISTORY_FIRST: &str = "/js-frame-history-first";
const JS_FRAME_HISTORY_SECOND: &str = "/js-frame-history-second";
const JS_FRAME_HISTORY_LAST: &str = "/js-frame-history-last";
const JS_FRAME_HISTORY_IMAGE: &str = "/js-frame-history-image";
const JS_FRAME_HISTORY_NEXT: &str = "/frame-history-next-page";
const JS_FRAME_HISTORY_RESULT: &str = "js-frame-history-result";
const JS_FRAME_HISTORY_MESSAGE: &str = "js-frame-history-result-ran";
const JS_FRAME_HISTORY_TEXT: &str = "JS frame history result";

fn javascript_url_frame_history_failure(
    servo: &Servo,
    context: Rc<dyn RenderingContext>,
    deadline: Instant,
    engine_errors: &BackendErrors,
    multiprocess: bool,
    survivor: (&WebView, DocumentIdentity),
) -> Result<String> {
    let failure = ParseFailure::ScriptThread;
    let reason = failure.reason();
    let delegate = Rc::new(Delegate::default());
    *delegate.frame_markup.borrow_mut() = Some((
        JS_FRAME_HISTORY_PARENT.into(),
        format!("<iframe src={ORIGIN}{JS_FRAME_HISTORY_FIRST}></iframe>"),
    ));
    let view = WebViewBuilder::new(servo, context)
        .url(url::Url::parse(&format!(
            "{ORIGIN}{JS_FRAME_HISTORY_PARENT}"
        ))?)
        .delegate(delegate.clone())
        .build();
    drive_until(servo, deadline, || delegate.loads.get() > 0)?;
    wait_marker(servo, &view, deadline, JS_FRAME_HISTORY_PARENT)?;
    let source = identity(servo, &view, deadline)?;
    // The parent's view of its frame: history length, frame count, the frame's URL, its marker,
    // and whether it shows the result's text. A frame in the middle of a navigation has no
    // document element, so the read tolerates that.
    let frame_view = format!(
        "String(history.length) + '|' + frames.length + '|' + String(frames[0].location.href) + '|' + String(frames[0].marker) + '|' + (frames[0].document.documentElement?.textContent ?? '').includes({JS_FRAME_HISTORY_TEXT:?})"
    );
    wait_text(
        servo,
        &view,
        deadline,
        source,
        &frame_view,
        &format!("1|1|{ORIGIN}{JS_FRAME_HISTORY_FIRST}|{JS_FRAME_HISTORY_FIRST}|false"),
    )
    .context("The frame's first page")?;
    let before = child_frames(&view);
    ensure!(
        before.len() == 1
            && before[0].live
            && before[0].crash.is_none()
            && !before[0].pending
            && before[0].parent.is_some(),
        "The frame was not live: {before:?}"
    );
    if multiprocess {
        // The same-site frame shares its parent's event loop, so one process holds both.
        let host = std::process::id();
        let view_process = view.content_process_id_for_document_scope_probe();
        ensure!(
            view_process != host
                && view.frame_content_process_id_for_document_scope_probe() == view_process,
            "The frame did not share its parent's process"
        );
    }
    // A navigation before the frame's document is complete replaces its entry, so the host waits
    // for the load first.
    let navigate = |href: &str| -> Result<()> {
        wait_text(
            servo,
            &view,
            deadline,
            source,
            "String(frames[0].document?.readyState)",
            "complete",
        )
        .context("The frame's load")?;
        text(
            scoped(
                servo,
                &view,
                deadline,
                source,
                &format!("frames[0].location.href = {href:?}; 'scheduled'"),
            )?,
            source,
            "scheduled",
        )
    };
    // The frame's second page adds an entry to the parent's history.
    navigate(&format!("{ORIGIN}{JS_FRAME_HISTORY_SECOND}"))?;
    wait_text(
        servo,
        &view,
        deadline,
        source,
        &frame_view,
        &format!("2|1|{ORIGIN}{JS_FRAME_HISTORY_SECOND}|{JS_FRAME_HISTORY_SECOND}|false"),
    )
    .context("The frame's second page")?;
    // The result replaces the second entry.
    navigate(&format!(
        r#"javascript:'<h1>JS frame history result</h1><img src={ORIGIN}{JS_FRAME_HISTORY_IMAGE}><script>window.marker="js-frame-history-result";console.log("js-frame-history-result-ran")<\/script>'"#
    ))?;
    wait_text(
        servo,
        &view,
        deadline,
        source,
        &frame_view,
        &format!("2|1|{ORIGIN}{JS_FRAME_HISTORY_SECOND}|{JS_FRAME_HISTORY_RESULT}|true"),
    )
    .context("The result in the frame")?;
    drive_until(servo, deadline, || {
        delegate
            .frame_history_requests
            .borrow()
            .iter()
            .any(|path| path == JS_FRAME_HISTORY_IMAGE)
            && !delegate.console.borrow().is_empty()
    })?;
    // The last page makes the result an inactive entry of the frame's history.
    navigate(&format!("{ORIGIN}{JS_FRAME_HISTORY_LAST}"))?;
    wait_text(
        servo,
        &view,
        deadline,
        source,
        &frame_view,
        &format!("3|1|{ORIGIN}{JS_FRAME_HISTORY_LAST}|{JS_FRAME_HISTORY_LAST}|false"),
    )
    .context("The frame's last page")?;
    // The frame's navigations did not change the parent's document or scope.
    ensure!(
        identity(servo, &view, deadline)? == source && delegate.active.get() == Some(source),
        "The frame's navigations changed the parent's scope"
    );
    let after = child_frames(&view);
    ensure!(
        after.len() == 1
            && after[0].context == before[0].context
            && after[0].live
            && after[0].crash.is_none()
            && !after[0].pending
            && after[0].event_loop == before[0].event_loop,
        "The frame is not the live frame: before={before:?}, after={after:?}"
    );
    settle(servo, deadline, 300)?;
    // The result rendered once: its image was requested once, and its script logged once.
    let rendered_once = |when: &str| -> Result<()> {
        ensure!(
            delegate
                .frame_history_requests
                .borrow()
                .iter()
                .filter(|path| *path == JS_FRAME_HISTORY_IMAGE)
                .count()
                == 1
                && delegate.console.borrow().as_slice() == [JS_FRAME_HISTORY_MESSAGE],
            "The result rendered again {when}: {:?} {:?}",
            delegate.frame_history_requests.borrow(),
            delegate.console.borrow()
        );
        Ok(())
    };
    rendered_once("before the failure")?;
    ensure!(
        delegate.frame_history_requests.borrow().as_slice()
            == [
                JS_FRAME_HISTORY_PARENT,
                JS_FRAME_HISTORY_FIRST,
                JS_FRAME_HISTORY_SECOND,
                JS_FRAME_HISTORY_IMAGE,
                JS_FRAME_HISTORY_LAST
            ],
        "Unexpected requests before the failure: {:?}",
        delegate.frame_history_requests.borrow()
    );

    // The parent's own document runs in the failed event loop, so the view fails as a whole.
    let ticket = delegate.ticket(source)?;
    let reply = scoped(
        servo,
        &view,
        deadline,
        source,
        "'before-frame-history-failure'",
    )?;
    ensure!(reply.is_ok(), "Frame history result control failed");
    view.crash_script_thread_for_document_scope_probe();
    let audit = CleanupAudit::queue(&view, Some(source), &delegate, true);
    drive_until(servo, failure.wait(deadline), || {
        audit.calls.get() == 8 && delegate.crashed.get()
    })
    .map_err(|error| {
        anyhow::anyhow!(
            "The frame history result's {} did not revoke the view: {error}; calls={} crash={:?} notices={:?}",
            failure.how(),
            audit.calls.get(),
            delegate.crash_reasons.borrow(),
            delegate.frame_failures.borrow()
        )
    })?;
    audit.check()?;
    ensure!(
        delegate.crash_reasons.borrow().as_slice() == [reason]
            && view.pending_evaluations_for_document_scope_probe() == 0,
        "Unexpected failure notifications: {:?}",
        delegate.crash_reasons.borrow()
    );
    no_frame_notice("failed view", &delegate)?;
    delegate.reject(ticket, reply)?;
    drive_until(servo, deadline, || {
        delegate.active.get().is_some_and(|id| id != source)
    })?;
    let crash = identity(servo, &view, deadline)?;
    crash_page(servo, &view, deadline, crash, reason)?;
    // The crash document is Servo's error page for the parent's URL. It has no result, marker, or
    // frame, and it runs no scripts. The crash fetch skips interception.
    let page = format!(
        "String(location.href) + '|' + String(window.origin) + '|' + String(window.marker) + '|' + document.documentElement.textContent.includes({JS_FRAME_HISTORY_TEXT:?}) + '|' + document.querySelectorAll('iframe').length + '|' + {INSERTED_SCRIPT}"
    );
    text(
        scoped(servo, &view, deadline, crash, &page)?,
        crash,
        &format!("{ORIGIN}{JS_FRAME_HISTORY_PARENT}|null|undefined|false|0|undefined"),
    )
    .context("The frame history result's crash document")?;
    ensure!(
        child_frames(&view).is_empty(),
        "The crash document has a child frame: {:?}",
        child_frames(&view)
    );
    text(
        scoped(servo, &view, deadline, crash, "String(history.length)")?,
        crash,
        "1",
    )
    .context("The crash document's history length")?;
    stale(scoped(servo, &view, deadline, source, "'obsolete'")?)?;
    ensure!(
        delegate.frame_history_requests.borrow().len() == 5,
        "The crash page requested a page of the result: {:?}",
        delegate.frame_history_requests.borrow()
    );
    rendered_once("in the crash document")?;
    // The engine errors from here on cover reload and every traversal.
    settle(servo, deadline, 300)?;
    let errors_before = engine_errors.0.borrow().len();

    // Reload fetches the parent and the frame's first page again, with no result.
    view.reload();
    drive_until(servo, deadline, || {
        delegate.active.get().is_some_and(|id| id != crash)
    })?;
    wait_marker(servo, &view, deadline, JS_FRAME_HISTORY_PARENT)?;
    let reloaded = identity(servo, &view, deadline)?;
    ensure!(
        reloaded != crash && reloaded != source,
        "Reload revived an obsolete scope"
    );
    drive_until(servo, deadline, || {
        readiness(&delegate, reloaded).contains(&"load-complete")
    })?;
    let later = format!(
        "String(location.href) + '|' + String(window.origin) + '|' + String(window.marker) + '|' + {frame_view}"
    );
    wait_text(
        servo,
        &view,
        deadline,
        reloaded,
        &later,
        &format!("{ORIGIN}{JS_FRAME_HISTORY_PARENT}|{ORIGIN}|{JS_FRAME_HISTORY_PARENT}|1|1|{ORIGIN}{JS_FRAME_HISTORY_FIRST}|{JS_FRAME_HISTORY_FIRST}|false"),
    )
    .context("The parent after reload")?;
    settle(servo, deadline, 300)?;
    ensure!(
        delegate.frame_history_requests.borrow()[5..]
            == [JS_FRAME_HISTORY_PARENT, JS_FRAME_HISTORY_FIRST],
        "Reload did not fetch only the parent and the frame's first page: {:?}",
        delegate.frame_history_requests.borrow()
    );
    ensure!(
        delegate.frame_history_requests.borrow().len() == 7,
        "Reload requested more than two pages: {:?}",
        delegate.frame_history_requests.borrow()
    );
    rendered_once("after reload")?;
    stale(scoped(servo, &view, deadline, crash, "'obsolete'")?)?;

    // A page after the reloaded parent, then back and forward.
    load(servo, &view, deadline, JS_FRAME_HISTORY_NEXT)?;
    let next = identity(servo, &view, deadline)?;
    text(
        scoped(servo, &view, deadline, next, "String(history.length)")?,
        next,
        "2",
    )?;
    let traverse = |back: bool, from: DocumentIdentity| -> Result<DocumentIdentity> {
        let traversal = if back {
            view.go_back(1)
        } else {
            view.go_forward(1)
        };
        drive_until(servo, deadline, || {
            delegate.traversals.borrow().contains(&traversal)
        })?;
        drive_until(servo, deadline, || {
            delegate.active.get().is_some_and(|id| id != from)
        })?;
        identity(servo, &view, deadline)
    };
    let seen = [source, crash, reloaded, next];
    let back = traverse(true, next)?;
    ensure!(!seen.contains(&back), "Back revived an obsolete scope");
    wait_marker(servo, &view, deadline, JS_FRAME_HISTORY_PARENT)?;
    wait_text(
        servo,
        &view,
        deadline,
        back,
        &later,
        &format!("{ORIGIN}{JS_FRAME_HISTORY_PARENT}|{ORIGIN}|{JS_FRAME_HISTORY_PARENT}|2|1|{ORIGIN}{JS_FRAME_HISTORY_FIRST}|{JS_FRAME_HISTORY_FIRST}|false"),
    )
    .context("Back to the reloaded parent")?;
    rendered_once("after back")?;
    let forward = traverse(false, back)?;
    ensure!(
        !seen.contains(&forward) && forward != back,
        "Forward revived an obsolete scope"
    );
    wait_marker(servo, &view, deadline, JS_FRAME_HISTORY_NEXT)?;
    rendered_once("after forward")?;
    // No later document requested the frame's second or last page, or the result's image again.
    ensure!(
        !delegate.frame_history_requests.borrow()[5..]
            .iter()
            .any(|path| path == JS_FRAME_HISTORY_SECOND
                || path == JS_FRAME_HISTORY_LAST
                || path == JS_FRAME_HISTORY_IMAGE),
        "Recovery requested a page of the frame's history: {:?}",
        delegate.frame_history_requests.borrow()
    );
    ensure!(
        delegate.crash_reasons.borrow().len() == 1 && delegate.frame_failures.borrow().is_empty(),
        "Recovery caused another failure"
    );
    let late_errors = engine_errors.0.borrow()[errors_before..].to_vec();
    ensure!(
        late_errors.is_empty(),
        "Recovery raised engine errors: {late_errors:?}"
    );
    load(
        servo,
        &view,
        deadline,
        "/after-javascript-url-frame-history-failure",
    )?;
    let recovered = identity(servo, &view, deadline)?;
    text(
        scoped(
            servo,
            &view,
            deadline,
            recovered,
            "'javascript-url-frame-history-recovered'",
        )?,
        recovered,
        "javascript-url-frame-history-recovered",
    )?;
    let (survivor, survivor_document) = survivor;
    text(
        scoped(
            servo,
            survivor,
            deadline,
            survivor_document,
            "'javascript-url-frame-history-survivor'",
        )?,
        survivor_document,
        "javascript-url-frame-history-survivor",
    )?;
    Ok(format!(
        "the same-site frame navigated to a second page, to a javascript: URL that rendered once (one image request, one message, history length unchanged), and to a last page, which made the result an inactive entry of the frame's history, the parent's {} took the whole view with its frame (one crash notification, no frame notice, 8 callbacks released), the crash document was Servo's error page for the parent with the origin null, no result, no marker, no frame, and no running script, reload fetched the parent and the frame's first page again with no result, and back and forward through a later page never rendered the result again (no second image request or message, no request for the second or last page), no engine error after recovery, new URL recovers, survivor usable",
        failure.how()
    ))
}

// A `javascript:` URL result at a same-site frame's navigated `about:blank` that is an inactive
// entry of the frame's history when the whole view fails. The parent's page has an `<iframe src>`.
// Host evaluations in the parent set `frames[0].location.href` to `about:blank` (an entry of the
// frame's own, built in the parent's script thread), then to a `javascript:` URL whose result
// keeps the URL `about:blank`, replaces that entry, and renders once (an image, a marker, and a
// console message), then to a last page, which makes the result an inactive entry of the frame's
// history. The frame is same-site, so it runs in its parent's event loop. The parent's script
// thread then fails and the whole view fails with its frame. `contained_failed_frames` skips a
// frame inside a failed document, so the frame's pipelines close with the parent's, and
// `close_browsing_context` should remove the frame's diffs. A surviving entry whose load data keeps
// the result would render it again on back or forward. The request prefix `/js-frame-about-`
// matches the parent, the frame's first and last pages, and the result's image.
const JS_FRAME_ABOUT_PARENT: &str = "/js-frame-about-parent";
const JS_FRAME_ABOUT_FIRST: &str = "/js-frame-about-first";
const JS_FRAME_ABOUT_LAST: &str = "/js-frame-about-last";
const JS_FRAME_ABOUT_IMAGE: &str = "/js-frame-about-image";
const JS_FRAME_ABOUT_NEXT: &str = "/frame-about-next-page";
const JS_FRAME_ABOUT_RESULT: &str = "js-frame-about-result";
const JS_FRAME_ABOUT_MESSAGE: &str = "js-frame-about-result-ran";
const JS_FRAME_ABOUT_TEXT: &str = "JS frame about result";

fn javascript_url_frame_about_history_failure(
    servo: &Servo,
    context: Rc<dyn RenderingContext>,
    deadline: Instant,
    engine_errors: &BackendErrors,
    multiprocess: bool,
    survivor: (&WebView, DocumentIdentity),
) -> Result<String> {
    let failure = ParseFailure::ScriptThread;
    let reason = failure.reason();
    let delegate = Rc::new(Delegate::default());
    *delegate.frame_markup.borrow_mut() = Some((
        JS_FRAME_ABOUT_PARENT.into(),
        format!("<iframe src={ORIGIN}{JS_FRAME_ABOUT_FIRST}></iframe>"),
    ));
    let view = WebViewBuilder::new(servo, context)
        .url(url::Url::parse(&format!(
            "{ORIGIN}{JS_FRAME_ABOUT_PARENT}"
        ))?)
        .delegate(delegate.clone())
        .build();
    drive_until(servo, deadline, || delegate.loads.get() > 0)?;
    wait_marker(servo, &view, deadline, JS_FRAME_ABOUT_PARENT)?;
    let source = identity(servo, &view, deadline)?;
    // The parent's view of its frame: history length, frame count, the frame's URL, its marker,
    // and whether it shows the result's text. A frame in the middle of a navigation has no
    // document element, so the read tolerates that.
    let frame_view = format!(
        "String(history.length) + '|' + frames.length + '|' + String(frames[0].location.href) + '|' + String(frames[0].marker) + '|' + (frames[0].document.documentElement?.textContent ?? '').includes({JS_FRAME_ABOUT_TEXT:?})"
    );
    wait_text(
        servo,
        &view,
        deadline,
        source,
        &frame_view,
        &format!("1|1|{ORIGIN}{JS_FRAME_ABOUT_FIRST}|{JS_FRAME_ABOUT_FIRST}|false"),
    )
    .context("The frame's first page")?;
    let before = child_frames(&view);
    ensure!(
        before.len() == 1
            && before[0].live
            && before[0].crash.is_none()
            && !before[0].pending
            && before[0].parent.is_some(),
        "The frame was not live: {before:?}"
    );
    if multiprocess {
        // The same-site frame shares its parent's event loop, so one process holds both.
        let host = std::process::id();
        let view_process = view.content_process_id_for_document_scope_probe();
        ensure!(
            view_process != host
                && view.frame_content_process_id_for_document_scope_probe() == view_process,
            "The frame did not share its parent's process"
        );
    }
    // A navigation before the frame's document is complete replaces its entry, so the host waits
    // for the load first.
    let navigate = |href: &str| -> Result<()> {
        wait_text(
            servo,
            &view,
            deadline,
            source,
            "String(frames[0].document?.readyState)",
            "complete",
        )
        .context("The frame's load")?;
        text(
            scoped(
                servo,
                &view,
                deadline,
                source,
                &format!("frames[0].location.href = {href:?}; 'scheduled'"),
            )?,
            source,
            "scheduled",
        )
    };
    // The frame's `about:blank` adds an entry to the parent's history. Its document is built in
    // the parent's script thread, with no request and no marker.
    navigate("about:blank")?;
    wait_text(
        servo,
        &view,
        deadline,
        source,
        &frame_view,
        "2|1|about:blank|undefined|false",
    )
    .context("The frame's about:blank")?;
    // The result keeps the URL `about:blank` and replaces that entry.
    navigate(&format!(
        r#"javascript:'<h1>JS frame about result</h1><img src={ORIGIN}{JS_FRAME_ABOUT_IMAGE}><script>window.marker="js-frame-about-result";console.log("js-frame-about-result-ran")<\/script>'"#
    ))?;
    wait_text(
        servo,
        &view,
        deadline,
        source,
        &frame_view,
        &format!("2|1|about:blank|{JS_FRAME_ABOUT_RESULT}|true"),
    )
    .context("The result in the frame")?;
    drive_until(servo, deadline, || {
        delegate
            .frame_about_requests
            .borrow()
            .iter()
            .any(|path| path == JS_FRAME_ABOUT_IMAGE)
            && !delegate.console.borrow().is_empty()
    })?;
    // The last page makes the result an inactive entry of the frame's history.
    navigate(&format!("{ORIGIN}{JS_FRAME_ABOUT_LAST}"))?;
    wait_text(
        servo,
        &view,
        deadline,
        source,
        &frame_view,
        &format!("3|1|{ORIGIN}{JS_FRAME_ABOUT_LAST}|{JS_FRAME_ABOUT_LAST}|false"),
    )
    .context("The frame's last page")?;
    // The frame's navigations did not change the parent's document or scope.
    ensure!(
        identity(servo, &view, deadline)? == source && delegate.active.get() == Some(source),
        "The frame's navigations changed the parent's scope"
    );
    let after = child_frames(&view);
    ensure!(
        after.len() == 1
            && after[0].context == before[0].context
            && after[0].live
            && after[0].crash.is_none()
            && !after[0].pending
            && after[0].event_loop == before[0].event_loop,
        "The frame is not the live frame: before={before:?}, after={after:?}"
    );
    settle(servo, deadline, 300)?;
    // The result rendered once: its image was requested once, and its script logged once.
    let rendered_once = |when: &str| -> Result<()> {
        ensure!(
            delegate
                .frame_about_requests
                .borrow()
                .iter()
                .filter(|path| *path == JS_FRAME_ABOUT_IMAGE)
                .count()
                == 1
                && delegate.console.borrow().as_slice() == [JS_FRAME_ABOUT_MESSAGE],
            "The result rendered again {when}: {:?} {:?}",
            delegate.frame_about_requests.borrow(),
            delegate.console.borrow()
        );
        Ok(())
    };
    rendered_once("before the failure")?;
    ensure!(
        delegate.frame_about_requests.borrow().as_slice()
            == [
                JS_FRAME_ABOUT_PARENT,
                JS_FRAME_ABOUT_FIRST,
                JS_FRAME_ABOUT_IMAGE,
                JS_FRAME_ABOUT_LAST
            ],
        "Unexpected requests before the failure: {:?}",
        delegate.frame_about_requests.borrow()
    );

    // The parent's own document runs in the failed event loop, so the view fails as a whole.
    let ticket = delegate.ticket(source)?;
    let reply = scoped(
        servo,
        &view,
        deadline,
        source,
        "'before-frame-about-failure'",
    )?;
    ensure!(reply.is_ok(), "Frame about result control failed");
    view.crash_script_thread_for_document_scope_probe();
    let audit = CleanupAudit::queue(&view, Some(source), &delegate, true);
    drive_until(servo, failure.wait(deadline), || {
        audit.calls.get() == 8 && delegate.crashed.get()
    })
    .map_err(|error| {
        anyhow::anyhow!(
            "The frame about result's {} did not revoke the view: {error}; calls={} crash={:?} notices={:?}",
            failure.how(),
            audit.calls.get(),
            delegate.crash_reasons.borrow(),
            delegate.frame_failures.borrow()
        )
    })?;
    audit.check()?;
    ensure!(
        delegate.crash_reasons.borrow().as_slice() == [reason]
            && view.pending_evaluations_for_document_scope_probe() == 0,
        "Unexpected failure notifications: {:?}",
        delegate.crash_reasons.borrow()
    );
    no_frame_notice("failed view", &delegate)?;
    delegate.reject(ticket, reply)?;
    drive_until(servo, deadline, || {
        delegate.active.get().is_some_and(|id| id != source)
    })?;
    let crash = identity(servo, &view, deadline)?;
    crash_page(servo, &view, deadline, crash, reason)?;
    // The crash document is Servo's error page for the parent's URL. It has no result, marker, or
    // frame, and it runs no scripts. The crash fetch skips interception.
    let page = format!(
        "String(location.href) + '|' + String(window.origin) + '|' + String(window.marker) + '|' + document.documentElement.textContent.includes({JS_FRAME_ABOUT_TEXT:?}) + '|' + document.querySelectorAll('iframe').length + '|' + {INSERTED_SCRIPT}"
    );
    text(
        scoped(servo, &view, deadline, crash, &page)?,
        crash,
        &format!("{ORIGIN}{JS_FRAME_ABOUT_PARENT}|null|undefined|false|0|undefined"),
    )
    .context("The frame about result's crash document")?;
    ensure!(
        child_frames(&view).is_empty(),
        "The crash document has a child frame: {:?}",
        child_frames(&view)
    );
    text(
        scoped(servo, &view, deadline, crash, "String(history.length)")?,
        crash,
        "1",
    )
    .context("The crash document's history length")?;
    stale(scoped(servo, &view, deadline, source, "'obsolete'")?)?;
    ensure!(
        delegate.frame_about_requests.borrow().len() == 4,
        "The crash page requested a page of the result: {:?}",
        delegate.frame_about_requests.borrow()
    );
    rendered_once("in the crash document")?;
    // The engine errors from here on cover reload and every traversal.
    settle(servo, deadline, 300)?;
    let errors_before = engine_errors.0.borrow().len();

    // Reload fetches the parent and the frame's first page again, with no result.
    view.reload();
    drive_until(servo, deadline, || {
        delegate.active.get().is_some_and(|id| id != crash)
    })?;
    wait_marker(servo, &view, deadline, JS_FRAME_ABOUT_PARENT)?;
    let reloaded = identity(servo, &view, deadline)?;
    ensure!(
        reloaded != crash && reloaded != source,
        "Reload revived an obsolete scope"
    );
    drive_until(servo, deadline, || {
        readiness(&delegate, reloaded).contains(&"load-complete")
    })?;
    let later = format!(
        "String(location.href) + '|' + String(window.origin) + '|' + String(window.marker) + '|' + {frame_view}"
    );
    wait_text(
        servo,
        &view,
        deadline,
        reloaded,
        &later,
        &format!("{ORIGIN}{JS_FRAME_ABOUT_PARENT}|{ORIGIN}|{JS_FRAME_ABOUT_PARENT}|1|1|{ORIGIN}{JS_FRAME_ABOUT_FIRST}|{JS_FRAME_ABOUT_FIRST}|false"),
    )
    .context("The parent after reload")?;
    settle(servo, deadline, 300)?;
    ensure!(
        delegate.frame_about_requests.borrow()[4..]
            == [JS_FRAME_ABOUT_PARENT, JS_FRAME_ABOUT_FIRST],
        "Reload did not fetch only the parent and the frame's first page: {:?}",
        delegate.frame_about_requests.borrow()
    );
    ensure!(
        delegate.frame_about_requests.borrow().len() == 6,
        "Reload requested more than two pages: {:?}",
        delegate.frame_about_requests.borrow()
    );
    rendered_once("after reload")?;
    stale(scoped(servo, &view, deadline, crash, "'obsolete'")?)?;

    // A page after the reloaded parent, then back and forward.
    load(servo, &view, deadline, JS_FRAME_ABOUT_NEXT)?;
    let next = identity(servo, &view, deadline)?;
    text(
        scoped(servo, &view, deadline, next, "String(history.length)")?,
        next,
        "2",
    )?;
    let traverse = |back: bool, from: DocumentIdentity| -> Result<DocumentIdentity> {
        let traversal = if back {
            view.go_back(1)
        } else {
            view.go_forward(1)
        };
        drive_until(servo, deadline, || {
            delegate.traversals.borrow().contains(&traversal)
        })?;
        drive_until(servo, deadline, || {
            delegate.active.get().is_some_and(|id| id != from)
        })?;
        identity(servo, &view, deadline)
    };
    let seen = [source, crash, reloaded, next];
    let back = traverse(true, next)?;
    ensure!(!seen.contains(&back), "Back revived an obsolete scope");
    wait_marker(servo, &view, deadline, JS_FRAME_ABOUT_PARENT)?;
    wait_text(
        servo,
        &view,
        deadline,
        back,
        &later,
        &format!("{ORIGIN}{JS_FRAME_ABOUT_PARENT}|{ORIGIN}|{JS_FRAME_ABOUT_PARENT}|2|1|{ORIGIN}{JS_FRAME_ABOUT_FIRST}|{JS_FRAME_ABOUT_FIRST}|false"),
    )
    .context("Back to the reloaded parent")?;
    rendered_once("after back")?;
    let forward = traverse(false, back)?;
    ensure!(
        !seen.contains(&forward) && forward != back,
        "Forward revived an obsolete scope"
    );
    wait_marker(servo, &view, deadline, JS_FRAME_ABOUT_NEXT)?;
    rendered_once("after forward")?;
    // No later document requested the frame's last page or the result's image again.
    ensure!(
        !delegate.frame_about_requests.borrow()[4..]
            .iter()
            .any(|path| path == JS_FRAME_ABOUT_LAST || path == JS_FRAME_ABOUT_IMAGE),
        "Recovery requested a page of the frame's history: {:?}",
        delegate.frame_about_requests.borrow()
    );
    ensure!(
        delegate.crash_reasons.borrow().len() == 1 && delegate.frame_failures.borrow().is_empty(),
        "Recovery caused another failure"
    );
    let late_errors = engine_errors.0.borrow()[errors_before..].to_vec();
    ensure!(
        late_errors.is_empty(),
        "Recovery raised engine errors: {late_errors:?}"
    );
    load(
        servo,
        &view,
        deadline,
        "/after-javascript-url-frame-about-history-failure",
    )?;
    let recovered = identity(servo, &view, deadline)?;
    text(
        scoped(
            servo,
            &view,
            deadline,
            recovered,
            "'javascript-url-frame-about-history-recovered'",
        )?,
        recovered,
        "javascript-url-frame-about-history-recovered",
    )?;
    let (survivor, survivor_document) = survivor;
    text(
        scoped(
            servo,
            survivor,
            deadline,
            survivor_document,
            "'javascript-url-frame-about-history-survivor'",
        )?,
        survivor_document,
        "javascript-url-frame-about-history-survivor",
    )?;
    Ok(format!(
        "the same-site frame navigated to about:blank, to a javascript: URL that rendered once at about:blank (one image request, one message, history length unchanged), and to a last page, which made the result an inactive entry of the frame's history, the parent's {} took the whole view with its frame (one crash notification, no frame notice, 8 callbacks released), the crash document was Servo's error page for the parent with the origin null, no result, no marker, no frame, and no running script, reload fetched the parent and the frame's first page again with no result, and back and forward through a later page never rendered the result again (no second image request or message, no request for the last page), no engine error after recovery, new URL recovers, survivor usable",
        failure.how()
    ))
}

// Cross-site parsing fixtures. A loopback HTTP server serves each cross-site document, so the
// real loader streams its body. Parser-inserted scripts from `/held` paths stay withheld.
const CROSS_SITE_PARSE: &str = "/cross-site-parse";
const CROSS_SITE_RELOAD: &str =
    "<!doctype html><h1>reloaded</h1><script>window.marker='/cross-site-parse'</script>";
const PARSE_FRAME: &str = "/partial-frame";
const FRAME_SIBLING: &str = "/frame-sibling";
// Child frames report progress to the parent. These messages only order the fixture.
const FRAME_PARSING: &str = "<script>parent.postMessage('frame-parsing', '*')</script>";
const FRAME_RELOAD: &str =
    "<!doctype html><script>parent.postMessage('frame-complete', '*')</script>";
const FRAME_LISTENER: &str = "<script>addEventListener('message', event => { window.frameState = String(event.data) })</script>";

// Pad the body past Servo's MIME-sniffing buffer, so the parser runs the first script and then
// waits for the withheld script.
fn blocked_head(script: &str, held: &str) -> String {
    format!(
        "<!doctype html><!--{}-->{script}<script src='{held}'></script><p id='after-script'>",
        "p".repeat(SNIFF_BYTES)
    )
}

enum ParseCommand {
    Release,
    Stop,
}

struct ParseServed {
    // Whether the socket accepted the held tail. This does not show that Servo read it.
    tail_delivered: Option<bool>,
    paths: Vec<String>,
}

struct ParseServer {
    port: u16,
    commands: mpsc::Sender<ParseCommand>,
    worker: thread::JoinHandle<Result<ParseServed>>,
}

impl ParseServer {
    // The first request for `held` receives its headers and `head`. That response stays open
    // until release. A later request for `held` receives `reload`. Other paths receive a
    // complete page with a marker.
    fn start(held: &'static str, head: String, reload: &'static str) -> Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let port = listener.local_addr()?.port();
        listener.set_nonblocking(true)?;
        let (commands, received) = mpsc::channel();
        let worker = thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(60);
            let mut held_stream: Option<std::net::TcpStream> = None;
            let mut held_sent = false;
            let mut served = ParseServed {
                tail_delivered: None,
                paths: Vec::new(),
            };
            loop {
                match received.try_recv() {
                    Ok(ParseCommand::Release) => {
                        if let Some(mut stream) = held_stream.take() {
                            served.tail_delivered = Some(
                                stream
                                    .write_all(PARTIAL_TAIL.as_bytes())
                                    .and_then(|()| stream.flush())
                                    .is_ok(),
                            );
                        }
                    }
                    Ok(ParseCommand::Stop) | Err(mpsc::TryRecvError::Disconnected) => {
                        return Ok(served);
                    }
                    Err(mpsc::TryRecvError::Empty) => {}
                }
                let mut stream = match listener.accept() {
                    Ok((stream, _)) => stream,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        ensure!(
                            Instant::now() < deadline,
                            "Loopback fixture deadline exceeded"
                        );
                        thread::sleep(Duration::from_millis(1));
                        continue;
                    }
                    Err(error) => return Err(error.into()),
                };
                // Accepted sockets can inherit the listener's nonblocking mode on macOS.
                stream.set_nonblocking(false)?;
                stream.set_read_timeout(Some(Duration::from_secs(2)))?;
                stream.set_write_timeout(Some(Duration::from_secs(2)))?;
                let request = read_loopback_request(&mut stream)?;
                let path = request.split(' ').nth(1).unwrap_or_default().to_owned();
                served.paths.push(path.clone());
                if path == held && !held_sent {
                    held_sent = true;
                    write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{head}",
                        head.len() + PARTIAL_TAIL.len()
                    )?;
                    stream.flush()?;
                    held_stream = Some(stream);
                    continue;
                }
                let body = if path == held {
                    reload.to_owned()
                } else {
                    format!("<!doctype html><h1>{path}</h1><script>window.marker={path:?}</script>")
                };
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )?;
            }
        });
        Ok(Self {
            port,
            commands,
            worker,
        })
    }

    fn origin(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    fn release(&self) -> Result<()> {
        self.commands
            .send(ParseCommand::Release)
            .map_err(|_| anyhow::anyhow!("Loopback fixture stopped early"))
    }

    fn finish(self) -> Result<ParseServed> {
        let _ = self.commands.send(ParseCommand::Stop);
        self.worker
            .join()
            .map_err(|_| anyhow::anyhow!("Loopback fixture panicked"))?
    }
}

#[derive(Clone, Copy, PartialEq)]
enum ParseFailure {
    // The failed document's script thread unwinds.
    ScriptThread,
    // The failed document's content process exits at a barrier. Multiprocess only.
    ProcessExit,
    // The host kills the failed document's content process at a barrier. Multiprocess only.
    ProcessKill,
    // The constellation's channel to a frame's event loop closes, and one send to the frame
    // fails. No script thread unwinds and no process exits. Only frame paths use it.
    Send,
    // The failed frame's script thread unwinds, and the constellation sends to its pipeline
    // before it reads the panic report. The send then fails against a dead receiver.
    DeadThreadSend,
    // The constellation kills the failed frame's content process, and sends to its pipeline
    // before it reads the lifeline. The send then fails against a dead process. Multiprocess only.
    DeadProcessSend,
}

impl ParseFailure {
    fn is_send(self) -> bool {
        matches!(
            self,
            Self::Send | Self::DeadThreadSend | Self::DeadProcessSend
        )
    }

    // For a failed send, the reason continues with the channel's own error.
    fn reason(self) -> &'static str {
        match self {
            Self::ScriptThread => "S1 probe actual script-thread panic",
            Self::ProcessExit | Self::ProcessKill => "Content process disconnected",
            Self::Send | Self::DeadThreadSend | Self::DeadProcessSend => "Send failed (",
        }
    }

    fn reported(self, reason: &str) -> bool {
        match self {
            Self::Send | Self::DeadThreadSend | Self::DeadProcessSend => {
                reason.starts_with(self.reason())
            }
            _ => reason == self.reason(),
        }
    }

    fn how(self) -> &'static str {
        match self {
            Self::ScriptThread => "script-thread unwind",
            Self::ProcessExit => "child exit",
            Self::ProcessKill => "host SIGKILL",
            Self::Send => "failed send",
            Self::DeadThreadSend => "send to a dead script thread",
            Self::DeadProcessSend => "send to a killed content process",
        }
    }

    // Only the lifeline can report a process failure. Bound its delay.
    fn wait(self, deadline: Instant) -> Instant {
        match self {
            Self::ScriptThread | Self::Send | Self::DeadThreadSend | Self::DeadProcessSend => {
                deadline
            }
            Self::ProcessExit | Self::ProcessKill => {
                deadline.min(Instant::now() + Duration::from_secs(5))
            }
        }
    }
}

// The expected notice entry for one failed frame. `root` is the top-level document that holds
// the frame tree, and `active` is whether it is the view's active document. `steps` lists each
// frame from that document down to the failed frame, as (browsing context, pipeline) pairs. The
// root is not always the active document: an inactive back or forward entry can hold the frame.
fn frame_at(
    root: DocumentIdentity,
    active: bool,
    steps: &[(BrowsingContextId, PipelineId)],
) -> FailedFrame {
    let last = steps.last().expect("A frame path has at least one frame");
    FailedFrame {
        browsing_context_id: last.0,
        pipeline_id: last.1,
        pending_pipeline_id: None,
        path: EnginePath {
            document: Some(root),
            active,
            resolution: FramePathResolution::Complete,
            frames: steps
                .iter()
                .map(|&(browsing_context_id, pipeline_id)| FramePathStep {
                    browsing_context_id,
                    pipeline_id,
                })
                .collect(),
        },
    }
}

// The expected notice entry for a frame whose current and pending pipelines failed together. The
// path's last step and `pipeline_id` name the current pipeline, and the pending one is named beside it.
fn with_pending(mut frame: FailedFrame, pending: PipelineId) -> FailedFrame {
    frame.pending_pipeline_id = Some(pending);
    frame
}

// The expected steps from the top-level document down to one frame in the constellation's
// record: the ancestors' browsing contexts and current pipelines, then the frame itself.
fn steps_to(
    frames: &[ChildFrame],
    target: &ChildFrame,
    pipeline: PipelineId,
) -> Vec<(BrowsingContextId, PipelineId)> {
    let mut steps = vec![(target.context, pipeline)];
    let mut parent = target.parent;
    while let Some(context) = parent {
        let Some(ancestor) = frames.iter().find(|frame| frame.context == context) else {
            break;
        };
        steps.push((ancestor.context, ancestor.pipeline));
        parent = ancestor.parent;
    }
    steps.reverse();
    steps
}

// The engine's notice of a contained frame failure. `parent` is the view's active document when
// the engine handled the failure, which is context only. Each failed frame carries its own path
// from the document that holds it. A notice is no authority, and the host keeps its scope.
fn frame_notice(
    notices: &[FrameFailure],
    parent: DocumentIdentity,
    frame: &FailedFrame,
    failure: ParseFailure,
) -> Result<()> {
    ensure!(
        notices.len() == 1
            && notices[0].document == Some(parent)
            && notices[0].frames.as_slice() == std::slice::from_ref(frame)
            && notices[0]
                .frames
                .iter()
                .all(|named| named.path.is_complete())
            && failure.reported(&notices[0].reason),
        "Unexpected frame failure notices: {notices:?}; expected {frame:?} for {parent:?}"
    );
    marks_are_incomplete(&frame.path)
}

// The engine marks a path whose root it could not resolve, or whose root pipeline has no document
// identity yet, and the host must not treat it as a complete location. No fixture layout makes the
// engine build such a path, so this checks the host rule on both marks of a copy of a real path.
fn marks_are_incomplete(path: &EnginePath) -> Result<()> {
    for resolution in [
        FramePathResolution::RootWithoutIdentity,
        FramePathResolution::UnresolvedChain,
    ] {
        let marked = EnginePath {
            document: None,
            active: false,
            resolution,
            frames: path.frames.clone(),
        };
        ensure!(
            path.is_complete() && !marked.is_complete() && marked != *path,
            "A path marked {resolution:?} counted as complete"
        );
    }
    Ok(())
}

// A view that kept no failed frame, or whose own document failed, receives no frame notice.
fn no_frame_notice(name: &str, delegate: &Delegate) -> Result<()> {
    ensure!(
        delegate.frame_failures.borrow().is_empty(),
        "The {name} received a frame failure notice: {:?}",
        delegate.frame_failures.borrow()
    );
    Ok(())
}

fn held_count(delegate: &Delegate, path: &str) -> usize {
    delegate
        .held
        .borrow()
        .iter()
        .filter(|load| load.request().url.path() == path)
        .count()
}

fn serve_counting_script(load: WebResourceLoad) {
    let mut response = WebResourceResponse::new(load.request().url.clone());
    response
        .headers
        .insert("content-type", "text/javascript".parse().unwrap());
    let mut response = load.intercept(response);
    response.send_body_data(HELD_SERVED.as_bytes().to_vec());
    response.finish();
}

// Release withheld scripts with late data. The failed document must not receive it.
fn release_held(delegate: &Delegate, path: &str, expected: usize) -> Result<()> {
    let held = delegate.held.take();
    ensure!(
        held.len() == expected && held.iter().all(|load| load.request().url.path() == path),
        "Unexpected withheld requests: {:?}",
        held.iter()
            .map(|load| load.request().url.to_string())
            .collect::<Vec<_>>()
    );
    for load in held {
        let url = load.request().url.clone();
        let mut late = load.intercept(WebResourceResponse::new(url));
        late.send_body_data(b"window.marker='late-script'".to_vec());
        late.finish();
    }
    Ok(())
}

// Lifecycle readiness events for one document, in order.
fn readiness(delegate: &Delegate, document: DocumentIdentity) -> Vec<&'static str> {
    delegate
        .events
        .borrow()
        .iter()
        .filter_map(|event| match event {
            DocumentLifecycle::DomReady(id) if *id == document => Some("dom-ready"),
            DocumentLifecycle::LoadComplete(id) if *id == document => Some("load-complete"),
            _ => None,
        })
        .collect()
}

// A cross-site navigation's document parses in a separate event loop. Servo activates it when
// the script thread creates it at the response headers, so it is no longer pending while it
// parses. The source document stays in history in its own event loop with a popup.
#[allow(clippy::too_many_arguments)]
fn cross_site_parse_failure(
    servo: &Servo,
    context: Rc<dyn RenderingContext>,
    deadline: Instant,
    engine_errors: &BackendErrors,
    multiprocess: bool,
    survivor: (&WebView, DocumentIdentity),
    failure: ParseFailure,
) -> Result<String> {
    ensure!(!failure.is_send(), "Only frame paths cover a failed send");
    let reason = failure.reason();
    let held_path = "/held-cross-site-script";
    let delegate = Rc::new(Delegate::default());
    let view = WebViewBuilder::new(servo, context.clone())
        .url(url::Url::parse(&format!("{ORIGIN}/cross-site-first"))?)
        .delegate(delegate.clone())
        .build();
    drive_until(servo, deadline, || delegate.loads.get() > 0)?;
    load(servo, &view, deadline, "/cross-site-source")?;
    let source = identity(servo, &view, deadline)?;
    // The popup's `about:blank` document shares the source document's event loop.
    let (popup, popup_delegate, popup_document) =
        open_popup(servo, &view, &delegate, context, deadline, source)?;
    let server = ParseServer::start(
        CROSS_SITE_PARSE,
        blocked_head(
            "<script>window.marker='/cross-site-parse'</script>",
            held_path,
        ),
        CROSS_SITE_RELOAD,
    )?;
    delegate.loopback_port.set(server.port);
    let origin = server.origin();
    view.load(url::Url::parse(&format!("{origin}{CROSS_SITE_PARSE}"))?);
    drive_until(servo, deadline, || {
        delegate.active.get().is_some_and(|id| id != source)
    })?;
    wait_marker(servo, &view, deadline, CROSS_SITE_PARSE)?;
    // Servo's prefetch tokenizer and the blocked parser each request the script.
    drive_until(servo, deadline, || held_count(&delegate, held_path) == 2)?;
    let failed = identity(servo, &view, deadline)?;
    ensure!(
        failed != source
            && failed.pipeline_id() != source.pipeline_id()
            && delegate.active.get() == Some(failed),
        "The cross-site document did not activate in a new pipeline"
    );
    text(
        scoped(
            servo,
            &view,
            deadline,
            failed,
            "document.readyState + ':' + (document.getElementById('after-script') === null)",
        )?,
        failed,
        "loading:true",
    )?;
    // No pending top-level pipeline remains while the document parses. With one, this
    // probe would unwind it and the case would fail.
    ensure!(
        view.crash_pending_script_thread_for_document_scope_probe()
            .is_none(),
        "A pending top-level pipeline remained while the document parsed"
    );
    if multiprocess {
        let failed_process = view.content_process_id_for_document_scope_probe();
        ensure!(
            failed_process != std::process::id()
                && failed_process != popup.content_process_id_for_document_scope_probe(),
            "The cross-site document shared the source event loop's process"
        );
    }
    let ticket = delegate.ticket(failed)?;
    let reply = scoped(
        servo,
        &view,
        deadline,
        failed,
        "'before-cross-site-failure'",
    )?;
    ensure!(reply.is_ok(), "Cross-site parse control failed");
    let popup_ticket = popup_delegate.ticket(popup_document)?;
    let popup_reply = scoped(servo, &popup, deadline, popup_document, "'popup-retained'")?;
    ensure!(popup_reply.is_ok(), "Popup control failed");
    let queue = || CleanupAudit::queue(&view, Some(failed), &delegate, true);
    let audit = match failure {
        // The constellation forwards both messages in order, so the unwind precedes these requests.
        ParseFailure::ScriptThread => {
            view.crash_script_thread_for_document_scope_probe();
            queue()
        }
        ParseFailure::ProcessExit => {
            view.with_terminating_content_process_for_document_scope_probe(queue)
        }
        ParseFailure::ProcessKill => {
            view.with_killed_content_process_for_document_scope_probe(queue)
        }
        ParseFailure::Send | ParseFailure::DeadThreadSend | ParseFailure::DeadProcessSend => {
            unreachable!("Only frame paths cover a failed send")
        }
    };
    // Send no further work to the failed document. Only revocation can complete these callbacks.
    drive_until(servo, failure.wait(deadline), || {
        audit.calls.get() == 8 && delegate.crashed.get()
    })
    .map_err(|error| {
        anyhow::anyhow!(
            "Cross-site parse {} did not revoke: {error}; active={:?}, calls={}, crashes={:?}",
            failure.how(),
            delegate.active.get(),
            audit.calls.get(),
            delegate.crash_reasons.borrow()
        )
    })?;
    audit.check()?;
    ensure!(
        delegate.crash_reasons.borrow().as_slice() == [reason],
        "Unexpected failure notifications: {:?}",
        delegate.crash_reasons.borrow()
    );
    ensure!(
        view.pending_evaluations_for_document_scope_probe() == 0,
        "Cross-site parse failure retained callbacks"
    );
    delegate.reject(ticket, reply)?;
    // The popup in the source event loop keeps its scope and its retained reply.
    ensure!(
        popup_delegate.active.get() == Some(popup_document)
            && popup_delegate.generation.get() == popup_ticket.generation
            && !popup_delegate.crashed.get(),
        "The failure revoked a document in the source event loop"
    );
    ensure!(
        popup_delegate.deliver(popup_ticket, popup_reply),
        "The source event loop's retained reply lost its scope"
    );
    drive_until(servo, deadline, || {
        delegate.active.get().is_some_and(|id| id != failed)
    })?;
    let crash = identity(servo, &view, deadline)?;
    crash_page(servo, &view, deadline, crash, reason)?;
    // Late script and body data for the failed document must not reach any live document.
    let errors_before_release = engine_errors.0.borrow().len();
    release_held(&delegate, held_path, 2)?;
    server.release()?;
    let settle = Instant::now() + Duration::from_millis(300);
    drive_until(servo, deadline, || Instant::now() >= settle)?;
    ensure!(
        identity(servo, &view, deadline)? == crash,
        "Late response data replaced the crash document"
    );
    crash_page(servo, &view, deadline, crash, reason)?;
    ensure!(
        readiness(&delegate, failed).is_empty(),
        "The failed cross-site document reported readiness"
    );
    ensure!(
        delegate.crash_reasons.borrow().len() == 1,
        "Late response data caused another failure"
    );
    let late_errors = engine_errors.0.borrow()[errors_before_release..].to_vec();
    ensure!(
        late_errors.is_empty(),
        "Late response data raised engine errors: {late_errors:?}"
    );
    stale(scoped(servo, &view, deadline, failed, "'obsolete'")?)?;
    stale(scoped(servo, &view, deadline, source, "'obsolete'")?)?;
    // Reload restores the failed load. The second response is complete.
    delegate.serve_held.set(true);
    view.reload();
    drive_until(servo, deadline, || {
        delegate.active.get().is_some_and(|id| id != crash)
    })?;
    wait_marker(servo, &view, deadline, CROSS_SITE_PARSE)?;
    let reloaded = identity(servo, &view, deadline)?;
    ensure!(
        reloaded != failed,
        "Reload revived the failed cross-site scope"
    );
    text(
        scoped(servo, &view, deadline, reloaded, "String(window.origin)")?,
        reloaded,
        &origin,
    )?;
    // Recovery closed the source document's history pipeline in the healthy event loop.
    // Back must rebuild it with a fresh identity.
    let traversal = view.go_back(1);
    drive_until(servo, deadline, || {
        delegate.traversals.borrow().contains(&traversal)
    })?;
    wait_marker(servo, &view, deadline, "/cross-site-source")?;
    let back = identity(servo, &view, deadline)?;
    ensure!(
        back != source,
        "Back revived the closed source document's scope"
    );
    text(
        scoped(servo, &view, deadline, back, "String(window.origin)")?,
        back,
        ORIGIN,
    )?;
    stale(scoped(servo, &view, deadline, source, "'obsolete'")?)?;
    load(servo, &view, deadline, "/after-cross-site-failure")?;
    let recovered = identity(servo, &view, deadline)?;
    text(
        scoped(servo, &view, deadline, recovered, "'cross-site-recovered'")?,
        recovered,
        "cross-site-recovered",
    )?;
    text(
        scoped(servo, &popup, deadline, popup_document, "'popup-survivor'")?,
        popup_document,
        "popup-survivor",
    )?;
    let (survivor, survivor_document) = survivor;
    text(
        scoped(
            servo,
            survivor,
            deadline,
            survivor_document,
            "'cross-site-survivor'",
        )?,
        survivor_document,
        "cross-site-survivor",
    )?;
    ensure!(
        audit.calls.get() == 8,
        "Cross-site parse recovery repeated callbacks"
    );
    let served = server.finish()?;
    ensure!(
        served.paths == [CROSS_SITE_PARSE, CROSS_SITE_PARSE],
        "Unexpected loopback requests: {:?}",
        served.paths
    );
    Ok(format!(
        "{}, separate event loop, no pending pipeline during parse, 8 callbacks released, source-loop popup kept scope, late data ignored, tail_delivered={:?}, reload, back, and new URL recover, survivor usable",
        failure.how(),
        served.tail_delivered
    ))
}

#[derive(Clone, Copy, PartialEq)]
enum FrameParse {
    // A cross-site child frame waits for a withheld script in a loopback response.
    CrossSite,
    // A sandboxed `srcdoc` child has an opaque origin, so Servo never reuses an event loop for it.
    SandboxedSrcdoc,
}

impl FrameParse {
    fn parent_path(self) -> &'static str {
        match self {
            Self::CrossSite => "/frame-parent",
            Self::SandboxedSrcdoc => "/sandboxed-srcdoc-parent",
        }
    }

    fn held_path(self) -> &'static str {
        match self {
            Self::CrossSite => "/held-frame-script",
            Self::SandboxedSrcdoc => "/held-sandboxed-script",
        }
    }

    // The prefetch tokenizer also requests the script of a fetched document.
    fn held_requests(self) -> usize {
        match self {
            Self::CrossSite => 2,
            Self::SandboxedSrcdoc => 1,
        }
    }
}

// The constellation's record of the active top-level document's newest child frame: its
// current pipeline, whether that pipeline is live, its crash details, and whether the frame
// has a pending pipeline. Page JavaScript cannot supply these values.
fn frame_state(view: &WebView) -> Result<(PipelineId, bool, Option<String>, bool)> {
    view.frame_state_for_document_scope_probe()
        .ok_or_else(|| anyhow::anyhow!("The parent has no child frame"))
}

// The constellation's record of the load data of the same frame's current pipeline: the
// pipeline, the load data's URL, its `javascript:` URL result, and its `Content-Type` request
// header. Page JavaScript cannot supply these values.
fn frame_load_data(view: &WebView) -> Result<(PipelineId, String, Option<String>, Option<String>)> {
    view.frame_load_data_for_document_scope_probe()
        .ok_or_else(|| anyhow::anyhow!("The parent has no child frame"))
}

// The same frame's browsing context and its newest pending pipeline, if any.
fn frame_ids(view: &WebView) -> Result<(BrowsingContextId, Option<PipelineId>)> {
    view.frame_ids_for_document_scope_probe()
        .ok_or_else(|| anyhow::anyhow!("The parent has no child frame"))
}

// Drive the engine for a fixed time, so queued engine messages reach the host.
fn settle(servo: &Servo, deadline: Instant, milliseconds: u64) -> Result<()> {
    let settle = Instant::now() + Duration::from_millis(milliseconds);
    drive_until(servo, deadline, || Instant::now() >= settle)
}

// Fail the event loop of a child frame while its parser waits for a withheld script.
// The parent runs in another event loop. One popup shares the parent's event loop, and for a
// cross-site child, another popup loads the child's site and shares the child's event loop.
#[allow(clippy::too_many_arguments)]
fn frame_parse_failure(
    servo: &Servo,
    context: Rc<dyn RenderingContext>,
    deadline: Instant,
    engine_errors: &BackendErrors,
    multiprocess: bool,
    survivor: (&WebView, DocumentIdentity),
    frame: FrameParse,
    failure: ParseFailure,
) -> Result<String> {
    ensure!(!failure.is_send(), "Only frame paths cover a failed send");
    let reason = failure.reason();
    let parent_path = frame.parent_path();
    let held_path = frame.held_path();
    let server = match frame {
        FrameParse::CrossSite => Some(ParseServer::start(
            PARSE_FRAME,
            blocked_head(FRAME_PARSING, held_path),
            FRAME_RELOAD,
        )?),
        FrameParse::SandboxedSrcdoc => None,
    };
    let markup = match &server {
        Some(server) => format!(
            "{FRAME_LISTENER}<iframe src='{}{PARSE_FRAME}'></iframe>",
            server.origin()
        ),
        None => format!(
            "{FRAME_LISTENER}<iframe sandbox='allow-scripts' srcdoc=\"{FRAME_PARSING}<script src='{held_path}'></script><p id='after-script'>\"></iframe>"
        ),
    };
    let delegate = Rc::new(Delegate::default());
    *delegate.frame_markup.borrow_mut() = Some((parent_path.into(), markup));
    if let Some(server) = &server {
        delegate.loopback_port.set(server.port);
    }
    let view = WebViewBuilder::new(servo, context.clone())
        .url(url::Url::parse(&format!("{ORIGIN}{parent_path}"))?)
        .delegate(delegate.clone())
        .build();
    // The parent's load event waits for the child, so wait for activation and the marker.
    drive_until(servo, deadline, || delegate.active.get().is_some())?;
    wait_marker(servo, &view, deadline, parent_path)?;
    let parent = identity(servo, &view, deadline)?;
    wait_text(
        servo,
        &view,
        deadline,
        parent,
        "String(window.frameState)",
        "frame-parsing",
    )?;
    drive_until(servo, deadline, || {
        held_count(&delegate, held_path) == frame.held_requests()
    })?;
    // The parent finishes parsing, but its load event waits for the blocked child.
    drive_until(servo, deadline, || !readiness(&delegate, parent).is_empty())?;
    ensure!(
        readiness(&delegate, parent) == ["dom-ready"],
        "Unexpected parent readiness before the failure: {:?}",
        readiness(&delegate, parent)
    );
    // The parent cannot reach the child's document synchronously, unlike a same-thread srcdoc.
    text(
        scoped(
            servo,
            &view,
            deadline,
            parent,
            "document.readyState + ':' + frames.length + ':' + (() => { try { return String(frames[0].document); } catch (error) { return error.name; } })()",
        )?,
        parent,
        "interactive:1:SecurityError",
    )?;
    // This popup's `about:blank` document shares the parent's event loop.
    let (parent_loop, parent_loop_delegate, parent_loop_document) =
        open_popup(servo, &view, &delegate, context.clone(), deadline, parent)?;
    // This popup loads the child's site, so it shares the child's event loop.
    let child_loop = match &server {
        Some(server) => {
            let (popup, popup_delegate, _) =
                open_popup(servo, &view, &delegate, context.clone(), deadline, parent)?;
            popup_delegate.loopback_port.set(server.port);
            popup.load(url::Url::parse(&format!(
                "{}{FRAME_SIBLING}",
                server.origin()
            ))?);
            wait_marker(servo, &popup, deadline, FRAME_SIBLING)?;
            let document = identity(servo, &popup, deadline)?;
            Some((popup, popup_delegate, document))
        }
        None => None,
    };
    let processes = if multiprocess {
        let parent_process = view.content_process_id_for_document_scope_probe();
        let frame_process = view.frame_content_process_id_for_document_scope_probe();
        ensure!(
            frame_process != parent_process
                && frame_process != std::process::id()
                && parent_loop.content_process_id_for_document_scope_probe() == parent_process,
            "The child frame did not run in its own content process"
        );
        if let Some((popup, ..)) = &child_loop {
            ensure!(
                popup.content_process_id_for_document_scope_probe() == frame_process,
                "The child-site popup did not share the child frame's content process"
            );
        }
        Some((parent_process, frame_process))
    } else {
        None
    };
    // The constellation's record of the child frame before the failure.
    let before = frame_state(&view)?;
    ensure!(
        before.1 && before.2.is_none() && !before.3,
        "Unexpected child frame state before the failure: {before:?}"
    );
    let failed_frame = frame_at(parent, true, &[(frame_ids(&view)?.0, before.0)]);
    let ticket = delegate.ticket(parent)?;
    let reply = scoped(servo, &view, deadline, parent, "'before-frame-failure'")?;
    ensure!(reply.is_ok(), "Frame parse control failed");
    let parent_loop_ticket = parent_loop_delegate.ticket(parent_loop_document)?;
    let parent_loop_reply = scoped(
        servo,
        &parent_loop,
        deadline,
        parent_loop_document,
        "'parent-loop-retained'",
    )?;
    ensure!(
        parent_loop_reply.is_ok(),
        "Parent-loop popup control failed"
    );
    let child_loop_retained = match &child_loop {
        Some((popup, popup_delegate, document)) => {
            let ticket = popup_delegate.ticket(*document)?;
            let reply = scoped(servo, popup, deadline, *document, "'child-loop-retained'")?;
            ensure!(reply.is_ok(), "Child-loop popup control failed");
            Some((ticket, reply))
        }
        None => None,
    };
    let mut separate = None;
    // Hold the healthy parent's script thread. Its callbacks cannot complete, and the frame
    // cannot navigate, until the constellation has handled the failure.
    let (audit, child_loop_audit, handled, held) = view
        .with_paused_script_for_document_scope_probe(|| {
            let audit = CleanupAudit::queue(&view, Some(parent), &delegate, true);
            let queue_child_loop = || {
                child_loop
                    .as_ref()
                    .map(|(popup, popup_delegate, document)| {
                        CleanupAudit::queue(popup, Some(*document), popup_delegate, true)
                    })
            };
            let child_loop_audit = match failure {
                ParseFailure::ScriptThread => {
                    separate = view.crash_frame_script_thread_for_document_scope_probe();
                    queue_child_loop()
                }
                ParseFailure::ProcessExit => view
                    .with_terminating_frame_content_process_for_document_scope_probe(
                        queue_child_loop,
                    ),
                ParseFailure::ProcessKill => view
                    .with_killed_frame_content_process_for_document_scope_probe(queue_child_loop),
                ParseFailure::Send
                | ParseFailure::DeadThreadSend
                | ParseFailure::DeadProcessSend => {
                    unreachable!("Only frame paths cover a failed send")
                }
            };
            let barrier = deadline.min(Instant::now() + Duration::from_secs(4));
            // The failed frame pipeline is gone, and each view in the failed event loop is revoked.
            // A revocation of the parent also ends this wait, so the check below reports it.
            let handled = drive_until(servo, barrier, || {
                child_loop_audit
                    .as_ref()
                    .is_none_or(|audit| audit.calls.get() == 8)
                    && (frame_state(&view).is_ok_and(|state| state.0 == before.0 && !state.1)
                        || audit.calls.get() > 0
                        || delegate.crashed.get())
            })
            .and_then(|()| settle(servo, barrier, 200));
            let held = (
                audit.calls.get(),
                delegate.active.get(),
                delegate.crash_reasons.borrow().clone(),
                frame_state(&view).ok(),
                delegate.frame_failures.borrow().clone(),
            );
            (audit, child_loop_audit, handled, held)
        });
    if failure == ParseFailure::ScriptThread {
        ensure!(
            separate == Some(true),
            "Probe did not reach a child frame in a separate event loop: {separate:?}"
        );
    }
    handled.map_err(|error| {
        anyhow::anyhow!(
            "Child frame {} was not handled within the barrier: {error}; frame={:?}, calls={:?}",
            failure.how(),
            frame_state(&view).ok(),
            child_loop_audit.as_ref().map(|audit| audit.calls.get()),
        )
    })?;
    // The failure stays inside the frame. The parent is not revoked while its thread waits.
    let (calls, active, crashes, frame_held, notices) = held;
    ensure!(
        (calls, active, crashes.as_slice()) == (0, Some(parent), &[][..]),
        "The child frame {} revoked the healthy parent: calls={calls}, active={active:?}, crashes={crashes:?}",
        failure.how()
    );
    // The engine notice precedes the frame's crash navigation, which waits for the parent.
    frame_notice(&notices, parent, &failed_frame, failure)?;
    // The failed frame pipeline is closed. The frame cannot navigate while the parent waits.
    ensure!(
        frame_held
            .as_ref()
            .is_some_and(|state| state.0 == before.0 && !state.1 && !state.3),
        "The failed frame pipeline was not closed: {frame_held:?}"
    );
    // The parent's held callbacks then complete in the same document.
    drive_until(servo, deadline, || audit.calls.get() == 8)?;
    audit.check_completed(parent)?;
    if let Some(audit) = &child_loop_audit {
        audit.check()?;
    }
    // The child-site popup's own top-level document ran in the failed event loop.
    if let (Some((popup, popup_delegate, _)), Some((ticket, reply))) =
        (&child_loop, child_loop_retained)
    {
        drive_until(servo, deadline, || popup_delegate.crashed.get())?;
        ensure!(
            popup_delegate.crash_reasons.borrow().as_slice() == [reason]
                && popup.pending_evaluations_for_document_scope_probe() == 0,
            "Unexpected child-loop popup failure notifications: {:?}",
            popup_delegate.crash_reasons.borrow()
        );
        popup_delegate.reject(ticket, reply)?;
    }
    // The popup in the parent's event loop keeps its scope and its retained reply.
    ensure!(
        parent_loop_delegate.active.get() == Some(parent_loop_document)
            && parent_loop_delegate.generation.get() == parent_loop_ticket.generation
            && !parent_loop_delegate.crashed.get(),
        "The failure revoked a document in the parent's event loop"
    );
    ensure!(
        parent_loop_delegate.deliver(parent_loop_ticket, parent_loop_reply),
        "The parent loop's retained reply lost its scope"
    );
    // Only the failed frame shows an error state. Its parent navigates it to the crash page.
    let mut crashed_frame = None;
    drive_until(servo, deadline, || {
        crashed_frame = frame_state(&view)
            .ok()
            .filter(|state| state.0 != before.0 && state.1 && !state.3);
        crashed_frame.is_some()
    })
    .map_err(|error| {
        anyhow::anyhow!(
            "The failed frame did not activate a new pipeline: {error}; frame={:?}",
            frame_state(&view).ok()
        )
    })?;
    let crashed_frame = crashed_frame.unwrap();
    ensure!(
        crashed_frame
            .2
            .as_deref()
            .is_some_and(|crash| crash.starts_with(reason)),
        "The failed frame did not get a crash page: {crashed_frame:?}"
    );
    // The parent keeps its document, its scope, and its retained reply. Its load event no
    // longer waits for the failed child.
    drive_until(servo, deadline, || {
        readiness(&delegate, parent).contains(&"load-complete")
    })
    .map_err(|error| {
        anyhow::anyhow!(
            "The parent's load did not complete after the frame's crash page: {error}; readiness={:?}, held={}",
            readiness(&delegate, parent),
            delegate.held.borrow().len()
        )
    })?;
    ensure!(
        readiness(&delegate, parent) == ["dom-ready", "load-complete"]
            && delegate.active.get() == Some(parent)
            && delegate.generation.get() == ticket.generation
            && !delegate.crashed.get()
            && view.pending_evaluations_for_document_scope_probe() == 0,
        "The parent did not keep its document: readiness={:?}, active={:?}, crashes={:?}",
        readiness(&delegate, parent),
        delegate.active.get(),
        delegate.crash_reasons.borrow()
    );
    ensure!(
        delegate.deliver(ticket, reply),
        "The parent's retained reply lost its scope"
    );
    // The crash page has an opaque origin. The parent still cannot read the frame's document.
    let frame_view = "String(window.frameState) + ':' + frames.length + ':' + (() => { try { return String(frames[0].document); } catch (error) { return error.name; } })()";
    text(
        scoped(servo, &view, deadline, parent, frame_view)?,
        parent,
        "frame-parsing:1:SecurityError",
    )?;
    if let Some((parent_process, frame_process)) = processes {
        let crash_process = view.frame_content_process_id_for_document_scope_probe();
        ensure!(
            crash_process != parent_process
                && crash_process != frame_process
                && crash_process != std::process::id(),
            "The frame's crash page did not run in a new content process"
        );
    }
    let child_loop_crash = match &child_loop {
        Some((popup, popup_delegate, document)) => {
            drive_until(servo, deadline, || {
                popup_delegate
                    .active
                    .get()
                    .is_some_and(|id| id != *document)
            })?;
            let crash = identity(servo, popup, deadline)?;
            crash_page(servo, popup, deadline, crash, reason)?;
            Some(crash)
        }
        None => None,
    };
    // Late script and body data for the failed child must not reach any live document.
    let errors_before_release = engine_errors.0.borrow().len();
    release_held(&delegate, held_path, frame.held_requests())?;
    if let Some(server) = &server {
        server.release()?;
    }
    settle(servo, deadline, 300)?;
    ensure!(
        identity(servo, &view, deadline)? == parent
            && frame_state(&view)? == crashed_frame
            && readiness(&delegate, parent) == ["dom-ready", "load-complete"],
        "Late child data changed the parent or the frame's crash page"
    );
    text(
        scoped(servo, &view, deadline, parent, frame_view)?,
        parent,
        "frame-parsing:1:SecurityError",
    )?;
    ensure!(
        delegate.crash_reasons.borrow().is_empty()
            && child_loop
                .as_ref()
                .is_none_or(
                    |(_, popup_delegate, _)| popup_delegate.crash_reasons.borrow().len() == 1
                ),
        "Late child data caused another failure"
    );
    // Only the parent receives a frame notice, and only once.
    frame_notice(
        &delegate.frame_failures.borrow(),
        parent,
        &failed_frame,
        failure,
    )?;
    no_frame_notice("parent-loop popup", &parent_loop_delegate)?;
    if let Some((_, popup_delegate, _)) = &child_loop {
        no_frame_notice("child-site popup", popup_delegate)?;
    }
    let late_errors = engine_errors.0.borrow()[errors_before_release..].to_vec();
    ensure!(
        late_errors.is_empty(),
        "Late child data raised engine errors: {late_errors:?}"
    );
    // Reload replaces the parent, and the child then completes.
    delegate.serve_held.set(true);
    view.reload();
    drive_until(servo, deadline, || {
        delegate.active.get().is_some_and(|id| id != parent)
    })?;
    let reloaded = identity(servo, &view, deadline)?;
    ensure!(reloaded != parent, "Reload kept the parent scope");
    stale(scoped(servo, &view, deadline, parent, "'obsolete'")?)?;
    text(
        scoped(servo, &view, deadline, reloaded, "String(window.origin)")?,
        reloaded,
        ORIGIN,
    )?;
    drive_until(servo, deadline, || {
        readiness(&delegate, reloaded).contains(&"load-complete")
    })?;
    wait_text(
        servo,
        &view,
        deadline,
        reloaded,
        "String(window.frameState)",
        match frame {
            FrameParse::CrossSite => "frame-complete",
            FrameParse::SandboxedSrcdoc => "frame-parsing",
        },
    )?;
    ensure!(
        frame_state(&view)?.2.is_none(),
        "Reload kept the frame's crash page"
    );
    load(servo, &view, deadline, "/after-frame-failure")?;
    let recovered = identity(servo, &view, deadline)?;
    text(
        scoped(servo, &view, deadline, recovered, "'frame-recovered'")?,
        recovered,
        "frame-recovered",
    )?;
    if let (Some((popup, _, document)), Some(crash)) = (&child_loop, child_loop_crash) {
        stale(scoped(servo, popup, deadline, *document, "'obsolete'")?)?;
        load(servo, popup, deadline, "/after-frame-sibling-failure")?;
        let popup_recovered = identity(servo, popup, deadline)?;
        ensure!(
            popup_recovered != crash,
            "Child-loop popup did not navigate"
        );
        text(
            scoped(
                servo,
                popup,
                deadline,
                popup_recovered,
                "'child-loop-recovered'",
            )?,
            popup_recovered,
            "child-loop-recovered",
        )?;
    }
    text(
        scoped(
            servo,
            &parent_loop,
            deadline,
            parent_loop_document,
            "'parent-loop-survivor'",
        )?,
        parent_loop_document,
        "parent-loop-survivor",
    )?;
    let (survivor, survivor_document) = survivor;
    text(
        scoped(
            servo,
            survivor,
            deadline,
            survivor_document,
            "'frame-survivor'",
        )?,
        survivor_document,
        "frame-survivor",
    )?;
    ensure!(
        audit.calls.get() == 8
            && child_loop_audit
                .as_ref()
                .is_none_or(|audit| audit.calls.get() == 8),
        "Frame failure recovery repeated callbacks"
    );
    let tail = match server {
        Some(server) => {
            let served = server.finish()?;
            ensure!(
                served.paths == [PARSE_FRAME, FRAME_SIBLING, PARSE_FRAME],
                "Unexpected loopback requests: {:?}",
                served.paths
            );
            format!(", tail_delivered={:?}", served.tail_delivered)
        }
        None => String::new(),
    };
    Ok(format!(
        "{}, child in a separate event loop, parent kept its document, scope, and retained reply, one frame notice, 8 held parent callbacks completed, frame crash page, parent load completed, {}, late data ignored{tail}, reload and new URL recover, survivor usable",
        failure.how(),
        match frame {
            FrameParse::CrossSite => {
                "child-site popup revoked before 8 callbacks, parent-loop popup kept scope"
            }
            FrameParse::SandboxedSrcdoc => "parent-loop popup kept scope",
        }
    ))
}

// Pending child-frame navigation fixtures. The host withholds the frame's navigation response,
// so its new pipeline exists without a document while the old child document stays active.
const PENDING_FRAME_CHILD: &str = "/pending-frame-child";
const PENDING_FRAME_NAVIGATION: &str = "/held-frame-navigation";

#[derive(Clone, Copy, PartialEq)]
enum FrameSite {
    // The pending pipeline shares the parent's event loop.
    SameSite,
    // The pending pipeline joins the event loop of a popup at the child's site.
    CrossSite,
    // The pending pipeline is the only pipeline in a new event loop.
    CrossSiteAlone,
}

impl FrameSite {
    fn parent_path(self) -> &'static str {
        match self {
            Self::SameSite => "/same-site-pending-parent",
            Self::CrossSite => "/cross-site-pending-parent",
            Self::CrossSiteAlone => "/cross-site-lone-pending-parent",
        }
    }
}

// Answer a sibling frame's withheld navigation. Its document reports itself to the parent.
fn release_sibling_navigation(delegate: &Delegate, path: &str) -> Result<()> {
    let held = delegate.held.take();
    ensure!(
        held.len() == 1 && held[0].request().url.path() == path,
        "Unexpected withheld requests: {:?}",
        held.iter()
            .map(|load| load.request().url.to_string())
            .collect::<Vec<_>>()
    );
    for load in held {
        let url = load.request().url.clone();
        let mut response = WebResourceResponse::new(url);
        response
            .headers
            .insert("content-type", "text/html; charset=utf-8".parse().unwrap());
        let mut served = load.intercept(response);
        served.send_body_data(
            format!(
                "<!doctype html><script>window.marker={SIBLING_NAVIGATED:?};parent.postMessage({SIBLING_NAVIGATED:?}, '*')</script>"
            )
            .into_bytes(),
        );
        served.finish();
    }
    Ok(())
}

// Answer a withheld navigation with a document. It must not reach any live document.
fn release_held_document(delegate: &Delegate, path: &str) -> Result<()> {
    let held = delegate.held.take();
    ensure!(
        held.len() == 1 && held[0].request().url.path() == path,
        "Unexpected withheld requests: {:?}",
        held.iter()
            .map(|load| load.request().url.to_string())
            .collect::<Vec<_>>()
    );
    for load in held {
        let url = load.request().url.clone();
        let mut response = WebResourceResponse::new(url);
        response
            .headers
            .insert("content-type", "text/html; charset=utf-8".parse().unwrap());
        let mut late = load.intercept(response);
        late.send_body_data(
            b"<!doctype html><script>window.marker='late-navigation';parent.postMessage('late-navigation', '*')</script>"
                .to_vec(),
        );
        late.finish();
    }
    Ok(())
}

// Fail the event loop of a child frame's pending navigation before its response headers.
// The parent has one popup in its own event loop. For `CrossSite`, a second popup loads the
// child's site first, so the pending pipeline joins that popup's event loop.
#[allow(clippy::too_many_arguments)]
fn frame_pending_failure(
    servo: &Servo,
    context: Rc<dyn RenderingContext>,
    deadline: Instant,
    engine_errors: &BackendErrors,
    multiprocess: bool,
    survivor: (&WebView, DocumentIdentity),
    site: FrameSite,
    failure: ParseFailure,
) -> Result<String> {
    ensure!(!failure.is_send(), "Only frame paths cover a failed send");
    let reason = failure.reason();
    let parent_path = site.parent_path();
    let server = match site {
        // The host withholds the frame's navigation before it reaches the network, so this
        // server only serves the child-site popup.
        FrameSite::CrossSite => Some(ParseServer::start(
            PENDING_FRAME_NAVIGATION,
            String::new(),
            "",
        )?),
        FrameSite::SameSite | FrameSite::CrossSiteAlone => None,
    };
    let target = match (&server, site) {
        (Some(server), _) => format!("{}{PENDING_FRAME_NAVIGATION}", server.origin()),
        (None, FrameSite::CrossSiteAlone) => {
            format!("https://pending-frame.invalid{PENDING_FRAME_NAVIGATION}")
        }
        (None, _) => PENDING_FRAME_NAVIGATION.to_owned(),
    };
    let delegate = Rc::new(Delegate::default());
    *delegate.frame_markup.borrow_mut() = Some((
        parent_path.into(),
        format!("{FRAME_LISTENER}<iframe src='{PENDING_FRAME_CHILD}'></iframe>"),
    ));
    let view = WebViewBuilder::new(servo, context.clone())
        .url(url::Url::parse(&format!("{ORIGIN}{parent_path}"))?)
        .delegate(delegate.clone())
        .build();
    drive_until(servo, deadline, || delegate.active.get().is_some())?;
    wait_marker(servo, &view, deadline, parent_path)?;
    let parent = identity(servo, &view, deadline)?;
    drive_until(servo, deadline, || {
        readiness(&delegate, parent).contains(&"load-complete")
    })?;
    // A cross-origin document throws on access. That shows replacement, not its content.
    let child_marker = "String(frames.length) + ':' + (() => { try { return String(frames[0].marker); } catch (error) { return error.name; } })()";
    let child_loaded = format!("1:{PENDING_FRAME_CHILD}");
    text(
        scoped(servo, &view, deadline, parent, child_marker)?,
        parent,
        &child_loaded,
    )?;
    // This popup's `about:blank` document shares the parent's event loop.
    let (parent_loop, parent_loop_delegate, parent_loop_document) =
        open_popup(servo, &view, &delegate, context.clone(), deadline, parent)?;
    // This popup loads the child's site before the frame navigates, so the pending pipeline
    // joins the popup's event loop.
    let child_loop = match &server {
        Some(server) => {
            let (popup, popup_delegate, _) =
                open_popup(servo, &view, &delegate, context.clone(), deadline, parent)?;
            popup_delegate.loopback_port.set(server.port);
            popup.load(url::Url::parse(&format!(
                "{}{FRAME_SIBLING}",
                server.origin()
            ))?);
            wait_marker(servo, &popup, deadline, FRAME_SIBLING)?;
            let document = identity(servo, &popup, deadline)?;
            Some((popup, popup_delegate, document))
        }
        None => None,
    };
    text(
        scoped(
            servo,
            &view,
            deadline,
            parent,
            &format!("document.querySelector('iframe').src = {target:?}; 'navigating'"),
        )?,
        parent,
        "navigating",
    )?;
    drive_until(servo, deadline, || {
        held_count(&delegate, PENDING_FRAME_NAVIGATION) == 1
    })?;
    // The old child document stays active while the navigation waits for its response.
    text(
        scoped(servo, &view, deadline, parent, child_marker)?,
        parent,
        &child_loaded,
    )?;
    ensure!(
        delegate.active.get() == Some(parent)
            && readiness(&delegate, parent) == ["dom-ready", "load-complete"],
        "The pending frame navigation changed the parent's lifecycle"
    );
    // The pending pipeline belongs to the child frame, not to the top level. With a pending
    // top-level pipeline, this probe would unwind it and the case would fail.
    ensure!(
        view.crash_pending_script_thread_for_document_scope_probe()
            .is_none(),
        "The frame navigation created a pending top-level pipeline"
    );
    let processes = if multiprocess {
        let host = std::process::id();
        let parent_process = view.content_process_id_for_document_scope_probe();
        let frame_process = view.frame_content_process_id_for_document_scope_probe();
        let pending_process = view.pending_frame_content_process_id_for_document_scope_probe();
        ensure!(
            parent_process != host
                && frame_process == parent_process
                && parent_loop.content_process_id_for_document_scope_probe() == parent_process,
            "The parent, its active child, and the parent-loop popup did not share one process"
        );
        match (site, &child_loop) {
            (FrameSite::SameSite, _) => ensure!(
                pending_process == parent_process,
                "The same-site pending pipeline did not share the parent's process"
            ),
            (_, Some((popup, ..))) => ensure!(
                pending_process != parent_process
                    && pending_process != host
                    && popup.content_process_id_for_document_scope_probe() == pending_process,
                "The cross-site pending pipeline did not share only the child-site popup's process"
            ),
            (_, None) => ensure!(
                pending_process != parent_process
                    && pending_process != host
                    && survivor.0.content_process_id_for_document_scope_probe() != pending_process,
                "The lone pending pipeline did not run in a process of its own"
            ),
        }
        Some((parent_process, pending_process))
    } else {
        None
    };
    // The constellation's record of the frame: the old child is current and live, and the
    // navigation is a pending pipeline.
    let before = frame_state(&view)?;
    ensure!(
        before.1 && before.2.is_none() && before.3,
        "Unexpected child frame state before the failure: {before:?}"
    );
    // The failed pipeline is the frame's pending pipeline.
    let failed_frame = match frame_ids(&view)? {
        (browsing_context_id, Some(pipeline_id)) => {
            frame_at(parent, true, &[(browsing_context_id, pipeline_id)])
        }
        ids => anyhow::bail!("The frame had no pending pipeline: {ids:?}"),
    };
    let ticket = delegate.ticket(parent)?;
    let reply = scoped(
        servo,
        &view,
        deadline,
        parent,
        "'before-pending-frame-failure'",
    )?;
    ensure!(reply.is_ok(), "Pending frame control failed");
    let parent_loop_ticket = parent_loop_delegate.ticket(parent_loop_document)?;
    let parent_loop_reply = scoped(
        servo,
        &parent_loop,
        deadline,
        parent_loop_document,
        "'parent-loop-retained'",
    )?;
    ensure!(
        parent_loop_reply.is_ok(),
        "Parent-loop popup control failed"
    );
    let child_loop_retained = match &child_loop {
        Some((popup, popup_delegate, document)) => {
            let ticket = popup_delegate.ticket(*document)?;
            let reply = scoped(servo, popup, deadline, *document, "'child-loop-retained'")?;
            ensure!(reply.is_ok(), "Child-loop popup control failed");
            Some((ticket, reply))
        }
        None => None,
    };
    let mut separate = None;
    if site == FrameSite::SameSite {
        // The pending pipeline shares the parent's event loop, so the parent's own top-level
        // document fails with it. The constellation forwards the unwind before these requests,
        // and the barrier holds them in the child before exit or kill.
        let queue_both = || {
            (
                CleanupAudit::queue(&view, Some(parent), &delegate, true),
                CleanupAudit::queue(
                    &parent_loop,
                    Some(parent_loop_document),
                    &parent_loop_delegate,
                    true,
                ),
            )
        };
        let (audit, popup_audit) = match failure {
            ParseFailure::ScriptThread => {
                separate = view.crash_pending_frame_script_thread_for_document_scope_probe();
                queue_both()
            }
            ParseFailure::ProcessExit => view
                .with_terminating_pending_frame_content_process_for_document_scope_probe(
                    queue_both,
                ),
            ParseFailure::ProcessKill => {
                view.with_killed_pending_frame_content_process_for_document_scope_probe(queue_both)
            }
            ParseFailure::Send | ParseFailure::DeadThreadSend | ParseFailure::DeadProcessSend => {
                unreachable!("Only frame paths cover a failed send")
            }
        };
        ensure!(
            failure != ParseFailure::ScriptThread || separate == Some(false),
            "Probe did not reach the pending frame pipeline in the parent's event loop: {separate:?}"
        );
        drive_until(servo, failure.wait(deadline), || {
            audit.calls.get() == 8 && popup_audit.calls.get() == 8
        })
        .map_err(|error| {
            anyhow::anyhow!(
                "Pending frame {} did not revoke the parent: {error}; active={:?}, calls={}, crashes={:?}",
                failure.how(),
                delegate.active.get(),
                audit.calls.get(),
                delegate.crash_reasons.borrow()
            )
        })?;
        audit.check()?;
        popup_audit.check()?;
        drive_until(servo, deadline, || {
            delegate.crashed.get() && parent_loop_delegate.crashed.get()
        })?;
        for (name, popup, popup_delegate) in [
            ("parent", &view, &delegate),
            ("parent-loop popup", &parent_loop, &parent_loop_delegate),
        ] {
            ensure!(
                popup_delegate.crash_reasons.borrow().as_slice() == [reason]
                    && popup.pending_evaluations_for_document_scope_probe() == 0,
                "Unexpected {name} failure notifications: {:?}",
                popup_delegate.crash_reasons.borrow()
            );
        }
        delegate.reject(ticket, reply)?;
        parent_loop_delegate.reject(parent_loop_ticket, parent_loop_reply)?;
        // Upstream recovery replaces each failed view with a crash document.
        drive_until(servo, deadline, || {
            delegate.active.get().is_some_and(|id| id != parent)
        })?;
        let crash = identity(servo, &view, deadline)?;
        crash_page(servo, &view, deadline, crash, reason)?;
        drive_until(servo, deadline, || {
            parent_loop_delegate
                .active
                .get()
                .is_some_and(|id| id != parent_loop_document)
        })?;
        let popup_crash = identity(servo, &parent_loop, deadline)?;
        // Servo loads `about:blank` without the crash fetch, so this crash document is blank.
        let blank_crash = format!(
            "String(location.href) + '|' + document.documentElement.textContent.includes({reason:?})"
        );
        text(
            scoped(servo, &parent_loop, deadline, popup_crash, &blank_crash)?,
            popup_crash,
            "about:blank|false",
        )?;
        // A late navigation response for the failed pipeline must not reach any live document.
        let errors_before_release = engine_errors.0.borrow().len();
        release_held_document(&delegate, PENDING_FRAME_NAVIGATION)?;
        settle(servo, deadline, 300)?;
        ensure!(
            identity(servo, &view, deadline)? == crash
                && identity(servo, &parent_loop, deadline)? == popup_crash,
            "The late navigation response replaced a crash document"
        );
        crash_page(servo, &view, deadline, crash, reason)?;
        text(
            scoped(servo, &parent_loop, deadline, popup_crash, &blank_crash)?,
            popup_crash,
            "about:blank|false",
        )?;
        ensure!(
            readiness(&delegate, parent) == ["dom-ready", "load-complete"],
            "The failed parent reported readiness after the failure"
        );
        ensure!(
            delegate.crash_reasons.borrow().len() == 1
                && parent_loop_delegate.crash_reasons.borrow().len() == 1,
            "The late navigation response caused another failure"
        );
        // The parent's own document failed, so no view kept a failed frame.
        no_frame_notice("failed parent", &delegate)?;
        no_frame_notice("parent-loop popup", &parent_loop_delegate)?;
        let late_errors = engine_errors.0.borrow()[errors_before_release..].to_vec();
        ensure!(
            late_errors.is_empty(),
            "The late navigation response raised engine errors: {late_errors:?}"
        );
        stale(scoped(servo, &view, deadline, parent, "'obsolete'")?)?;
        stale(scoped(
            servo,
            &parent_loop,
            deadline,
            parent_loop_document,
            "'obsolete'",
        )?)?;
        // Reload restores the parent's load, and its child frame loads its original document.
        view.reload();
        drive_until(servo, deadline, || {
            delegate.active.get().is_some_and(|id| id != crash)
        })?;
        wait_marker(servo, &view, deadline, parent_path)?;
        let reloaded = identity(servo, &view, deadline)?;
        ensure!(reloaded != parent, "Reload revived the failed parent scope");
        text(
            scoped(servo, &view, deadline, reloaded, "String(window.origin)")?,
            reloaded,
            ORIGIN,
        )?;
        drive_until(servo, deadline, || {
            readiness(&delegate, reloaded).contains(&"load-complete")
        })?;
        text(
            scoped(servo, &view, deadline, reloaded, child_marker)?,
            reloaded,
            &child_loaded,
        )?;
        load(servo, &view, deadline, "/after-pending-frame-failure")?;
        let recovered = identity(servo, &view, deadline)?;
        text(
            scoped(
                servo,
                &view,
                deadline,
                recovered,
                "'pending-frame-recovered'",
            )?,
            recovered,
            "pending-frame-recovered",
        )?;
        load(servo, &parent_loop, deadline, "/after-pending-frame-popup")?;
        let popup_recovered = identity(servo, &parent_loop, deadline)?;
        ensure!(
            popup_recovered != popup_crash && popup_recovered != parent_loop_document,
            "The revoked popup did not navigate"
        );
        text(
            scoped(
                servo,
                &parent_loop,
                deadline,
                popup_recovered,
                "'popup-recovered'",
            )?,
            popup_recovered,
            "popup-recovered",
        )?;
        let (survivor, survivor_document) = survivor;
        text(
            scoped(
                servo,
                survivor,
                deadline,
                survivor_document,
                "'pending-frame-survivor'",
            )?,
            survivor_document,
            "pending-frame-survivor",
        )?;
        ensure!(
            audit.calls.get() == 8 && popup_audit.calls.get() == 8,
            "Pending frame recovery repeated callbacks"
        );
        return Ok(format!(
            "{}, pending child pipeline in the parent's event loop, old child stayed active, parent's own document failed, parent revoked before 8 callbacks and replaced, no frame notice, parent-loop popup revoked before 8 callbacks and recovered, late navigation response ignored, reload and new URL recover, survivor usable",
            failure.how(),
        ));
    }
    // The parent's event loop stays healthy. Hold its script thread, so its callbacks cannot
    // complete, and the frame cannot navigate, until the constellation has handled the failure.
    let (audit, popup_audit, handled, held) =
        view.with_paused_script_for_document_scope_probe(|| {
            let audit = CleanupAudit::queue(&view, Some(parent), &delegate, true);
            let queue_popup = || {
                child_loop
                    .as_ref()
                    .map(|(popup, popup_delegate, document)| {
                        CleanupAudit::queue(popup, Some(*document), popup_delegate, true)
                    })
            };
            let popup_audit = match failure {
                ParseFailure::ScriptThread => {
                    separate = view.crash_pending_frame_script_thread_for_document_scope_probe();
                    queue_popup()
                }
                ParseFailure::ProcessExit => view
                    .with_terminating_pending_frame_content_process_for_document_scope_probe(
                        queue_popup,
                    ),
                ParseFailure::ProcessKill => view
                    .with_killed_pending_frame_content_process_for_document_scope_probe(
                        queue_popup,
                    ),
                ParseFailure::Send
                | ParseFailure::DeadThreadSend
                | ParseFailure::DeadProcessSend => {
                    unreachable!("Only frame paths cover a failed send")
                }
            };
            let barrier = deadline.min(Instant::now() + Duration::from_secs(4));
            // The pending pipeline is gone, the old child is still current, and each view in
            // the failed event loop is revoked.
            // A revocation of the parent also ends this wait, so the check below reports it.
            let handled = drive_until(servo, barrier, || {
                popup_audit
                    .as_ref()
                    .is_none_or(|audit| audit.calls.get() == 8)
                    && (frame_state(&view)
                        .is_ok_and(|state| state.0 == before.0 && state.1 && !state.3)
                        || audit.calls.get() > 0
                        || delegate.crashed.get())
            })
            .and_then(|()| settle(servo, barrier, 200));
            let held = (
                audit.calls.get(),
                delegate.active.get(),
                delegate.crash_reasons.borrow().clone(),
                frame_state(&view).ok(),
                delegate.frame_failures.borrow().clone(),
            );
            (audit, popup_audit, handled, held)
        });
    ensure!(
        failure != ParseFailure::ScriptThread || separate == Some(true),
        "Probe did not reach the pending frame pipeline in a separate event loop: {separate:?}"
    );
    handled.map_err(|error| {
        anyhow::anyhow!(
            "Pending frame {} was not handled within the barrier: {error}; frame={:?}, calls={:?}",
            failure.how(),
            frame_state(&view).ok(),
            popup_audit.as_ref().map(|audit| audit.calls.get()),
        )
    })?;
    // The failure stays inside the frame. The parent is not revoked while its thread waits.
    let (calls, active, crashes, frame_held, notices) = held;
    ensure!(
        (calls, active, crashes.as_slice()) == (0, Some(parent), &[][..]),
        "The pending frame {} revoked the healthy parent: calls={calls}, active={active:?}, crashes={crashes:?}",
        failure.how()
    );
    // The engine notice precedes the frame's crash navigation, which waits for the parent.
    frame_notice(&notices, parent, &failed_frame, failure)?;
    // The pending pipeline is closed, and the old child is still current. The frame cannot
    // navigate while the parent waits.
    ensure!(
        frame_held
            .as_ref()
            .is_some_and(|state| state.0 == before.0 && state.1 && !state.3),
        "The pending frame pipeline was not closed: {frame_held:?}"
    );
    // The parent's held callbacks then complete in the same document.
    drive_until(servo, deadline, || audit.calls.get() == 8)?;
    audit.check_completed(parent)?;
    if let Some(audit) = &popup_audit {
        audit.check()?;
    }
    // The child-site popup's own top-level document ran in the failed event loop.
    if let (Some((popup, popup_delegate, _)), Some((ticket, reply))) =
        (&child_loop, child_loop_retained)
    {
        drive_until(servo, deadline, || popup_delegate.crashed.get())?;
        ensure!(
            popup_delegate.crash_reasons.borrow().as_slice() == [reason]
                && popup.pending_evaluations_for_document_scope_probe() == 0,
            "Unexpected popup failure notifications: {:?}",
            popup_delegate.crash_reasons.borrow()
        );
        popup_delegate.reject(ticket, reply)?;
    }
    // The popup in the parent's event loop keeps its scope and its retained reply.
    ensure!(
        parent_loop_delegate.active.get() == Some(parent_loop_document)
            && parent_loop_delegate.generation.get() == parent_loop_ticket.generation
            && !parent_loop_delegate.crashed.get(),
        "The failure revoked a document in the parent's event loop"
    );
    ensure!(
        parent_loop_delegate.deliver(parent_loop_ticket, parent_loop_reply),
        "The parent loop's retained reply lost its scope"
    );
    // Only the failed frame shows an error state. The crash page replaces the old child.
    let mut crashed_frame = None;
    drive_until(servo, deadline, || {
        crashed_frame = frame_state(&view)
            .ok()
            .filter(|state| state.0 != before.0 && state.1 && !state.3);
        crashed_frame.is_some()
    })
    .map_err(|error| {
        anyhow::anyhow!(
            "The failed frame did not activate a new pipeline: {error}; frame={:?}",
            frame_state(&view).ok()
        )
    })?;
    let crashed_frame = crashed_frame.unwrap();
    ensure!(
        crashed_frame
            .2
            .as_deref()
            .is_some_and(|crash| crash.starts_with(reason)),
        "The failed frame did not get a crash page: {crashed_frame:?}"
    );
    // The crash page has an opaque origin, so the parent can no longer read the frame.
    let frame_replaced = "1:SecurityError";
    wait_text(servo, &view, deadline, parent, child_marker, frame_replaced)?;
    // The parent keeps its document, its scope, and its retained reply.
    ensure!(
        readiness(&delegate, parent) == ["dom-ready", "load-complete"]
            && delegate.active.get() == Some(parent)
            && delegate.generation.get() == ticket.generation
            && !delegate.crashed.get()
            && view.pending_evaluations_for_document_scope_probe() == 0,
        "The parent did not keep its document: readiness={:?}, active={:?}, crashes={:?}",
        readiness(&delegate, parent),
        delegate.active.get(),
        delegate.crash_reasons.borrow()
    );
    ensure!(
        delegate.deliver(ticket, reply),
        "The parent's retained reply lost its scope"
    );
    if let Some((parent_process, pending_process)) = processes {
        let crash_process = view.frame_content_process_id_for_document_scope_probe();
        ensure!(
            crash_process != parent_process
                && crash_process != pending_process
                && crash_process != std::process::id(),
            "The frame's crash page did not run in a new content process"
        );
    }
    let popup_crash = match &child_loop {
        Some((popup, popup_delegate, document)) => {
            drive_until(servo, deadline, || {
                popup_delegate
                    .active
                    .get()
                    .is_some_and(|id| id != *document)
            })?;
            let crash = identity(servo, popup, deadline)?;
            crash_page(servo, popup, deadline, crash, reason)?;
            Some(crash)
        }
        None => None,
    };
    // A late navigation response for the failed pipeline must not reach any live document.
    let errors_before_release = engine_errors.0.borrow().len();
    release_held_document(&delegate, PENDING_FRAME_NAVIGATION)?;
    settle(servo, deadline, 300)?;
    ensure!(
        identity(servo, &view, deadline)? == parent
            && frame_state(&view)? == crashed_frame
            && readiness(&delegate, parent) == ["dom-ready", "load-complete"],
        "The late navigation response changed the parent or the frame's crash page"
    );
    text(
        scoped(
            servo,
            &view,
            deadline,
            parent,
            &format!("String(window.frameState) + '|' + {child_marker}"),
        )?,
        parent,
        &format!("undefined|{frame_replaced}"),
    )?;
    if let (Some((popup, ..)), Some(popup_crash)) = (&child_loop, popup_crash) {
        ensure!(
            identity(servo, popup, deadline)? == popup_crash,
            "The late navigation response replaced the popup's crash document"
        );
        crash_page(servo, popup, deadline, popup_crash, reason)?;
    }
    ensure!(
        delegate.crash_reasons.borrow().is_empty()
            && child_loop
                .as_ref()
                .is_none_or(
                    |(_, popup_delegate, _)| popup_delegate.crash_reasons.borrow().len() == 1
                )
            && !parent_loop_delegate.crashed.get(),
        "The late navigation response caused another failure"
    );
    // Only the parent receives a frame notice, and only once.
    frame_notice(
        &delegate.frame_failures.borrow(),
        parent,
        &failed_frame,
        failure,
    )?;
    no_frame_notice("parent-loop popup", &parent_loop_delegate)?;
    if let Some((_, popup_delegate, _)) = &child_loop {
        no_frame_notice("child-site popup", popup_delegate)?;
    }
    let late_errors = engine_errors.0.borrow()[errors_before_release..].to_vec();
    ensure!(
        late_errors.is_empty(),
        "The late navigation response raised engine errors: {late_errors:?}"
    );
    // Reload replaces the parent, and its frame loads its original child document again.
    view.reload();
    drive_until(servo, deadline, || {
        delegate.active.get().is_some_and(|id| id != parent)
    })?;
    wait_marker(servo, &view, deadline, parent_path)?;
    let reloaded = identity(servo, &view, deadline)?;
    ensure!(reloaded != parent, "Reload kept the parent scope");
    stale(scoped(servo, &view, deadline, parent, "'obsolete'")?)?;
    text(
        scoped(servo, &view, deadline, reloaded, "String(window.origin)")?,
        reloaded,
        ORIGIN,
    )?;
    drive_until(servo, deadline, || {
        readiness(&delegate, reloaded).contains(&"load-complete")
    })?;
    text(
        scoped(servo, &view, deadline, reloaded, child_marker)?,
        reloaded,
        &child_loaded,
    )?;
    load(servo, &view, deadline, "/after-pending-frame-failure")?;
    let recovered = identity(servo, &view, deadline)?;
    text(
        scoped(
            servo,
            &view,
            deadline,
            recovered,
            "'pending-frame-recovered'",
        )?,
        recovered,
        "pending-frame-recovered",
    )?;
    if let (Some((popup, _, document)), Some(popup_crash)) = (&child_loop, popup_crash) {
        stale(scoped(servo, popup, deadline, *document, "'obsolete'")?)?;
        load(servo, popup, deadline, "/after-pending-frame-popup")?;
        let popup_recovered = identity(servo, popup, deadline)?;
        ensure!(
            popup_recovered != popup_crash && popup_recovered != *document,
            "The revoked popup did not navigate"
        );
        text(
            scoped(servo, popup, deadline, popup_recovered, "'popup-recovered'")?,
            popup_recovered,
            "popup-recovered",
        )?;
    }
    text(
        scoped(
            servo,
            &parent_loop,
            deadline,
            parent_loop_document,
            "'parent-loop-survivor'",
        )?,
        parent_loop_document,
        "parent-loop-survivor",
    )?;
    let (survivor, survivor_document) = survivor;
    text(
        scoped(
            servo,
            survivor,
            deadline,
            survivor_document,
            "'pending-frame-survivor'",
        )?,
        survivor_document,
        "pending-frame-survivor",
    )?;
    ensure!(
        audit.calls.get() == 8
            && popup_audit
                .as_ref()
                .is_none_or(|audit| audit.calls.get() == 8),
        "Pending frame recovery repeated callbacks"
    );
    if let Some(server) = server {
        let served = server.finish()?;
        ensure!(
            served.paths == [FRAME_SIBLING],
            "Unexpected loopback requests: {:?}",
            served.paths
        );
    }
    Ok(format!(
        "{}, pending child pipeline {}, old child stayed active, parent kept its document, scope, and retained reply, one frame notice, 8 held parent callbacks completed, frame crash page replaced the old child, {}, late navigation response ignored, reload and new URL recover, survivor usable",
        failure.how(),
        match site {
            FrameSite::CrossSite => "in the child-site popup's event loop",
            _ => "alone in a new event loop",
        },
        match site {
            FrameSite::CrossSite => {
                "child-site popup revoked before 8 callbacks and recovered, parent-loop popup kept scope"
            }
            _ => "parent-loop popup kept scope",
        }
    ))
}

// Frame containment paths beyond a parsing child and a loaded child's pending navigation.
// Each parent counts its frame's load events. A cross-site child reports its path by message.
const FRAME_LOADS: &str = "onload='window.frameLoads = (window.frameLoads || 0) + 1'";
const INITIAL_FRAME: &str = "https://initial-frame.invalid/held-initial-frame";
const HEALTHY_PENDING: &str = "https://healthy-pending.invalid/held-healthy-navigation";
// A same-site target, so the pending pipeline joins the top-level document's event loop.
const PARENT_LOOP_PENDING: &str = "/held-parent-loop-navigation";
// A sibling frame of the failed one starts at the parent's own site and navigates within it. Its
// pending pipeline joins the top-level document's event loop.
const SIBLING_INITIAL: &str = "/frame-sibling-initial";
const SIBLING_PENDING: &str = "/held-sibling-navigation";
// The same sibling's navigation to a third site. Its pending pipeline runs in an event loop that
// is neither the parent's nor the failed frame's.
const SIBLING_THIRD_LOOP_ORIGIN: &str = "https://sibling-target.invalid";
const SIBLING_THIRD_LOOP_PENDING: &str = "/held-sibling-third-loop-navigation";
// The message of the sibling's new document, which the parent records as the frame's state.
const SIBLING_NAVIGATED: &str = "sibling-navigated";
const FRAME_ACTIVE_CHILD: &str = "/frame-active-child";
const FRAME_HISTORY_FIRST: &str = "/frame-history-first";
const FRAME_HISTORY_SECOND: &str = "/frame-history-second";
const FRAME_SEND_CHILD: &str = "/frame-send-child";
// The sandboxed history layout: the parent's iframe has `sandbox='allow-scripts'`, so its pages
// run scripts with an opaque origin. Each page reports its path, then its path, `window.origin`,
// and the number of pings that it answered, in a second message. A `ping` from the parent makes
// the page report again. The parent keeps the last of each, because the host cannot evaluate in
// the frame. A sandboxed document never joins another document's event loop (the constellation
// refuses to reuse one for a load with the sandboxed origin flag), so the first and second pages
// run in event loops of their own, and a failure of the second page's loop leaves the first page
// alive in history.
const SANDBOX_FIRST: &str = "/frame-sandbox-first";
const SANDBOX_SECOND: &str = "/frame-sandbox-second";
// The script of a sandboxed frame's page: it reports its path, `window.origin`, and the number of
// pings that it answered, and reports again for each `ping` of its parent.
const SANDBOX_REPORT: &str = "<script>window.pings = 0; const report = () => parent.postMessage('origin:' + location.pathname + '|' + window.origin + '|' + window.pings, '*'); report(); addEventListener('message', event => { if (event.data === 'ping') { window.pings += 1; report() } })</script>";
// The discarded entry layout: the sandboxed frame's first page has an `unload` listener, so the
// engine discards it when the frame navigates to `SANDBOX_SECOND`. History keeps the entry with
// the page's load data, and back rebuilds the page in a new pipeline. The parent also counts the
// `unload` messages, apart from the frame's state.
const SANDBOX_DISCARD_PARENT: &str = "/frame-sandboxed-discard-parent";
const SANDBOX_DISCARD_FIRST: &str = "/frame-sandbox-discard-first";
const SANDBOX_DISCARD_LISTENER: &str = "<script>addEventListener('message', event => { const data = String(event.data); if (data === 'unload') window.frameUnloads = (window.frameUnloads || 0) + 1; else if (data.startsWith('origin:')) window.frameOrigin = data.slice(7); else window.frameState = data })</script>";
const SANDBOX_LISTENER: &str = "<script>addEventListener('message', event => { const data = String(event.data); if (data.startsWith('origin:')) window.frameOrigin = data.slice(7); else window.frameState = data })</script>";
// The parent's view of the frame as `FRAME_VIEW` reads it, then the last reported path, origin,
// and ping count.
const SANDBOX_VIEW: &str = "String(window.frameState) + '|' + String(window.frameLoads) + '|' + history.length + '|' + (() => { try { return String(frames[0].location.href); } catch (error) { return error.name; } })() + '|' + String(window.frameOrigin)";
// `SANDBOX_VIEW`, then the count of the first page's `unload` messages.
const SANDBOX_DISCARD_VIEW: &str = "String(window.frameState) + '|' + String(window.frameLoads) + '|' + history.length + '|' + (() => { try { return String(frames[0].location.href); } catch (error) { return error.name; } })() + '|' + String(window.frameOrigin) + '|' + String(window.frameUnloads)";
// The discarded result layout: a cross-site frame without a sandbox attribute navigates itself
// to a `javascript:` URL when its parent posts `navigate`. The result replaces the first entry.
// Its markup has a marker, an image of the frame's site, a script that posts one message to the
// parent, and an `unload` listener that posts `unload`. The listener makes the result
// unsalvageable, so the engine discards it when the host navigates the frame to its second page.
// History keeps the entry with the result's load data, and back rebuilds it in a new pipeline.
// The script escapes its closing tag, so the first page's own inline script stays intact.
const JS_DISCARD_PARENT: &str = "/frame-javascript-url-discard-parent";
const JS_DISCARD_FIRST: &str = "/frame-javascript-url-discard-first";
const JS_DISCARD_SECOND: &str = "/frame-javascript-url-discard-second";
const JS_DISCARD_IMAGE: &str = "/js-discard-result-image";
const JS_DISCARD_RESULT: &str = "js-discard-result";
const JS_DISCARD_URL: &str = r#"javascript:'<h1>JS discard result</h1><img src=/js-discard-result-image><script>window.marker="js-discard-result";parent.postMessage("js-discard-result","*");addEventListener("unload",()=>parent.postMessage("unload","*"))<\/script>'"#;
// The parent counts the result's messages and the `unload` messages apart, and keeps every other
// message as the frame's state.
const JS_DISCARD_LISTENER: &str = "<script>addEventListener('message', event => { const data = String(event.data); if (data === 'unload') window.frameUnloads = (window.frameUnloads || 0) + 1; else if (data === 'js-discard-result') window.jsResults = (window.jsResults || 0) + 1; else window.frameState = data })</script>";
// The discarded result layout in a failure path: the same first page and result under a parent of
// its own. The second page posts its path to the parent again for each `ping`, so the host can
// order its next step after messages that the frame's event loop handles. After the discard, the
// frame's event loop fails.
const JS_DISCARD_FAILURE_PARENT: &str = "/frame-javascript-url-discard-failure-parent";
const JS_DISCARD_FAILURE_SECOND: &str = "/frame-javascript-url-discard-failure-second";
// The parent also counts the second page's reports.
const JS_DISCARD_FAILURE_LISTENER: &str = "<script>addEventListener('message', event => { if (event.data === '/frame-javascript-url-discard-failure-second') window.secondReports = (window.secondReports || 0) + 1 })</script>";
// `FRAME_VIEW`, then the count of result messages and of `unload` messages.
const JS_DISCARD_VIEW: &str = "String(window.frameState) + '|' + String(window.frameLoads) + '|' + history.length + '|' + (() => { try { return String(frames[0].location.href); } catch (error) { return error.name; } })() + '|' + String(window.jsResults) + '|' + String(window.frameUnloads)";
// The evicted result layout: the discarded result layout without the `unload` listener, so the
// engine never discards the result. The result replaces the frame's first entry. With a session
// history limit of one, the third page's activation evicts that entry (`trim_history`), which
// closes the result's pipeline and stores its load data. Back then rebuilds the entry.
const JS_FEVICT_PARENT: &str = "/frame-javascript-url-evict-parent";
const JS_FEVICT_FIRST: &str = "/frame-javascript-url-evict-first";
const JS_FEVICT_SECOND: &str = "/frame-javascript-url-evict-second";
const JS_FEVICT_THIRD: &str = "/frame-javascript-url-evict-third";
const JS_FEVICT_IMAGE: &str = "/js-frame-evict-result-image";
const JS_FEVICT_RESULT: &str = "js-frame-evict-result";
const JS_FEVICT_URL: &str = r#"javascript:'<h1>JS frame evict result</h1><img src=/js-frame-evict-result-image><script>window.marker="js-frame-evict-result";parent.postMessage("js-frame-evict-result","*")<\/script>'"#;
// The parent counts the result's messages apart, and keeps every other message as the frame's
// state.
const JS_FEVICT_LISTENER: &str = "<script>addEventListener('message', event => { const data = String(event.data); if (data === 'js-frame-evict-result') window.jsResults = (window.jsResults || 0) + 1; else window.frameState = data })</script>";
// `FRAME_VIEW`, then the count of result messages.
const JS_FEVICT_VIEW: &str = "String(window.frameState) + '|' + String(window.frameLoads) + '|' + history.length + '|' + (() => { try { return String(frames[0].location.href); } catch (error) { return error.name; } })() + '|' + String(window.jsResults)";
// Cross-site children that start their own navigation when their parent posts `navigate`.
// The target of the first is a third site, and the target of the second is the child's site.
const CHILD_NAV_CROSS: &str = "/frame-child-nav-cross";
const CHILD_NAV_SAME: &str = "/frame-child-nav-same";
const CHILD_NAV_CROSS_TARGET: &str = "https://child-target.invalid/held-child-navigation";
const CHILD_NAV_SAME_TARGET: &str = "/held-child-navigation-same";
// A cross-site child that navigates itself to a `javascript:` URL when its parent posts
// `navigate`. The result replaces the child's document in a new pipeline in the child's event
// loop. The result's markup has a marker and an image of the frame's site, and its script posts
// one message to the parent. A new request for the image shows that the result rendered again,
// and a new message shows that its script ran again. The script escapes its closing tag, so the
// child's own inline script stays intact.
const JS_FRAME_CHILD: &str = "/frame-javascript-url-child";
const JS_FRAME_IMAGE: &str = "/js-frame-result-image";
const JS_FRAME_RESULT: &str = "js-frame-result";
const JS_FRAME_URL: &str = r#"javascript:'<h1>JS frame result</h1><img src=/js-frame-result-image><script>window.marker="js-frame-result";parent.postMessage("js-frame-result","*")<\/script>'"#;
// A frame whose history holds a `javascript:` URL result as an inactive entry when its event loop
// fails. In the entry layout the child's first document pushes a second document, which
// navigates itself to the `javascript:` URL, and the result replaces that second entry, so a
// history diff enters the result's entry. The host then navigates the frame to a last document.
// The first layout starts from `JS_FRAME_CHILD`: the result replaces the first entry, no diff
// enters it, and the host navigates the frame to the same last document.
const JS_ENTRY_FIRST: &str = "/frame-javascript-url-entry-first";
const JS_ENTRY_SECOND: &str = "/frame-javascript-url-entry-second";
const JS_ENTRY_LAST: &str = "/frame-javascript-url-entry-last";
// The nested layout follows the entry layout, but the second document navigates to a result that
// holds a frame of its own, for the child's own site. The frame's second page is a new path, so
// its navigation adds a history diff of its own between the result's entries. The result's script
// sets the frame's `src` when its parent posts `grand`, because the host cannot evaluate in the
// child. Neither path has a `/js-` prefix that another case counts.
const JS_GRAND_FIRST: &str = "/frame-javascript-url-grand-first";
const JS_GRAND_SECOND: &str = "/frame-javascript-url-grand-second";
// The cross-site layout: the result's frame navigates to a path of the primary origin, which is
// cross-site from the child's site and shares the top-level document's site, so the frame's
// current pipeline may run in another event loop than the failed one. The request prefix
// `/js-cross-` matches only that page. The result's script sets the frame's `src` when its parent
// posts `grand-cross`, to an absolute URL, because the result's base URL is the child's.
const JS_CROSS_SECOND: &str = "/js-cross-second";
const JS_CROSS_TARGET: &str = "https://bulwark.invalid/js-cross-second";
const JS_CROSS_URL: &str = r#"javascript:'<h1>JS frame result</h1><img src=/js-frame-result-image><iframe src=/frame-javascript-url-grand-first></iframe><script>window.marker="js-frame-result";parent.postMessage("js-frame-result","*");addEventListener("message",e=>{if(e.data==="grand-cross")document.querySelector("iframe").src="https://bulwark.invalid/js-cross-second"})<\/script>'"#;
// The third-site layout: the result's frame navigates to a path of `INNER_ORIGIN`, a site that is
// neither the child's nor the primary origin's, so the frame's current pipeline runs in an event
// loop that is neither the failed one nor, by the same-site rule, the parent's. The request prefix
// `/js-third-` matches only that page. The result's script sets the frame's `src` when its parent
// posts `grand-third`, to an absolute URL, because the result's base URL is the child's.
const JS_THIRD_SECOND: &str = "/js-third-second";
const JS_THIRD_TARGET: &str = "https://inner-site.invalid/js-third-second";
const JS_THIRD_URL: &str = r#"javascript:'<h1>JS frame result</h1><img src=/js-frame-result-image><iframe src=/frame-javascript-url-grand-first></iframe><script>window.marker="js-frame-result";parent.postMessage("js-frame-result","*");addEventListener("message",e=>{if(e.data==="grand-third")document.querySelector("iframe").src="https://inner-site.invalid/js-third-second"})<\/script>'"#;
const JS_NESTED_URL: &str = r#"javascript:'<h1>JS frame result</h1><img src=/js-frame-result-image><iframe src=/frame-javascript-url-grand-first></iframe><script>window.marker="js-frame-result";parent.postMessage("js-frame-result","*");addEventListener("message",e=>{if(e.data==="grand")document.querySelector("iframe").src="/frame-javascript-url-grand-second"})<\/script>'"#;
// The parent's view of its frame as `FRAME_VIEW` reads it, then the count of result messages.
const JS_FRAME_VIEW: &str = "String(window.frameState) + '|' + String(window.frameLoads) + '|' + history.length + '|' + (() => { try { return String(frames[0].location.href); } catch (error) { return error.name; } })() + '|' + String(window.jsResults)";
// The parent's view of two sibling frames: the last reported message, the failed frame's load
// events, the first frame's path (it shares the parent's origin), and the error that a
// cross-origin read of the second frame raises.
const SIBLING_VIEW: &str = "String(window.frameState) + '|' + String(window.frameLoads) + '|' + (() => { try { return frames[0].location.pathname; } catch (error) { return error.name; } })() + '|' + (() => { try { return String(frames[1].location.href); } catch (error) { return error.name; } })()";
// The parent's view of its frame: the last reported path, the frame's load events, the joint
// session history length, and the frame's URL or the error that a cross-origin read raises.
const FRAME_VIEW: &str = "String(window.frameState) + '|' + String(window.frameLoads) + '|' + history.length + '|' + (() => { try { return String(frames[0].location.href); } catch (error) { return error.name; } })()";

#[derive(Clone, Copy, PartialEq)]
enum FramePath {
    // A newly inserted frame's first navigation waits for its response headers alone in a new
    // event loop. The frame's current document is the initial `about:blank` in the parent's loop.
    Initial,
    // A loaded cross-site child fails while the frame's next navigation waits for its response
    // headers in a third event loop.
    HealthyPending,
    // A loaded cross-site child fails while an earlier document of the frame is in history.
    History,
    // A loaded cross-site child in an event loop of its own, with no pending navigation.
    Loaded,
    // The same layout. After the frame's error page is the current document, its event loop
    // fails too. Recovery stops: the notice, no crash load, and the frame's history entry is
    // marked for reload, so back to it rebuilds an error page.
    ErrorPage,
    // A loaded cross-site child starts a navigation to a third site, and the host withholds its
    // response. The pending pipeline runs in a third event loop when the child's fails.
    ChildNavigation,
    // A loaded cross-site child starts a navigation within its own site, and the host withholds
    // its response. The pending pipeline shares the failed event loop.
    ChildSameSite,
    // A loaded cross-site child fails while the frame's next navigation, to the parent's own
    // site, waits for its response headers in the top-level document's healthy event loop.
    ParentLoopPending,
    // Two frames. The first is a same-site sibling that navigates within the parent's site, and
    // the host withholds its response, so its pending pipeline waits in the top-level document's
    // healthy event loop. The second is the loaded cross-site frame that fails. The probes read
    // the newest frame, so the failed frame comes last.
    SiblingPending,
    // The same two frames, but the sibling navigates to a third site, and the host withholds its
    // response. Its pending pipeline waits in a third event loop, which is neither the parent's
    // nor the failed frame's.
    SiblingThirdLoop,
    // A loaded cross-site child navigates itself to a `javascript:` URL. The result is the frame's
    // current document, in the child's event loop, when that event loop fails.
    JavaScriptUrl,
    // The `javascript:` URL result replaced the frame's second history entry. A history diff
    // enters its entry. The host navigates the frame on, so the result is an inactive entry in
    // the failed event loop when it fails. Recovery removes that entry.
    JavaScriptUrlEntry,
    // The result replaced the frame's first history entry, so no diff enters it, and the host
    // navigates the frame on. Recovery cannot remove that entry, so it drops the result from the
    // entry's reload data.
    JavaScriptUrlFirst,
    // The entry layout, but the result holds a frame of its own, which navigates after it loads.
    // That navigation adds a diff of the grandchild's browsing context between the result's
    // entries. Recovery removes the result's entry and that diff.
    JavaScriptUrlNested,
    // The nested layout, but the result's frame navigates to a path of the primary origin, which
    // is cross-site from the child. Its current pipeline then runs in another event loop than the
    // failed one, while its first page and the result's pipelines run in the failed one.
    JavaScriptUrlNestedCross,
    // The nested layout, but the result's frame navigates to a third site (`INNER_ORIGIN`). Its
    // current pipeline runs in an event loop that is neither the failed one nor the child's.
    JavaScriptUrlNestedThird,
    // The `History` layout, but the parent's iframe has `sandbox='allow-scripts'`, and the
    // frame's pages report their origin besides their path.
    SandboxedHistory,
    // The `History` layout, but the top-level parent is itself a `javascript:` URL result. The
    // view loads a source page, and a host evaluation navigates it to a result whose markup holds
    // the message listener and the cross-site iframe. The frame's failure is contained, and its
    // recovery must leave the parent's result alone.
    JavaScriptUrlParent,
    // The `History` layout, but the top-level parent is a popup's initial `about:blank`. The view
    // loads an opener page, whose `window.open()` creates the popup in the opener's event loop,
    // and a host evaluation in the popup adds the message listener and the cross-site iframe. The
    // popup is the view from there on. The parent's load data cannot rebuild that markup, so its
    // recovery must leave the parent alive and alone.
    BlankParent,
}

// The source page of the `javascript:` URL parent layout, and the marker and console message of
// its result. The result keeps the source page's URL.
const JS_PARENT_SOURCE: &str = "/frame-javascript-url-parent-source";
const JS_PARENT_RESULT: &str = "frame-javascript-url-parent-result";
const JS_PARENT_MESSAGE: &str = "frame-javascript-url-parent-result-ran";
const JS_PARENT_TEXT: &str = "JS parent result";
// The opener page of the `about:blank` parent layout, and the marker and heading that the host
// adds to the popup's initial `about:blank`. The top-level page after the failure is on a third
// site: a same-site navigation from an initial `about:blank` reuses its window, and this layout
// does not take that path.
const BLANK_PARENT_OPENER: &str = "/frame-blank-parent-opener";
const BLANK_PARENT_MARKER: &str = "frame-blank-parent";
const BLANK_PARENT_TEXT: &str = "Blank parent";
const BLANK_PARENT_NEXT: &str = "/after-frame-blank-parent-failure";
// The popup's own state: its URL, origin, marker, heading, and joint session history length.
const BLANK_PARENT_STATE: &str = "String(location.href) + '|' + String(window.origin) + '|' + String(window.marker) + '|' + document.querySelector('h1')?.textContent + '|' + history.length";

impl FramePath {
    // The paths of the frame's first and second documents in the history layouts.
    fn history_pages(self) -> (&'static str, &'static str) {
        match self {
            Self::SandboxedHistory => (SANDBOX_FIRST, SANDBOX_SECOND),
            _ => (FRAME_HISTORY_FIRST, FRAME_HISTORY_SECOND),
        }
    }

    // The parent's view of the frame's last report: nothing for the unsandboxed layouts. The
    // report is the page, its origin, and the number of pings that it answered.
    fn report_suffix(self, page: &str, report: &str) -> String {
        if self == Self::SandboxedHistory {
            format!("|{page}|{report}")
        } else {
            String::new()
        }
    }

    // The layouts that have a `javascript:` URL result.
    fn javascript_url(self) -> bool {
        matches!(
            self,
            Self::JavaScriptUrl
                | Self::JavaScriptUrlEntry
                | Self::JavaScriptUrlFirst
                | Self::JavaScriptUrlNested
                | Self::JavaScriptUrlNestedCross
                | Self::JavaScriptUrlNestedThird
        )
    }

    // The layouts whose result holds a frame of its own that navigates.
    fn nested(self) -> bool {
        matches!(
            self,
            Self::JavaScriptUrlNested
                | Self::JavaScriptUrlNestedCross
                | Self::JavaScriptUrlNestedThird
        )
    }

    // The layouts whose result is an inactive history entry when the frame fails.
    fn javascript_url_history(self) -> bool {
        matches!(
            self,
            Self::JavaScriptUrlEntry
                | Self::JavaScriptUrlFirst
                | Self::JavaScriptUrlNested
                | Self::JavaScriptUrlNestedCross
                | Self::JavaScriptUrlNestedThird
        )
    }

    // The path of the frame's first document.
    fn first_document(self) -> &'static str {
        match self {
            Self::JavaScriptUrlEntry
            | Self::JavaScriptUrlNested
            | Self::JavaScriptUrlNestedCross
            | Self::JavaScriptUrlNestedThird => JS_ENTRY_FIRST,
            _ => JS_FRAME_CHILD,
        }
    }

    // The URL of the frame's current document in the history layouts.
    fn last_url(self) -> String {
        format!("{FRAME_ORIGIN}{JS_ENTRY_LAST}")
    }

    // The requests that the frame's site has seen before the failure, and after it: the error
    // page's fetch skips interception. The flag tells whether a request had a `Content-Type`
    // header.
    fn frame_requests(self) -> Vec<(String, bool)> {
        let paths: Vec<&str> = match self {
            Self::JavaScriptUrlEntry => {
                vec![
                    JS_ENTRY_FIRST,
                    JS_ENTRY_SECOND,
                    JS_FRAME_IMAGE,
                    JS_ENTRY_LAST,
                ]
            }
            Self::JavaScriptUrlNested => vec![
                JS_ENTRY_FIRST,
                JS_ENTRY_SECOND,
                JS_FRAME_IMAGE,
                JS_GRAND_FIRST,
                JS_GRAND_SECOND,
                JS_ENTRY_LAST,
            ],
            // The frame's second page is a request to the primary origin or the inner site, not to
            // the child's site.
            Self::JavaScriptUrlNestedCross | Self::JavaScriptUrlNestedThird => vec![
                JS_ENTRY_FIRST,
                JS_ENTRY_SECOND,
                JS_FRAME_IMAGE,
                JS_GRAND_FIRST,
                JS_ENTRY_LAST,
            ],
            Self::JavaScriptUrlFirst => vec![JS_FRAME_CHILD, JS_FRAME_IMAGE, JS_ENTRY_LAST],
            _ => vec![JS_FRAME_CHILD, JS_FRAME_IMAGE],
        };
        paths
            .into_iter()
            .map(|path| (path.to_owned(), false))
            .collect()
    }

    fn parent_path(self) -> &'static str {
        match self {
            Self::Initial => "/frame-initial-parent",
            Self::HealthyPending => "/frame-healthy-pending-parent",
            Self::History => "/frame-history-parent",
            Self::SandboxedHistory => "/frame-sandboxed-history-parent",
            Self::JavaScriptUrlParent => JS_PARENT_SOURCE,
            Self::BlankParent => BLANK_PARENT_OPENER,
            Self::Loaded | Self::ErrorPage => "/frame-send-parent",
            Self::ChildNavigation => "/frame-child-navigation-parent",
            Self::ChildSameSite => "/frame-child-same-site-parent",
            Self::ParentLoopPending => "/frame-parent-loop-pending-parent",
            Self::SiblingPending => "/frame-sibling-pending-parent",
            Self::SiblingThirdLoop => "/frame-sibling-third-loop-parent",
            Self::JavaScriptUrl => "/frame-javascript-url-parent",
            Self::JavaScriptUrlEntry => "/frame-javascript-url-entry-parent",
            Self::JavaScriptUrlFirst => "/frame-javascript-url-first-parent",
            Self::JavaScriptUrlNested => "/frame-javascript-url-nested-parent",
            Self::JavaScriptUrlNestedCross => "/frame-javascript-url-cross-parent",
            Self::JavaScriptUrlNestedThird => "/frame-javascript-url-third-parent",
        }
    }

    // The layouts with a sibling frame before the failed frame.
    fn sibling(self) -> bool {
        matches!(self, Self::SiblingPending | Self::SiblingThirdLoop)
    }

    // The child's path and the withheld path of its own navigation, for the child-started paths.
    fn child_navigation(self) -> Option<(&'static str, &'static str)> {
        match self {
            Self::ChildNavigation => Some((CHILD_NAV_CROSS, "/held-child-navigation")),
            Self::ChildSameSite => Some((CHILD_NAV_SAME, CHILD_NAV_SAME_TARGET)),
            _ => None,
        }
    }

    fn frame_src(self) -> String {
        match self {
            Self::Initial => INITIAL_FRAME.to_owned(),
            Self::HealthyPending | Self::ParentLoopPending => {
                format!("{FRAME_ORIGIN}{FRAME_ACTIVE_CHILD}")
            }
            Self::History | Self::JavaScriptUrlParent | Self::BlankParent => {
                format!("{FRAME_ORIGIN}{FRAME_HISTORY_FIRST}")
            }
            Self::SandboxedHistory => format!("{FRAME_ORIGIN}{SANDBOX_FIRST}"),
            Self::Loaded | Self::ErrorPage => format!("{FRAME_ORIGIN}{FRAME_SEND_CHILD}"),
            Self::ChildNavigation => format!("{FRAME_ORIGIN}{CHILD_NAV_CROSS}"),
            Self::ChildSameSite => format!("{FRAME_ORIGIN}{CHILD_NAV_SAME}"),
            Self::SiblingPending | Self::SiblingThirdLoop => {
                format!("{FRAME_ORIGIN}{FRAME_ACTIVE_CHILD}")
            }
            Self::JavaScriptUrl | Self::JavaScriptUrlFirst => {
                format!("{FRAME_ORIGIN}{JS_FRAME_CHILD}")
            }
            Self::JavaScriptUrlEntry
            | Self::JavaScriptUrlNested
            | Self::JavaScriptUrlNestedCross
            | Self::JavaScriptUrlNestedThird => {
                format!("{FRAME_ORIGIN}{JS_ENTRY_FIRST}")
            }
        }
    }

    // The parent's markup. The sibling's frame precedes the failed frame.
    fn markup(self) -> String {
        match self {
            Self::SiblingPending | Self::SiblingThirdLoop => format!(
                "{FRAME_LISTENER}<iframe src='{ORIGIN}{SIBLING_INITIAL}'></iframe><iframe {FRAME_LOADS} src='{}'></iframe>",
                self.frame_src()
            ),
            Self::SandboxedHistory => format!(
                "{SANDBOX_LISTENER}<iframe sandbox='allow-scripts' {FRAME_LOADS} src='{}'></iframe>",
                self.frame_src()
            ),
            // The source page holds nothing of the frame. The result does.
            Self::JavaScriptUrlParent => "<p>source of a javascript: URL parent</p>".to_owned(),
            // The opener holds nothing of the frame. Its popup does.
            Self::BlankParent => "<p>opener of an about:blank parent</p>".to_owned(),
            // The parent also counts the messages of the `javascript:` URL result.
            Self::JavaScriptUrl
            | Self::JavaScriptUrlEntry
            | Self::JavaScriptUrlFirst
            | Self::JavaScriptUrlNested
            | Self::JavaScriptUrlNestedCross
            | Self::JavaScriptUrlNestedThird => format!(
                "{FRAME_LISTENER}<script>addEventListener('message', event => {{ if (event.data === {JS_FRAME_RESULT:?}) window.jsResults = (window.jsResults || 0) + 1 }})</script><iframe {FRAME_LOADS} src='{}'></iframe>",
                self.frame_src()
            ),
            _ => format!(
                "{FRAME_LISTENER}<iframe {FRAME_LOADS} src='{}'></iframe>",
                self.frame_src()
            ),
        }
    }

    // The marker that the parent's document reports: the page's path, or the result's marker.
    fn parent_marker(self) -> &'static str {
        match self {
            Self::JavaScriptUrlParent => JS_PARENT_RESULT,
            Self::BlankParent => BLANK_PARENT_MARKER,
            _ => self.parent_path(),
        }
    }

    // The host's script that builds the `about:blank` parent: the listener of the other layouts,
    // a marker, a heading, and the cross-site iframe with the load counter. It does not open the
    // document, so the document stays the popup's initial `about:blank`.
    fn blank_build(self) -> String {
        let markup = format!(
            "<h1>{BLANK_PARENT_TEXT}</h1><iframe {FRAME_LOADS} src='{}'></iframe>",
            self.frame_src()
        );
        format!(
            "addEventListener('message', event => {{ window.frameState = String(event.data) }}); window.marker = {BLANK_PARENT_MARKER:?}; document.body.insertAdjacentHTML('beforeend', {markup:?}); 'built'"
        )
    }

    // The parent's lifecycle readiness before the frame's failure. The initial `about:blank`
    // loads synchronously: it reports load completion and no DOM readiness.
    fn readiness_before(self) -> &'static [&'static str] {
        match self {
            Self::Initial => &["dom-ready"],
            Self::BlankParent => &["load-complete"],
            _ => &["dom-ready", "load-complete"],
        }
    }

    // The parent's lifecycle readiness after the frame's crash page loads.
    fn readiness_after(self) -> &'static [&'static str] {
        match self {
            Self::BlankParent => &["load-complete"],
            _ => &["dom-ready", "load-complete"],
        }
    }

    // The `javascript:` URL of the parent layout. The result has a heading, the listener of the
    // other layouts, a marker, one console message, and the cross-site iframe. The script's
    // quotes are single, because the URL's string is double-quoted.
    fn result_url(self) -> String {
        format!(
            "javascript:\"<h1>{JS_PARENT_TEXT}</h1>{FRAME_LISTENER}<script>window.marker='{JS_PARENT_RESULT}';console.log('{JS_PARENT_MESSAGE}')</script><iframe {FRAME_LOADS} src='{}'></iframe>\"",
            self.frame_src()
        )
    }

    // The script that reads the parent's view of its frames.
    fn view(self) -> &'static str {
        match self {
            Self::SiblingPending | Self::SiblingThirdLoop => SIBLING_VIEW,
            Self::SandboxedHistory => SANDBOX_VIEW,
            Self::JavaScriptUrl
            | Self::JavaScriptUrlEntry
            | Self::JavaScriptUrlFirst
            | Self::JavaScriptUrlNested
            | Self::JavaScriptUrlNestedCross
            | Self::JavaScriptUrlNestedThird => JS_FRAME_VIEW,
            _ => FRAME_VIEW,
        }
    }

    // The parent's view of its frame immediately before the failure.
    fn before(self) -> String {
        match self {
            Self::Initial => "undefined|undefined|1|about:blank".to_owned(),
            Self::HealthyPending | Self::ParentLoopPending => {
                format!("{FRAME_ACTIVE_CHILD}|1|1|SecurityError")
            }
            Self::History | Self::JavaScriptUrlParent | Self::BlankParent => {
                format!("{FRAME_HISTORY_SECOND}|2|2|SecurityError")
            }
            // The second page reported the origin `null` and ran its script.
            Self::SandboxedHistory => {
                format!("{SANDBOX_SECOND}|2|2|SecurityError|{SANDBOX_SECOND}|null|0")
            }
            Self::Loaded | Self::ErrorPage => format!("{FRAME_SEND_CHILD}|1|1|SecurityError"),
            Self::ChildNavigation => format!("{CHILD_NAV_CROSS}|1|1|SecurityError"),
            Self::ChildSameSite => format!("{CHILD_NAV_SAME}|1|1|SecurityError"),
            Self::SiblingPending | Self::SiblingThirdLoop => {
                format!("{FRAME_ACTIVE_CHILD}|1|{SIBLING_INITIAL}|SecurityError")
            }
            // The result replaced the child's entry, posted once, and fired a second load event.
            Self::JavaScriptUrl => format!("{JS_FRAME_RESULT}|2|1|SecurityError|1"),
            // The last document loaded after the result: the history holds two entries beyond
            // the parent's in the entry layout, and one in the first layout.
            Self::JavaScriptUrlEntry => format!("{JS_ENTRY_LAST}|4|3|SecurityError|1"),
            Self::JavaScriptUrlFirst => format!("{JS_ENTRY_LAST}|3|2|SecurityError|1"),
            // The frame's second page added one entry to the history.
            Self::JavaScriptUrlNested
            | Self::JavaScriptUrlNestedCross
            | Self::JavaScriptUrlNestedThird => {
                format!("{JS_ENTRY_LAST}|4|4|SecurityError|1")
            }
        }
    }

    // The parent's view of its frame after the error page loads.
    fn after(self) -> String {
        match self {
            Self::Initial => "undefined|1|1|SecurityError".to_owned(),
            Self::HealthyPending | Self::ParentLoopPending => {
                format!("{FRAME_ACTIVE_CHILD}|2|1|SecurityError")
            }
            Self::History | Self::JavaScriptUrlParent | Self::BlankParent => {
                format!("{FRAME_HISTORY_SECOND}|3|2|SecurityError")
            }
            // The error page runs no script, so the last reported values stay.
            Self::SandboxedHistory => {
                format!("{SANDBOX_SECOND}|3|2|SecurityError|{SANDBOX_SECOND}|null|0")
            }
            Self::Loaded | Self::ErrorPage => format!("{FRAME_SEND_CHILD}|2|1|SecurityError"),
            Self::ChildNavigation => format!("{CHILD_NAV_CROSS}|2|1|SecurityError"),
            Self::ChildSameSite => format!("{CHILD_NAV_SAME}|2|1|SecurityError"),
            // The sibling's navigation still waits. Only the failed frame's page changed.
            Self::SiblingPending | Self::SiblingThirdLoop => {
                format!("{FRAME_ACTIVE_CHILD}|2|{SIBLING_INITIAL}|SecurityError")
            }
            // The error page replaced the result's entry. The result's script did not run again.
            Self::JavaScriptUrl => format!("{JS_FRAME_RESULT}|3|1|SecurityError|1"),
            // The error page replaced the last entry. Recovery removed the result's entry in
            // the entry layout, so the history is one entry shorter there.
            Self::JavaScriptUrlEntry => format!("{JS_ENTRY_LAST}|5|2|SecurityError|1"),
            Self::JavaScriptUrlFirst => format!("{JS_ENTRY_LAST}|4|2|SecurityError|1"),
            // Recovery removed the result's entry and the frame's own entry.
            Self::JavaScriptUrlNested
            | Self::JavaScriptUrlNestedCross
            | Self::JavaScriptUrlNestedThird => {
                format!("{JS_ENTRY_LAST}|5|2|SecurityError|1")
            }
        }
    }

    // The parent's view after the host releases the sibling's response. The sibling's new
    // document reported itself, and the failed frame's crash page did not change.
    fn after_release(self) -> String {
        match self {
            Self::SiblingPending => {
                format!("{SIBLING_NAVIGATED}|2|{SIBLING_PENDING}|SecurityError")
            }
            // The sibling's new document is on a third site, so its path is not readable.
            Self::SiblingThirdLoop => format!("{SIBLING_NAVIGATED}|2|SecurityError|SecurityError"),
            _ => self.after(),
        }
    }
}

// Fail a child frame in another event loop than its parent's, and check the contained result.
#[allow(clippy::too_many_arguments)]
fn frame_path_failure(
    servo: &Servo,
    context: Rc<dyn RenderingContext>,
    deadline: Instant,
    engine_errors: &BackendErrors,
    multiprocess: bool,
    survivor: (&WebView, DocumentIdentity),
    path: FramePath,
    failure: ParseFailure,
) -> Result<String> {
    let reason = failure.reason();
    let parent_path = path.parent_path();
    let top_delegate = Rc::new(Delegate::default());
    *top_delegate.frame_markup.borrow_mut() = Some((parent_path.into(), path.markup()));
    let top_view = WebViewBuilder::new(servo, context.clone())
        .url(url::Url::parse(&format!("{ORIGIN}{parent_path}"))?)
        .delegate(top_delegate.clone())
        .build();
    drive_until(servo, deadline, || top_delegate.active.get().is_some())?;
    wait_marker(servo, &top_view, deadline, parent_path)?;
    let top_document = identity(servo, &top_view, deadline)?;
    // In the `about:blank` parent layout the first view is the opener. Its `window.open()`
    // creates a popup whose initial `about:blank` runs in the opener's event loop, and the popup
    // is the view of the frame's parent from here on. The opener stays open beside it.
    let (view, delegate, opener) = if path == FramePath::BlankParent {
        let (popup, popup_delegate) = open_inherited_popup(
            servo,
            context.clone(),
            deadline,
            (&top_view, &*top_delegate, top_document),
            "window.open(); 'opening'",
        )?;
        (
            popup,
            popup_delegate,
            Some((top_view, top_delegate, top_document)),
        )
    } else {
        (top_view, top_delegate, None)
    };
    let mut parent = if opener.is_some() {
        identity(servo, &view, deadline)?
    } else {
        top_document
    };
    if path == FramePath::BlankParent {
        // The host builds the parent in the popup's initial `about:blank`, which has the opener's
        // origin and one history entry. The build keeps the document and its identity.
        text(
            scoped(servo, &view, deadline, parent, BLANK_PARENT_STATE)?,
            parent,
            &format!("about:blank|{ORIGIN}|undefined|undefined|1"),
        )
        .context("The popup's initial about:blank before the build")?;
        text(
            scoped(servo, &view, deadline, parent, &path.blank_build())?,
            parent,
            "built",
        )?;
        ensure!(
            identity(servo, &view, deadline)? == parent && delegate.active.get() == Some(parent),
            "Building the about:blank parent changed its document"
        );
        text(
            scoped(servo, &view, deadline, parent, BLANK_PARENT_STATE)?,
            parent,
            &format!("about:blank|{ORIGIN}|{BLANK_PARENT_MARKER}|{BLANK_PARENT_TEXT}|1"),
        )
        .context("The about:blank parent after the build")?;
        // The synchronous load of the initial `about:blank` reported its completion before the
        // build. Nothing reports DOM readiness for it.
        settle(servo, deadline, 300)?;
        ensure!(
            readiness(&delegate, parent) == path.readiness_before(),
            "Unexpected about:blank parent readiness: {:?}",
            readiness(&delegate, parent)
        );
    }
    if path == FramePath::JavaScriptUrlParent {
        // The host navigates the source page to a `javascript:` URL. The result replaces the
        // source page's entry in a new document, which is the frame's parent from here on. It
        // keeps the source page's URL, renders once, and its console message logs once.
        let source = parent;
        evaluate(
            servo,
            &view,
            deadline,
            &format!("location.href = {:?}; 'scheduled'", path.result_url()),
        )?;
        wait_marker(servo, &view, deadline, JS_PARENT_RESULT)?;
        parent = identity(servo, &view, deadline)?;
        ensure!(
            parent != source && parent.pipeline_id() != source.pipeline_id(),
            "The JavaScript URL result did not replace the source page in a new pipeline"
        );
        text(
            scoped(
                servo,
                &view,
                deadline,
                parent,
                "String(location.href) + '|' + document.querySelector('h1')?.textContent + '|' + history.length",
            )?,
            parent,
            &format!("{ORIGIN}{JS_PARENT_SOURCE}|{JS_PARENT_TEXT}|1"),
        )?;
    }
    let view_script = path.view();
    let mut first = None;
    // The child's record and, in multiprocess mode, its process before the `javascript:` URL.
    let mut javascript_source = None;
    let mut javascript_process = None;
    // The browsing context of the nested result's own frame.
    let mut result_frame = None;
    // The event loop of the sandboxed history layout's first page.
    let mut first_loop = None;
    match path {
        FramePath::Initial => {
            // The parent's load event waits for the frame's first navigation.
            drive_until(servo, deadline, || {
                held_count(&delegate, "/held-initial-frame") == 1
                    && readiness(&delegate, parent).contains(&"dom-ready")
            })?;
        }
        FramePath::HealthyPending
        | FramePath::ParentLoopPending
        | FramePath::SiblingPending
        | FramePath::SiblingThirdLoop => {
            // The first frame navigates. It is the sibling in the sibling layouts.
            let (target, held_path) = match path {
                FramePath::HealthyPending => {
                    (HEALTHY_PENDING.to_owned(), "/held-healthy-navigation")
                }
                FramePath::SiblingPending => {
                    (format!("{ORIGIN}{SIBLING_PENDING}"), SIBLING_PENDING)
                }
                FramePath::SiblingThirdLoop => (
                    format!("{SIBLING_THIRD_LOOP_ORIGIN}{SIBLING_THIRD_LOOP_PENDING}"),
                    SIBLING_THIRD_LOOP_PENDING,
                ),
                _ => (
                    format!("{ORIGIN}{PARENT_LOOP_PENDING}"),
                    PARENT_LOOP_PENDING,
                ),
            };
            wait_text(servo, &view, deadline, parent, view_script, &path.before())?;
            drive_until(servo, deadline, || {
                readiness(&delegate, parent).contains(&"load-complete")
            })?;
            text(
                scoped(
                    servo,
                    &view,
                    deadline,
                    parent,
                    &format!("document.querySelector('iframe').src = {target:?}; 'navigating'"),
                )?,
                parent,
                "navigating",
            )?;
            drive_until(servo, deadline, || held_count(&delegate, held_path) == 1)?;
        }
        FramePath::Loaded | FramePath::ErrorPage => {
            wait_text(servo, &view, deadline, parent, view_script, &path.before())?;
            drive_until(servo, deadline, || {
                readiness(&delegate, parent).contains(&"load-complete")
            })?;
        }
        FramePath::ChildNavigation | FramePath::ChildSameSite => {
            wait_text(servo, &view, deadline, parent, view_script, &path.before())?;
            drive_until(servo, deadline, || {
                readiness(&delegate, parent).contains(&"load-complete")
            })?;
            // The child's own script starts the navigation. The host never evaluates in the frame.
            text(
                scoped(
                    servo,
                    &view,
                    deadline,
                    parent,
                    "frames[0].postMessage('navigate', '*'); 'posted'",
                )?,
                parent,
                "posted",
            )?;
            let held_path = path.child_navigation().unwrap().1;
            drive_until(servo, deadline, || held_count(&delegate, held_path) == 1)?;
        }
        FramePath::JavaScriptUrl => {
            wait_text(
                servo,
                &view,
                deadline,
                parent,
                view_script,
                &format!("{JS_FRAME_CHILD}|1|1|SecurityError|undefined"),
            )?;
            drive_until(servo, deadline, || {
                readiness(&delegate, parent).contains(&"load-complete")
            })?;
            let frames = child_frames(&view);
            ensure!(
                frames.len() == 1
                    && frames[0].live
                    && frames[0].crash.is_none()
                    && !frames[0].pending
                    && frames[0].event_loop.is_some(),
                "Unexpected child frame before the javascript: URL: {frames:?}"
            );
            javascript_source = Some(frames[0].clone());
            if multiprocess {
                javascript_process = Some(view.frame_content_process_id_for_document_scope_probe());
            }
            // The child's own script navigates it. The host never evaluates in the frame.
            text(
                scoped(
                    servo,
                    &view,
                    deadline,
                    parent,
                    "frames[0].postMessage('navigate', '*'); 'posted'",
                )?,
                parent,
                "posted",
            )?;
            wait_text(servo, &view, deadline, parent, view_script, &path.before())?;
            // The result rendered once: its image was requested once.
            drive_until(servo, deadline, || {
                let frames = child_frames(&view);
                frames.len() == 1
                    && !frames[0].pending
                    && delegate
                        .frame_requests
                        .borrow()
                        .iter()
                        .any(|(path, _)| path == JS_FRAME_IMAGE)
            })?;
            let source = javascript_source.as_ref().unwrap();
            let frames = child_frames(&view);
            // The result is a new document in a new pipeline in the child's event loop.
            ensure!(
                frames.len() == 1
                    && frames[0].context == source.context
                    && frames[0].pipeline != source.pipeline
                    && frames[0].live
                    && frames[0].crash.is_none()
                    && frames[0].event_loop == source.event_loop,
                "The javascript: URL result did not replace the child in its event loop: source={source:?}, frames={frames:?}"
            );
            ensure!(
                *delegate.frame_requests.borrow()
                    == [
                        (JS_FRAME_CHILD.to_owned(), false),
                        (JS_FRAME_IMAGE.to_owned(), false)
                    ],
                "Unexpected frame site requests before the failure: {:?}",
                delegate.frame_requests.borrow()
            );
            // The probe sees a result when the load data holds one: the live result's load data
            // has the result and the `Content-Type` header that the evaluation stored.
            let live = frame_load_data(&view)?;
            ensure!(
                live.0 == frames[0].pipeline
                    && live
                        .2
                        .as_deref()
                        .is_some_and(|result| result.contains("JS frame result"))
                    && live.3.is_some(),
                "The probe did not read the result's load data before the failure: {live:?}"
            );
        }
        FramePath::JavaScriptUrlEntry
        | FramePath::JavaScriptUrlFirst
        | FramePath::JavaScriptUrlNested
        | FramePath::JavaScriptUrlNestedCross
        | FramePath::JavaScriptUrlNestedThird => {
            let nested = path.nested();
            let cross = path == FramePath::JavaScriptUrlNestedCross;
            let third = path == FramePath::JavaScriptUrlNestedThird;
            let entry = nested || path == FramePath::JavaScriptUrlEntry;
            ensure!(
                JS_CROSS_TARGET == format!("{ORIGIN}{JS_CROSS_SECOND}")
                    && JS_CROSS_URL.contains(JS_CROSS_TARGET),
                "The cross-site target is not on the primary origin"
            );
            ensure!(
                JS_THIRD_TARGET == format!("{INNER_ORIGIN}{JS_THIRD_SECOND}")
                    && JS_THIRD_URL.contains(JS_THIRD_TARGET)
                    && JS_THIRD_SECOND.starts_with("/js-third-"),
                "The third-site target is not on the inner site"
            );
            wait_text(
                servo,
                &view,
                deadline,
                parent,
                view_script,
                &format!("{}|1|1|SecurityError|undefined", path.first_document()),
            )?;
            drive_until(servo, deadline, || {
                readiness(&delegate, parent).contains(&"load-complete")
            })?;
            if entry {
                // The first document's own script pushes the second document.
                text(
                    scoped(
                        servo,
                        &view,
                        deadline,
                        parent,
                        "frames[0].postMessage('next', '*'); 'posted'",
                    )?,
                    parent,
                    "posted",
                )?;
                wait_text(
                    servo,
                    &view,
                    deadline,
                    parent,
                    view_script,
                    &format!("{JS_ENTRY_SECOND}|2|2|SecurityError|undefined"),
                )?;
            }
            let frames = outer_frames(&view);
            ensure!(
                frames.len() == 1
                    && frames[0].live
                    && frames[0].crash.is_none()
                    && !frames[0].pending
                    && frames[0].event_loop.is_some(),
                "Unexpected child frame before the javascript: URL: {frames:?}"
            );
            javascript_source = Some(frames[0].clone());
            if multiprocess {
                javascript_process = Some(view.frame_content_process_id_for_document_scope_probe());
            }
            // The frame's own script navigates it. The host never evaluates in the frame.
            let navigate = if cross {
                "frames[0].postMessage('navigate-cross', '*'); 'posted'"
            } else if third {
                "frames[0].postMessage('navigate-third', '*'); 'posted'"
            } else if nested {
                "frames[0].postMessage('navigate-nested', '*'); 'posted'"
            } else {
                "frames[0].postMessage('navigate', '*'); 'posted'"
            };
            text(
                scoped(servo, &view, deadline, parent, navigate)?,
                parent,
                "posted",
            )?;
            // The result replaced the entry that showed the document, so the history is as long
            // as before.
            let result_view = if entry {
                format!("{JS_FRAME_RESULT}|3|2|SecurityError|1")
            } else {
                format!("{JS_FRAME_RESULT}|2|1|SecurityError|1")
            };
            wait_text(servo, &view, deadline, parent, view_script, &result_view)?;
            // The result rendered once: its image was requested once.
            // In the nested layout its frame's first page was requested once too.
            drive_until(servo, deadline, || {
                let frames = outer_frames(&view);
                frames.len() == 1
                    && !frames[0].pending
                    && delegate
                        .frame_requests
                        .borrow()
                        .iter()
                        .any(|(path, _)| path == JS_FRAME_IMAGE)
                    && (!nested
                        || delegate
                            .frame_requests
                            .borrow()
                            .iter()
                            .any(|(path, _)| path == JS_GRAND_FIRST))
            })?;
            let source = javascript_source.as_ref().unwrap();
            let frames = outer_frames(&view);
            ensure!(
                frames.len() == 1
                    && frames[0].context == source.context
                    && frames[0].pipeline != source.pipeline
                    && frames[0].live
                    && frames[0].crash.is_none()
                    && frames[0].event_loop == source.event_loop,
                "The javascript: URL result did not replace the frame in its event loop: source={source:?}, frames={frames:?}"
            );
            let live = frame_load_data(&view)?;
            ensure!(
                live.0 == frames[0].pipeline
                    && live
                        .2
                        .as_deref()
                        .is_some_and(|result| result.contains("JS frame result"))
                    && live.3.is_some(),
                "The probe did not read the result's load data before the failure: {live:?}"
            );
            // The result's frame is a child of the child, in the child's event loop. Its page
            // loaded, and the history is as long as before.
            if nested {
                let all = child_frames(&view);
                let inner: Vec<_> = all
                    .iter()
                    .filter(|frame| frame.parent == Some(frames[0].context))
                    .collect();
                ensure!(
                    all.len() == 2
                        && inner.len() == 1
                        && inner[0].live
                        && inner[0].crash.is_none()
                        && !inner[0].pending
                        && inner[0].event_loop == frames[0].event_loop,
                    "The result's frame is not a live child of the result in its event loop: {all:?}"
                );
                // The result's own script sets the frame's `src`, because the host cannot
                // evaluate in the child. The frame's second page adds one entry.
                let first_page = inner[0].pipeline;
                text(
                    scoped(
                        servo,
                        &view,
                        deadline,
                        parent,
                        if cross {
                            "frames[0].postMessage('grand-cross', '*'); 'posted'"
                        } else if third {
                            "frames[0].postMessage('grand-third', '*'); 'posted'"
                        } else {
                            "frames[0].postMessage('grand', '*'); 'posted'"
                        },
                    )?,
                    parent,
                    "posted",
                )?;
                wait_text(
                    servo,
                    &view,
                    deadline,
                    parent,
                    view_script,
                    &format!("{JS_FRAME_RESULT}|3|3|SecurityError|1"),
                )?;
                drive_until(servo, deadline, || {
                    let second = if cross {
                        delegate.cross_requests.borrow().as_slice() == [JS_CROSS_SECOND]
                    } else if third {
                        delegate.third_requests.borrow().as_slice() == [JS_THIRD_SECOND]
                    } else {
                        delegate
                            .frame_requests
                            .borrow()
                            .iter()
                            .any(|(path, _)| path == JS_GRAND_SECOND)
                    };
                    second
                        && child_frames(&view).iter().any(|frame| {
                            frame.parent == Some(frames[0].context)
                                && frame.pipeline != first_page
                                && !frame.pending
                        })
                })?;
                let all = child_frames(&view);
                let inner: Vec<_> = all
                    .iter()
                    .filter(|frame| frame.parent == Some(frames[0].context))
                    .collect();
                ensure!(
                    all.len() == 2
                        && inner.len() == 1
                        && inner[0].live
                        && inner[0].crash.is_none()
                        && inner[0].event_loop.is_some()
                        && (inner[0].event_loop == frames[0].event_loop) != (cross || third)
                        && outer_frames(&view) == frames,
                    "The result's frame did not navigate in the expected event loop: {all:?}"
                );
                // The probe lists child frames only, so the parent's own event loop is not read.
                // The third-site frame's loop is checked against the child's only.
                result_frame = Some(inner[0].context);
            }
            // The host navigates the frame on, so the result becomes an inactive entry.
            text(
                scoped(
                    servo,
                    &view,
                    deadline,
                    parent,
                    &format!(
                        "document.querySelector('iframe').src = '{FRAME_ORIGIN}{JS_ENTRY_LAST}'; 'navigating'"
                    ),
                )?,
                parent,
                "navigating",
            )?;
            wait_text(servo, &view, deadline, parent, view_script, &path.before())?;
            let last = frame_load_data(&view)?;
            ensure!(
                last.0 != frames[0].pipeline
                    && last.1 == path.last_url()
                    && last.2.is_none()
                    && last.3.is_none(),
                "The frame's last document kept the result: {last:?}"
            );
            ensure!(
                requests_match(
                    path,
                    &delegate.frame_requests.borrow(),
                    &path.frame_requests()
                ),
                "Unexpected frame site requests before the failure: {:?}",
                delegate.frame_requests.borrow()
            );
        }
        FramePath::History
        | FramePath::SandboxedHistory
        | FramePath::JavaScriptUrlParent
        | FramePath::BlankParent => {
            let (first_page, second_page) = path.history_pages();
            wait_text(
                servo,
                &view,
                deadline,
                parent,
                view_script,
                &format!(
                    "{first_page}|1|1|SecurityError{}",
                    path.report_suffix(first_page, "null|0")
                ),
            )?;
            drive_until(servo, deadline, || {
                readiness(&delegate, parent).contains(&"load-complete")
            })?;
            first = Some(frame_state(&view)?.0);
            first_loop = child_frames(&view)
                .first()
                .and_then(|frame| frame.event_loop.clone());
            text(
                scoped(
                    servo,
                    &view,
                    deadline,
                    parent,
                    &format!(
                        "document.querySelector('iframe').src = '{FRAME_ORIGIN}{second_page}'; 'navigating'"
                    ),
                )?,
                parent,
                "navigating",
            )?;
        }
    }
    wait_text(servo, &view, deadline, parent, view_script, &path.before())?;
    // The result rendered once: its script logged once, and the frame's pages are the first and
    // second only.
    if path == FramePath::JavaScriptUrlParent {
        settle(servo, deadline, 300)?;
        ensure!(
            delegate.console.borrow().as_slice() == [JS_PARENT_MESSAGE]
                && delegate.parent_source_requests.get() == 1
                && *delegate.frame_requests.borrow()
                    == [
                        (FRAME_HISTORY_FIRST.to_owned(), false),
                        (FRAME_HISTORY_SECOND.to_owned(), false)
                    ],
            "The result did not render once before the failure: console={:?}, source requests={}, requests={:?}",
            delegate.console.borrow(),
            delegate.parent_source_requests.get(),
            delegate.frame_requests.borrow()
        );
    }
    // The opener's page loaded once, and the frame's pages are the first and second only.
    if path == FramePath::BlankParent {
        settle(servo, deadline, 300)?;
        let opener_requests = opener
            .as_ref()
            .map(|(_, opener_delegate, _)| opener_delegate.parent_source_requests.get());
        ensure!(
            opener_requests == Some(1)
                && delegate.parent_source_requests.get() == 0
                && *delegate.frame_requests.borrow()
                    == [
                        (FRAME_HISTORY_FIRST.to_owned(), false),
                        (FRAME_HISTORY_SECOND.to_owned(), false)
                    ],
            "Unexpected requests before the about:blank parent's frame failed: opener requests={opener_requests:?}, requests={:?}",
            delegate.frame_requests.borrow()
        );
    }
    ensure!(
        delegate.active.get() == Some(parent)
            && readiness(&delegate, parent) == path.readiness_before(),
        "Unexpected parent lifecycle before the frame failure: {:?}",
        readiness(&delegate, parent)
    );
    ensure!(
        view.crash_pending_script_thread_for_document_scope_probe()
            .is_none(),
        "The frame navigation created a pending top-level pipeline"
    );
    // This popup's `about:blank` document shares the parent's event loop.
    let (parent_loop, parent_loop_delegate, parent_loop_document) =
        open_popup(servo, &view, &delegate, context.clone(), deadline, parent)?;
    // The process of the sibling's pending pipeline in a third event loop.
    let mut third_process = None;
    let processes = if multiprocess {
        let host = std::process::id();
        let parent_process = view.content_process_id_for_document_scope_probe();
        let frame_process = view.frame_content_process_id_for_document_scope_probe();
        let failed_process = if path == FramePath::Initial {
            ensure!(
                frame_process == parent_process,
                "The initial about:blank document did not share the parent's process"
            );
            view.pending_frame_content_process_id_for_document_scope_probe()
        } else {
            frame_process
        };
        ensure!(
            parent_process != host
                && parent_loop.content_process_id_for_document_scope_probe() == parent_process
                && failed_process != host
                && failed_process != parent_process
                && survivor.0.content_process_id_for_document_scope_probe() != failed_process,
            "The failed frame pipeline did not run in a process of its own"
        );
        // The popup's initial `about:blank` shares its opener's event loop and process.
        if let Some((opener, _, _)) = &opener {
            ensure!(
                opener.content_process_id_for_document_scope_probe() == parent_process,
                "The about:blank parent did not share its opener's process"
            );
        }
        if matches!(path, FramePath::HealthyPending | FramePath::ChildNavigation) {
            let pending_process = view.pending_frame_content_process_id_for_document_scope_probe();
            ensure!(
                pending_process != host
                    && pending_process != parent_process
                    && pending_process != failed_process,
                "The healthy pending navigation did not run in a third process"
            );
        }
        // The result runs in the child's process, which is the failed process.
        if path.javascript_url() {
            ensure!(
                javascript_process == Some(failed_process),
                "The javascript: URL result left the child's process"
            );
        }
        if path == FramePath::ChildSameSite {
            ensure!(
                view.pending_frame_content_process_id_for_document_scope_probe() == failed_process,
                "The child's same-site navigation did not share the failed process"
            );
        }
        // The pending probe reads the only pending frame pipeline, the failed frame's own
        // navigation or the sibling's.
        if matches!(
            path,
            FramePath::ParentLoopPending | FramePath::SiblingPending
        ) {
            ensure!(
                view.pending_frame_content_process_id_for_document_scope_probe() == parent_process,
                "The pending navigation did not share the parent's process"
            );
        }
        // The pending probe reads the sibling's navigation to a third site. It runs in a process
        // apart from the host's, the parent's, the failed frame's, and the independent view's.
        if path == FramePath::SiblingThirdLoop {
            let pending_process = view.pending_frame_content_process_id_for_document_scope_probe();
            ensure!(
                pending_process != host
                    && pending_process != parent_process
                    && pending_process != failed_process
                    && survivor.0.content_process_id_for_document_scope_probe() != pending_process,
                "The sibling's pending navigation did not run in a third process"
            );
            third_process = Some(pending_process);
        }
        Some((parent_process, failed_process))
    } else {
        None
    };
    // The constellation's record of the frame. The initial, healthy pending, and child-started
    // paths have a pending pipeline. In the sibling layout the probes read the failed frame, which
    // has none: the sibling's pending state is read from the child frames.
    let before = frame_state(&view)?;
    ensure!(
        before.1
            && before.2.is_none()
            && before.3
                == matches!(
                    path,
                    FramePath::Initial
                        | FramePath::HealthyPending
                        | FramePath::ChildNavigation
                        | FramePath::ChildSameSite
                        | FramePath::ParentLoopPending
                ),
        "Unexpected child frame state before the failure: {before:?}"
    );
    // The load data probe reads the frame's current pipeline, not its pending one.
    if path == FramePath::ChildSameSite {
        let load_data = frame_load_data(&view)?;
        ensure!(
            load_data == (before.0, path.frame_src(), None, None),
            "The load data probe did not read the frame's current document: {load_data:?}"
        );
    }
    // A sandboxed frame's second page runs in an event loop of its own, apart from the first
    // page's, although both pages are of the same site.
    if path == FramePath::SandboxedHistory {
        let frames = child_frames(&view);
        ensure!(
            frames.len() == 1
                && first_loop.is_some()
                && frames[0].event_loop.is_some()
                && frames[0].event_loop != first_loop,
            "The sandboxed frame's pages did not run in separate event loops: first={first_loop:?}, frames={frames:?}"
        );
    }
    // In the initial path the failed pipeline is pending. Otherwise it is the current child.
    // In the child's same-site path, the current and the pending pipeline fail together. The
    // notice names the current pipeline in the path and `pipeline_id`, and the pending pipeline
    // in `pending_pipeline_id`, in every run.
    let same_site_pending = match (path, frame_ids(&view)?) {
        (FramePath::ChildSameSite, (browsing_context_id, Some(pending))) => Some(with_pending(
            frame_at(parent, true, &[(browsing_context_id, before.0)]),
            pending,
        )),
        (FramePath::ChildSameSite, ids) => {
            anyhow::bail!("The frame had no pending pipeline: {ids:?}")
        }
        _ => None,
    };
    let mut failed_frame = match (path, frame_ids(&view)?) {
        (FramePath::Initial, (browsing_context_id, Some(pipeline_id))) => {
            frame_at(parent, true, &[(browsing_context_id, pipeline_id)])
        }
        (FramePath::Initial, ids) => anyhow::bail!("The frame had no pending pipeline: {ids:?}"),
        (_, (browsing_context_id, _)) => frame_at(parent, true, &[(browsing_context_id, before.0)]),
    };
    // The sibling's record: a live frame in a healthy event loop with a pending navigation. The
    // probes name no pending pipeline for it, so its pending pipeline is not part of the checks.
    let mut failed_loop = None;
    let sibling = if path.sibling() {
        let frames = child_frames(&view);
        let failed_context = frame_ids(&view)?.0;
        let failed = frames.iter().find(|frame| frame.context == failed_context);
        failed_loop = failed.and_then(|failed| failed.event_loop.clone());
        let sibling: Vec<&ChildFrame> = frames
            .iter()
            .filter(|frame| frame.context != failed_context)
            .collect();
        ensure!(
            frames.len() == 2
                && sibling.len() == 1
                && failed.is_some_and(|failed| failed.pipeline == before.0
                    && failed.live
                    && failed.event_loop.is_some()
                    && failed.event_loop != sibling[0].event_loop)
                && sibling[0].live
                && sibling[0].crash.is_none()
                && sibling[0].pending
                && sibling[0].event_loop.is_some(),
            "Unexpected sibling frames before the failure: {frames:?}"
        );
        Some(sibling[0].clone())
    } else {
        None
    };
    let ticket = delegate.ticket(parent)?;
    let reply = scoped(servo, &view, deadline, parent, "'before-frame-failure'")?;
    ensure!(reply.is_ok(), "Frame path control failed");
    // The opener of the `about:blank` parent shares the parent's event loop. It must keep its
    // document and scope, and it must get no crash and no notice.
    let opener_generation = opener
        .as_ref()
        .map(|(_, opener_delegate, _)| opener_delegate.generation.get());
    let opener_kept = |when: &str| -> Result<()> {
        if let Some((_, opener_delegate, opener_document)) = &opener {
            ensure!(
                opener_delegate.active.get() == Some(*opener_document)
                    && Some(opener_delegate.generation.get()) == opener_generation
                    && !opener_delegate.crashed.get()
                    && !opener_delegate.closed.get()
                    && opener_delegate.frame_failures.borrow().is_empty(),
                "The opener of the about:blank parent changed {when}: active={:?}, crashes={:?}, notices={:?}",
                opener_delegate.active.get(),
                opener_delegate.crash_reasons.borrow(),
                opener_delegate.frame_failures.borrow()
            );
        }
        Ok(())
    };
    let parent_loop_ticket = parent_loop_delegate.ticket(parent_loop_document)?;
    let parent_loop_reply = scoped(
        servo,
        &parent_loop,
        deadline,
        parent_loop_document,
        "'parent-loop-retained'",
    )?;
    ensure!(
        parent_loop_reply.is_ok(),
        "Parent-loop popup control failed"
    );
    // In the initial path the failed pipeline is pending, so the frame's current document stays.
    // Otherwise the frame's current pipeline is the failed one. A healthy pending pipeline closes.
    let gone = |state: &(_, bool, Option<String>, bool)| {
        state.0 == before.0 && state.1 == (path == FramePath::Initial) && !state.3
    };
    let mut separate = None;
    let mut send_failed = None;
    // Hold the parent's script thread, so its callbacks cannot complete, and the frame cannot
    // navigate, until the constellation has handled the failure.
    let (audit, handled, held) = view.with_paused_script_for_document_scope_probe(|| {
        let audit = CleanupAudit::queue(&view, Some(parent), &delegate, true);
        match (path, failure) {
            (FramePath::Initial, ParseFailure::ScriptThread) => {
                separate = view.crash_pending_frame_script_thread_for_document_scope_probe();
            }
            (FramePath::Initial, ParseFailure::ProcessExit) => {
                view.with_terminating_pending_frame_content_process_for_document_scope_probe(|| ())
            }
            (FramePath::Initial, ParseFailure::ProcessKill) => {
                view.with_killed_pending_frame_content_process_for_document_scope_probe(|| ())
            }
            (_, ParseFailure::ScriptThread) => {
                separate = view.crash_frame_script_thread_for_document_scope_probe();
            }
            (_, ParseFailure::ProcessExit) => {
                view.with_terminating_frame_content_process_for_document_scope_probe(|| ())
            }
            (_, ParseFailure::ProcessKill) => {
                view.with_killed_frame_content_process_for_document_scope_probe(|| ())
            }
            // The send fails in the constellation's own send helper.
            (FramePath::Loaded, ParseFailure::Send) => {
                separate = view.fail_frame_send_for_document_scope_probe();
            }
            // The event loop really ends. The constellation sends before it reads the report.
            (FramePath::Loaded, ParseFailure::DeadThreadSend | ParseFailure::DeadProcessSend) => {
                let probe = view.fail_dead_frame_send_for_document_scope_probe(
                    failure == ParseFailure::DeadProcessSend,
                );
                separate = probe.map(|(separate, _)| separate);
                send_failed = probe.map(|(_, failed)| failed);
            }
            (
                _,
                ParseFailure::Send | ParseFailure::DeadThreadSend | ParseFailure::DeadProcessSend,
            ) => {
                unreachable!("Only a loaded child covers a failed send")
            }
        }
        let barrier = deadline.min(Instant::now() + Duration::from_secs(4));
        // A revocation of the parent also ends this wait, so the check below reports it.
        let handled = drive_until(servo, barrier, || {
            frame_state(&view).is_ok_and(|state| gone(&state))
                || audit.calls.get() > 0
                || delegate.crashed.get()
        })
        .and_then(|()| settle(servo, barrier, 200));
        let held = (
            audit.calls.get(),
            delegate.active.get(),
            delegate.crash_reasons.borrow().clone(),
            frame_state(&view).ok(),
            delegate.frame_failures.borrow().clone(),
            child_frames(&view),
        );
        (audit, handled, held)
    });
    ensure!(
        matches!(
            failure,
            ParseFailure::ProcessExit | ParseFailure::ProcessKill
        ) || separate == Some(true),
        "Probe did not reach a frame pipeline in a separate event loop: {separate:?}"
    );
    // A dead event loop must fail a real send before the report or lifeline can be read.
    ensure!(
        !matches!(
            failure,
            ParseFailure::DeadThreadSend | ParseFailure::DeadProcessSend
        ) || send_failed == Some(true),
        "No send to the dead event loop failed within the probe: {send_failed:?}"
    );
    handled.map_err(|error| {
        anyhow::anyhow!(
            "The frame {} was not handled within the barrier: {error}; frame={:?}",
            failure.how(),
            frame_state(&view).ok(),
        )
    })?;
    let (calls, active, crashes, frame_held, notices, frames_held) = held;
    ensure!(
        (calls, active, crashes.as_slice()) == (0, Some(parent), &[][..]),
        "The frame {} revoked the healthy parent: calls={calls}, active={active:?}, crashes={crashes:?}",
        failure.how()
    );
    // The engine notice precedes the frame's crash navigation, which waits for the parent.
    // The path has one step for the frame under the active parent. In the same-site path the
    // notice names both of the frame's failed pipelines.
    if let Some(expected) = same_site_pending {
        failed_frame = expected;
    }
    frame_notice(&notices, parent, &failed_frame, failure)?;
    ensure!(
        frame_held.as_ref().is_some_and(gone),
        "The failed frame pipeline was not closed: {frame_held:?}"
    );
    // The failure leaves the sibling's current document and pending pipeline alone.
    if let Some(sibling) = &sibling {
        ensure!(
            frames_held.contains(sibling),
            "The failure changed the sibling frame: sibling={sibling:?}, frames={frames_held:?}"
        );
    }
    // The parent's held callbacks then complete in the same document.
    drive_until(servo, deadline, || audit.calls.get() == 8)?;
    audit.check_completed(parent)?;
    ensure!(
        parent_loop_delegate.active.get() == Some(parent_loop_document)
            && parent_loop_delegate.generation.get() == parent_loop_ticket.generation
            && !parent_loop_delegate.crashed.get(),
        "The failure revoked a document in the parent's event loop"
    );
    ensure!(
        parent_loop_delegate.deliver(parent_loop_ticket, parent_loop_reply),
        "The parent loop's retained reply lost its scope"
    );
    opener_kept("after the frame failure")?;
    // Only the failed frame shows an error state.
    let mut crashed_frame = None;
    drive_until(servo, deadline, || {
        crashed_frame = frame_state(&view)
            .ok()
            .filter(|state| state.0 != before.0 && state.1 && !state.3);
        crashed_frame.is_some()
    })
    .map_err(|error| {
        anyhow::anyhow!(
            "The failed frame did not activate a new pipeline: {error}; frame={:?}",
            frame_state(&view).ok()
        )
    })?;
    let crashed_frame = crashed_frame.unwrap();
    ensure!(
        crashed_frame
            .2
            .as_deref()
            .is_some_and(|crash| crash.starts_with(reason))
            && first.is_none_or(|first| crashed_frame.0 != first),
        "The failed frame did not get a crash page: {crashed_frame:?}"
    );
    // Per the owner's rule, the error page of a frame whose current and pending pipelines failed
    // together is for the current pipeline: its load data names the current document's URL, not
    // the withheld navigation's, with no result and no `Content-Type` header.
    let same_site_error = (crashed_frame.0, path.frame_src(), None, None);
    if path == FramePath::ChildSameSite {
        let load_data = frame_load_data(&view)?;
        ensure!(
            load_data == same_site_error,
            "The error page was not for the current document: {load_data:?}"
        );
    }
    // The load blocker case: the frame's error page fails at once, before its load event, while
    // the parent's own load still waits for the frame's first navigation. Recovery stops, so no
    // crash load takes over the parent's iframe load blocker, and the engine must release it.
    // The failure follows the error page's activation as fast as the host can place it. If the
    // error page finished loading first, the parent's load completes anyway and the case still
    // passes, so it cannot fail for losing the race. It proves the release only when the failure
    // came first, which the control `error-page-failure-keeps-load-blocker` measures.
    if path == FramePath::Initial
        && EARLY_ERROR_PAGE_FAILURE.load(std::sync::atomic::Ordering::SeqCst)
    {
        ensure!(
            failure == ParseFailure::ScriptThread,
            "Only the script-thread probe fails the error page early"
        );
        let notices_before = delegate.frame_failures.borrow().len();
        ensure!(
            view.crash_frame_script_thread_for_document_scope_probe() == Some(true),
            "Probe did not reach the error page in a separate event loop"
        );
        let barrier = deadline.min(Instant::now() + Duration::from_secs(10));
        drive_until(servo, barrier, || {
            delegate.frame_failures.borrow().len() > notices_before
        })
        .map_err(|error| {
            anyhow::anyhow!(
                "The failure of the error page before its load event was not reported: {error}"
            )
        })?;
        let barrier = deadline.min(Instant::now() + Duration::from_secs(15));
        drive_until(servo, barrier, || {
            readiness(&delegate, parent).contains(&"load-complete")
        })
        .map_err(|error| {
            anyhow::anyhow!(
                "The parent's load did not complete after the frame's error page failed before its load event: {error}; readiness={:?}",
                readiness(&delegate, parent)
            )
        })?;
        settle(servo, deadline, 2000)?;
        let expected = frame_at(
            parent,
            true,
            &[(failed_frame.browsing_context_id, crashed_frame.0)],
        );
        {
            let notices = delegate.frame_failures.borrow();
            ensure!(
                notices.len() == notices_before + 1
                    && notices[notices_before].document == Some(parent)
                    && notices[notices_before].frames.as_slice() == std::slice::from_ref(&expected)
                    && failure.reported(&notices[notices_before].reason),
                "Unexpected notice for the early failure of the error page: {notices:?}; expected {expected:?}"
            );
        }
        let stopped = frame_state(&view)?;
        ensure!(
            stopped.0 == crashed_frame.0 && !stopped.1 && !stopped.3,
            "The failed error page was replaced by a new crash page, or the frame has another state: {stopped:?}, error page {crashed_frame:?}"
        );
        ensure!(
            readiness(&delegate, parent) == path.readiness_after()
                && delegate.active.get() == Some(parent)
                && delegate.generation.get() == ticket.generation
                && !delegate.crashed.get()
                && delegate.crash_reasons.borrow().is_empty()
                && view.pending_evaluations_for_document_scope_probe() == 0,
            "The early failure of the error page changed the parent: readiness={:?}, crashes={:?}",
            readiness(&delegate, parent),
            delegate.crash_reasons.borrow()
        );
        text(
            scoped(servo, &view, deadline, parent, "document.readyState")?,
            parent,
            "complete",
        )?;
        // The late response of the withheld first navigation reaches no live document.
        release_held_document(&delegate, "/held-initial-frame")?;
        settle(servo, deadline, 300)?;
        ensure!(
            frame_state(&view)? == stopped && delegate.crash_reasons.borrow().is_empty(),
            "The late response changed the frame: {:?}",
            frame_state(&view).ok()
        );
        return Ok("the frame's first navigation failed and its error page failed before the load event: one more notice, no crash load, the frame stayed the closed error page, the parent's load completed (the load blocker was released), document, scope and readiness unchanged, the late response ignored".to_owned());
    }
    // The sibling keeps its document and its pending navigation, which still shares the parent's
    // process in multiprocess mode, or stays in its third process. Only the failed frame changed.
    let mut crash_loop = None;
    if let Some(sibling) = &sibling {
        let frames = child_frames(&view);
        ensure!(
            frames.len() == 2 && frames.contains(sibling),
            "The crash page recovery changed the sibling frame: sibling={sibling:?}, frames={frames:?}"
        );
        match (processes, third_process) {
            (Some(_), Some(third_process)) => ensure!(
                view.pending_frame_content_process_id_for_document_scope_probe() == third_process,
                "The sibling's pending navigation left its third process"
            ),
            (Some((parent_process, _)), None) => ensure!(
                view.pending_frame_content_process_id_for_document_scope_probe() == parent_process,
                "The sibling's pending navigation left the parent's process"
            ),
            (None, _) => {}
        }
        // The failed frame's crash page runs in a new event loop, apart from the sibling's.
        if path == FramePath::SiblingThirdLoop {
            crash_loop = frames
                .iter()
                .find(|frame| frame.pipeline == crashed_frame.0)
                .and_then(|frame| frame.event_loop.clone());
            ensure!(
                crash_loop.is_some()
                    && crash_loop != failed_loop
                    && crash_loop != sibling.event_loop,
                "The failed frame's crash page did not run in a new event loop: {frames:?}"
            );
        }
    }
    // The error page runs in a new event loop.
    if let Some(source) = &javascript_source {
        let frames = outer_frames(&view);
        ensure!(
            frames.len() == 1
                && frames[0].pipeline == crashed_frame.0
                && frames[0].event_loop.is_some()
                && frames[0].event_loop != source.event_loop,
            "The frame's error page did not run in a new event loop: source={source:?}, frames={frames:?}"
        );
    }
    // The result's own frame closed with the result's event loop. Only the error page is left.
    if let Some(inner) = result_frame {
        let frames = child_frames(&view);
        ensure!(
            frames.len() == 1 && frames.iter().all(|frame| frame.context != inner),
            "The result's frame outlived the failure: {frames:?}"
        );
    }
    // The parent's load event no longer waits for the frame's first navigation.
    drive_until(servo, deadline, || {
        readiness(&delegate, parent).contains(&"load-complete")
    })
    .map_err(|error| {
        anyhow::anyhow!(
            "The parent's load did not complete after the frame's crash page: {error}; readiness={:?}",
            readiness(&delegate, parent)
        )
    })?;
    // A recovery that leaves a frame's history entry waits here until the deadline, so the wait
    // names itself.
    wait_text(servo, &view, deadline, parent, view_script, &path.after()).with_context(|| {
        format!(
            "The parent's view of the frame after the failure did not reach {}",
            path.after()
        )
    })?;
    ensure!(
        readiness(&delegate, parent) == path.readiness_after()
            && delegate.active.get() == Some(parent)
            && delegate.generation.get() == ticket.generation
            && !delegate.crashed.get()
            && view.pending_evaluations_for_document_scope_probe() == 0,
        "The parent did not keep its document: readiness={:?}, active={:?}, crashes={:?}",
        readiness(&delegate, parent),
        delegate.active.get(),
        delegate.crash_reasons.borrow()
    );
    ensure!(
        delegate.deliver(ticket, reply),
        "The parent's retained reply lost its scope"
    );
    if let Some((parent_process, failed_process)) = processes {
        let crash_process = view.frame_content_process_id_for_document_scope_probe();
        ensure!(
            crash_process != parent_process
                && crash_process != failed_process
                && crash_process != std::process::id()
                && third_process.is_none_or(|third_process| crash_process != third_process),
            "The frame's crash page did not run in a new content process"
        );
    }
    // The sibling's pending navigation has not yet added a history entry, and the crash page
    // replaced the failed frame's entry.
    if path == FramePath::SiblingThirdLoop {
        text(
            scoped(servo, &view, deadline, parent, "String(history.length)")?,
            parent,
            "1",
        )?;
    }
    // A late navigation response must not reach any live document.
    let errors_before_release = engine_errors.0.borrow().len();
    match path {
        FramePath::Initial => release_held_document(&delegate, "/held-initial-frame")?,
        FramePath::HealthyPending => release_held_document(&delegate, "/held-healthy-navigation")?,
        FramePath::ParentLoopPending => release_held_document(&delegate, PARENT_LOOP_PENDING)?,
        // The sibling's response is not late. Its navigation completes in the same pipeline.
        FramePath::SiblingPending => release_sibling_navigation(&delegate, SIBLING_PENDING)?,
        FramePath::SiblingThirdLoop => {
            release_sibling_navigation(&delegate, SIBLING_THIRD_LOOP_PENDING)?
        }
        FramePath::ChildNavigation | FramePath::ChildSameSite => {
            release_held_document(&delegate, path.child_navigation().unwrap().1)?
        }
        FramePath::History
        | FramePath::SandboxedHistory
        | FramePath::JavaScriptUrlParent
        | FramePath::BlankParent
        | FramePath::Loaded
        | FramePath::ErrorPage
        | FramePath::JavaScriptUrl
        | FramePath::JavaScriptUrlEntry
        | FramePath::JavaScriptUrlFirst
        | FramePath::JavaScriptUrlNested
        | FramePath::JavaScriptUrlNestedCross
        | FramePath::JavaScriptUrlNestedThird => ensure!(
            delegate.held.borrow().is_empty(),
            "Unexpected withheld request"
        ),
    }
    if path.sibling() {
        // The sibling's new document runs and reports itself to the parent.
        wait_text(
            servo,
            &view,
            deadline,
            parent,
            view_script,
            &path.after_release(),
        )?;
    }
    settle(servo, deadline, 300)?;
    ensure!(
        identity(servo, &view, deadline)? == parent
            && frame_state(&view)? == crashed_frame
            && readiness(&delegate, parent) == path.readiness_after()
            && delegate.crash_reasons.borrow().is_empty()
            && !parent_loop_delegate.crashed.get(),
        "The late navigation response changed the parent or the frame's crash page: frame={:?}",
        frame_state(&view).ok()
    );
    text(
        scoped(servo, &view, deadline, parent, view_script)?,
        parent,
        &path.after_release(),
    )?;
    if let Some(sibling) = &sibling {
        // The sibling's navigation completed in a new pipeline. The failed frame did not change.
        let frames = child_frames(&view);
        let completed = frames.iter().find(|frame| frame.context == sibling.context);
        ensure!(
            frames.len() == 2
                && completed.is_some_and(|frame| frame.pipeline != sibling.pipeline
                    && frame.live
                    && frame.crash.is_none()
                    && !frame.pending)
                && frames.iter().any(|frame| {
                    frame.context != sibling.context
                        && frame.pipeline == crashed_frame.0
                        && frame.crash == crashed_frame.2
                        && !frame.pending
                }),
            "The sibling's navigation did not complete beside the crash page: {frames:?}"
        );
        // The sibling's new document runs in the third event loop, apart from the parent's, the
        // failed one, and the crash page's. Its navigation added a history entry.
        if path == FramePath::SiblingThirdLoop {
            let completed = completed.unwrap();
            ensure!(
                completed.event_loop.is_some()
                    && completed.event_loop != sibling.event_loop
                    && completed.event_loop != failed_loop
                    && completed.event_loop != crash_loop,
                "The sibling's navigation did not complete in a third event loop: {frames:?}"
            );
            text(
                scoped(servo, &view, deadline, parent, "String(history.length)")?,
                parent,
                "2",
            )?;
        }
    }
    // The error page did not render the result again, and the crash fetch skipped interception:
    // the host saw no new request from the frame's site. The result's script did not run again,
    // as the parent's view above shows.
    if path.javascript_url() {
        ensure!(
            requests_match(
                path,
                &delegate.frame_requests.borrow(),
                &path.frame_requests()
            ),
            "The error page requested from the frame's site: {:?}",
            delegate.frame_requests.borrow()
        );
        // The error page's load data names the frame's own URL. It holds neither the result
        // nor the `Content-Type` header that the evaluation stored for it.
        let load_data = frame_load_data(&view)?;
        ensure!(
            load_data.0 == crashed_frame.0
                && load_data.1
                    == if path.javascript_url_history() {
                        path.last_url()
                    } else {
                        path.frame_src()
                    }
                && load_data.2.is_none()
                && load_data.3.is_none(),
            "The frame's error page kept the javascript: URL result or its header: {load_data:?}"
        );
    }
    if path == FramePath::ChildSameSite {
        let load_data = frame_load_data(&view)?;
        ensure!(
            load_data == same_site_error,
            "The late navigation response changed the error page's load data: {load_data:?}"
        );
    }
    let late_errors = engine_errors.0.borrow()[errors_before_release..].to_vec();
    ensure!(
        late_errors.is_empty(),
        "The late navigation response raised engine errors: {late_errors:?}"
    );
    // Only the parent receives a frame notice, and only once.
    frame_notice(
        &delegate.frame_failures.borrow(),
        parent,
        &failed_frame,
        failure,
    )?;
    no_frame_notice("parent-loop popup", &parent_loop_delegate)?;
    let detail = match path {
        FramePath::Initial => {
            // Reload replaces the parent. Its frame's first navigation waits again.
            view.reload();
            drive_until(servo, deadline, || {
                delegate.active.get().is_some_and(|id| id != parent)
            })?;
            wait_marker(servo, &view, deadline, parent_path)?;
            let reloaded = identity(servo, &view, deadline)?;
            ensure!(reloaded != parent, "Reload kept the parent scope");
            stale(scoped(servo, &view, deadline, parent, "'obsolete'")?)?;
            drive_until(servo, deadline, || {
                held_count(&delegate, "/held-initial-frame") == 1
            })?;
            text(
                scoped(servo, &view, deadline, reloaded, view_script)?,
                reloaded,
                &path.before(),
            )?;
            load(servo, &view, deadline, "/after-frame-initial-failure")?;
            ensure!(
                cancel_held(&delegate) == 1,
                "Expected one withheld navigation"
            );
            "frame's first navigation pending alone in a new event loop, parent's load event waited, crash page replaced the initial about:blank, frame load event fired once, parent's load completed, late response ignored, reload waits again, new URL recovers"
        }
        FramePath::HealthyPending | FramePath::ParentLoopPending => {
            view.reload();
            drive_until(servo, deadline, || {
                delegate.active.get().is_some_and(|id| id != parent)
            })?;
            wait_marker(servo, &view, deadline, parent_path)?;
            let reloaded = identity(servo, &view, deadline)?;
            ensure!(reloaded != parent, "Reload kept the parent scope");
            stale(scoped(servo, &view, deadline, parent, "'obsolete'")?)?;
            wait_text(
                servo,
                &view,
                deadline,
                reloaded,
                view_script,
                &format!("{FRAME_ACTIVE_CHILD}|1|1|SecurityError"),
            )?;
            load(
                servo,
                &view,
                deadline,
                "/after-frame-healthy-pending-failure",
            )?;
            if path == FramePath::HealthyPending {
                "loaded child failed with a healthy pending navigation in a third event loop, pending navigation closed, crash page replaced the child, frame load event fired, late response ignored, reload and new URL recover"
            } else {
                "loaded child failed with a healthy pending navigation in the top-level document's event loop, the parent kept its document, scope, and retained reply, one notice, pending navigation closed, crash page replaced the child, frame load event fired, late response held until recovery and ignored, reload and new URL recover"
            }
        }
        FramePath::SiblingPending | FramePath::SiblingThirdLoop => {
            view.reload();
            drive_until(servo, deadline, || {
                delegate.active.get().is_some_and(|id| id != parent)
            })?;
            wait_marker(servo, &view, deadline, parent_path)?;
            let reloaded = identity(servo, &view, deadline)?;
            ensure!(reloaded != parent, "Reload kept the parent scope");
            stale(scoped(servo, &view, deadline, parent, "'obsolete'")?)?;
            // Both frames load again, without the crash page or the sibling's navigation.
            wait_text(
                servo,
                &view,
                deadline,
                reloaded,
                view_script,
                &path.before(),
            )?;
            drive_until(servo, deadline, || {
                let frames = child_frames(&view);
                frames.len() == 2
                    && frames
                        .iter()
                        .all(|frame| frame.live && frame.crash.is_none() && !frame.pending)
            })
            .map_err(|error| {
                anyhow::anyhow!(
                    "Reload kept a crash page or a pending navigation: {error}; frames={:?}",
                    child_frames(&view)
                )
            })?;
            if path == FramePath::SiblingThirdLoop {
                load(
                    servo,
                    &view,
                    deadline,
                    "/after-frame-sibling-third-loop-failure",
                )?;
                if processes.is_some() {
                    "loaded frame failed while its sibling's navigation to a third site waited in a third event loop, the parent kept its document, scope, and retained reply, one notice named only the failed frame, the sibling kept its document and pending navigation, which stayed in its third process, crash page in a new event loop replaced the failed frame, the released response completed the sibling's navigation in the third event loop and its document reported itself, the crash page stayed, reload and new URL recover"
                } else {
                    "loaded frame failed while its sibling's navigation to a third site waited in a third event loop, the parent kept its document, scope, and retained reply, one notice named only the failed frame, the sibling kept its document and pending navigation, crash page in a new event loop replaced the failed frame, the released response completed the sibling's navigation in the third event loop and its document reported itself, the crash page stayed, reload and new URL recover"
                }
            } else {
                load(
                    servo,
                    &view,
                    deadline,
                    "/after-frame-sibling-pending-failure",
                )?;
                if processes.is_some() {
                    "loaded frame failed while its sibling's same-site navigation waited in the top-level document's event loop, the parent kept its document, scope, and retained reply, one notice named only the failed frame, the sibling kept its document and pending navigation, which stayed in the parent's process, crash page replaced the failed frame, the released response completed the sibling's navigation and its document reported itself, the crash page stayed, reload and new URL recover"
                } else {
                    "loaded frame failed while its sibling's same-site navigation waited in the top-level document's event loop, the parent kept its document, scope, and retained reply, one notice named only the failed frame, the sibling kept its document and pending navigation, crash page replaced the failed frame, the released response completed the sibling's navigation and its document reported itself, the crash page stayed, reload and new URL recover"
                }
            }
        }
        FramePath::JavaScriptUrl => {
            // A frame's error page cannot be reloaded alone. Reload of the view replaces the
            // parent, and the frame loads its original source, not the `javascript:` URL result.
            view.reload();
            drive_until(servo, deadline, || {
                delegate.active.get().is_some_and(|id| id != parent)
            })?;
            wait_marker(servo, &view, deadline, parent_path)?;
            let reloaded = identity(servo, &view, deadline)?;
            ensure!(reloaded != parent, "Reload kept the parent scope");
            stale(scoped(servo, &view, deadline, parent, "'obsolete'")?)?;
            wait_text(
                servo,
                &view,
                deadline,
                reloaded,
                view_script,
                &format!("{JS_FRAME_CHILD}|1|1|SecurityError|undefined"),
            )?;
            drive_until(servo, deadline, || {
                readiness(&delegate, reloaded).contains(&"load-complete")
            })?;
            let frames = child_frames(&view);
            ensure!(
                frames.len() == 1
                    && frames[0].pipeline != crashed_frame.0
                    && frames[0].live
                    && frames[0].crash.is_none()
                    && !frames[0].pending,
                "Reload kept the frame's crash page or a pending navigation: {frames:?}"
            );
            // The reload requested the child's source once more, without a `Content-Type`
            // header, and never the result's image.
            ensure!(
                *delegate.frame_requests.borrow()
                    == [
                        (JS_FRAME_CHILD.to_owned(), false),
                        (JS_FRAME_IMAGE.to_owned(), false),
                        (JS_FRAME_CHILD.to_owned(), false),
                    ],
                "Unexpected frame site requests after reload: {:?}",
                delegate.frame_requests.borrow()
            );
            load(
                servo,
                &view,
                deadline,
                "/after-frame-javascript-url-failure",
            )?;
            if processes.is_some() {
                "loaded child navigated itself to a javascript: URL, the result replaced the child's document in a new pipeline in the child's event loop and process and ran once, the result failed with that event loop, error page in a new event loop and process replaced the result without rendering it again or running its script and its load data held neither the result nor its Content-Type header, frame load event fired, history unchanged, reload of the view loaded the child's original source without the result, new URL recovers"
            } else {
                "loaded child navigated itself to a javascript: URL, the result replaced the child's document in a new pipeline in the child's event loop and ran once, the result failed with that event loop, error page in a new event loop replaced the result without rendering it again or running its script and its load data held neither the result nor its Content-Type header, frame load event fired, history unchanged, reload of the view loaded the child's original source without the result, new URL recovers"
            }
        }
        FramePath::JavaScriptUrlEntry
        | FramePath::JavaScriptUrlFirst
        | FramePath::JavaScriptUrlNested
        | FramePath::JavaScriptUrlNestedCross
        | FramePath::JavaScriptUrlNestedThird => {
            let nested = path.nested();
            let entry = nested || path == FramePath::JavaScriptUrlEntry;
            let crash = crashed_frame.0;
            // Back within the frame rebuilds the entry before the error page. In the entry
            // layout that is the first document, because recovery removed the result's entry.
            // In the first layout it is the result's own entry, rebuilt from reload data that
            // dropped the result, so it fetches the frame's source again.
            let traversal = view.go_back(1);
            drive_until(servo, deadline, || {
                delegate.traversals.borrow().contains(&traversal)
            })?;
            let rebuilt = path.first_document();
            let back_view = if entry {
                format!("{rebuilt}|5|2|SecurityError|1")
            } else {
                format!("{rebuilt}|4|2|SecurityError|1")
            };
            wait_text(servo, &view, deadline, parent, view_script, &back_view).with_context(
                || format!("Back within the frame did not reach the rebuilt entry {back_view}"),
            )?;
            let back = frame_state(&view)?;
            ensure!(
                back.0 != crash && back.1 && back.2.is_none() && !back.3,
                "Back did not rebuild a frame document: {back:?}"
            );
            let mut requests = path.frame_requests();
            requests.push((rebuilt.to_owned(), false));
            ensure!(
                requests_match(path, &delegate.frame_requests.borrow(), &requests),
                "Back rendered the result again or fetched an unexpected document: {:?}",
                delegate.frame_requests.borrow()
            );
            // The rebuilt document is not a result, and its load data has none.
            let rebuilt_data = frame_load_data(&view)?;
            ensure!(
                rebuilt_data.0 == back.0 && rebuilt_data.2.is_none() && rebuilt_data.3.is_none(),
                "The rebuilt entry kept the javascript: URL result: {rebuilt_data:?}"
            );
            if let Some((_, failed_process)) = processes {
                ensure!(
                    view.frame_content_process_id_for_document_scope_probe() != failed_process,
                    "The rebuilt document ran in the failed process"
                );
            }
            // Forward within the frame restores the same error page.
            let traversal = view.go_forward(1);
            drive_until(servo, deadline, || {
                delegate.traversals.borrow().contains(&traversal)
            })?;
            let mut forward = None;
            drive_until(servo, deadline, || {
                forward = frame_state(&view).ok().filter(|state| state.0 != back.0);
                forward.is_some()
            })?;
            ensure!(
                forward.as_ref() == Some(&crashed_frame),
                "Forward did not restore the frame's crash page: {forward:?}"
            );
            text(
                scoped(servo, &view, deadline, parent, view_script)?,
                parent,
                &back_view,
            )?;
            ensure!(
                requests_match(path, &delegate.frame_requests.borrow(), &requests)
                    && delegate.active.get() == Some(parent)
                    && delegate.generation.get() == ticket.generation
                    && !delegate.crashed.get(),
                "Frame traversal rendered the result again or changed the parent's scope"
            );
            // No traversal named a closed pipeline: no engine error, no second notice, and no
            // frame of the result came back with the rebuilt document.
            if nested {
                let late_errors = engine_errors.0.borrow()[errors_before_release..].to_vec();
                ensure!(
                    late_errors.is_empty(),
                    "A traversal raised engine errors: {late_errors:?}"
                );
                frame_notice(
                    &delegate.frame_failures.borrow(),
                    parent,
                    &failed_frame,
                    failure,
                )?;
                let frames = child_frames(&view);
                ensure!(
                    frames.len() == 1
                        && frames
                            .iter()
                            .all(|frame| Some(frame.context) != result_frame),
                    "A traversal restored the result's frame: {frames:?}"
                );
                // The other-site page was requested once, before the failure, and never after.
                if path == FramePath::JavaScriptUrlNestedCross {
                    ensure!(
                        delegate.cross_requests.borrow().as_slice() == [JS_CROSS_SECOND],
                        "The other-site page was requested again: {:?}",
                        delegate.cross_requests.borrow()
                    );
                }
                // The third-site page was requested once, before the failure, and never after.
                if path == FramePath::JavaScriptUrlNestedThird {
                    ensure!(
                        delegate.third_requests.borrow().as_slice() == [JS_THIRD_SECOND]
                            && delegate.cross_requests.borrow().is_empty(),
                        "The third-site page was requested again, or the primary origin was asked for a /js-cross- page: {:?} {:?}",
                        delegate.third_requests.borrow(),
                        delegate.cross_requests.borrow()
                    );
                }
            }
            load(
                servo,
                &view,
                deadline,
                "/after-frame-javascript-url-history-failure",
            )?;
            if path == FramePath::JavaScriptUrlNestedThird {
                "the result replaced the frame's second history entry and held a frame of its own that navigated to a path of a third site, neither the child's nor the primary origin's, in an event loop other than the child's, and added a history entry, the host navigated the child on, the result failed as an inactive entry with the child's event loop, the error page replaced the last entry without a request from the frame's site, recovery removed the result's entry and the result frame's entry so the history is two entries shorter, the result frame's third-site pipeline closed with the result, back rebuilt the first document and not the result or its frame, forward restored the error page, no result image request, message, frame page request, or third-site request followed, no traversal named a closed pipeline, new URL recovers"
            } else if path == FramePath::JavaScriptUrlNestedCross {
                "the result replaced the frame's second history entry and held a frame of its own that navigated to a path of the primary origin, which is cross-site from the child, and added a history entry, the host navigated the child on, the result failed as an inactive entry with the child's event loop, the error page replaced the last entry without a request from the frame's site, recovery removed the result's entry and the result frame's entry so the history is two entries shorter, the result frame's other-site pipeline closed with the result, back rebuilt the first document and not the result or its frame, forward restored the error page, no result image request, message, frame page request, or other-site request followed, no traversal named a closed pipeline, new URL recovers"
            } else if nested {
                "the result replaced the frame's second history entry and held a frame of its own in the child's event loop, that frame navigated to a second page and added a history entry, the host navigated the child on, the result failed as an inactive entry with the child's event loop, the error page replaced the last entry without a request from the frame's site, recovery removed the result's entry and the result frame's entry so the history is two entries shorter, back rebuilt the first document and not the result or its frame, forward restored the error page, no result image request, message, or frame page request followed, no traversal named a closed pipeline, new URL recovers"
            } else if entry {
                "the result replaced the frame's second history entry and a history diff entered it, the host navigated the frame on, the result failed as an inactive entry with the frame's event loop, the error page replaced the last entry without a request from the frame's site, recovery removed the result's entry so the history is one entry shorter, back rebuilt the first document and not the result, forward restored the error page, no result image request or message followed, new URL recovers"
            } else {
                "the result replaced the frame's first history entry and no diff entered it, the host navigated the frame on, the result failed as an inactive entry with the frame's event loop, the error page replaced the last entry without a request from the frame's site, recovery kept the entry and dropped the result from its reload data, back rebuilt the entry from the frame's own source and not the result, forward restored the error page, no result image request or message followed, new URL recovers"
            }
        }
        FramePath::ChildNavigation | FramePath::ChildSameSite => {
            view.reload();
            drive_until(servo, deadline, || {
                delegate.active.get().is_some_and(|id| id != parent)
            })?;
            wait_marker(servo, &view, deadline, parent_path)?;
            let reloaded = identity(servo, &view, deadline)?;
            ensure!(reloaded != parent, "Reload kept the parent scope");
            stale(scoped(servo, &view, deadline, parent, "'obsolete'")?)?;
            // The original child loads again, without its earlier navigation.
            wait_text(
                servo,
                &view,
                deadline,
                reloaded,
                view_script,
                &path.before(),
            )?;
            ensure!(
                frame_state(&view)?.2.is_none() && !frame_state(&view)?.3,
                "Reload kept the frame's crash page or its navigation"
            );
            load(
                servo,
                &view,
                deadline,
                "/after-frame-child-navigation-failure",
            )?;
            if path == FramePath::ChildNavigation {
                "loaded child failed while its own navigation to a third site waited in a third event loop, pending navigation closed, history unchanged, crash page replaced the child, frame load event fired, late response ignored, reload and new URL recover"
            } else {
                "loaded child failed while its own same-site navigation waited in the failed event loop, the notice named the current pipeline in the path and the pending pipeline beside it, pending navigation closed with it, history unchanged, crash page replaced the child, frame load event fired, late response ignored, reload and new URL recover"
            }
        }
        FramePath::ErrorPage => {
            // The error page is the frame's current document and the parent has seen its load
            // event. Its event loop fails. Recovery stops, as the top-level path's "crash page
            // crashed" rule stops it: the notice, no crash load, and the frame's history entry
            // marked for reload.
            let first_frames = child_frames(&view);
            ensure!(
                first_frames.len() == 1,
                "Unexpected frames: {first_frames:?}"
            );
            let error_loop = first_frames[0].event_loop.clone();
            let error_process = processes.map(|(parent_process, _)| {
                let process = view.frame_content_process_id_for_document_scope_probe();
                (parent_process, process)
            });
            if let Some((parent_process, process)) = error_process {
                ensure!(
                    process != parent_process && process != std::process::id(),
                    "The error page shares the parent's or the host's process"
                );
            }
            let notices_before = delegate.frame_failures.borrow().len();
            match failure {
                ParseFailure::ScriptThread => ensure!(
                    view.crash_frame_script_thread_for_document_scope_probe() == Some(true),
                    "Probe did not reach the error page in a separate event loop"
                ),
                ParseFailure::ProcessExit => {
                    view.with_terminating_frame_content_process_for_document_scope_probe(|| ())
                }
                ParseFailure::ProcessKill => {
                    view.with_killed_frame_content_process_for_document_scope_probe(|| ())
                }
                _ => unreachable!("Only a probe fails the error page"),
            }
            // The failure is reported once, with the error page's own pipeline.
            let barrier = deadline.min(Instant::now() + Duration::from_secs(10));
            drive_until(servo, barrier, || {
                delegate.frame_failures.borrow().len() > notices_before
            })
            .map_err(|error| {
                anyhow::anyhow!(
                    "The failure of error page 1 was not reported: {error}; frame={:?}, notices={:?}",
                    frame_state(&view).ok(),
                    delegate.frame_failures.borrow()
                )
            })?;
            // A crash load, if recovery went on, needs a new process and a page load.
            settle(servo, deadline, 2000)?;
            let expected = frame_at(
                parent,
                true,
                &[(failed_frame.browsing_context_id, crashed_frame.0)],
            );
            {
                let notices = delegate.frame_failures.borrow();
                ensure!(
                    notices.len() == notices_before + 1
                        && notices[notices_before].document == Some(parent)
                        && notices[notices_before].frames.as_slice()
                            == std::slice::from_ref(&expected)
                        && expected.path.is_complete()
                        && failure.reported(&notices[notices_before].reason),
                    "Unexpected notice for the failure of error page 1: {notices:?}; expected {expected:?}"
                );
            }
            // No crash load: the frame still shows the closed error page, with no new pipeline.
            let stopped = frame_state(&view)?;
            ensure!(
                stopped.0 == crashed_frame.0 && !stopped.1 && !stopped.3,
                "The failed error page was replaced by a new crash page, or the frame has another state: {stopped:?}, error page 1 {:?}",
                crashed_frame
            );
            let frames = child_frames(&view);
            ensure!(
                frames.len() == 1 && frames[0].pipeline == crashed_frame.0 && !frames[0].live,
                "Unexpected frames after the failure of error page 1: {frames:?}"
            );
            // The parent keeps its document, scope, and finished load. It saw no other load
            // event, and its frame is still one history entry.
            wait_text(servo, &view, deadline, parent, view_script, &path.after()).with_context(
                || {
                    format!(
                        "The parent's view changed after the failure of error page 1, expected {}",
                        path.after()
                    )
                },
            )?;
            ensure!(
                delegate.active.get() == Some(parent)
                    && delegate.generation.get() == ticket.generation
                    && !delegate.crashed.get()
                    && delegate.crash_reasons.borrow().is_empty()
                    && readiness(&delegate, parent) == path.readiness_after()
                    && view.pending_evaluations_for_document_scope_probe() == 0,
                "The failure of error page 1 changed the parent: active={:?}, crashes={:?}, readiness={:?}",
                delegate.active.get(),
                delegate.crash_reasons.borrow(),
                readiness(&delegate, parent)
            );
            text(
                scoped(servo, &view, deadline, parent, "document.readyState")?,
                parent,
                "complete",
            )
            .context("The parent's load did not stay complete after the failure of error page 1")?;
            text(
                scoped(servo, &view, deadline, parent, "'still-scoped'")?,
                parent,
                "still-scoped",
            )?;
            // The parent navigates the frame, so the closed error page becomes an inactive entry.
            let errors_before_traversal = engine_errors.0.borrow().len();
            text(
                scoped(
                    servo,
                    &view,
                    deadline,
                    parent,
                    &format!(
                        "document.querySelector('iframe').src = {:?}; 'navigating'",
                        path.frame_src()
                    ),
                )?,
                parent,
                "navigating",
            )?;
            let mut navigated = None;
            drive_until(servo, deadline, || {
                navigated = frame_state(&view)
                    .ok()
                    .filter(|state| state.0 != crashed_frame.0 && state.1 && state.2.is_none() && !state.3);
                navigated.is_some()
            })
            .map_err(|error| {
                anyhow::anyhow!(
                    "The parent's navigation of the frame did not load a new page: {error}; frame={:?}",
                    frame_state(&view).ok()
                )
            })?;
            let navigated = navigated.unwrap();
            wait_text(
                servo,
                &view,
                deadline,
                parent,
                view_script,
                &format!("{FRAME_SEND_CHILD}|3|2|SecurityError"),
            )?;
            // Back over the closed entry rebuilds an error page from the entry's load data, in a
            // new pipeline and a new event loop. It does not activate the closed pipeline.
            let traversal = view.go_back(1);
            drive_until(servo, deadline, || {
                delegate.traversals.borrow().contains(&traversal)
            })?;
            let mut rebuilt = None;
            let barrier = deadline.min(Instant::now() + Duration::from_secs(10));
            drive_until(servo, barrier, || {
                rebuilt = frame_state(&view)
                    .ok()
                    .filter(|state| state.0 != navigated.0);
                rebuilt.is_some()
            })?;
            let rebuilt = rebuilt.unwrap();
            ensure!(
                rebuilt.0 != crashed_frame.0
                    && rebuilt.0 != before.0
                    && rebuilt.1
                    && !rebuilt.3
                    && rebuilt
                        .2
                        .as_deref()
                        .is_some_and(|crash| crash.starts_with(reason)),
                "Back over the closed entry did not rebuild an error page: {rebuilt:?}, closed error page {crashed_frame:?}"
            );
            let frames = child_frames(&view);
            ensure!(
                frames.len() == 1
                    && frames[0].pipeline == rebuilt.0
                    && frames[0].live
                    && frames[0].event_loop.is_some()
                    && frames[0].event_loop != error_loop,
                "The rebuilt error page is not live in a new event loop: {frames:?}, closed error page's loop {error_loop:?}"
            );
            if let (Some((_, process)), true) = (
                error_process,
                matches!(
                    failure,
                    ParseFailure::ProcessExit | ParseFailure::ProcessKill
                ),
            ) {
                ensure!(
                    view.frame_content_process_id_for_document_scope_probe() != process,
                    "The rebuilt error page ran in the failed process"
                );
            }
            let load_data = frame_load_data(&view)?;
            ensure!(
                load_data == (rebuilt.0, path.frame_src(), None, None),
                "The rebuilt error page was not for the frame's own document: {load_data:?}"
            );
            // Forward restores the live page that the parent loaded.
            let traversal = view.go_forward(1);
            drive_until(servo, deadline, || {
                delegate.traversals.borrow().contains(&traversal)
            })?;
            let mut forward = None;
            drive_until(servo, barrier, || {
                forward = frame_state(&view).ok().filter(|state| state.0 != rebuilt.0);
                forward.is_some()
            })?;
            ensure!(
                forward.as_ref() == Some(&navigated),
                "Forward did not restore the page that the parent loaded: {forward:?}, expected {navigated:?}"
            );
            // No traversal named a closed pipeline, and nothing failed or recovered again.
            let late_errors = engine_errors.0.borrow()[errors_before_traversal..].to_vec();
            ensure!(
                late_errors.is_empty(),
                "A traversal raised engine errors: {late_errors:?}"
            );
            ensure!(
                delegate.frame_failures.borrow().len() == notices_before + 1
                    && delegate.active.get() == Some(parent)
                    && delegate.generation.get() == ticket.generation
                    && !delegate.crashed.get()
                    && delegate.crash_reasons.borrow().is_empty()
                    && view.pending_evaluations_for_document_scope_probe() == 0,
                "The traversals changed the notices or the parent: notices={:?}, crashes={:?}",
                delegate.frame_failures.borrow(),
                delegate.crash_reasons.borrow()
            );
            text(
                scoped(servo, &view, deadline, parent, "'still-scoped'")?,
                parent,
                "still-scoped",
            )?;
            view.reload();
            drive_until(servo, deadline, || {
                delegate.active.get().is_some_and(|id| id != parent)
            })?;
            wait_marker(servo, &view, deadline, parent_path)?;
            let reloaded = identity(servo, &view, deadline)?;
            ensure!(reloaded != parent, "Reload kept the parent scope");
            wait_text(
                servo,
                &view,
                deadline,
                reloaded,
                view_script,
                &path.before(),
            )?;
            ensure!(
                frame_state(&view)?.2.is_none(),
                "Reload kept the frame's crash page"
            );
            load(servo, &view, deadline, "/after-frame-error-page-failure")?;
            "the frame's error page failed once: one notice with its own pipeline and no pending pipeline, no crash load, the frame's current pipeline stayed the closed error page, the parent kept its document, scope and finished load with no other load event, a navigation by the parent loaded a new page, back over the closed entry rebuilt an error page in a new pipeline and event loop, forward restored the loaded page, no engine error, reload and new URL recover"
        }
        FramePath::Loaded => {
            view.reload();
            drive_until(servo, deadline, || {
                delegate.active.get().is_some_and(|id| id != parent)
            })?;
            wait_marker(servo, &view, deadline, parent_path)?;
            let reloaded = identity(servo, &view, deadline)?;
            ensure!(reloaded != parent, "Reload kept the parent scope");
            stale(scoped(servo, &view, deadline, parent, "'obsolete'")?)?;
            // The child loads again, so no frame reuses the closed event loop.
            wait_text(
                servo,
                &view,
                deadline,
                reloaded,
                view_script,
                &path.before(),
            )?;
            ensure!(
                frame_state(&view)?.2.is_none(),
                "Reload kept the frame's crash page"
            );
            load(servo, &view, deadline, "/after-frame-send-failure")?;
            match failure {
                ParseFailure::DeadThreadSend => {
                    "send to the loaded child's unwound script thread failed in the constellation's send helper before the panic report, one notice, crash page replaced the child, frame load event fired, no second recovery, reload and new URL recover"
                }
                ParseFailure::DeadProcessSend => {
                    "send to the loaded child's killed content process failed in the constellation's send helper before the lifeline, one notice, crash page in a new process replaced the child, frame load event fired, no second recovery, reload and new URL recover"
                }
                _ => {
                    "send to the loaded child's event loop failed in the constellation's send helper, crash page replaced the child, frame load event fired, reload and new URL recover"
                }
            }
        }
        FramePath::History
        | FramePath::SandboxedHistory
        | FramePath::JavaScriptUrlParent
        | FramePath::BlankParent => {
            let (first_page, second_page) = path.history_pages();
            let sandboxed = path == FramePath::SandboxedHistory;
            let crash = crashed_frame.0;
            // Back within the frame rebuilds the first child in a new pipeline. A sandboxed
            // frame's first page is not in the failed event loop, so back reactivates the page
            // that is still alive, and it answers a ping with the origin `null`.
            let traversal = view.go_back(1);
            drive_until(servo, deadline, || {
                delegate.traversals.borrow().contains(&traversal)
            })?;
            if sandboxed {
                drive_until(servo, deadline, || {
                    frame_state(&view).is_ok_and(|state| state.0 != crash)
                })?;
                text(
                    scoped(
                        servo,
                        &view,
                        deadline,
                        parent,
                        "frames[0].postMessage('ping', '*'); 'posted'",
                    )?,
                    parent,
                    "posted",
                )?;
            }
            // The reactivated page reports only the answer to the ping, not its path again, so the
            // parent's last reported path stays the second page's in the sandboxed layout.
            let reported_path = if sandboxed { second_page } else { first_page };
            let back_view = format!(
                "{reported_path}|3|2|SecurityError{}",
                path.report_suffix(first_page, "null|1")
            );
            wait_text(servo, &view, deadline, parent, view_script, &back_view)?;
            let back = frame_state(&view)?;
            ensure!(
                back.0 != crash && back.1 && back.2.is_none() && !back.3,
                "Back did not leave the crash page: {back:?}"
            );
            if sandboxed {
                // The first page's own pipeline is current again, in its own event loop, and
                // no request followed. The rebuild path was not taken.
                ensure!(
                    Some(back.0) == first,
                    "Back did not reactivate the sandboxed frame's first page: back={back:?}, first={first:?}"
                );
                ensure!(
                    child_frames(&view).first().map(|frame| &frame.event_loop) == Some(&first_loop),
                    "The sandboxed frame's first page left its event loop: {:?}",
                    child_frames(&view)
                );
                ensure!(
                    *delegate.frame_requests.borrow()
                        == [
                            (first_page.to_owned(), false),
                            (second_page.to_owned(), false)
                        ],
                    "Back requested a sandboxed frame page again: {:?}",
                    delegate.frame_requests.borrow()
                );
            } else {
                ensure!(
                    Some(back.0) != first,
                    "Back did not rebuild the first child: {back:?}"
                );
            }
            if let Some((_, failed_process)) = processes {
                ensure!(
                    view.frame_content_process_id_for_document_scope_probe() != failed_process,
                    "The first child ran in the failed process"
                );
            }
            // Forward within the frame restores the same error page.
            let traversal = view.go_forward(1);
            drive_until(servo, deadline, || {
                delegate.traversals.borrow().contains(&traversal)
            })?;
            let mut forward = None;
            drive_until(servo, deadline, || {
                forward = frame_state(&view).ok().filter(|state| state.0 != back.0);
                forward.is_some()
            })?;
            ensure!(
                forward.as_ref() == Some(&crashed_frame),
                "Forward did not restore the frame's crash page: {forward:?}"
            );
            text(
                scoped(servo, &view, deadline, parent, view_script)?,
                parent,
                &back_view,
            )?;
            ensure!(
                delegate.active.get() == Some(parent)
                    && delegate.generation.get() == ticket.generation
                    && !delegate.crashed.get(),
                "Frame traversal changed the parent's scope"
            );
            // A top-level navigation and back restore the parent with its frame's crash page. The
            // `about:blank` parent's navigation goes to a third site, so no window is reused.
            if path == FramePath::BlankParent {
                view.load(url::Url::parse(&format!(
                    "{INNER_ORIGIN}{BLANK_PARENT_NEXT}"
                ))?);
                wait_marker(servo, &view, deadline, BLANK_PARENT_NEXT)?;
            } else {
                load(servo, &view, deadline, "/after-frame-history-failure")?;
            }
            let next = identity(servo, &view, deadline)?;
            let traversal = view.go_back(1);
            drive_until(servo, deadline, || {
                delegate.traversals.borrow().contains(&traversal)
            })?;
            if path == FramePath::BlankParent {
                // A parent rebuilt from its `about:blank` load data would have no marker, so the
                // wait reads the activation and the check below names the state.
                drive_until(servo, deadline, || {
                    delegate.active.get().is_some_and(|id| id != next)
                })?;
            } else {
                wait_marker(servo, &view, deadline, path.parent_marker())?;
            }
            let restored = identity(servo, &view, deadline)?;
            ensure!(
                restored != parent && restored != next,
                "Back to the parent kept an old scope"
            );
            stale(scoped(servo, &view, deadline, parent, "'obsolete'")?)?;
            ensure!(
                frame_state(&view)? == crashed_frame,
                "Back to the parent did not keep the frame's crash page: {:?}",
                frame_state(&view).ok()
            );
            text(
                scoped(servo, &view, deadline, restored, view_script)?,
                restored,
                &format!(
                    "{reported_path}|3|3|SecurityError{}",
                    path.report_suffix(first_page, "null|1")
                ),
            )?;
            // The result stayed what it was: it rendered once in the whole case, the rebuilt first
            // page was the only request after the failure, and recovery took no request for
            // the source page's markup or the result's.
            if path == FramePath::JavaScriptUrlParent {
                settle(servo, deadline, 300)?;
                ensure!(
                    delegate.console.borrow().as_slice() == [JS_PARENT_MESSAGE]
                        && delegate.parent_source_requests.get() == 1
                        && *delegate.frame_requests.borrow()
                            == [
                                (first_page.to_owned(), false),
                                (second_page.to_owned(), false),
                                (first_page.to_owned(), false)
                            ],
                    "Recovery rendered the result again or requested an unexpected page: console={:?}, source requests={}, requests={:?}",
                    delegate.console.borrow(),
                    delegate.parent_source_requests.get(),
                    delegate.frame_requests.borrow()
                );
                text(
                    scoped(
                        servo,
                        &view,
                        deadline,
                        restored,
                        "String(location.href) + '|' + document.querySelector('h1')?.textContent + '|' + history.length",
                    )?,
                    restored,
                    &format!("{ORIGIN}{JS_PARENT_SOURCE}|{JS_PARENT_TEXT}|3"),
                )?;
            }
            // The parent pipeline stayed alive: back reactivated the host-built document, not one
            // rebuilt from its `about:blank` load data. The opener's page was not loaded again,
            // and the rebuilt first page was the only request after the failure.
            if path == FramePath::BlankParent {
                text(
                    scoped(servo, &view, deadline, restored, BLANK_PARENT_STATE)?,
                    restored,
                    &format!("about:blank|{ORIGIN}|{BLANK_PARENT_MARKER}|{BLANK_PARENT_TEXT}|3"),
                )
                .context("Back to the about:blank parent did not restore its document")?;
                settle(servo, deadline, 300)?;
                let opener_requests = opener
                    .as_ref()
                    .map(|(_, opener_delegate, _)| opener_delegate.parent_source_requests.get());
                ensure!(
                    opener_requests == Some(1)
                        && *delegate.frame_requests.borrow()
                            == [
                                (first_page.to_owned(), false),
                                (second_page.to_owned(), false),
                                (first_page.to_owned(), false)
                            ],
                    "Recovery under the about:blank parent requested an unexpected page: opener requests={opener_requests:?}, requests={:?}",
                    delegate.frame_requests.borrow()
                );
                opener_kept("after the traversals")?;
            }
            if sandboxed {
                // Reload of the view rebuilds the frame from the parent's markup, so the iframe's
                // sandbox attribute applies again: the first page reports the origin `null`.
                view.reload();
                drive_until(servo, deadline, || {
                    delegate.active.get().is_some_and(|id| id != restored)
                })?;
                wait_marker(servo, &view, deadline, parent_path)?;
                let reloaded = identity(servo, &view, deadline)?;
                ensure!(
                    reloaded != restored && reloaded != parent,
                    "Reload kept an old parent scope"
                );
                stale(scoped(servo, &view, deadline, restored, "'obsolete'")?)?;
                wait_text(
                    servo,
                    &view,
                    deadline,
                    reloaded,
                    view_script,
                    &format!(
                        "{first_page}|1|2|SecurityError{}",
                        path.report_suffix(first_page, "null|0")
                    ),
                )?;
                ensure!(
                    frame_state(&view)?.2.is_none(),
                    "Reload kept the frame's crash page"
                );
                "the sandboxed frame's second page reported the origin null and ran its script in an event loop apart from the first page's, the second page's event loop failed, one notice, crash page replaced the second history entry, back reactivated the first page that was still alive in its own event loop (the rebuild path was not taken) with no new request and an answered ping that reported the origin null, forward restored the same crash page, top-level back restored the parent with the crash page, reload of the view rebuilt the frame from the parent's markup with the origin null and a running script"
            } else if path == FramePath::JavaScriptUrlParent {
                "the parent was a javascript: URL result that rendered once, the frame's crash page replaced the failed child's history entry, back rebuilt the first child in a new pipeline with one new request and no second console message, forward restored the same crash page, top-level back restored the parent result with the crash page and its heading, with no render of the result again"
            } else if path == FramePath::BlankParent {
                "the parent was a popup's initial about:blank that the host built, in its opener's event loop, the opener kept its scope with no crash and no notice, the frame's crash page replaced the failed child's history entry, back rebuilt the first child in a new pipeline with one new request, forward restored the same crash page, a third-site top-level load and back reactivated the host-built about:blank parent with the crash page, with no new request for the opener's page"
            } else {
                "crash page replaced the failed child's history entry, back rebuilt the first child in a new pipeline, forward restored the same crash page, top-level back restored the parent with the crash page"
            }
        }
    };
    text(
        scoped(
            servo,
            &parent_loop,
            deadline,
            parent_loop_document,
            "'parent-loop-survivor'",
        )?,
        parent_loop_document,
        "parent-loop-survivor",
    )?;
    if let Some((opener, _, opener_document)) = &opener {
        text(
            scoped(
                servo,
                opener,
                deadline,
                *opener_document,
                "'blank-parent-opener-survivor'",
            )?,
            *opener_document,
            "blank-parent-opener-survivor",
        )?;
    }
    let (survivor, survivor_document) = survivor;
    text(
        scoped(
            servo,
            survivor,
            deadline,
            survivor_document,
            "'frame-path-survivor'",
        )?,
        survivor_document,
        "frame-path-survivor",
    )?;
    ensure!(
        audit.calls.get() == 8,
        "Frame path recovery repeated callbacks"
    );
    // The notice's reason shows which path handled the failure.
    let notice = &delegate.frame_failures.borrow()[0].reason;
    Ok(format!(
        "{}, parent kept its document, scope, and retained reply, one frame notice ({notice:?}), 8 held parent callbacks completed, parent-loop popup kept scope, {detail}, survivor usable",
        failure.how()
    ))
}

// A sandboxed frame's closed history entry, rebuilt outside crash recovery. The frame's first page
// has an `unload` listener, so when the frame navigates to its second page the engine discards
// the first page (`DiscardDocument`): history keeps the entry with the page's load data and closes
// its pipeline. Back then rebuilds the page in a new pipeline, which must keep the sandboxing
// flags stored with its load: the origin `null`, and scripts run (`allow-scripts`).
fn frame_sandboxed_discarded_entry(
    servo: &Servo,
    context: Rc<dyn RenderingContext>,
    deadline: Instant,
    engine_errors: &BackendErrors,
    (survivor, survivor_document): (&WebView, DocumentIdentity),
) -> Result<String> {
    let delegate = Rc::new(Delegate::default());
    *delegate.frame_markup.borrow_mut() = Some((
        SANDBOX_DISCARD_PARENT.into(),
        format!(
            "{SANDBOX_DISCARD_LISTENER}<iframe sandbox='allow-scripts' {FRAME_LOADS} src='{FRAME_ORIGIN}{SANDBOX_DISCARD_FIRST}'></iframe>"
        ),
    ));
    let view = WebViewBuilder::new(servo, context)
        .url(url::Url::parse(&format!(
            "{ORIGIN}{SANDBOX_DISCARD_PARENT}"
        ))?)
        .delegate(delegate.clone())
        .build();
    drive_until(servo, deadline, || delegate.active.get().is_some())?;
    wait_marker(servo, &view, deadline, SANDBOX_DISCARD_PARENT)?;
    let parent = identity(servo, &view, deadline)?;
    let errors_before = engine_errors.0.borrow().len();
    // The first page ran its script with the origin `null`.
    wait_text(
        servo,
        &view,
        deadline,
        parent,
        SANDBOX_DISCARD_VIEW,
        &format!(
            "{SANDBOX_DISCARD_FIRST}|1|1|SecurityError|{SANDBOX_DISCARD_FIRST}|null|0|undefined"
        ),
    )?;
    drive_until(servo, deadline, || {
        readiness(&delegate, parent).contains(&"load-complete")
    })?;
    let first = frame_state(&view)?;
    ensure!(
        first.1 && first.2.is_none() && !first.3,
        "Unexpected sandboxed frame state at the first page: {first:?}"
    );
    let first_loop = child_frames(&view)
        .first()
        .and_then(|frame| frame.event_loop.clone());
    text(
        scoped(
            servo,
            &view,
            deadline,
            parent,
            &format!(
                "document.querySelector('iframe').src = '{FRAME_ORIGIN}{SANDBOX_SECOND}'; 'navigating'"
            ),
        )?,
        parent,
        "navigating",
    )?;
    // The second page ran its script with the origin `null`, and the first page's `unload`
    // listener posted once. The script thread sends `DiscardDocument` after that listener, on the
    // same channel to the constellation as the message.
    wait_text(
        servo,
        &view,
        deadline,
        parent,
        SANDBOX_DISCARD_VIEW,
        &format!("{SANDBOX_SECOND}|2|2|SecurityError|{SANDBOX_SECOND}|null|0|1"),
    )?;
    let second = frame_state(&view)?;
    ensure!(
        second.0 != first.0 && second.1 && second.2.is_none() && !second.3,
        "Unexpected sandboxed frame state at the second page: {second:?}"
    );
    let frames = child_frames(&view);
    ensure!(
        frames.len() == 1
            && first_loop.is_some()
            && frames[0].event_loop.is_some()
            && frames[0].event_loop != first_loop,
        "The sandboxed frame's pages did not run in separate event loops: first={first_loop:?}, frames={frames:?}"
    );
    let second_loop = frames[0].event_loop.clone();
    // Let the discard reach the constellation before the traversal.
    settle(servo, deadline, 100)?;
    // Back rebuilds the discarded first page in a new pipeline, with a new request.
    let traversal = view.go_back(1);
    drive_until(servo, deadline, || {
        delegate.traversals.borrow().contains(&traversal)
    })?;
    drive_until(servo, deadline, || {
        frame_state(&view).is_ok_and(|state| state.0 != second.0)
    })?;
    let back = frame_state(&view)?;
    ensure!(
        back.0 != first.0,
        "Back reactivated the sandboxed frame's first page, so the engine did not discard it: back={back:?}, first={first:?}"
    );
    ensure!(
        back.1 && back.2.is_none() && !back.3,
        "Unexpected sandboxed frame state after back: {back:?}"
    );
    // Wait for the rebuilt page's own reports, whatever origin they carry.
    wait_text(
        servo,
        &view,
        deadline,
        parent,
        "String(window.frameState) + '|' + String(window.frameOrigin).split('|')[0]",
        &format!("{SANDBOX_DISCARD_FIRST}|{SANDBOX_DISCARD_FIRST}"),
    )?;
    let reply = scoped(servo, &view, deadline, parent, "String(window.frameOrigin)")?
        .map_err(|error| anyhow::anyhow!("Scoped evaluation: {error:?}"))?;
    ensure!(reply.document == parent, "Result changed document identity");
    // The rebuilt page ran its script (it reported), and its origin must be `null`.
    let expected = format!("{SANDBOX_DISCARD_FIRST}|null|0");
    ensure!(
        reply.value == JSValue::String(expected.clone()),
        "The rebuilt sandboxed frame entry did not keep its sandboxing flags: expected {expected:?}, got {:?}",
        reply.value
    );
    wait_text(
        servo,
        &view,
        deadline,
        parent,
        SANDBOX_DISCARD_VIEW,
        &format!("{SANDBOX_DISCARD_FIRST}|2|2|SecurityError|{SANDBOX_DISCARD_FIRST}|null|0|1"),
    )?;
    ensure!(
        *delegate.frame_requests.borrow()
            == [
                (SANDBOX_DISCARD_FIRST.to_owned(), false),
                (SANDBOX_SECOND.to_owned(), false),
                (SANDBOX_DISCARD_FIRST.to_owned(), false),
            ],
        "Back did not request the discarded first page once again: {:?}",
        delegate.frame_requests.borrow()
    );
    let frames = child_frames(&view);
    ensure!(
        frames.len() == 1
            && frames[0].pipeline == back.0
            && frames[0].event_loop.is_some()
            && frames[0].event_loop != second_loop,
        "The rebuilt first page did not run in an event loop of its own: second={second_loop:?}, frames={frames:?}"
    );
    ensure!(
        delegate.active.get() == Some(parent) && !delegate.crashed.get(),
        "The frame's discard and traversal changed the parent's scope"
    );
    no_frame_notice("sandboxed discard parent", &delegate)?;
    let late_errors = engine_errors.0.borrow()[errors_before..].to_vec();
    ensure!(
        late_errors.is_empty(),
        "The sandboxed discard reported engine errors: {late_errors:?}"
    );
    text(
        scoped(
            servo,
            survivor,
            deadline,
            survivor_document,
            "'frame-path-survivor'",
        )?,
        survivor_document,
        "frame-path-survivor",
    )?;
    Ok("the sandboxed frame's first page ran its script with the origin null, its unload listener posted once when the frame navigated to the second page in an event loop of its own, the engine discarded the first page, back rebuilt it in a new pipeline with one new request, and the rebuilt page kept its stored sandboxing flags: it ran its script and reported the origin null, in an event loop apart from the second page's, with no notice, crash, or engine error".to_owned())
}

// A `javascript:` URL result in a frame's closed history entry, rebuilt outside crash recovery.
// The result's `unload` listener makes it unsalvageable, so when the host navigates the frame to
// its second page the engine discards the result (`DiscardDocument`): history keeps the entry
// with the result's load data and closes its pipeline. The owner decided on 2026-12-06 that
// discard drops the result, as crash recovery does. Back must then fetch the entry's own URL, the
// frame's first page, without the result and its `Content-Type` header, and not render the
// result again.
fn frame_javascript_url_discarded_entry(
    servo: &Servo,
    context: Rc<dyn RenderingContext>,
    deadline: Instant,
    engine_errors: &BackendErrors,
    (survivor, survivor_document): (&WebView, DocumentIdentity),
) -> Result<String> {
    // The listener and the request list match the result's markup.
    ensure!(
        JS_DISCARD_URL.contains(&format!("src={JS_DISCARD_IMAGE}>"))
            && JS_DISCARD_URL.contains(&format!("parent.postMessage(\"{JS_DISCARD_RESULT}\""))
            && JS_DISCARD_LISTENER.contains(&format!("'{JS_DISCARD_RESULT}'")),
        "The discarded result layout's constants disagree"
    );
    let delegate = Rc::new(Delegate::default());
    *delegate.frame_markup.borrow_mut() = Some((
        JS_DISCARD_PARENT.into(),
        format!(
            "{JS_DISCARD_LISTENER}<iframe {FRAME_LOADS} src='{FRAME_ORIGIN}{JS_DISCARD_FIRST}'></iframe>"
        ),
    ));
    let view = WebViewBuilder::new(servo, context)
        .url(url::Url::parse(&format!("{ORIGIN}{JS_DISCARD_PARENT}"))?)
        .delegate(delegate.clone())
        .build();
    drive_until(servo, deadline, || delegate.active.get().is_some())?;
    wait_marker(servo, &view, deadline, JS_DISCARD_PARENT)?;
    let parent = identity(servo, &view, deadline)?;
    let errors_before = engine_errors.0.borrow().len();
    wait_text(
        servo,
        &view,
        deadline,
        parent,
        JS_DISCARD_VIEW,
        &format!("{JS_DISCARD_FIRST}|1|1|SecurityError|undefined|undefined"),
    )?;
    drive_until(servo, deadline, || {
        readiness(&delegate, parent).contains(&"load-complete")
    })?;
    let first = frame_state(&view)?;
    ensure!(
        first.1 && first.2.is_none() && !first.3,
        "Unexpected frame state at the first page: {first:?}"
    );
    // The first page's own script navigates it. The host never evaluates in the frame.
    text(
        scoped(
            servo,
            &view,
            deadline,
            parent,
            "frames[0].postMessage('navigate', '*'); 'posted'",
        )?,
        parent,
        "posted",
    )?;
    // The result replaced the first entry, posted once, and fired a second load event.
    wait_text(
        servo,
        &view,
        deadline,
        parent,
        JS_DISCARD_VIEW,
        &format!("{JS_DISCARD_FIRST}|2|1|SecurityError|1|undefined"),
    )?;
    // The result rendered once: its image was requested once.
    drive_until(servo, deadline, || {
        delegate
            .frame_requests
            .borrow()
            .iter()
            .any(|(path, _)| path == JS_DISCARD_IMAGE)
    })?;
    let result = frame_state(&view)?;
    ensure!(
        result.0 != first.0 && result.1 && result.2.is_none() && !result.3,
        "The javascript: URL result did not replace the frame's page in a new pipeline: result={result:?}, first={first:?}"
    );
    // The probe sees a result when the load data holds one: the live result's load data has the
    // result and the `Content-Type` header that the evaluation stored.
    let live = frame_load_data(&view)?;
    ensure!(
        live.0 == result.0
            && live
                .2
                .as_deref()
                .is_some_and(|result| result.contains("JS discard result"))
            && live.3.is_some(),
        "The probe did not read the result's load data: {live:?}"
    );
    text(
        scoped(
            servo,
            &view,
            deadline,
            parent,
            &format!(
                "document.querySelector('iframe').src = '{FRAME_ORIGIN}{JS_DISCARD_SECOND}'; 'navigating'"
            ),
        )?,
        parent,
        "navigating",
    )?;
    // The second page reported itself, and the result's `unload` listener posted once. The script
    // thread sends `DiscardDocument` after that listener, on the same channel to the
    // constellation as the message.
    wait_text(
        servo,
        &view,
        deadline,
        parent,
        JS_DISCARD_VIEW,
        &format!("{JS_DISCARD_SECOND}|3|2|SecurityError|1|1"),
    )?;
    let second = frame_state(&view)?;
    ensure!(
        second.0 != result.0 && second.1 && second.2.is_none() && !second.3,
        "Unexpected frame state at the second page: {second:?}"
    );
    // Let the discard reach the constellation before the traversal.
    settle(servo, deadline, 100)?;
    let traversal = view.go_back(1);
    drive_until(servo, deadline, || {
        delegate.traversals.borrow().contains(&traversal)
    })?;
    drive_until(servo, deadline, || {
        frame_state(&view).is_ok_and(|state| state.0 != second.0)
    })?;
    let back = frame_state(&view)?;
    ensure!(
        back.0 != result.0,
        "Back reactivated the javascript: URL result's pipeline, so the engine did not discard it: back={back:?}, result={result:?}"
    );
    ensure!(
        back.1 && back.2.is_none() && !back.3,
        "Unexpected frame state after back: {back:?}"
    );
    // Wait for the rebuilt document's script, whichever document it is: the first page reports its
    // path, and the result posts its message again.
    wait_text(
        servo,
        &view,
        deadline,
        parent,
        &format!("String(window.frameState === {JS_DISCARD_FIRST:?} || window.jsResults > 1)"),
        "true",
    )?;
    settle(servo, deadline, 100)?;
    let state = scoped(servo, &view, deadline, parent, JS_DISCARD_VIEW)?
        .map_err(|error| anyhow::anyhow!("Scoped evaluation: {error:?}"))?;
    ensure!(state.document == parent, "Result changed document identity");
    let rebuilt = frame_load_data(&view)?;
    let requests = delegate.frame_requests.borrow().clone();
    let expected = format!("{JS_DISCARD_FIRST}|3|2|SecurityError|1|1");
    ensure!(
        state.value == JSValue::String(expected.clone())
            && requests
                == [
                    (JS_DISCARD_FIRST.to_owned(), false),
                    (JS_DISCARD_IMAGE.to_owned(), false),
                    (JS_DISCARD_SECOND.to_owned(), false),
                    (JS_DISCARD_FIRST.to_owned(), false),
                ]
            && rebuilt.0 == back.0
            && rebuilt.1 == format!("{FRAME_ORIGIN}{JS_DISCARD_FIRST}")
            && rebuilt.2.is_none()
            && rebuilt.3.is_none(),
        "The rebuilt discarded entry rendered the javascript: URL result again: expected {expected:?}, got {:?}, requests {requests:?}, load data {rebuilt:?}",
        state.value
    );
    ensure!(
        delegate.active.get() == Some(parent) && !delegate.crashed.get(),
        "The frame's discard and traversal changed the parent's scope"
    );
    no_frame_notice("discarded result parent", &delegate)?;
    let late_errors = engine_errors.0.borrow()[errors_before..].to_vec();
    ensure!(
        late_errors.is_empty(),
        "The discarded result reported engine errors: {late_errors:?}"
    );
    text(
        scoped(
            servo,
            survivor,
            deadline,
            survivor_document,
            "'frame-path-survivor'",
        )?,
        survivor_document,
        "frame-path-survivor",
    )?;
    Ok("the cross-site frame's javascript: URL result replaced its first entry and rendered once (one image request, one message), its load data held the result and its Content-Type header, its unload listener posted once when the frame navigated to the second page, the engine discarded it, and back rebuilt the entry in a new pipeline by fetching the frame's first page again without the result and its Content-Type header (load data without either), with no second image request or result message, and no notice, crash, or engine error".to_owned())
}

// A `javascript:` URL result in a frame's history entry that session history eviction closes. The
// result has no `unload` listener, so the engine does not discard it. The owner decided on
// 2026-12-06 that eviction drops the result, as crash recovery does. With a session history limit
// of one, the frame's third page evicts the result's entry (`trim_history`, which reads the
// diffs of a frame's navigations too) and closes the result's pipeline. Back must then fetch the
// entry's own URL, the frame's first page, without the result and its `Content-Type` header,
// and not render the result again.
fn frame_javascript_url_evicted_entry(
    servo: &Servo,
    context: Rc<dyn RenderingContext>,
    deadline: Instant,
    engine_errors: &BackendErrors,
    (survivor, survivor_document): (&WebView, DocumentIdentity),
) -> Result<String> {
    // The listener and the request list match the result's markup.
    ensure!(
        JS_FEVICT_URL.contains(&format!("src={JS_FEVICT_IMAGE}>"))
            && JS_FEVICT_URL.contains(&format!("parent.postMessage(\"{JS_FEVICT_RESULT}\""))
            && !JS_FEVICT_URL.contains("unload")
            && JS_FEVICT_LISTENER.contains(&format!("'{JS_FEVICT_RESULT}'")),
        "The evicted result layout's constants disagree"
    );
    let delegate = Rc::new(Delegate::default());
    *delegate.frame_markup.borrow_mut() = Some((
        JS_FEVICT_PARENT.into(),
        format!(
            "{JS_FEVICT_LISTENER}<iframe {FRAME_LOADS} src='{FRAME_ORIGIN}{JS_FEVICT_FIRST}'></iframe>"
        ),
    ));
    let view = WebViewBuilder::new(servo, context)
        .url(url::Url::parse(&format!("{ORIGIN}{JS_FEVICT_PARENT}"))?)
        .delegate(delegate.clone())
        .build();
    drive_until(servo, deadline, || delegate.active.get().is_some())?;
    wait_marker(servo, &view, deadline, JS_FEVICT_PARENT)?;
    let parent = identity(servo, &view, deadline)?;
    let errors_before = engine_errors.0.borrow().len();
    wait_text(
        servo,
        &view,
        deadline,
        parent,
        JS_FEVICT_VIEW,
        &format!("{JS_FEVICT_FIRST}|1|1|SecurityError|undefined"),
    )?;
    drive_until(servo, deadline, || {
        readiness(&delegate, parent).contains(&"load-complete")
    })?;
    let first = frame_state(&view)?;
    ensure!(
        first.1 && first.2.is_none() && !first.3,
        "Unexpected frame state at the first page: {first:?}"
    );
    // The first page's own script navigates it. The host never evaluates in the frame.
    text(
        scoped(
            servo,
            &view,
            deadline,
            parent,
            "frames[0].postMessage('navigate', '*'); 'posted'",
        )?,
        parent,
        "posted",
    )?;
    // The result replaced the first entry, posted once, and fired a second load event.
    wait_text(
        servo,
        &view,
        deadline,
        parent,
        JS_FEVICT_VIEW,
        &format!("{JS_FEVICT_FIRST}|2|1|SecurityError|1"),
    )?;
    // The result rendered once: its image was requested once.
    drive_until(servo, deadline, || {
        delegate
            .frame_requests
            .borrow()
            .iter()
            .any(|(path, _)| path == JS_FEVICT_IMAGE)
    })?;
    let result = frame_state(&view)?;
    ensure!(
        result.0 != first.0 && result.1 && result.2.is_none() && !result.3,
        "The javascript: URL result did not replace the frame's page in a new pipeline: result={result:?}, first={first:?}"
    );
    // The probe sees a result when the load data holds one: the live result's load data has the
    // result and the `Content-Type` header that the evaluation stored.
    let live = frame_load_data(&view)?;
    ensure!(
        live.0 == result.0
            && live
                .2
                .as_deref()
                .is_some_and(|result| result.contains("JS frame evict result"))
            && live.3.is_some(),
        "The probe did not read the result's load data: {live:?}"
    );
    // Keep one entry in the past. The third page's activation then evicts the result's entry.
    servo.set_preference("session_history_max_length", servo::PrefValue::Int(1));
    let observed = (|| -> Result<_> {
        let mut states = vec![];
        for (path, loads, history) in [(JS_FEVICT_SECOND, 3, 2), (JS_FEVICT_THIRD, 4, 3)] {
            text(
                scoped(
                    servo,
                    &view,
                    deadline,
                    parent,
                    &format!(
                        "document.querySelector('iframe').src = '{FRAME_ORIGIN}{path}'; 'navigating'"
                    ),
                )?,
                parent,
                "navigating",
            )?;
            wait_text(
                servo,
                &view,
                deadline,
                parent,
                JS_FEVICT_VIEW,
                &format!("{path}|{loads}|{history}|SecurityError|1"),
            )?;
            let state = frame_state(&view)?;
            ensure!(
                state.1 && state.2.is_none() && !state.3,
                "Unexpected frame state at {path}: {state:?}"
            );
            states.push(state);
        }
        let (second, third) = (states[0].clone(), states[1].clone());
        ensure!(
            second.0 != result.0 && third.0 != second.0 && third.0 != result.0,
            "A navigation kept the old pipeline: result={result:?}, second={second:?}, third={third:?}"
        );
        // The third page's activation evicted the result's entry. Let the eviction reach the
        // constellation before the traversal.
        settle(servo, deadline, 100)?;
        let step_back = |from: PipelineId| -> Result<_> {
            let traversal = view.go_back(1);
            drive_until(servo, deadline, || {
                delegate.traversals.borrow().contains(&traversal)
            })?;
            drive_until(servo, deadline, || {
                frame_state(&view).is_ok_and(|state| state.0 != from)
            })?;
            frame_state(&view)
        };
        // The second entry is live, so back to it fetches nothing.
        let back_second = step_back(third.0)?;
        let requests_at_second = delegate.frame_requests.borrow().clone();
        // The result's pipeline closed. Back rebuilds it from its stored load data.
        let back = step_back(back_second.0)?;
        Ok((second, third, back_second, requests_at_second, back))
    })();
    servo.set_preference("session_history_max_length", servo::PrefValue::Int(20));
    let (second, third, back_second, requests_at_second, back) = observed?;
    ensure!(
        back_second.0 == second.0 && back_second.1 && back_second.2.is_none() && !back_second.3,
        "Back from the third page did not reach the live second page: {back_second:?}, second={second:?}"
    );
    ensure!(
        requests_at_second.len() == 4
            && requests_at_second[3] == (JS_FEVICT_THIRD.to_owned(), false),
        "Back to the live second entry fetched a page: {requests_at_second:?}"
    );
    ensure!(
        back.0 != result.0 && back.0 != second.0 && back.0 != third.0,
        "Back reactivated an old pipeline, so the engine did not close the result's: back={back:?}, result={result:?}"
    );
    ensure!(
        back.1 && back.2.is_none() && !back.3,
        "Unexpected frame state after back: {back:?}"
    );
    // Wait for the rebuilt document's script, whichever document it is: the first page reports
    // its path, and the result posts its message again.
    wait_text(
        servo,
        &view,
        deadline,
        parent,
        &format!("String(window.frameState === {JS_FEVICT_FIRST:?} || window.jsResults > 1)"),
        "true",
    )?;
    settle(servo, deadline, 100)?;
    let state = scoped(servo, &view, deadline, parent, JS_FEVICT_VIEW)?
        .map_err(|error| anyhow::anyhow!("Scoped evaluation: {error:?}"))?;
    ensure!(state.document == parent, "Result changed document identity");
    let rebuilt = frame_load_data(&view)?;
    let requests = delegate.frame_requests.borrow().clone();
    let expected = format!("{JS_FEVICT_FIRST}|4|3|SecurityError|1");
    ensure!(
        state.value == JSValue::String(expected.clone())
            && requests
                == [
                    (JS_FEVICT_FIRST.to_owned(), false),
                    (JS_FEVICT_IMAGE.to_owned(), false),
                    (JS_FEVICT_SECOND.to_owned(), false),
                    (JS_FEVICT_THIRD.to_owned(), false),
                    (JS_FEVICT_FIRST.to_owned(), false),
                ]
            && rebuilt.0 == back.0
            && rebuilt.1 == format!("{FRAME_ORIGIN}{JS_FEVICT_FIRST}")
            && rebuilt.2.is_none()
            && rebuilt.3.is_none(),
        "The rebuilt evicted entry rendered the javascript: URL result again: expected {expected:?}, got {:?}, requests {requests:?}, load data {rebuilt:?}",
        state.value
    );
    ensure!(
        delegate.active.get() == Some(parent) && !delegate.crashed.get(),
        "The frame's eviction and traversal changed the parent's scope"
    );
    no_frame_notice("evicted result parent", &delegate)?;
    let late_errors = engine_errors.0.borrow()[errors_before..].to_vec();
    ensure!(
        late_errors.is_empty(),
        "The evicted result reported engine errors: {late_errors:?}"
    );
    text(
        scoped(
            servo,
            survivor,
            deadline,
            survivor_document,
            "'frame-path-survivor'",
        )?,
        survivor_document,
        "frame-path-survivor",
    )?;
    Ok("the cross-site frame's javascript: URL result replaced its first entry and rendered once (one image request, one message), its load data held the result and its Content-Type header, a session history limit of one closed its pipeline when the frame's third page loaded, back kept the live second page and fetched nothing, and back to the evicted entry rebuilt it in a new pipeline by fetching the frame's first page again without the result and its Content-Type header (load data without either), with no second image request or result message, and no notice, crash, or engine error, limit restored".to_owned())
}

// The discarded result layout in a failure path. The engine discards the frame's `javascript:`
// URL result when the frame navigates to its second page, and history keeps the entry with load
// data that `handle_discard_document` stripped of the result. Then the frame's event loop fails.
// The discarded pipeline has exited, so contained frame recovery finds no inactive pipeline of
// the frame in the failed event loop, and it never reads the entry's stored load data. Recovery
// must keep the entry. Back must then fetch the entry's own URL, the frame's first page, without
// the result and its `Content-Type` header, and not render the result again.
fn frame_javascript_url_discarded_failure(
    servo: &Servo,
    context: Rc<dyn RenderingContext>,
    deadline: Instant,
    engine_errors: &BackendErrors,
    multiprocess: bool,
    (survivor, survivor_document): (&WebView, DocumentIdentity),
) -> Result<String> {
    // The listener and the request list match the result's markup.
    ensure!(
        JS_DISCARD_URL.contains(&format!("src={JS_DISCARD_IMAGE}>"))
            && JS_DISCARD_URL.contains(&format!("parent.postMessage(\"{JS_DISCARD_RESULT}\""))
            && JS_DISCARD_LISTENER.contains(&format!("'{JS_DISCARD_RESULT}'")),
        "The discarded result layout's constants disagree"
    );
    let failure = ParseFailure::ScriptThread;
    let delegate = Rc::new(Delegate::default());
    *delegate.frame_markup.borrow_mut() = Some((
        JS_DISCARD_FAILURE_PARENT.into(),
        format!(
            "{JS_DISCARD_LISTENER}{JS_DISCARD_FAILURE_LISTENER}<iframe {FRAME_LOADS} src='{FRAME_ORIGIN}{JS_DISCARD_FIRST}'></iframe>"
        ),
    ));
    let view = WebViewBuilder::new(servo, context)
        .url(url::Url::parse(&format!(
            "{ORIGIN}{JS_DISCARD_FAILURE_PARENT}"
        ))?)
        .delegate(delegate.clone())
        .build();
    drive_until(servo, deadline, || delegate.active.get().is_some())?;
    wait_marker(servo, &view, deadline, JS_DISCARD_FAILURE_PARENT)?;
    let parent = identity(servo, &view, deadline)?;
    let errors_before = engine_errors.0.borrow().len();
    wait_text(
        servo,
        &view,
        deadline,
        parent,
        JS_DISCARD_VIEW,
        &format!("{JS_DISCARD_FIRST}|1|1|SecurityError|undefined|undefined"),
    )?;
    drive_until(servo, deadline, || {
        readiness(&delegate, parent).contains(&"load-complete")
    })?;
    let first = frame_state(&view)?;
    ensure!(
        first.1 && first.2.is_none() && !first.3,
        "Unexpected frame state at the first page: {first:?}"
    );
    // The first page's own script navigates it. The host never evaluates in the frame.
    text(
        scoped(
            servo,
            &view,
            deadline,
            parent,
            "frames[0].postMessage('navigate', '*'); 'posted'",
        )?,
        parent,
        "posted",
    )?;
    // The result replaced the first entry, posted once, and fired a second load event.
    wait_text(
        servo,
        &view,
        deadline,
        parent,
        JS_DISCARD_VIEW,
        &format!("{JS_DISCARD_FIRST}|2|1|SecurityError|1|undefined"),
    )?;
    // The result rendered once: its image was requested once.
    drive_until(servo, deadline, || {
        delegate
            .frame_requests
            .borrow()
            .iter()
            .any(|(path, _)| path == JS_DISCARD_IMAGE)
    })?;
    let result = frame_state(&view)?;
    ensure!(
        result.0 != first.0 && result.1 && result.2.is_none() && !result.3,
        "The javascript: URL result did not replace the frame's page in a new pipeline: result={result:?}, first={first:?}"
    );
    let live = frame_load_data(&view)?;
    ensure!(
        live.0 == result.0
            && live
                .2
                .as_deref()
                .is_some_and(|result| result.contains("JS discard result"))
            && live.3.is_some(),
        "The probe did not read the result's load data: {live:?}"
    );
    text(
        scoped(
            servo,
            &view,
            deadline,
            parent,
            &format!(
                "document.querySelector('iframe').src = '{FRAME_ORIGIN}{JS_DISCARD_FAILURE_SECOND}'; 'navigating'"
            ),
        )?,
        parent,
        "navigating",
    )?;
    // The second page reported itself, and the result's `unload` listener posted once, so the
    // engine discards the result.
    wait_text(
        servo,
        &view,
        deadline,
        parent,
        JS_DISCARD_VIEW,
        &format!("{JS_DISCARD_FAILURE_SECOND}|3|2|SecurityError|1|1"),
    )?;
    let second = frame_state(&view)?;
    ensure!(
        second.0 != result.0 && second.1 && second.2.is_none() && !second.3,
        "Unexpected frame state at the second page: {second:?}"
    );
    // The discarded pipeline must leave the constellation's pipeline map before the failure, or
    // frame recovery would read its live load data. No probe reads that map, so two pings through
    // the frame's event loop order the host after the exit. The frame's script thread sent
    // `DiscardDocument` in the task of the `unload` listener, before it can answer the first ping,
    // and both go to the constellation on one channel. So the constellation closes the result's
    // pipeline, and sends `ExitPipeline` to the frame's event loop, before it routes the first
    // answer. The second ping then reaches the frame's event loop after `ExitPipeline`, and its
    // answer leaves after `PipelineExited`, on the same channel.
    ensure!(
        JS_DISCARD_FAILURE_LISTENER.contains(&format!("'{JS_DISCARD_FAILURE_SECOND}'")),
        "The second page's report and the parent's listener disagree"
    );
    for reports in ["2", "3"] {
        text(
            scoped(
                servo,
                &view,
                deadline,
                parent,
                "frames[0].postMessage('ping', '*'); 'posted'",
            )?,
            parent,
            "posted",
        )?;
        wait_text(
            servo,
            &view,
            deadline,
            parent,
            "String(window.secondReports)",
            reports,
        )?;
    }
    let frames = outer_frames(&view);
    ensure!(
        frames.len() == 1
            && frames[0].pipeline == second.0
            && frames[0].live
            && frames[0].event_loop.is_some(),
        "Unexpected child frame before the failure: {frames:?}"
    );
    let failed_loop = frames[0].event_loop.clone();
    let processes = if multiprocess {
        let parent_process = view.content_process_id_for_document_scope_probe();
        let failed_process = view.frame_content_process_id_for_document_scope_probe();
        ensure!(
            failed_process != std::process::id()
                && failed_process != parent_process
                && survivor.content_process_id_for_document_scope_probe() != failed_process,
            "The frame's second page did not run in a process of its own"
        );
        Some((parent_process, failed_process))
    } else {
        None
    };
    let early_errors = engine_errors.0.borrow()[errors_before..].to_vec();
    ensure!(
        early_errors.is_empty(),
        "The discard reported engine errors before the failure: {early_errors:?}"
    );
    let failed_frame = frame_at(parent, true, &[(frame_ids(&view)?.0, second.0)]);
    // The second page's script thread unwinds. The parent runs in another event loop.
    let separate = view.crash_frame_script_thread_for_document_scope_probe();
    ensure!(
        separate == Some(true),
        "Probe did not reach a frame pipeline in a separate event loop: {separate:?}"
    );
    let mut crashed = None;
    drive_until(servo, deadline, || {
        crashed = frame_state(&view)
            .ok()
            .filter(|state| state.0 != second.0 && state.1 && !state.3);
        crashed.is_some()
    })
    .map_err(|error| {
        anyhow::anyhow!(
            "The failed frame did not activate a new pipeline: {error}; frame={:?}",
            frame_state(&view).ok()
        )
    })?;
    let crashed = crashed.unwrap();
    ensure!(
        crashed
            .2
            .as_deref()
            .is_some_and(|crash| crash.starts_with(failure.reason()))
            && crashed.0 != result.0,
        "The failed frame did not get a crash page: {crashed:?}"
    );
    // The crash load fired the frame's load event. The error page runs no script, so the frame's
    // last report stays the second page's.
    wait_text(
        servo,
        &view,
        deadline,
        parent,
        "String(window.frameLoads)",
        "4",
    )?;
    let after = scoped(servo, &view, deadline, parent, JS_DISCARD_VIEW)?
        .map_err(|error| anyhow::anyhow!("Scoped evaluation: {error:?}"))?;
    ensure!(after.document == parent, "Result changed document identity");
    let expected = format!("{JS_DISCARD_FAILURE_SECOND}|4|2|SecurityError|1|1");
    // A shorter history means that recovery removed the discarded entry. That happens when the
    // discarded pipeline was still in the failed event loop at the failure, so the barrier above
    // did not hold, or when frame recovery reads the entry's stored load data.
    ensure!(
        after.value
            != JSValue::String(format!("{JS_DISCARD_FAILURE_SECOND}|4|1|SecurityError|1|1")),
        "Frame recovery removed the discarded entry (history length 1): the discarded pipeline was still in the failed event loop at the failure (the exit acknowledgment came after the failure, despite the ping barrier), or frame recovery read the entry's stored load data: got {:?}",
        after.value
    );
    ensure!(
        after.value == JSValue::String(expected.clone()),
        "Frame recovery did not keep the discarded entry: expected {expected:?}, got {:?}",
        after.value
    );
    ensure!(
        delegate.active.get() == Some(parent)
            && !delegate.crashed.get()
            && delegate.crash_reasons.borrow().is_empty(),
        "The frame's failure changed the parent's scope: active={:?}, crashes={:?}",
        delegate.active.get(),
        delegate.crash_reasons.borrow()
    );
    frame_notice(
        &delegate.frame_failures.borrow(),
        parent,
        &failed_frame,
        failure,
    )?;
    // The error page's load data names the second page's URL, without a result or a header. The
    // crash fetch skips interception, so the frame's site saw no new request.
    let crash_data = frame_load_data(&view)?;
    ensure!(
        crash_data.0 == crashed.0
            && crash_data.1 == format!("{FRAME_ORIGIN}{JS_DISCARD_FAILURE_SECOND}")
            && crash_data.2.is_none()
            && crash_data.3.is_none(),
        "The frame's error page kept a javascript: URL result or its header: {crash_data:?}"
    );
    ensure!(
        *delegate.frame_requests.borrow()
            == [
                (JS_DISCARD_FIRST.to_owned(), false),
                (JS_DISCARD_IMAGE.to_owned(), false),
                (JS_DISCARD_FAILURE_SECOND.to_owned(), false),
            ],
        "Unexpected frame site requests after the failure: {:?}",
        delegate.frame_requests.borrow()
    );
    let frames = outer_frames(&view);
    ensure!(
        frames.len() == 1
            && frames[0].pipeline == crashed.0
            && frames[0].event_loop.is_some()
            && frames[0].event_loop != failed_loop,
        "The frame's error page did not run in a new event loop: failed={failed_loop:?}, frames={frames:?}"
    );
    let crash_loop = frames[0].event_loop.clone();
    if let Some((parent_process, failed_process)) = processes {
        let crash_process = view.frame_content_process_id_for_document_scope_probe();
        ensure!(
            crash_process != parent_process
                && crash_process != failed_process
                && crash_process != std::process::id(),
            "The frame's crash page did not run in a new content process"
        );
    }
    let errors_after_crash = engine_errors.0.borrow().len();
    // Back within the frame reaches the discarded entry. Its pipeline closed before the failure.
    let traversal = view.go_back(1);
    drive_until(servo, deadline, || {
        delegate.traversals.borrow().contains(&traversal)
    })?;
    drive_until(servo, deadline, || {
        frame_state(&view).is_ok_and(|state| state.0 != crashed.0)
    })?;
    let back = frame_state(&view)?;
    ensure!(
        back.0 != result.0 && back.0 != second.0,
        "Back reactivated a closed pipeline: back={back:?}, result={result:?}, second={second:?}"
    );
    ensure!(
        back.1 && back.2.is_none() && !back.3,
        "Unexpected frame state after back: {back:?}"
    );
    // Wait for the rebuilt document's script, whichever document it is: the first page reports its
    // path, and the result posts its message again.
    wait_text(
        servo,
        &view,
        deadline,
        parent,
        &format!("String(window.frameState === {JS_DISCARD_FIRST:?} || window.jsResults > 1)"),
        "true",
    )?;
    settle(servo, deadline, 100)?;
    let state = scoped(servo, &view, deadline, parent, JS_DISCARD_VIEW)?
        .map_err(|error| anyhow::anyhow!("Scoped evaluation: {error:?}"))?;
    ensure!(state.document == parent, "Result changed document identity");
    let rebuilt = frame_load_data(&view)?;
    let requests = delegate.frame_requests.borrow().clone();
    let expected_requests = [
        (JS_DISCARD_FIRST.to_owned(), false),
        (JS_DISCARD_IMAGE.to_owned(), false),
        (JS_DISCARD_FAILURE_SECOND.to_owned(), false),
        (JS_DISCARD_FIRST.to_owned(), false),
    ];
    let back_view = format!("{JS_DISCARD_FIRST}|4|2|SecurityError|1|1");
    ensure!(
        state.value == JSValue::String(back_view.clone())
            && requests == expected_requests
            && rebuilt.0 == back.0
            && rebuilt.1 == format!("{FRAME_ORIGIN}{JS_DISCARD_FIRST}")
            && rebuilt.2.is_none()
            && rebuilt.3.is_none(),
        "Back to the discarded entry after the frame's failure rendered the javascript: URL result again: expected {back_view:?}, got {:?}, requests {requests:?}, load data {rebuilt:?}",
        state.value
    );
    // The rebuilt page runs in a new event loop, apart from the failed one and the crash page's.
    let frames = outer_frames(&view);
    ensure!(
        frames.len() == 1
            && frames[0].pipeline == back.0
            && frames[0].event_loop.is_some()
            && frames[0].event_loop != failed_loop
            && frames[0].event_loop != crash_loop,
        "The rebuilt entry did not run in a new event loop: failed={failed_loop:?}, crash={crash_loop:?}, frames={frames:?}"
    );
    if let Some((_, failed_process)) = processes {
        ensure!(
            view.frame_content_process_id_for_document_scope_probe() != failed_process,
            "The rebuilt entry ran in the failed process"
        );
    }
    // Forward within the frame restores the same crash page, with no request.
    let traversal = view.go_forward(1);
    drive_until(servo, deadline, || {
        delegate.traversals.borrow().contains(&traversal)
    })?;
    let mut forward = None;
    drive_until(servo, deadline, || {
        forward = frame_state(&view).ok().filter(|state| state.0 != back.0);
        forward.is_some()
    })?;
    ensure!(
        forward.as_ref() == Some(&crashed),
        "Forward did not restore the frame's crash page: {forward:?}, crashed={crashed:?}"
    );
    settle(servo, deadline, 100)?;
    text(
        scoped(servo, &view, deadline, parent, JS_DISCARD_VIEW)?,
        parent,
        &back_view,
    )?;
    ensure!(
        *delegate.frame_requests.borrow() == expected_requests
            && delegate.active.get() == Some(parent)
            && !delegate.crashed.get()
            && delegate.crash_reasons.borrow().is_empty(),
        "Forward fetched a page or changed the parent's scope: {:?}",
        delegate.frame_requests.borrow()
    );
    // Only the one notice reached the parent, and no traversal raised an engine error.
    frame_notice(
        &delegate.frame_failures.borrow(),
        parent,
        &failed_frame,
        failure,
    )?;
    let late_errors = engine_errors.0.borrow()[errors_after_crash..].to_vec();
    ensure!(
        late_errors.is_empty(),
        "The traversals after the frame's failure reported engine errors: {late_errors:?}"
    );
    text(
        scoped(
            servo,
            survivor,
            deadline,
            survivor_document,
            "'frame-path-survivor'",
        )?,
        survivor_document,
        "frame-path-survivor",
    )?;
    Ok(if processes.is_some() {
        "the cross-site frame's javascript: URL result replaced its first entry and rendered once, its unload listener posted once when the frame navigated to the second page, the engine discarded it, the second page's script thread then unwound, the parent kept its document and scope with one notice that named the second page, the error page in a new event loop and process replaced the second page's entry and its load data held no result or header, recovery kept the discarded entry (history length 2), back rebuilt it in a new pipeline, event loop, and process by fetching the frame's first page again without the result and its Content-Type header (load data without either), with no second image request or result message, forward restored the same error page with no request, and no engine error followed"
    } else {
        "the cross-site frame's javascript: URL result replaced its first entry and rendered once, its unload listener posted once when the frame navigated to the second page, the engine discarded it, the second page's script thread then unwound, the parent kept its document and scope with one notice that named the second page, the error page in a new event loop replaced the second page's entry and its load data held no result or header, recovery kept the discarded entry (history length 2), back rebuilt it in a new pipeline and event loop by fetching the frame's first page again without the result and its Content-Type header (load data without either), with no second image request or result message, forward restored the same error page with no request, and no engine error followed"
    }
    .to_owned())
}

// A sibling frame whose pending navigation runs in the failed frame's event loop. The failed
// frame comes first and the sibling last, because the probes read the newest frame and its
// newest pending pipeline. The sibling starts at the parent's own site and navigates within it
// once, so an earlier document of the sibling is in history. Its next navigation goes to the
// failed frame's site, and the host withholds that response.
const FAILED_LOOP_PARENT: &str = "/frame-sibling-failed-loop-parent";
const FAILED_LOOP_CHILD: &str = "/frame-sibling-failed-loop-child";
const FAILED_LOOP_FIRST: &str = "/frame-sibling-failed-loop-first";
const FAILED_LOOP_SECOND: &str = "/frame-sibling-failed-loop-second";
const FAILED_LOOP_PENDING: &str = "/held-sibling-failed-loop-navigation";
// The parent's view of both frames: the failed frame's last reported path, the sibling frame's
// load events, the error that a cross-origin read of the failed frame raises, and the sibling's
// path or that error.
const FAILED_LOOP_VIEW: &str = "String(window.frameState) + '|' + String(window.siblingLoads) + '|' + (() => { try { return String(frames[0].location.href); } catch (error) { return error.name; } })() + '|' + (() => { try { return frames[1].location.pathname; } catch (error) { return error.name; } })()";

// Fail a loaded cross-site frame while its sibling's navigation waits in the same, failed event
// loop. The sibling's current document runs in the parent's healthy event loop. Per the owner's
// child-frame recovery rule, each frame gets an error page that replaces its current history
// entry, and the parent receives one notice with one path for each frame.
fn frame_sibling_failed_loop_failure(
    servo: &Servo,
    context: Rc<dyn RenderingContext>,
    deadline: Instant,
    engine_errors: &BackendErrors,
    multiprocess: bool,
    survivor: (&WebView, DocumentIdentity),
    failure: ParseFailure,
) -> Result<String> {
    ensure!(!failure.is_send(), "Only frame paths cover a failed send");
    let reason = failure.reason();
    let delegate = Rc::new(Delegate::default());
    *delegate.frame_markup.borrow_mut() = Some((
        FAILED_LOOP_PARENT.into(),
        format!(
            "{FRAME_LISTENER}<iframe src='{FRAME_ORIGIN}{FAILED_LOOP_CHILD}'></iframe><iframe onload='window.siblingLoads = (window.siblingLoads || 0) + 1' src='{ORIGIN}{FAILED_LOOP_FIRST}'></iframe>"
        ),
    ));
    let view = WebViewBuilder::new(servo, context.clone())
        .url(url::Url::parse(&format!("{ORIGIN}{FAILED_LOOP_PARENT}"))?)
        .delegate(delegate.clone())
        .build();
    drive_until(servo, deadline, || delegate.active.get().is_some())?;
    wait_marker(servo, &view, deadline, FAILED_LOOP_PARENT)?;
    let parent = identity(servo, &view, deadline)?;
    drive_until(servo, deadline, || {
        readiness(&delegate, parent).contains(&"load-complete")
    })?;
    let view_at = |loads: usize, sibling: &str| {
        format!("{FAILED_LOOP_CHILD}|{loads}|SecurityError|{sibling}")
    };
    wait_text(
        servo,
        &view,
        deadline,
        parent,
        FAILED_LOOP_VIEW,
        &view_at(1, FAILED_LOOP_FIRST),
    )?;
    // The sibling is the newest frame. Its first document stays in history after it navigates.
    let (sibling_context, _) = frame_ids(&view)?;
    let first = child_frames(&view)
        .into_iter()
        .find(|frame| frame.context == sibling_context)
        .ok_or_else(|| anyhow::anyhow!("The sibling frame is missing"))?;
    text(
        scoped(
            servo,
            &view,
            deadline,
            parent,
            &format!(
                "document.querySelectorAll('iframe')[1].src = '{ORIGIN}{FAILED_LOOP_SECOND}'; 'navigating'"
            ),
        )?,
        parent,
        "navigating",
    )?;
    // The second document's load event has fired, so the next navigation is not a replacement.
    wait_text(
        servo,
        &view,
        deadline,
        parent,
        FAILED_LOOP_VIEW,
        &view_at(2, FAILED_LOOP_SECOND),
    )?;
    text(
        scoped(servo, &view, deadline, parent, "String(history.length)")?,
        parent,
        "2",
    )?;
    let second = child_frames(&view)
        .into_iter()
        .find(|frame| frame.context == sibling_context)
        .ok_or_else(|| anyhow::anyhow!("The sibling frame is missing"))?;
    ensure!(
        second.pipeline != first.pipeline
            && second.live
            && second.crash.is_none()
            && !second.pending
            && second.event_loop == first.event_loop,
        "The sibling's second document did not replace its first: first={first:?}, second={second:?}"
    );
    // The sibling's next navigation goes to the failed frame's site, so its pending pipeline
    // joins that frame's event loop. The host withholds the response.
    text(
        scoped(
            servo,
            &view,
            deadline,
            parent,
            &format!(
                "document.querySelectorAll('iframe')[1].src = '{FRAME_ORIGIN}{FAILED_LOOP_PENDING}'; 'navigating'"
            ),
        )?,
        parent,
        "navigating",
    )?;
    drive_until(servo, deadline, || {
        held_count(&delegate, FAILED_LOOP_PENDING) == 1
    })?;
    let before_view = view_at(2, FAILED_LOOP_SECOND);
    wait_text(
        servo,
        &view,
        deadline,
        parent,
        FAILED_LOOP_VIEW,
        &before_view,
    )?;
    ensure!(
        delegate.active.get() == Some(parent)
            && readiness(&delegate, parent) == ["dom-ready", "load-complete"],
        "Unexpected parent lifecycle before the frame failure: {:?}",
        readiness(&delegate, parent)
    );
    ensure!(
        view.crash_pending_script_thread_for_document_scope_probe()
            .is_none(),
        "The frame navigation created a pending top-level pipeline"
    );
    // The constellation's records before the failure. The failed frame is live in an event loop
    // of its own. The sibling keeps its second document, in another event loop, and has a
    // pending pipeline.
    let pending = match frame_ids(&view)? {
        (context, Some(pending)) if context == sibling_context => pending,
        ids => anyhow::bail!("The sibling had no pending pipeline: {ids:?}"),
    };
    let before = child_frames(&view);
    let failed = before
        .iter()
        .find(|frame| frame.context != sibling_context)
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("The failed frame is missing: {before:?}"))?;
    let failed_loop = failed.event_loop.clone();
    ensure!(
        before.len() == 2
            && failed.live
            && failed.crash.is_none()
            && !failed.pending
            && failed_loop.is_some()
            && failed_loop != second.event_loop
            && before.contains(&ChildFrame {
                pending: true,
                ..second.clone()
            }),
        "Unexpected child frames before the failure: {before:?}"
    );
    // The load data probe reads the sibling's current pipeline, not its pending one.
    let load_data = frame_load_data(&view)?;
    ensure!(
        load_data
            == (
                second.pipeline,
                format!("{ORIGIN}{FAILED_LOOP_SECOND}"),
                None,
                None
            ),
        "The load data probe did not read the sibling's current document: {load_data:?}"
    );
    // The notice names the failed frame by its current pipeline and the sibling by its pending
    // pipeline. Both paths start at the active top-level document.
    let expected = [
        frame_at(parent, true, &[(failed.context, failed.pipeline)]),
        frame_at(parent, true, &[(sibling_context, pending)]),
    ];
    // This popup's `about:blank` document shares the parent's event loop.
    let (parent_loop, parent_loop_delegate, parent_loop_document) =
        open_popup(servo, &view, &delegate, context.clone(), deadline, parent)?;
    // The process probes read the newest frame, which is the sibling: its current document runs
    // in the parent's process, and its pending pipeline runs in the failed frame's process.
    let processes = if multiprocess {
        let host = std::process::id();
        let parent_process = view.content_process_id_for_document_scope_probe();
        let sibling_process = view.frame_content_process_id_for_document_scope_probe();
        let failed_process = view.pending_frame_content_process_id_for_document_scope_probe();
        ensure!(
            parent_process != host
                && parent_loop.content_process_id_for_document_scope_probe() == parent_process
                && sibling_process == parent_process
                && failed_process != host
                && failed_process != parent_process
                && survivor.0.content_process_id_for_document_scope_probe() != failed_process,
            "The sibling's pending navigation did not run in a process apart from the parent's"
        );
        Some((parent_process, failed_process))
    } else {
        None
    };
    let ticket = delegate.ticket(parent)?;
    let reply = scoped(servo, &view, deadline, parent, "'before-frame-failure'")?;
    ensure!(reply.is_ok(), "Frame path control failed");
    let parent_loop_ticket = parent_loop_delegate.ticket(parent_loop_document)?;
    let parent_loop_reply = scoped(
        servo,
        &parent_loop,
        deadline,
        parent_loop_document,
        "'parent-loop-retained'",
    )?;
    ensure!(
        parent_loop_reply.is_ok(),
        "Parent-loop popup control failed"
    );
    // The failed frame's pipeline closed, and the sibling has lost only its pending pipeline.
    let sibling_held = ChildFrame {
        pending: false,
        ..second.clone()
    };
    let gone = |frames: &[ChildFrame]| {
        frames.len() == 2
            && frames.contains(&sibling_held)
            && frames.iter().any(|frame| {
                frame.context == failed.context && frame.pipeline == failed.pipeline && !frame.live
            })
    };
    let mut separate = None;
    // Hold the parent's script thread, so its callbacks cannot complete, and neither frame can
    // navigate, until the constellation has handled the failure. The probes reach the failed
    // event loop through the sibling's pending pipeline.
    let (audit, handled, held) = view.with_paused_script_for_document_scope_probe(|| {
        let audit = CleanupAudit::queue(&view, Some(parent), &delegate, true);
        match failure {
            ParseFailure::ScriptThread => {
                separate = view.crash_pending_frame_script_thread_for_document_scope_probe();
            }
            ParseFailure::ProcessExit => {
                view.with_terminating_pending_frame_content_process_for_document_scope_probe(|| ())
            }
            ParseFailure::ProcessKill => {
                view.with_killed_pending_frame_content_process_for_document_scope_probe(|| ())
            }
            ParseFailure::Send | ParseFailure::DeadThreadSend | ParseFailure::DeadProcessSend => {
                unreachable!("This layout does not cover a failed send")
            }
        }
        let barrier = deadline.min(Instant::now() + Duration::from_secs(4));
        // A revocation of the parent also ends this wait, so the check below reports it.
        let handled = drive_until(servo, barrier, || {
            gone(&child_frames(&view)) || audit.calls.get() > 0 || delegate.crashed.get()
        })
        .and_then(|()| settle(servo, barrier, 200));
        let held = (
            audit.calls.get(),
            delegate.active.get(),
            delegate.crash_reasons.borrow().clone(),
            child_frames(&view),
            delegate.frame_failures.borrow().clone(),
        );
        (audit, handled, held)
    });
    ensure!(
        failure == ParseFailure::ProcessExit
            || failure == ParseFailure::ProcessKill
            || separate == Some(true),
        "Probe did not reach a pending pipeline in a separate event loop: {separate:?}"
    );
    handled.map_err(|error| {
        anyhow::anyhow!(
            "The frames' {} was not handled within the barrier: {error}; frames={:?}",
            failure.how(),
            child_frames(&view),
        )
    })?;
    let (calls, active, crashes, frames_held, notices) = held;
    ensure!(
        (calls, active, crashes.as_slice()) == (0, Some(parent), &[][..]),
        "The frames' {} revoked the healthy parent: calls={calls}, active={active:?}, crashes={crashes:?}",
        failure.how()
    );
    // One engine notice names both frames. It precedes their crash navigations, which wait for
    // the parent.
    group_notice(&notices, parent, &expected, failure)?;
    ensure!(
        gone(&frames_held),
        "The failure did not close exactly the failed frame and the sibling's pending pipeline: {frames_held:?}"
    );
    // The parent's held callbacks then complete in the same document.
    drive_until(servo, deadline, || audit.calls.get() == 8)?;
    audit.check_completed(parent)?;
    ensure!(
        parent_loop_delegate.active.get() == Some(parent_loop_document)
            && parent_loop_delegate.generation.get() == parent_loop_ticket.generation
            && !parent_loop_delegate.crashed.get(),
        "The failure revoked a document in the parent's event loop"
    );
    ensure!(
        parent_loop_delegate.deliver(parent_loop_ticket, parent_loop_reply),
        "The parent loop's retained reply lost its scope"
    );
    // Each frame shows an error page in a new pipeline. The sibling's error page replaces its
    // healthy second document.
    let mut crashed = Vec::new();
    drive_until(servo, deadline, || {
        let frames = child_frames(&view);
        crashed = [
            (failed.context, failed.pipeline),
            (sibling_context, second.pipeline),
        ]
        .iter()
        .filter_map(|&(context, old)| {
            frames
                .iter()
                .find(|frame| {
                    frame.context == context
                        && frame.pipeline != old
                        && frame.live
                        && !frame.pending
                        && frame.crash.is_some()
                })
                .cloned()
        })
        .collect();
        frames.len() == 2 && crashed.len() == 2
    })
    .map_err(|error| {
        anyhow::anyhow!(
            "The frames did not activate crash pages: {error}; frames={:?}",
            child_frames(&view)
        )
    })?;
    let (failed_crash, sibling_crash) = (crashed[0].clone(), crashed[1].clone());
    ensure!(
        crashed.iter().all(|frame| {
            frame
                .crash
                .as_deref()
                .is_some_and(|crash| crash.starts_with(reason))
                && frame.event_loop.is_some()
                && frame.event_loop != failed_loop
                && frame.event_loop != second.event_loop
                && ![failed.pipeline, second.pipeline, first.pipeline, pending]
                    .contains(&frame.pipeline)
        }) && failed_crash.pipeline != sibling_crash.pipeline,
        "The frames did not get separate crash pages: {crashed:?}"
    );
    // Both frames read as cross-origin error pages. The sibling's frame element fired its third
    // load event, and its crash page replaced its current history entry.
    let after_view = view_at(3, "SecurityError");
    wait_text(
        servo,
        &view,
        deadline,
        parent,
        FAILED_LOOP_VIEW,
        &after_view,
    )?;
    text(
        scoped(servo, &view, deadline, parent, "String(history.length)")?,
        parent,
        "2",
    )?;
    // Per the owner's rule, the sibling's error page is for the failed destination: its load
    // data names the withheld navigation's URL, with no result and no `Content-Type` header.
    let error_data = (
        sibling_crash.pipeline,
        format!("{FRAME_ORIGIN}{FAILED_LOOP_PENDING}"),
        None,
        None,
    );
    let load_data = frame_load_data(&view)?;
    ensure!(
        load_data == error_data,
        "The sibling's error page was not for the failed destination: {load_data:?}"
    );
    ensure!(
        readiness(&delegate, parent) == ["dom-ready", "load-complete"]
            && delegate.active.get() == Some(parent)
            && delegate.generation.get() == ticket.generation
            && !delegate.crashed.get()
            && view.pending_evaluations_for_document_scope_probe() == 0,
        "The parent did not keep its document: readiness={:?}, active={:?}, crashes={:?}",
        readiness(&delegate, parent),
        delegate.active.get(),
        delegate.crash_reasons.borrow()
    );
    ensure!(
        delegate.deliver(ticket, reply),
        "The parent's retained reply lost its scope"
    );
    if let Some((parent_process, failed_process)) = processes {
        let crash_process = view.frame_content_process_id_for_document_scope_probe();
        ensure!(
            crash_process != parent_process
                && crash_process != failed_process
                && crash_process != std::process::id(),
            "The sibling's crash page did not run in a new content process"
        );
    }
    // The withheld response for the sibling's closed pending pipeline must reach no document.
    let errors_before_release = engine_errors.0.borrow().len();
    release_held_document(&delegate, FAILED_LOOP_PENDING)?;
    settle(servo, deadline, 300)?;
    let after = child_frames(&view);
    ensure!(
        identity(servo, &view, deadline)? == parent
            && same_frames(&after, &[failed_crash.clone(), sibling_crash.clone()])
            && readiness(&delegate, parent) == ["dom-ready", "load-complete"]
            && delegate.crash_reasons.borrow().is_empty()
            && !parent_loop_delegate.crashed.get(),
        "The late navigation response changed the parent or a crash page: frames={after:?}"
    );
    text(
        scoped(servo, &view, deadline, parent, FAILED_LOOP_VIEW)?,
        parent,
        &after_view,
    )?;
    let late_errors = engine_errors.0.borrow()[errors_before_release..].to_vec();
    ensure!(
        late_errors.is_empty(),
        "The late navigation response raised engine errors: {late_errors:?}"
    );
    let load_data = frame_load_data(&view)?;
    ensure!(
        load_data == error_data,
        "The late navigation response changed the sibling's error page load data: {load_data:?}"
    );
    // Only the parent receives a frame notice, and only once.
    group_notice(
        &delegate.frame_failures.borrow(),
        parent,
        &expected,
        failure,
    )?;
    no_frame_notice("parent-loop popup", &parent_loop_delegate)?;
    // Back reaches the sibling's first document, which stayed live in the parent's event loop.
    // The failed frame keeps its crash page. The parent keeps its document and scope.
    let traversal = view.go_back(1);
    drive_until(servo, deadline, || {
        delegate.traversals.borrow().contains(&traversal)
    })?;
    let back_view = view_at(3, FAILED_LOOP_FIRST);
    wait_text(servo, &view, deadline, parent, FAILED_LOOP_VIEW, &back_view)?;
    let back = child_frames(&view);
    ensure!(
        same_frames(&back, &[failed_crash.clone(), first.clone()]),
        "Back did not reach the sibling's first document beside the crash page: first={first:?}, frames={back:?}"
    );
    if let Some((parent_process, _)) = processes {
        ensure!(
            view.frame_content_process_id_for_document_scope_probe() == parent_process,
            "The sibling's first document left the parent's process"
        );
    }
    let load_data = frame_load_data(&view)?;
    ensure!(
        load_data
            == (
                first.pipeline,
                format!("{ORIGIN}{FAILED_LOOP_FIRST}"),
                None,
                None
            ),
        "Back did not reach the load data of the sibling's first document: {load_data:?}"
    );
    // Forward restores the sibling's crash page.
    let traversal = view.go_forward(1);
    drive_until(servo, deadline, || {
        delegate.traversals.borrow().contains(&traversal)
    })?;
    wait_text(
        servo,
        &view,
        deadline,
        parent,
        FAILED_LOOP_VIEW,
        &after_view,
    )?;
    let forward = child_frames(&view);
    ensure!(
        same_frames(&forward, &[failed_crash.clone(), sibling_crash.clone()]),
        "Forward did not restore the sibling's crash page: frames={forward:?}"
    );
    let load_data = frame_load_data(&view)?;
    ensure!(
        load_data == error_data,
        "Forward did not restore the sibling's error page for the failed destination: {load_data:?}"
    );
    ensure!(
        identity(servo, &view, deadline)? == parent
            && delegate.active.get() == Some(parent)
            && delegate.generation.get() == ticket.generation
            && !delegate.crashed.get()
            && readiness(&delegate, parent) == ["dom-ready", "load-complete"],
        "Frame traversal changed the parent's scope"
    );
    group_notice(
        &delegate.frame_failures.borrow(),
        parent,
        &expected,
        failure,
    )?;
    // Reload replaces the parent, and both frames load their first documents again.
    view.reload();
    drive_until(servo, deadline, || {
        delegate.active.get().is_some_and(|id| id != parent)
    })?;
    wait_marker(servo, &view, deadline, FAILED_LOOP_PARENT)?;
    let reloaded = identity(servo, &view, deadline)?;
    ensure!(reloaded != parent, "Reload kept the parent scope");
    stale(scoped(servo, &view, deadline, parent, "'obsolete'")?)?;
    wait_text(
        servo,
        &view,
        deadline,
        reloaded,
        FAILED_LOOP_VIEW,
        &view_at(1, FAILED_LOOP_FIRST),
    )?;
    drive_until(servo, deadline, || {
        let frames = child_frames(&view);
        frames.len() == 2
            && frames
                .iter()
                .all(|frame| frame.live && frame.crash.is_none() && !frame.pending)
    })
    .map_err(|error| {
        anyhow::anyhow!(
            "Reload kept a crash page or a pending navigation: {error}; frames={:?}",
            child_frames(&view)
        )
    })?;
    load(
        servo,
        &view,
        deadline,
        "/after-frame-sibling-failed-loop-failure",
    )?;
    ensure!(
        delegate.held.borrow().is_empty(),
        "Unexpected withheld request"
    );
    text(
        scoped(
            servo,
            &parent_loop,
            deadline,
            parent_loop_document,
            "'parent-loop-survivor'",
        )?,
        parent_loop_document,
        "parent-loop-survivor",
    )?;
    let (survivor, survivor_document) = survivor;
    text(
        scoped(
            servo,
            survivor,
            deadline,
            survivor_document,
            "'frame-path-survivor'",
        )?,
        survivor_document,
        "frame-path-survivor",
    )?;
    ensure!(
        audit.calls.get() == 8,
        "Frame path recovery repeated callbacks"
    );
    Ok(format!(
        "{}, loaded frame failed while its sibling's navigation waited in the same event loop, parent kept its document, scope, and retained reply, one frame notice ({reason:?}) with the failed frame's current pipeline and the sibling's pending pipeline, 8 held parent callbacks completed, parent-loop popup kept scope, {}both frames got separate crash pages, the sibling's crash page replaced its current history entry and its load data named the failed destination, late response ignored, back reached the sibling's first document and forward restored its crash page, reload and new URL recover, survivor usable",
        failure.how(),
        if processes.is_some() {
            "the sibling's pending pipeline ran in a process apart from the parent's, "
        } else {
            ""
        }
    ))
}

// Frame groups: one failure that ends several frames of a surviving view. A view's frames
// share an event loop when they come from one site. The parent runs in another event loop.
const GROUP_HEALTHY: &str = "/child";
const GROUP_FIRST: &str = "/frame-group-first";
const GROUP_SECOND: &str = "/frame-group-second";
const NESTED_OUTER: &str = "/frame-nested-outer";
const NESTED_INNER: &str = "/frame-nested-inner";
const NESTED_CROSS_OUTER: &str = "/frame-nested-cross-outer";
const NESTED_CROSS_INNER: &str = "/frame-nested-cross-inner";
const NESTED_DEEP_OUTER: &str = "/frame-nested-deep-outer";
const NESTED_DEEP_MIDDLE: &str = "/frame-nested-deep-middle";
const INNER_ORIGIN: &str = "https://inner-site.invalid";
// The parent's view of its frames, one entry for each: the frame's URL, or the error that a
// cross-origin read raises with the number of frames that the cross-origin window reports.
const GROUP_VIEW: &str = "(() => { const out = []; for (let i = 0; i < frames.length; i++) { try { out.push(String(frames[i].location.href)); } catch (error) { out.push(error.name + ':' + frames[i].length); } } return out.join(','); })()";

#[derive(Clone, Copy, PartialEq)]
enum FrameGroup {
    // A healthy frame in the parent's event loop, then two cross-site siblings of one site.
    // The siblings share one event loop, and one failure ends both.
    Siblings,
    // A cross-site frame that contains a frame of its own site. Both run in one event loop,
    // so the inner frame's parent fails in the same failure.
    Nested,
    // A cross-site frame that contains a frame of a third site. The inner frame runs in an
    // event loop that the failure does not touch, and it closes with its failed parent.
    NestedCross,
}

impl FrameGroup {
    fn parent_path(self) -> &'static str {
        match self {
            Self::Siblings => "/frame-siblings-parent",
            Self::Nested => "/frame-nested-parent",
            Self::NestedCross => "/frame-nested-cross-parent",
        }
    }

    fn markup(self) -> String {
        match self {
            Self::Siblings => format!(
                "{FRAME_LISTENER}<iframe src='{GROUP_HEALTHY}'></iframe><iframe src='{FRAME_ORIGIN}{GROUP_FIRST}'></iframe><iframe src='{FRAME_ORIGIN}{GROUP_SECOND}'></iframe>"
            ),
            Self::Nested => {
                format!("{FRAME_LISTENER}<iframe src='{FRAME_ORIGIN}{NESTED_OUTER}'></iframe>")
            }
            Self::NestedCross => format!(
                "{FRAME_LISTENER}<iframe src='{FRAME_ORIGIN}{NESTED_CROSS_OUTER}'></iframe>"
            ),
        }
    }

    // Every frame of the view, the frames that share the failed event loop, and the outermost
    // of those.
    fn counts(self) -> (usize, usize, usize) {
        match self {
            Self::Siblings => (3, 2, 2),
            Self::Nested => (2, 2, 1),
            Self::NestedCross => (2, 1, 1),
        }
    }

    // The parent's view of its frames before the failure.
    fn before(self) -> String {
        match self {
            Self::Siblings => format!("{ORIGIN}{GROUP_HEALTHY},SecurityError:0,SecurityError:0"),
            Self::Nested | Self::NestedCross => "SecurityError:1".to_owned(),
        }
    }

    // The parent's view after the error pages load. A nested frame's parent no longer has frames.
    fn after(self) -> String {
        match self {
            Self::Siblings => self.before(),
            Self::Nested => "SecurityError:0".to_owned(),
            // The error page replaces the outer frame, and the inner frame closed with it.
            Self::NestedCross => "SecurityError:0".to_owned(),
        }
    }
}

// The constellation's record of one child frame of a view.
#[derive(Clone, Debug, PartialEq)]
struct ChildFrame {
    context: BrowsingContextId,
    parent: Option<BrowsingContextId>,
    pipeline: PipelineId,
    live: bool,
    crash: Option<String>,
    pending: bool,
    event_loop: Option<String>,
}

// Every child frame of the view, in no particular order. Page JavaScript cannot supply these values.
fn child_frames(view: &WebView) -> Vec<ChildFrame> {
    view.child_frames_for_document_scope_probe()
        .into_iter()
        .map(
            |(context, parent, pipeline, live, crash, pending, event_loop)| ChildFrame {
                context,
                parent,
                pipeline,
                live,
                crash,
                pending,
                event_loop,
            },
        )
        .collect()
}

// The child frames that no other child frame holds: the view's own frames, without the frames of
// a `javascript:` URL result.
fn outer_frames(view: &WebView) -> Vec<ChildFrame> {
    let frames = child_frames(view);
    frames
        .iter()
        .filter(|frame| {
            !frames
                .iter()
                .any(|other| Some(other.context) == frame.parent)
        })
        .cloned()
        .collect()
}

// The frame site's requests as the layout expects them. The nested result's image and its frame's
// first page load together, so that layout compares them in any order.
fn requests_match(path: FramePath, actual: &[(String, bool)], expected: &[(String, bool)]) -> bool {
    let mut actual = actual.to_vec();
    let mut expected = expected.to_vec();
    if path.nested() {
        actual.sort();
        expected.sort();
    }
    actual == expected
}

fn same_frames(left: &[ChildFrame], right: &[ChildFrame]) -> bool {
    left.len() == right.len() && left.iter().all(|frame| right.contains(frame))
}

// One notice lists every outermost failed frame of the group, in any order. A frame inside a
// failed frame is no entry.
fn group_notice(
    notices: &[FrameFailure],
    parent: DocumentIdentity,
    frames: &[FailedFrame],
    failure: ParseFailure,
) -> Result<()> {
    ensure!(
        notices.len() == 1
            && notices[0].document == Some(parent)
            && notices[0].frames.len() == frames.len()
            && frames.iter().all(|frame| notices[0].frames.contains(frame))
            && failure.reported(&notices[0].reason),
        "Unexpected frame failure notices: {notices:?}; expected {frames:?} for {parent:?}"
    );
    Ok(())
}

// Fail the event loop that several frames of one view share, and check the contained result.
#[allow(clippy::too_many_arguments)]
fn frame_group_failure(
    servo: &Servo,
    context: Rc<dyn RenderingContext>,
    deadline: Instant,
    engine_errors: &BackendErrors,
    multiprocess: bool,
    survivor: (&WebView, DocumentIdentity),
    group: FrameGroup,
    failure: ParseFailure,
) -> Result<String> {
    let reason = failure.reason();
    let parent_path = group.parent_path();
    let (frame_count, failed_count, outermost_count) = group.counts();
    let delegate = Rc::new(Delegate::default());
    *delegate.frame_markup.borrow_mut() = Some((parent_path.into(), group.markup()));
    let view = WebViewBuilder::new(servo, context.clone())
        .url(url::Url::parse(&format!("{ORIGIN}{parent_path}"))?)
        .delegate(delegate.clone())
        .build();
    drive_until(servo, deadline, || delegate.active.get().is_some())?;
    wait_marker(servo, &view, deadline, parent_path)?;
    let parent = identity(servo, &view, deadline)?;
    // The parent's load event waits for every frame, including a frame's own frames.
    drive_until(servo, deadline, || {
        readiness(&delegate, parent).contains(&"load-complete")
    })?;
    wait_text(servo, &view, deadline, parent, GROUP_VIEW, &group.before())?;
    ensure!(
        delegate.active.get() == Some(parent)
            && readiness(&delegate, parent) == ["dom-ready", "load-complete"],
        "Unexpected parent lifecycle before the group failure: {:?}",
        readiness(&delegate, parent)
    );
    ensure!(
        view.crash_pending_script_thread_for_document_scope_probe()
            .is_none(),
        "A frame navigation created a pending top-level pipeline"
    );
    // The failed frames are those that share the newest frame's event loop.
    let before = child_frames(&view);
    let (newest, _) = frame_ids(&view)?;
    let failed_loop = before
        .iter()
        .find(|frame| frame.context == newest)
        .and_then(|frame| frame.event_loop.clone());
    ensure!(
        failed_loop.is_some()
            && before.len() == frame_count
            && before
                .iter()
                .all(|frame| frame.live && frame.crash.is_none() && !frame.pending),
        "Unexpected child frames before the failure: {before:?}"
    );
    let failed: Vec<ChildFrame> = before
        .iter()
        .filter(|frame| frame.event_loop == failed_loop)
        .cloned()
        .collect();
    // A failed frame whose own parent also failed closes with that parent.
    let outermost: Vec<ChildFrame> = failed
        .iter()
        .filter(|frame| {
            !failed
                .iter()
                .any(|other| Some(other.context) == frame.parent)
        })
        .cloned()
        .collect();
    // A frame inside an outermost failed frame closes with it, whatever its event loop.
    let inner: Vec<ChildFrame> = before
        .iter()
        .filter(|frame| {
            !outermost.contains(frame)
                && outermost
                    .iter()
                    .any(|outer| Some(outer.context) == frame.parent)
        })
        .cloned()
        .collect();
    let healthy: Vec<ChildFrame> = before
        .iter()
        .filter(|frame| !outermost.contains(frame) && !inner.contains(frame))
        .cloned()
        .collect();
    let closing: Vec<ChildFrame> = outermost.iter().chain(inner.iter()).cloned().collect();
    ensure!(
        failed.len() == failed_count
            && outermost.len() == outermost_count
            && healthy.iter().all(|frame| frame.event_loop != failed_loop),
        "Unexpected failed frames: failed={failed:?}, outermost={outermost:?}, healthy={healthy:?}"
    );
    let expected: Vec<FailedFrame> = outermost
        .iter()
        .map(|frame| frame_at(parent, true, &steps_to(&before, frame, frame.pipeline)))
        .collect();
    // This popup's `about:blank` document shares the parent's event loop.
    let (parent_loop, parent_loop_delegate, parent_loop_document) =
        open_popup(servo, &view, &delegate, context.clone(), deadline, parent)?;
    let processes = if multiprocess {
        let host = std::process::id();
        let parent_process = view.content_process_id_for_document_scope_probe();
        let failed_process = view.frame_content_process_id_for_document_scope_probe();
        ensure!(
            parent_process != host
                && parent_loop.content_process_id_for_document_scope_probe() == parent_process
                && failed_process != host
                && failed_process != parent_process
                && survivor.0.content_process_id_for_document_scope_probe() != failed_process,
            "The failed frames did not run in a process of their own"
        );
        Some((parent_process, failed_process))
    } else {
        None
    };
    let ticket = delegate.ticket(parent)?;
    let reply = scoped(servo, &view, deadline, parent, "'before-group-failure'")?;
    ensure!(reply.is_ok(), "Frame group control failed");
    let parent_loop_ticket = parent_loop_delegate.ticket(parent_loop_document)?;
    let parent_loop_reply = scoped(
        servo,
        &parent_loop,
        deadline,
        parent_loop_document,
        "'parent-loop-retained'",
    )?;
    ensure!(
        parent_loop_reply.is_ok(),
        "Parent-loop popup control failed"
    );
    // Every failed frame has lost its pipeline, or its whole browsing context.
    let gone = |frames: &[ChildFrame]| {
        closing.iter().all(|old| {
            frames
                .iter()
                .find(|frame| frame.context == old.context)
                .is_none_or(|frame| frame.pipeline == old.pipeline && !frame.live)
        })
    };
    let mut separate = None;
    // Hold the parent's script thread, so its callbacks cannot complete, and no frame can
    // navigate, until the constellation has handled the failure.
    let (audit, handled, held) = view.with_paused_script_for_document_scope_probe(|| {
        let audit = CleanupAudit::queue(&view, Some(parent), &delegate, true);
        match failure {
            ParseFailure::ScriptThread => {
                separate = view.crash_frame_script_thread_for_document_scope_probe();
            }
            ParseFailure::ProcessExit => {
                view.with_terminating_frame_content_process_for_document_scope_probe(|| ())
            }
            ParseFailure::ProcessKill => {
                view.with_killed_frame_content_process_for_document_scope_probe(|| ())
            }
            ParseFailure::Send | ParseFailure::DeadThreadSend | ParseFailure::DeadProcessSend => {
                unreachable!("Frame groups do not cover a failed send")
            }
        }
        let barrier = deadline.min(Instant::now() + Duration::from_secs(4));
        // A revocation of the parent also ends this wait, so the check below reports it.
        let handled = drive_until(servo, barrier, || {
            gone(&child_frames(&view)) || audit.calls.get() > 0 || delegate.crashed.get()
        })
        .and_then(|()| settle(servo, barrier, 200));
        let held = (
            audit.calls.get(),
            delegate.active.get(),
            delegate.crash_reasons.borrow().clone(),
            child_frames(&view),
            delegate.frame_failures.borrow().clone(),
        );
        (audit, handled, held)
    });
    ensure!(
        failure == ParseFailure::ProcessExit
            || failure == ParseFailure::ProcessKill
            || separate == Some(true),
        "Probe did not reach a frame pipeline in a separate event loop: {separate:?}"
    );
    handled.map_err(|error| {
        anyhow::anyhow!(
            "The frames' {} was not handled within the barrier: {error}; frames={:?}",
            failure.how(),
            child_frames(&view),
        )
    })?;
    let (calls, active, crashes, frames_held, notices) = held;
    ensure!(
        (calls, active, crashes.as_slice()) == (0, Some(parent), &[][..]),
        "The frames' {} revoked the healthy parent: calls={calls}, active={active:?}, crashes={crashes:?}",
        failure.how()
    );
    // One engine notice names every outermost failed frame. It precedes the frames' crash
    // navigations, which wait for the parent.
    group_notice(&notices, parent, &expected, failure)?;
    ensure!(
        gone(&frames_held) && healthy.iter().all(|frame| frames_held.contains(frame)),
        "The failed frame pipelines were not closed, or a healthy frame changed: {frames_held:?}"
    );
    // The parent's held callbacks then complete in the same document.
    drive_until(servo, deadline, || audit.calls.get() == 8)?;
    audit.check_completed(parent)?;
    ensure!(
        parent_loop_delegate.active.get() == Some(parent_loop_document)
            && parent_loop_delegate.generation.get() == parent_loop_ticket.generation
            && !parent_loop_delegate.crashed.get(),
        "The failure revoked a document in the parent's event loop"
    );
    ensure!(
        parent_loop_delegate.deliver(parent_loop_ticket, parent_loop_reply),
        "The parent loop's retained reply lost its scope"
    );
    // Each outermost failed frame shows an error state in a new pipeline.
    let mut crashed = Vec::new();
    drive_until(servo, deadline, || {
        let frames = child_frames(&view);
        crashed = outermost
            .iter()
            .filter_map(|old| {
                frames
                    .iter()
                    .find(|frame| {
                        frame.context == old.context
                            && frame.pipeline != old.pipeline
                            && frame.live
                            && !frame.pending
                            && frame.crash.is_some()
                    })
                    .cloned()
            })
            .collect();
        crashed.len() == outermost.len()
    })
    .map_err(|error| {
        anyhow::anyhow!(
            "The failed frames did not activate new pipelines: {error}; frames={:?}",
            child_frames(&view)
        )
    })?;
    let after = child_frames(&view);
    ensure!(
        after.len() == healthy.len() + outermost.len()
            && healthy.iter().all(|frame| after.contains(frame))
            && crashed.iter().all(|frame| {
                frame
                    .crash
                    .as_deref()
                    .is_some_and(|crash| crash.starts_with(reason))
                    && frame.event_loop != failed_loop
                    && closing.iter().all(|old| old.pipeline != frame.pipeline)
            })
            && crashed
                .iter()
                .enumerate()
                .all(|(index, frame)| crashed[..index]
                    .iter()
                    .all(|other| other.pipeline != frame.pipeline))
            && inner
                .iter()
                .all(|old| after.iter().all(|frame| frame.context != old.context)),
        "The failed frames did not get crash pages, or a frame inside a failed frame remained: {after:?}"
    );
    // The parent's load event is not repeated, and its readiness does not change.
    wait_text(servo, &view, deadline, parent, GROUP_VIEW, &group.after())?;
    ensure!(
        readiness(&delegate, parent) == ["dom-ready", "load-complete"]
            && delegate.active.get() == Some(parent)
            && delegate.generation.get() == ticket.generation
            && !delegate.crashed.get()
            && view.pending_evaluations_for_document_scope_probe() == 0,
        "The parent did not keep its document: readiness={:?}, active={:?}, crashes={:?}",
        readiness(&delegate, parent),
        delegate.active.get(),
        delegate.crash_reasons.borrow()
    );
    ensure!(
        delegate.deliver(ticket, reply),
        "The parent's retained reply lost its scope"
    );
    if let Some((parent_process, failed_process)) = processes {
        let crash_process = view.frame_content_process_id_for_document_scope_probe();
        ensure!(
            crash_process != parent_process
                && crash_process != failed_process
                && crash_process != std::process::id(),
            "The newest frame's crash page did not run in a new content process"
        );
    }
    // Nothing later changes the frames, the parent, or the notice.
    let errors_before = engine_errors.0.borrow().len();
    ensure!(
        delegate.held.borrow().is_empty(),
        "Unexpected withheld request"
    );
    settle(servo, deadline, 300)?;
    ensure!(
        identity(servo, &view, deadline)? == parent
            && same_frames(&child_frames(&view), &after)
            && readiness(&delegate, parent) == ["dom-ready", "load-complete"]
            && delegate.crash_reasons.borrow().is_empty()
            && !parent_loop_delegate.crashed.get(),
        "The parent or a frame changed after the crash pages loaded: frames={:?}",
        child_frames(&view)
    );
    text(
        scoped(servo, &view, deadline, parent, GROUP_VIEW)?,
        parent,
        &group.after(),
    )?;
    let late_errors = engine_errors.0.borrow()[errors_before..].to_vec();
    ensure!(
        late_errors.is_empty(),
        "The settled frames raised engine errors: {late_errors:?}"
    );
    // Only the parent receives a frame notice, and only once.
    group_notice(
        &delegate.frame_failures.borrow(),
        parent,
        &expected,
        failure,
    )?;
    no_frame_notice("parent-loop popup", &parent_loop_delegate)?;
    // Reload replaces the parent, and every frame loads again. A new URL recovers.
    view.reload();
    drive_until(servo, deadline, || {
        delegate.active.get().is_some_and(|id| id != parent)
    })?;
    wait_marker(servo, &view, deadline, parent_path)?;
    let reloaded = identity(servo, &view, deadline)?;
    ensure!(reloaded != parent, "Reload kept the parent scope");
    stale(scoped(servo, &view, deadline, parent, "'obsolete'")?)?;
    wait_text(
        servo,
        &view,
        deadline,
        reloaded,
        GROUP_VIEW,
        &group.before(),
    )?;
    drive_until(servo, deadline, || {
        let frames = child_frames(&view);
        frames.len() == frame_count
            && frames
                .iter()
                .all(|frame| frame.live && frame.crash.is_none() && !frame.pending)
    })
    .map_err(|error| {
        anyhow::anyhow!(
            "Reload kept a crash page: {error}; frames={:?}",
            child_frames(&view)
        )
    })?;
    load(
        servo,
        &view,
        deadline,
        match group {
            FrameGroup::Siblings => "/after-frame-siblings-failure",
            FrameGroup::Nested => "/after-frame-nested-failure",
            FrameGroup::NestedCross => "/after-frame-nested-cross-failure",
        },
    )?;
    text(
        scoped(
            servo,
            &parent_loop,
            deadline,
            parent_loop_document,
            "'parent-loop-survivor'",
        )?,
        parent_loop_document,
        "parent-loop-survivor",
    )?;
    let (survivor, survivor_document) = survivor;
    text(
        scoped(
            servo,
            survivor,
            deadline,
            survivor_document,
            "'frame-group-survivor'",
        )?,
        survivor_document,
        "frame-group-survivor",
    )?;
    ensure!(
        audit.calls.get() == 8,
        "Frame group recovery repeated callbacks"
    );
    let detail = match group {
        FrameGroup::Siblings => {
            "a healthy frame in the parent's event loop and two sibling frames in one failed event loop, the healthy frame kept its pipeline, both siblings got separate crash pages"
        }
        FrameGroup::Nested => {
            "a frame and the frame inside it in one failed event loop, only the outer frame got a crash page, the inner frame's browsing context closed with it"
        }
        FrameGroup::NestedCross => {
            "a frame and a frame inside it that runs in another, healthy event loop, only the outer frame got a crash page, the inner frame's browsing context closed with it"
        }
    };
    Ok(format!(
        "{}, parent kept its document, scope, and retained reply, one frame notice naming {} outermost failed {} ({:?}), 8 held parent callbacks completed, parent-loop popup kept scope, {detail}, reload and new URL recover, survivor usable",
        failure.how(),
        outermost.len(),
        if outermost.len() == 1 {
            "frame"
        } else {
            "frames"
        },
        notices[0].reason,
    ))
}

const HEALTHY_FRAME_PARENT: &str = "/frame-healthy-frame-parent";

enum NestedFrameDepth {
    TwoSteps,
    ThreeSteps,
}

// The nested leaf runs in a separate event loop from its healthy ancestors. A popup of the
// leaf's site fails that event loop, because the frame failure probes reach only direct children.
// The host holds a popup in the ancestors' event loop to delay the leaf's crash navigation.
#[allow(clippy::too_many_arguments)]
fn frame_in_healthy_frame_failure(
    servo: &Servo,
    context: Rc<dyn RenderingContext>,
    deadline: Instant,
    engine_errors: &BackendErrors,
    multiprocess: bool,
    survivor: (&WebView, DocumentIdentity),
    depth: NestedFrameDepth,
    failure: ParseFailure,
) -> Result<String> {
    ensure!(!failure.is_send(), "Only frame paths cover a failed send");
    let reason = failure.reason();
    let outer_path = match depth {
        NestedFrameDepth::TwoSteps => NESTED_CROSS_OUTER,
        NestedFrameDepth::ThreeSteps => NESTED_DEEP_OUTER,
    };
    let delegate = Rc::new(Delegate::default());
    *delegate.frame_markup.borrow_mut() = Some((
        HEALTHY_FRAME_PARENT.into(),
        format!("{FRAME_LISTENER}<iframe src='{FRAME_ORIGIN}{outer_path}'></iframe>"),
    ));
    let view = WebViewBuilder::new(servo, context.clone())
        .url(url::Url::parse(&format!("{ORIGIN}{HEALTHY_FRAME_PARENT}"))?)
        .delegate(delegate.clone())
        .build();
    drive_until(servo, deadline, || delegate.active.get().is_some())?;
    wait_marker(servo, &view, deadline, HEALTHY_FRAME_PARENT)?;
    let parent = identity(servo, &view, deadline)?;
    drive_until(servo, deadline, || {
        readiness(&delegate, parent).contains(&"load-complete")
    })?;
    wait_text(
        servo,
        &view,
        deadline,
        parent,
        GROUP_VIEW,
        "SecurityError:1",
    )?;
    // The outer frame is the parent's only direct child. Read each expected descendant from
    // the frame probe before the failure, independently of the notice's path.
    let before = child_frames(&view);
    let (outer_context, _) = frame_ids(&view)?;
    let outer = before
        .iter()
        .find(|frame| frame.context == outer_context)
        .with_context(|| format!("Outer frame missing before the failure: {before:?}"))?;
    let child_of = |ancestor: &ChildFrame| {
        before
            .iter()
            .find(|frame| frame.parent == Some(ancestor.context))
            .with_context(|| format!("Child of {:?} missing in {before:?}", ancestor.context))
    };
    let child = child_of(outer)?;
    let (ancestors, inner) = match depth {
        NestedFrameDepth::TwoSteps => (vec![outer], child),
        NestedFrameDepth::ThreeSteps => (vec![outer, child], child_of(child)?),
    };
    let frame_count = ancestors.len() + 1;
    ensure!(
        before.len() == frame_count
            && before
                .iter()
                .all(|frame| frame.live && frame.crash.is_none() && !frame.pending)
            && outer.event_loop.is_some()
            && ancestors
                .iter()
                .all(|frame| frame.event_loop == outer.event_loop)
            && inner.event_loop.is_some()
            && outer.event_loop != inner.event_loop,
        "The frames did not run in separate event loops: {before:?}"
    );
    let steps: Vec<_> = ancestors
        .iter()
        .copied()
        .chain([inner])
        .map(|frame| (frame.context, frame.pipeline))
        .collect();
    let failed_frame = frame_at(parent, true, &steps);
    // This popup loads the outer frame's site, and the next loads the inner frame's site.
    let (outer_loop, outer_loop_delegate, _) =
        open_popup(servo, &view, &delegate, context.clone(), deadline, parent)?;
    outer_loop.load(url::Url::parse(&format!("{FRAME_ORIGIN}{FRAME_SIBLING}"))?);
    wait_marker(servo, &outer_loop, deadline, FRAME_SIBLING)?;
    let outer_loop_document = identity(servo, &outer_loop, deadline)?;
    let (inner_loop, inner_loop_delegate, _) =
        open_popup(servo, &view, &delegate, context.clone(), deadline, parent)?;
    inner_loop.load(url::Url::parse(&format!(
        "{INNER_ORIGIN}{NESTED_CROSS_INNER}"
    ))?);
    wait_marker(servo, &inner_loop, deadline, NESTED_CROSS_INNER)?;
    let inner_loop_document = identity(servo, &inner_loop, deadline)?;
    // This popup's `about:blank` document shares the parent's event loop.
    let (parent_loop, parent_loop_delegate, parent_loop_document) =
        open_popup(servo, &view, &delegate, context.clone(), deadline, parent)?;
    let processes = if multiprocess {
        let host = std::process::id();
        let parent_process = view.content_process_id_for_document_scope_probe();
        let outer_process = view.frame_content_process_id_for_document_scope_probe();
        let inner_process = inner_loop.content_process_id_for_document_scope_probe();
        ensure!(
            parent_process != host
                && outer_process != host
                && outer_process != parent_process
                && inner_process != host
                && inner_process != parent_process
                && inner_process != outer_process
                && outer_loop.content_process_id_for_document_scope_probe() == outer_process
                && parent_loop.content_process_id_for_document_scope_probe() == parent_process
                && survivor.0.content_process_id_for_document_scope_probe() != inner_process,
            "The parent, outer frame, and inner frame did not run in processes of their own"
        );
        Some((parent_process, outer_process, inner_process))
    } else {
        None
    };
    let ticket = delegate.ticket(parent)?;
    let reply = scoped(servo, &view, deadline, parent, "'before-inner-failure'")?;
    ensure!(reply.is_ok(), "Healthy frame control failed");
    let parent_loop_ticket = parent_loop_delegate.ticket(parent_loop_document)?;
    let parent_loop_reply = scoped(
        servo,
        &parent_loop,
        deadline,
        parent_loop_document,
        "'parent-loop-retained'",
    )?;
    ensure!(
        parent_loop_reply.is_ok(),
        "Parent-loop popup control failed"
    );
    let outer_loop_ticket = outer_loop_delegate.ticket(outer_loop_document)?;
    let outer_loop_reply = scoped(
        servo,
        &outer_loop,
        deadline,
        outer_loop_document,
        "'outer-loop-retained'",
    )?;
    ensure!(outer_loop_reply.is_ok(), "Outer-loop popup control failed");
    let inner_loop_ticket = inner_loop_delegate.ticket(inner_loop_document)?;
    let inner_loop_reply = scoped(
        servo,
        &inner_loop,
        deadline,
        inner_loop_document,
        "'inner-loop-retained'",
    )?;
    ensure!(inner_loop_reply.is_ok(), "Inner-loop popup control failed");
    let gone = |frames: &[ChildFrame]| {
        frames.iter().any(|frame| {
            frame.context == inner.context && frame.pipeline == inner.pipeline && !frame.live
        })
    };
    // The outer-site popup shares the script thread of the failed frame's parent. Hold that
    // thread until the constellation sends the notice and closes the failed pipeline.
    let (outer_audit, inner_audit, handled, held) = outer_loop
        .with_paused_script_for_document_scope_probe(|| {
            let outer_audit = CleanupAudit::queue(
                &outer_loop,
                Some(outer_loop_document),
                &outer_loop_delegate,
                true,
            );
            let queue_inner = || {
                CleanupAudit::queue(
                    &inner_loop,
                    Some(inner_loop_document),
                    &inner_loop_delegate,
                    true,
                )
            };
            let inner_audit = match failure {
                ParseFailure::ScriptThread => {
                    inner_loop.crash_script_thread_for_document_scope_probe();
                    queue_inner()
                }
                ParseFailure::ProcessExit => inner_loop
                    .with_terminating_content_process_for_document_scope_probe(queue_inner),
                ParseFailure::ProcessKill => {
                    inner_loop.with_killed_content_process_for_document_scope_probe(queue_inner)
                }
                ParseFailure::Send
                | ParseFailure::DeadThreadSend
                | ParseFailure::DeadProcessSend => {
                    unreachable!("Only frame paths cover a failed send")
                }
            };
            let barrier = deadline.min(Instant::now() + Duration::from_secs(4));
            // A revocation of the parent or the outer frame's popup also ends this wait, so
            // the check below reports it.
            let handled = drive_until(servo, barrier, || {
                inner_audit.calls.get() == 8
                    && (gone(&child_frames(&view))
                        || outer_audit.calls.get() > 0
                        || outer_loop_delegate.crashed.get()
                        || delegate.crashed.get())
            })
            .and_then(|()| settle(servo, barrier, 200));
            let held = (
                outer_audit.calls.get(),
                outer_loop_delegate.active.get(),
                outer_loop_delegate.crash_reasons.borrow().clone(),
                delegate.active.get(),
                delegate.crash_reasons.borrow().clone(),
                child_frames(&view),
                delegate.frame_failures.borrow().clone(),
            );
            (outer_audit, inner_audit, handled, held)
        });
    handled.map_err(|error| {
        anyhow::anyhow!(
            "The inner frame's {} was not handled within the barrier: {error}; frames={:?}",
            failure.how(),
            child_frames(&view)
        )
    })?;
    let (outer_calls, outer_active, outer_crashes, active, crashes, frames_held, notices) = held;
    ensure!(
        (outer_calls, outer_active, outer_crashes.as_slice())
            == (0, Some(outer_loop_document), &[][..])
            && (active, crashes.as_slice()) == (Some(parent), &[][..]),
        "The inner frame's {} revoked a healthy document: calls={outer_calls}, active={active:?}, crashes={crashes:?}",
        failure.how()
    );
    frame_notice(&notices, parent, &failed_frame, failure)?;
    ensure!(
        gone(&frames_held) && ancestors.iter().all(|frame| frames_held.contains(frame)),
        "The inner frame pipeline was not closed, or an ancestor frame changed: {frames_held:?}"
    );
    // The outer frame's held callbacks complete in the same document.
    drive_until(servo, deadline, || outer_audit.calls.get() == 8)?;
    outer_audit.check_completed(outer_loop_document)?;
    // The inner-site popup's own top-level document ran in the failed event loop.
    inner_audit.check()?;
    drive_until(servo, deadline, || inner_loop_delegate.crashed.get())?;
    ensure!(
        inner_loop_delegate.crash_reasons.borrow().as_slice() == [reason]
            && inner_loop.pending_evaluations_for_document_scope_probe() == 0,
        "Unexpected inner-loop popup failure notifications: {:?}",
        inner_loop_delegate.crash_reasons.borrow()
    );
    inner_loop_delegate.reject(inner_loop_ticket, inner_loop_reply)?;
    ensure!(
        parent_loop_delegate.active.get() == Some(parent_loop_document)
            && parent_loop_delegate.generation.get() == parent_loop_ticket.generation
            && !parent_loop_delegate.crashed.get()
            && outer_loop_delegate.generation.get() == outer_loop_ticket.generation
            && !outer_loop_delegate.crashed.get(),
        "The failure revoked a document in a healthy event loop"
    );
    ensure!(
        parent_loop_delegate.deliver(parent_loop_ticket, parent_loop_reply)
            && outer_loop_delegate.deliver(outer_loop_ticket, outer_loop_reply),
        "A retained reply of a healthy event loop lost its scope"
    );
    // The inner frame gets Servo's error page in a new pipeline and event loop.
    let mut crashed = None;
    drive_until(servo, deadline, || {
        crashed = child_frames(&view).into_iter().find(|frame| {
            frame.context == inner.context
                && frame.pipeline != inner.pipeline
                && frame.live
                && !frame.pending
                && frame.crash.is_some()
        });
        crashed.is_some()
    })
    .map_err(|error| {
        anyhow::anyhow!(
            "The inner frame did not activate a new pipeline: {error}; frames={:?}",
            child_frames(&view)
        )
    })?;
    let crashed = crashed.unwrap();
    let after = child_frames(&view);
    ensure!(
        crashed
            .crash
            .as_deref()
            .is_some_and(|crash| crash.starts_with(reason))
            && crashed.event_loop != inner.event_loop
            && crashed.parent == inner.parent
            && after.len() == frame_count
            && ancestors.iter().all(|frame| after.contains(frame)),
        "The inner frame did not get a crash page, or an ancestor frame changed: {after:?}"
    );
    if let Some((parent_process, outer_process, inner_process)) = processes {
        ensure!(
            view.content_process_id_for_document_scope_probe() == parent_process
                && view.frame_content_process_id_for_document_scope_probe() == outer_process
                && inner_process != outer_process,
            "A healthy document changed process"
        );
    }
    // The parent's load event is not repeated, and its readiness does not change.
    wait_text(
        servo,
        &view,
        deadline,
        parent,
        GROUP_VIEW,
        "SecurityError:1",
    )?;
    ensure!(
        readiness(&delegate, parent) == ["dom-ready", "load-complete"]
            && delegate.active.get() == Some(parent)
            && delegate.generation.get() == ticket.generation
            && !delegate.crashed.get()
            && view.pending_evaluations_for_document_scope_probe() == 0,
        "The parent did not keep its document: readiness={:?}, active={:?}, crashes={:?}",
        readiness(&delegate, parent),
        delegate.active.get(),
        delegate.crash_reasons.borrow()
    );
    ensure!(
        delegate.deliver(ticket, reply),
        "The parent's retained reply lost its scope"
    );
    // Nothing later changes the frames, the parent, or the notice.
    let errors_before = engine_errors.0.borrow().len();
    settle(servo, deadline, 300)?;
    ensure!(
        identity(servo, &view, deadline)? == parent
            && same_frames(&child_frames(&view), &after)
            && delegate.crash_reasons.borrow().is_empty()
            && !outer_loop_delegate.crashed.get()
            && !parent_loop_delegate.crashed.get(),
        "A document or frame changed after the crash page loaded: frames={:?}",
        child_frames(&view)
    );
    let late_errors = engine_errors.0.borrow()[errors_before..].to_vec();
    ensure!(
        late_errors.is_empty(),
        "The settled frames raised engine errors: {late_errors:?}"
    );
    frame_notice(
        &delegate.frame_failures.borrow(),
        parent,
        &failed_frame,
        failure,
    )?;
    no_frame_notice("parent-loop popup", &parent_loop_delegate)?;
    no_frame_notice("outer-site popup", &outer_loop_delegate)?;
    no_frame_notice("inner-site popup", &inner_loop_delegate)?;
    // Reload replaces the top-level document, and all frames load again. A new URL recovers.
    view.reload();
    drive_until(servo, deadline, || {
        delegate.active.get().is_some_and(|id| id != parent)
    })?;
    wait_marker(servo, &view, deadline, HEALTHY_FRAME_PARENT)?;
    let reloaded = identity(servo, &view, deadline)?;
    ensure!(reloaded != parent, "Reload kept the parent scope");
    stale(scoped(servo, &view, deadline, parent, "'obsolete'")?)?;
    drive_until(servo, deadline, || {
        let frames = child_frames(&view);
        frames.len() == frame_count
            && frames
                .iter()
                .all(|frame| frame.live && frame.crash.is_none() && !frame.pending)
    })
    .map_err(|error| {
        anyhow::anyhow!(
            "Reload kept a crash page: {error}; frames={:?}",
            child_frames(&view)
        )
    })?;
    load(servo, &view, deadline, "/after-frame-healthy-frame-failure")?;
    // The inner-site popup recovers with a new URL.
    stale(scoped(
        servo,
        &inner_loop,
        deadline,
        inner_loop_document,
        "'obsolete'",
    )?)?;
    load(
        servo,
        &inner_loop,
        deadline,
        "/after-frame-healthy-frame-popup-failure",
    )?;
    let inner_recovered = identity(servo, &inner_loop, deadline)?;
    text(
        scoped(
            servo,
            &inner_loop,
            deadline,
            inner_recovered,
            "'inner-loop-recovered'",
        )?,
        inner_recovered,
        "inner-loop-recovered",
    )?;
    for (popup, document, name) in [
        (&parent_loop, parent_loop_document, "parent-loop"),
        (&outer_loop, outer_loop_document, "outer-loop"),
    ] {
        text(
            scoped(
                servo,
                popup,
                deadline,
                document,
                &format!("'{name}-survivor'"),
            )?,
            document,
            &format!("{name}-survivor"),
        )?;
    }
    let (survivor, survivor_document) = survivor;
    text(
        scoped(
            servo,
            survivor,
            deadline,
            survivor_document,
            "'healthy-frame-survivor'",
        )?,
        survivor_document,
        "healthy-frame-survivor",
    )?;
    ensure!(
        outer_audit.calls.get() == 8 && inner_audit.calls.get() == 8,
        "Healthy frame recovery repeated callbacks"
    );
    let reason = &notices[0].reason;
    Ok(match depth {
        NestedFrameDepth::TwoSteps => format!(
            "{}, parent and outer frame kept their documents, scopes, and retained replies, one frame notice ({reason:?}) that names the parent and the failed frame inside the outer frame, 8 held outer-frame callbacks completed, inner-site popup revoked before 8 callbacks, the inner frame got a crash page in a new event loop under the unchanged outer frame, reload and new URL recover, survivor usable",
            failure.how(),
        ),
        NestedFrameDepth::ThreeSteps => format!(
            "{}, one frame notice ({reason:?}) with three ordered steps from the active document, both ancestor frames kept their pipelines, the leaf got a crash page in a new event loop, reload and new URL recover, survivor usable",
            failure.how(),
        ),
    })
}

// The `History` layout, but the parent of the failed frame is itself a frame, whose document is at
// `about:blank`: the top-level page holds an iframe, the host builds that frame's document as in
// the `about:blank` parent layout, and the cross-site frame is inside it. The frame's script
// thread unwinds. The top-level document and the `about:blank` frame must keep their documents,
// and no traversal may build the `about:blank` frame again. With `sandboxed`, the middle iframe
// has a sandbox attribute that keeps its origin, and the host navigates it to `about:blank`.
const BLANK_FRAME_PARENT: &str = "/frame-blank-frame-parent";
const SANDBOXED_BLANK_FRAME_PARENT: &str = "/frame-sandboxed-blank-frame-parent";

#[allow(clippy::too_many_arguments)]
fn frame_in_blank_frame_history_failure(
    servo: &Servo,
    context: Rc<dyn RenderingContext>,
    deadline: Instant,
    multiprocess: bool,
    survivor: (&WebView, DocumentIdentity),
    sandboxed: bool,
) -> Result<String> {
    let failure = ParseFailure::ScriptThread;
    let (parent_path, sandbox) = if sandboxed {
        (
            SANDBOXED_BLANK_FRAME_PARENT,
            "sandbox='allow-scripts allow-same-origin' ",
        )
    } else {
        (BLANK_FRAME_PARENT, "")
    };
    let delegate = Rc::new(Delegate::default());
    *delegate.frame_markup.borrow_mut() = Some((
        parent_path.into(),
        format!("<iframe {sandbox}{FRAME_LOADS}></iframe>"),
    ));
    let view = WebViewBuilder::new(servo, context.clone())
        .url(url::Url::parse(&format!("{ORIGIN}{parent_path}"))?)
        .delegate(delegate.clone())
        .build();
    drive_until(servo, deadline, || delegate.active.get().is_some())?;
    wait_marker(servo, &view, deadline, parent_path)?;
    let parent = identity(servo, &view, deadline)?;
    drive_until(servo, deadline, || {
        readiness(&delegate, parent).contains(&"load-complete")
    })?;
    // The host evaluates only in the top-level document, so it reaches the middle frame's
    // document through `eval` in that frame's window.
    let in_frame = |script: &str| format!("frames[0].eval({script:?})");
    let frame_of = |context: BrowsingContextId| {
        child_frames(&view)
            .into_iter()
            .find(|frame| frame.context == context)
    };
    let (middle_context, _) = frame_ids(&view)?;
    let initial = frame_of(middle_context).context("The middle frame is missing")?;
    text(
        scoped(
            servo,
            &view,
            deadline,
            parent,
            &in_frame(BLANK_PARENT_STATE),
        )?,
        parent,
        &format!("about:blank|{ORIGIN}|undefined|undefined|1"),
    )
    .context("The frame's initial about:blank before the build")?;
    // The top-level document counts the middle iframe's load events. A rebuilt frame would add one.
    let middle_loads = if sandboxed { "2" } else { "1" };
    if sandboxed {
        text(
            scoped(
                servo,
                &view,
                deadline,
                parent,
                "document.querySelector('iframe').src = 'about:blank'; 'navigating'",
            )?,
            parent,
            "navigating",
        )?;
        drive_until(servo, deadline, || {
            frame_of(middle_context).is_some_and(|frame| {
                frame.pipeline != initial.pipeline && frame.live && !frame.pending
            })
        })
        .map_err(|error| {
            anyhow::anyhow!(
                "The sandboxed frame did not navigate to about:blank: {error}; frames={:?}",
                child_frames(&view)
            )
        })?;
    }
    wait_text(
        servo,
        &view,
        deadline,
        parent,
        "String(window.frameLoads)",
        middle_loads,
    )?;
    text(
        scoped(
            servo,
            &view,
            deadline,
            parent,
            &in_frame(&FramePath::BlankParent.blank_build()),
        )?,
        parent,
        "built",
    )?;
    let middle = frame_of(middle_context).context("The about:blank frame is missing")?;
    ensure!(
        (middle.pipeline != initial.pipeline) == sandboxed
            && middle.live
            && middle.crash.is_none()
            && !middle.pending
            && middle.event_loop == initial.event_loop,
        "Unexpected about:blank frame: initial={initial:?}, built={middle:?}"
    );
    // The middle frame's own view of its frame, as the other history layouts read their parent's.
    let view_script = in_frame(FRAME_VIEW);
    let (first_page, second_page) = FramePath::History.history_pages();
    let first_url = format!("{first_page}|1|1|SecurityError");
    wait_text(servo, &view, deadline, parent, &view_script, &first_url)?;
    let inner_context = child_frames(&view)
        .into_iter()
        .find(|frame| frame.parent == Some(middle_context))
        .context("The inner frame is missing")?
        .context;
    let first = frame_of(inner_context).context("The inner frame's first page is missing")?;
    text(
        scoped(
            servo,
            &view,
            deadline,
            parent,
            &in_frame(&format!(
                "document.querySelector('iframe').src = '{FRAME_ORIGIN}{second_page}'; 'navigating'"
            )),
        )?,
        parent,
        "navigating",
    )?;
    wait_text(
        servo,
        &view,
        deadline,
        parent,
        &view_script,
        &format!("{second_page}|2|2|SecurityError"),
    )?;
    let inner = frame_of(inner_context).context("The inner frame's second page is missing")?;
    ensure!(
        child_frames(&view).len() == 2
            && inner.pipeline != first.pipeline
            && inner.live
            && !inner.pending
            && inner.event_loop.is_some()
            && inner.event_loop != middle.event_loop,
        "Unexpected frames before the failure: {:?}",
        child_frames(&view)
    );
    let requests = |paths: &[&str]| -> Vec<(String, bool)> {
        paths.iter().map(|path| (path.to_string(), false)).collect()
    };
    ensure!(
        *delegate.frame_requests.borrow() == requests(&[first_page, second_page]),
        "Unexpected frame requests before the failure: {:?}",
        delegate.frame_requests.borrow()
    );
    // The sandbox attribute applies to the navigated `about:blank`: it blocks popups.
    if sandboxed {
        text(
            scoped(
                servo,
                &view,
                deadline,
                parent,
                &in_frame("String(window.open())"),
            )?,
            parent,
            "null",
        )
        .context("The sandboxed about:blank frame opened a popup")?;
        ensure!(
            delegate.popups.borrow().is_empty(),
            "The sandboxed about:blank frame asked for a popup"
        );
    }
    // The `about:blank` frame has the same pipeline, document content, and load count.
    let middle_kept = |document: DocumentIdentity, history: u32, when: &str| -> Result<()> {
        ensure!(
            frame_of(middle_context).as_ref() == Some(&middle),
            "The about:blank frame changed {when}: {:?}",
            child_frames(&view)
        );
        text(
            scoped(
                servo,
                &view,
                deadline,
                document,
                &in_frame(BLANK_PARENT_STATE),
            )?,
            document,
            &format!("about:blank|{ORIGIN}|{BLANK_PARENT_MARKER}|{BLANK_PARENT_TEXT}|{history}"),
        )
        .with_context(|| format!("The about:blank frame lost its content {when}"))?;
        text(
            scoped(
                servo,
                &view,
                deadline,
                document,
                "String(window.frameLoads)",
            )?,
            document,
            middle_loads,
        )
        .with_context(|| format!("The about:blank frame loaded again {when}"))
    };
    middle_kept(parent, 2, "before the failure")?;

    let (parent_loop, parent_loop_delegate, parent_loop_document) =
        open_popup(servo, &view, &delegate, context.clone(), deadline, parent)?;
    if multiprocess {
        let host = std::process::id();
        let parent_process = view.content_process_id_for_document_scope_probe();
        ensure!(
            parent_process != host
                && view.frame_content_process_id_for_document_scope_probe() == parent_process
                && parent_loop.content_process_id_for_document_scope_probe() == parent_process
                && survivor.0.content_process_id_for_document_scope_probe() != parent_process,
            "The about:blank frame did not share the parent's process"
        );
    }
    let ticket = delegate.ticket(parent)?;
    // A retained reply that read the `about:blank` frame.
    let reply = scoped(servo, &view, deadline, parent, &in_frame("window.marker"))?;
    ensure!(reply.is_ok(), "Blank frame control failed");
    let parent_loop_ticket = parent_loop_delegate.ticket(parent_loop_document)?;
    let parent_loop_reply = scoped(
        servo,
        &parent_loop,
        deadline,
        parent_loop_document,
        "'parent-loop-retained'",
    )?;
    ensure!(
        parent_loop_reply.is_ok(),
        "Parent-loop popup control failed"
    );
    let failed_frame = frame_at(
        parent,
        true,
        &[
            (middle_context, middle.pipeline),
            (inner_context, inner.pipeline),
        ],
    );
    let gone = |frames: &[ChildFrame]| {
        frames.iter().any(|frame| {
            frame.context == inner_context && frame.pipeline == inner.pipeline && !frame.live
        })
    };
    // Hold the script thread of the parent and the `about:blank` frame until the constellation
    // has handled the failure.
    let (audit, separate, handled, held) = view.with_paused_script_for_document_scope_probe(|| {
        let audit = CleanupAudit::queue(&view, Some(parent), &delegate, true);
        let separate = view.crash_child_frame_script_thread_for_document_scope_probe(inner_context);
        let barrier = deadline.min(Instant::now() + Duration::from_secs(4));
        let handled = drive_until(servo, barrier, || {
            gone(&child_frames(&view)) || audit.calls.get() > 0 || delegate.crashed.get()
        })
        .and_then(|()| settle(servo, barrier, 200));
        let held = (
            audit.calls.get(),
            delegate.active.get(),
            delegate.crash_reasons.borrow().clone(),
            delegate.frame_failures.borrow().clone(),
            child_frames(&view),
        );
        (audit, separate, handled, held)
    });
    ensure!(
        separate == Some(true),
        "Probe did not reach a frame pipeline in a separate event loop: {separate:?}"
    );
    handled.map_err(|error| {
        anyhow::anyhow!(
            "The inner frame's failure was not handled within the barrier: {error}; frames={:?}",
            child_frames(&view)
        )
    })?;
    let (calls, active, crashes, notices, frames_held) = held;
    ensure!(
        (calls, active, crashes.as_slice()) == (0, Some(parent), &[][..]),
        "The inner frame's failure revoked the parent: calls={calls}, active={active:?}, crashes={crashes:?}"
    );
    frame_notice(&notices, parent, &failed_frame, failure)?;
    ensure!(
        gone(&frames_held) && frames_held.contains(&middle),
        "The inner frame was not closed, or the about:blank frame changed: {frames_held:?}"
    );
    drive_until(servo, deadline, || audit.calls.get() == 8)?;
    audit.check_completed(parent)?;
    let mut crashed = None;
    drive_until(servo, deadline, || {
        crashed = frame_of(inner_context).filter(|frame| {
            frame.pipeline != inner.pipeline
                && frame.live
                && !frame.pending
                && frame.crash.is_some()
        });
        crashed.is_some()
    })
    .map_err(|error| {
        anyhow::anyhow!(
            "The inner frame did not activate a crash page: {error}; frames={:?}",
            child_frames(&view)
        )
    })?;
    let crashed = crashed.unwrap();
    ensure!(
        crashed
            .crash
            .as_deref()
            .is_some_and(|crash| crash.starts_with(failure.reason()))
            && crashed.pipeline != first.pipeline
            && crashed.parent == Some(middle_context)
            && crashed.event_loop != inner.event_loop
            && child_frames(&view).len() == 2,
        "Unexpected crash page: {:?}",
        child_frames(&view)
    );
    ensure!(
        readiness(&delegate, parent) == ["dom-ready", "load-complete"]
            && delegate.active.get() == Some(parent)
            && delegate.generation.get() == ticket.generation
            && !delegate.crashed.get()
            && view.pending_evaluations_for_document_scope_probe() == 0,
        "The parent did not keep its document: readiness={:?}, active={:?}, crashes={:?}",
        readiness(&delegate, parent),
        delegate.active.get(),
        delegate.crash_reasons.borrow()
    );
    ensure!(
        delegate.deliver(ticket, reply),
        "The retained reply lost its scope"
    );
    ensure!(
        parent_loop_delegate.active.get() == Some(parent_loop_document)
            && parent_loop_delegate.generation.get() == parent_loop_ticket.generation
            && !parent_loop_delegate.crashed.get()
            && parent_loop_delegate.deliver(parent_loop_ticket, parent_loop_reply),
        "The failure revoked a document in the parent's event loop"
    );
    wait_text(
        servo,
        &view,
        deadline,
        parent,
        &view_script,
        &format!("{second_page}|3|2|SecurityError"),
    )?;
    middle_kept(parent, 2, "after the frame failure")?;

    // Back rebuilds only the inner frame's first page, under the same `about:blank` frame.
    let traversal = view.go_back(1);
    drive_until(servo, deadline, || {
        delegate.traversals.borrow().contains(&traversal)
    })
    .map_err(|error| {
        anyhow::anyhow!(
            "Back within the inner frame did not finish: {error}; frames={:?}",
            child_frames(&view)
        )
    })?;
    let mut back = None;
    drive_until(servo, deadline, || {
        back = frame_of(inner_context).filter(|frame| {
            frame.pipeline != crashed.pipeline && frame.live && !frame.pending
        });
        back.is_some()
    })
    .map_err(|error| {
        anyhow::anyhow!(
            "Back did not rebuild the inner frame under the about:blank frame: {error}; frames={:?}",
            child_frames(&view)
        )
    })?;
    let back = back.unwrap();
    ensure!(
        back.pipeline != first.pipeline
            && back.pipeline != inner.pipeline
            && back.parent == Some(middle_context)
            && back.crash.is_none()
            && back.event_loop != inner.event_loop
            && child_frames(&view).len() == 2,
        "Back did not rebuild the inner frame under the about:blank frame: {:?}",
        child_frames(&view)
    );
    let back_view = format!("{first_page}|3|2|SecurityError");
    // The rebuilt page reports to the `about:blank` frame, and its load event counts there. A page
    // that the engine built for another parent reaches neither, so the wait has its own bound.
    let barrier = deadline.min(Instant::now() + Duration::from_secs(10));
    wait_text(servo, &view, barrier, parent, &view_script, &back_view).with_context(|| {
        format!(
            "The about:blank frame did not load the rebuilt first page: view={:?}",
            scoped(servo, &view, deadline, parent, &view_script)
        )
    })?;
    ensure!(
        *delegate.frame_requests.borrow() == requests(&[first_page, second_page, first_page]),
        "Back requested an unexpected page: {:?}",
        delegate.frame_requests.borrow()
    );
    middle_kept(parent, 2, "after back")?;

    let traversal = view.go_forward(1);
    drive_until(servo, deadline, || {
        delegate.traversals.borrow().contains(&traversal)
    })?;
    drive_until(servo, deadline, || {
        frame_of(inner_context).as_ref() == Some(&crashed)
    })
    .map_err(|error| {
        anyhow::anyhow!(
            "Forward did not restore the inner frame's crash page: {error}; frames={:?}",
            child_frames(&view)
        )
    })?;
    text(
        scoped(servo, &view, deadline, parent, &view_script)?,
        parent,
        &back_view,
    )?;
    middle_kept(parent, 2, "after forward")?;
    ensure!(
        delegate.active.get() == Some(parent)
            && delegate.generation.get() == ticket.generation
            && !delegate.crashed.get(),
        "Frame traversal changed the parent's scope"
    );

    // A top-level navigation and back reactivate the parent with the frame that the host built.
    load(servo, &view, deadline, "/after-frame-history-failure")?;
    let next = identity(servo, &view, deadline)?;
    let traversal = view.go_back(1);
    drive_until(servo, deadline, || {
        delegate.traversals.borrow().contains(&traversal)
    })?;
    wait_marker(servo, &view, deadline, parent_path)?;
    let restored = identity(servo, &view, deadline)?;
    ensure!(
        restored != parent && restored != next,
        "Back to the parent kept an old scope"
    );
    stale(scoped(servo, &view, deadline, parent, "'obsolete'")?)?;
    middle_kept(restored, 3, "after back to the parent")?;
    ensure!(
        frame_of(inner_context).as_ref() == Some(&crashed) && child_frames(&view).len() == 2,
        "Back to the parent did not keep the inner frame's crash page: {:?}",
        child_frames(&view)
    );
    text(
        scoped(servo, &view, deadline, restored, &view_script)?,
        restored,
        &format!("{first_page}|3|3|SecurityError"),
    )?;
    settle(servo, deadline, 300)?;
    ensure!(
        *delegate.frame_requests.borrow() == requests(&[first_page, second_page, first_page]),
        "Back to the parent requested an unexpected page: {:?}",
        delegate.frame_requests.borrow()
    );
    ensure!(
        delegate.frame_failures.borrow().len() == 1 && !delegate.crashed.get(),
        "A later step raised another failure: {:?}",
        delegate.frame_failures.borrow()
    );

    // The checks above can tell a built frame from a new one: reload builds the parent's iframe
    // again, and its document has another pipeline and no marker.
    view.reload();
    drive_until(servo, deadline, || {
        delegate.active.get().is_some_and(|id| id != restored)
    })?;
    wait_marker(servo, &view, deadline, parent_path)?;
    let reloaded = identity(servo, &view, deadline)?;
    drive_until(servo, deadline, || {
        let frames = child_frames(&view);
        frames.len() == 1 && frames[0].live && !frames[0].pending
    })?;
    ensure!(
        child_frames(&view)[0].pipeline != middle.pipeline,
        "Reload kept the about:blank frame's pipeline: {:?}",
        child_frames(&view)
    );
    text(
        scoped(
            servo,
            &view,
            deadline,
            reloaded,
            &in_frame("String(window.marker)"),
        )?,
        reloaded,
        "undefined",
    )
    .context("Reload kept the about:blank frame's content")?;

    text(
        scoped(
            servo,
            &parent_loop,
            deadline,
            parent_loop_document,
            "'parent-loop-survivor'",
        )?,
        parent_loop_document,
        "parent-loop-survivor",
    )?;
    let (survivor, survivor_document) = survivor;
    text(
        scoped(
            servo,
            survivor,
            deadline,
            survivor_document,
            "'blank-frame-survivor'",
        )?,
        survivor_document,
        "blank-frame-survivor",
    )?;
    ensure!(
        audit.calls.get() == 8,
        "Frame path recovery repeated callbacks"
    );
    let notice = &delegate.frame_failures.borrow()[0].reason;
    let middle_frame = if sandboxed {
        "a sandboxed (allow-scripts allow-same-origin) frame that the host navigated to about:blank and where popups are blocked,"
    } else {
        "a frame at its initial about:blank"
    };
    Ok(format!(
        "{}, the failed frame was inside {middle_frame} with host-built content, parent kept its document, scope, and retained reply, one frame notice ({notice:?}) with two steps, 8 held parent callbacks completed, the crash page replaced the inner frame's second entry, back rebuilt only its first page with one new request, forward restored the same crash page, top-level back reactivated the parent with the same about:blank frame pipeline and content, reload built a new frame with no content, survivor usable",
        failure.how()
    ))
}

const INACTIVE_PARENT: &str = "/frame-inactive-parent";
const INACTIVE_NEXT: &str = "/frame-inactive-next";
const INACTIVE_CHILD: &str = "/frame-inactive-child";
const FUTURE_FIRST: &str = "/frame-future-first";
const FUTURE_PARENT: &str = "/frame-future-parent";

// Which history entry holds the failed frame's parent document.
#[derive(Clone, Copy, PartialEq)]
enum ParentEntry {
    // The view navigated forward, so the parent is an earlier entry.
    Past,
    // The view went back, so the parent is a later entry that forward restores.
    Future,
}

// A frame of a document that is no longer active. The view navigated away, and session history
// keeps the old document with its live frame. A popup of the frame's site shares the frame's
// event loop, and the host fails that event loop through the popup, because the probes that
// fail a frame read only the active document's frames. The active document is in another
// event loop. The notice's path starts at the inactive document that holds the frame, as the
// recorded owner decision requires.
// The future entry layout starts at a plain page, loads the parent, and goes back, so the parent
// is the entry that forward restores. The readiness of the document that back reactivates is an
// observed value: the fixture records it before the failure and requires it not to change.
#[allow(clippy::too_many_arguments)]
fn frame_inactive_parent_failure(
    servo: &Servo,
    context: Rc<dyn RenderingContext>,
    deadline: Instant,
    engine_errors: &BackendErrors,
    multiprocess: bool,
    survivor: (&WebView, DocumentIdentity),
    entry: ParentEntry,
    failure: ParseFailure,
) -> Result<String> {
    ensure!(!failure.is_send(), "Only frame paths cover a failed send");
    let reason = failure.reason();
    let future = entry == ParentEntry::Future;
    let parent_path = if future {
        FUTURE_PARENT
    } else {
        INACTIVE_PARENT
    };
    let delegate = Rc::new(Delegate::default());
    *delegate.frame_markup.borrow_mut() = Some((
        parent_path.into(),
        format!(
            "{FRAME_LISTENER}<iframe {FRAME_LOADS} src='{FRAME_ORIGIN}{INACTIVE_CHILD}'></iframe>"
        ),
    ));
    let view = WebViewBuilder::new(servo, context.clone())
        .url(url::Url::parse(&format!(
            "{ORIGIN}{}",
            if future {
                FUTURE_FIRST
            } else {
                INACTIVE_PARENT
            }
        ))?)
        .delegate(delegate.clone())
        .build();
    drive_until(servo, deadline, || delegate.active.get().is_some())?;
    // A future entry's parent loads after a plain first page, which stays the earlier entry.
    let plain = if future {
        wait_marker(servo, &view, deadline, FUTURE_FIRST)?;
        let plain = identity(servo, &view, deadline)?;
        load(servo, &view, deadline, FUTURE_PARENT)?;
        Some(plain)
    } else {
        None
    };
    wait_marker(servo, &view, deadline, parent_path)?;
    let first = identity(servo, &view, deadline)?;
    ensure!(
        plain.is_none_or(|plain| plain != first),
        "Loading the parent kept the first page's scope"
    );
    // The parent's history length counts the plain page before it.
    let before_length = if future { 2 } else { 1 };
    let loaded = format!("{INACTIVE_CHILD}|1|{before_length}|SecurityError");
    wait_text(servo, &view, deadline, first, FRAME_VIEW, &loaded)?;
    drive_until(servo, deadline, || {
        readiness(&delegate, first).contains(&"load-complete")
    })?;
    // This popup loads the frame's site, so it shares the frame's event loop.
    let (child_loop, child_loop_delegate, _) =
        open_popup(servo, &view, &delegate, context.clone(), deadline, first)?;
    child_loop.load(url::Url::parse(&format!("{FRAME_ORIGIN}{FRAME_SIBLING}"))?);
    wait_marker(servo, &child_loop, deadline, FRAME_SIBLING)?;
    let child_loop_document = identity(servo, &child_loop, deadline)?;
    let processes = if multiprocess {
        let parent_process = view.content_process_id_for_document_scope_probe();
        let frame_process = view.frame_content_process_id_for_document_scope_probe();
        ensure!(
            frame_process != parent_process
                && frame_process != std::process::id()
                && child_loop.content_process_id_for_document_scope_probe() == frame_process
                && survivor.0.content_process_id_for_document_scope_probe() != frame_process,
            "The frame and the child-site popup did not share a process of their own"
        );
        Some((parent_process, frame_process))
    } else {
        None
    };
    let before = child_frames(&view);
    let (frame_context, _) = frame_ids(&view)?;
    ensure!(
        before.len() == 1
            && before[0].context == frame_context
            && before[0].live
            && before[0].crash.is_none()
            && !before[0].pending
            && before[0].event_loop.is_some(),
        "Unexpected child frames before the navigation: {before:?}"
    );
    let failed_loop = before[0].event_loop.clone();
    // The frame's document is the first one. It is inactive after the navigation, so the path
    // starts there and not at the active document.
    let failed_frame = frame_at(first, false, &[(frame_context, before[0].pipeline)]);
    // Navigate away. Session history keeps the first document and its live frame. A future entry
    // goes back to the plain page, so the parent stays as the entry that forward restores.
    if future {
        let traversal = view.go_back(1);
        drive_until(servo, deadline, || {
            delegate.traversals.borrow().contains(&traversal)
        })?;
        wait_marker(servo, &view, deadline, FUTURE_FIRST)?;
    } else {
        load(servo, &view, deadline, INACTIVE_NEXT)?;
    }
    let second = identity(servo, &view, deadline)?;
    ensure!(
        second != first && plain != Some(second),
        "The navigation kept an earlier document's scope"
    );
    stale(scoped(servo, &view, deadline, first, "'obsolete'")?)?;
    if let Some(plain) = plain {
        stale(scoped(servo, &view, deadline, plain, "'obsolete'")?)?;
    }
    ensure!(
        same_frames(&child_frames(&view), &before)
            && view.frame_state_for_document_scope_probe().is_none(),
        "The inactive parent's frame did not stay live and apart from the active document: {:?}",
        child_frames(&view)
    );
    // This popup's `about:blank` document shares the active document's event loop.
    let (second_loop, second_loop_delegate, second_loop_document) =
        open_popup(servo, &view, &delegate, context.clone(), deadline, second)?;
    let ticket = delegate.ticket(second)?;
    let reply = scoped(servo, &view, deadline, second, "'before-inactive-failure'")?;
    ensure!(reply.is_ok(), "Inactive parent control failed");
    let second_loop_ticket = second_loop_delegate.ticket(second_loop_document)?;
    let second_loop_reply = scoped(
        servo,
        &second_loop,
        deadline,
        second_loop_document,
        "'second-loop-retained'",
    )?;
    ensure!(
        second_loop_reply.is_ok(),
        "Active-loop popup control failed"
    );
    let child_loop_ticket = child_loop_delegate.ticket(child_loop_document)?;
    let child_loop_reply = scoped(
        servo,
        &child_loop,
        deadline,
        child_loop_document,
        "'child-loop-retained'",
    )?;
    ensure!(child_loop_reply.is_ok(), "Child-loop popup control failed");
    // Observed: history reactivation reports no new dom-ready or load-complete, so the
    // plain page that back reactivated has an empty readiness. A change fails the case.
    let second_readiness = readiness(&delegate, second);
    ensure!(
        if future {
            second_readiness.is_empty()
        } else {
            second_readiness == ["dom-ready", "load-complete"]
        },
        "Unexpected readiness of the active document: {second_readiness:?}"
    );
    let gone = |frames: &[ChildFrame]| {
        frames.iter().any(|frame| {
            frame.context == frame_context && frame.pipeline == before[0].pipeline && !frame.live
        })
    };
    // Hold the active document's script thread, so its callbacks cannot complete until the
    // constellation has handled the failure.
    let (audit, child_loop_audit, handled, held) = view
        .with_paused_script_for_document_scope_probe(|| {
            let audit = CleanupAudit::queue(&view, Some(second), &delegate, true);
            let queue_child_loop = || {
                CleanupAudit::queue(
                    &child_loop,
                    Some(child_loop_document),
                    &child_loop_delegate,
                    true,
                )
            };
            let child_loop_audit = match failure {
                ParseFailure::ScriptThread => {
                    child_loop.crash_script_thread_for_document_scope_probe();
                    queue_child_loop()
                }
                ParseFailure::ProcessExit => child_loop
                    .with_terminating_content_process_for_document_scope_probe(queue_child_loop),
                ParseFailure::ProcessKill => child_loop
                    .with_killed_content_process_for_document_scope_probe(queue_child_loop),
                ParseFailure::Send
                | ParseFailure::DeadThreadSend
                | ParseFailure::DeadProcessSend => {
                    unreachable!("Only frame paths cover a failed send")
                }
            };
            let barrier = deadline.min(Instant::now() + Duration::from_secs(4));
            // A revocation of the active document also ends this wait, so the check below
            // reports it.
            let handled = drive_until(servo, barrier, || {
                child_loop_audit.calls.get() == 8
                    && (gone(&child_frames(&view))
                        || audit.calls.get() > 0
                        || delegate.crashed.get())
            })
            .and_then(|()| settle(servo, barrier, 200));
            let held = (
                audit.calls.get(),
                delegate.active.get(),
                delegate.crash_reasons.borrow().clone(),
                child_frames(&view),
                delegate.frame_failures.borrow().clone(),
            );
            (audit, child_loop_audit, handled, held)
        });
    handled.map_err(|error| {
        anyhow::anyhow!(
            "The inactive parent's frame {} was not handled within the barrier: {error}; frames={:?}",
            failure.how(),
            child_frames(&view)
        )
    })?;
    let (calls, active, crashes, frames_held, notices) = held;
    ensure!(
        (calls, active, crashes.as_slice()) == (0, Some(second), &[][..]),
        "The inactive parent's frame {} revoked the active document: calls={calls}, active={active:?}, crashes={crashes:?}",
        failure.how()
    );
    // One notice names the active document as context. The failed frame's path starts at the
    // inactive document that holds it, not at the active document.
    frame_notice(&notices, second, &failed_frame, failure)?;
    // The inactive root grants no scope: the host admits only the active document.
    ensure!(
        delegate.ticket(first).is_err() && delegate.active.get() == Some(second),
        "The notice's inactive root admitted host scope"
    );
    ensure!(
        gone(&frames_held),
        "The failed frame pipeline was not closed: {frames_held:?}"
    );
    // The active document's held callbacks complete in the same document.
    drive_until(servo, deadline, || audit.calls.get() == 8)?;
    audit.check_completed(second)?;
    // The engine still rejects the inactive root's identity that the notice named.
    stale(scoped(servo, &view, deadline, first, "'after-notice'")?)?;
    // The child-site popup's own top-level document ran in the failed event loop.
    child_loop_audit.check()?;
    drive_until(servo, deadline, || child_loop_delegate.crashed.get())?;
    ensure!(
        child_loop_delegate.crash_reasons.borrow().as_slice() == [reason]
            && child_loop.pending_evaluations_for_document_scope_probe() == 0,
        "Unexpected child-loop popup failure notifications: {:?}",
        child_loop_delegate.crash_reasons.borrow()
    );
    child_loop_delegate.reject(child_loop_ticket, child_loop_reply)?;
    ensure!(
        second_loop_delegate.active.get() == Some(second_loop_document)
            && second_loop_delegate.generation.get() == second_loop_ticket.generation
            && !second_loop_delegate.crashed.get(),
        "The failure revoked a document in the active document's event loop"
    );
    ensure!(
        second_loop_delegate.deliver(second_loop_ticket, second_loop_reply),
        "The active loop's retained reply lost its scope"
    );
    // The inactive parent's frame gets Servo's error page in a new pipeline and event loop.
    let mut crashed = None;
    drive_until(servo, deadline, || {
        crashed = child_frames(&view).into_iter().find(|frame| {
            frame.context == frame_context
                && frame.pipeline != before[0].pipeline
                && frame.live
                && !frame.pending
                && frame.crash.is_some()
        });
        crashed.is_some()
    })
    .map_err(|error| {
        anyhow::anyhow!(
            "The inactive parent's frame did not activate a new pipeline: {error}; frames={:?}",
            child_frames(&view)
        )
    })?;
    let crashed = crashed.unwrap();
    ensure!(
        crashed
            .crash
            .as_deref()
            .is_some_and(|crash| crash.starts_with(reason))
            && crashed.event_loop != failed_loop
            && child_frames(&view).len() == 1,
        "The inactive parent's frame did not get a crash page: {crashed:?}"
    );
    if let Some((parent_process, frame_process)) = processes {
        // The active frame probe has no frame, so the crash page's process is not readable.
        // The old frame process must be gone, and the active document keeps its own process.
        ensure!(
            view.content_process_id_for_document_scope_probe() == parent_process
                && frame_process != parent_process,
            "The active document changed process"
        );
    }
    ensure!(
        readiness(&delegate, second) == second_readiness
            && delegate.active.get() == Some(second)
            && delegate.generation.get() == ticket.generation
            && !delegate.crashed.get()
            && view.pending_evaluations_for_document_scope_probe() == 0,
        "The active document did not keep its document: readiness={:?}, active={:?}, crashes={:?}",
        readiness(&delegate, second),
        delegate.active.get(),
        delegate.crash_reasons.borrow()
    );
    ensure!(
        delegate.deliver(ticket, reply),
        "The active document's retained reply lost its scope"
    );
    // Nothing later changes the frame, the active document, or the notice.
    let errors_before = engine_errors.0.borrow().len();
    settle(servo, deadline, 300)?;
    ensure!(
        identity(servo, &view, deadline)? == second
            && child_frames(&view) == [crashed.clone()]
            && delegate.crash_reasons.borrow().is_empty()
            && !second_loop_delegate.crashed.get(),
        "The active document or the frame changed after the crash page loaded: frames={:?}",
        child_frames(&view)
    );
    let late_errors = engine_errors.0.borrow()[errors_before..].to_vec();
    ensure!(
        late_errors.is_empty(),
        "The settled frame raised engine errors: {late_errors:?}"
    );
    frame_notice(
        &delegate.frame_failures.borrow(),
        second,
        &failed_frame,
        failure,
    )?;
    no_frame_notice("active-loop popup", &second_loop_delegate)?;
    no_frame_notice("child-site popup", &child_loop_delegate)?;
    // Back, or forward for a future entry, restores the first document with a new identity.
    // Its frame shows the same error page, and no dead pipeline returns.
    let traversal = if future {
        view.go_forward(1)
    } else {
        view.go_back(1)
    };
    drive_until(servo, deadline, || {
        delegate.traversals.borrow().contains(&traversal)
    })?;
    wait_marker(servo, &view, deadline, parent_path)?;
    let restored = identity(servo, &view, deadline)?;
    ensure!(
        restored != first && restored != second && plain != Some(restored),
        "Traversal to the inactive parent kept an old scope"
    );
    stale(scoped(servo, &view, deadline, first, "'obsolete'")?)?;
    stale(scoped(servo, &view, deadline, second, "'obsolete'")?)?;
    ensure!(
        frame_state(&view)? == (crashed.pipeline, true, crashed.crash.clone(), false)
            && child_frames(&view) == [crashed.clone()],
        "Back did not restore the parent with the frame's crash page: {:?}",
        child_frames(&view)
    );
    text(
        scoped(servo, &view, deadline, restored, FRAME_VIEW)?,
        restored,
        &format!("{INACTIVE_CHILD}|2|2|SecurityError"),
    )?;
    ensure!(
        delegate.crash_reasons.borrow().is_empty() && delegate.frame_failures.borrow().len() == 1,
        "The traversal changed the failure notifications"
    );
    // Reload loads the child again. A new URL recovers.
    view.reload();
    drive_until(servo, deadline, || {
        delegate.active.get().is_some_and(|id| id != restored)
    })?;
    wait_marker(servo, &view, deadline, parent_path)?;
    let reloaded = identity(servo, &view, deadline)?;
    ensure!(
        reloaded != restored,
        "Reload kept the restored parent's scope"
    );
    stale(scoped(servo, &view, deadline, restored, "'obsolete'")?)?;
    wait_text(
        servo,
        &view,
        deadline,
        reloaded,
        FRAME_VIEW,
        &format!("{INACTIVE_CHILD}|1|2|SecurityError"),
    )?;
    ensure!(
        frame_state(&view)?.2.is_none(),
        "Reload kept the frame's crash page"
    );
    load(servo, &view, deadline, "/after-frame-inactive-failure")?;
    // The child-site popup recovers with a new URL.
    stale(scoped(
        servo,
        &child_loop,
        deadline,
        child_loop_document,
        "'obsolete'",
    )?)?;
    load(
        servo,
        &child_loop,
        deadline,
        "/after-frame-inactive-sibling-failure",
    )?;
    let child_loop_recovered = identity(servo, &child_loop, deadline)?;
    text(
        scoped(
            servo,
            &child_loop,
            deadline,
            child_loop_recovered,
            "'child-loop-recovered'",
        )?,
        child_loop_recovered,
        "child-loop-recovered",
    )?;
    text(
        scoped(
            servo,
            &second_loop,
            deadline,
            second_loop_document,
            "'second-loop-survivor'",
        )?,
        second_loop_document,
        "second-loop-survivor",
    )?;
    let (survivor, survivor_document) = survivor;
    text(
        scoped(
            servo,
            survivor,
            deadline,
            survivor_document,
            "'inactive-survivor'",
        )?,
        survivor_document,
        "inactive-survivor",
    )?;
    ensure!(
        audit.calls.get() == 8 && child_loop_audit.calls.get() == 8,
        "Inactive parent recovery repeated callbacks"
    );
    Ok(format!(
        "{}, active document kept its document, scope, and retained reply, 8 held callbacks completed, one frame notice ({:?}) whose frame path starts at the {} document and names the failed frame, child-site popup revoked before 8 callbacks, active-loop popup kept scope, the {} document's frame got a crash page in a new event loop, {} restored the first document with a new identity and the same crash page, reload and new URL recover, survivor usable{}",
        failure.how(),
        notices[0].reason,
        if future { "future-entry" } else { "inactive" },
        if future { "future-entry" } else { "inactive" },
        if future { "forward" } else { "back" },
        if future {
            format!(", the document that back reactivated reported {second_readiness:?}")
        } else {
            String::new()
        },
    ))
}

// A frame's error page fails while its parent document is inactive. The first failure gives
// the frame an error page in a new event loop, as in `frame_inactive_parent_failure`. The
// error page's event loop is unregistered, so a popup cannot join it, and the frame probe
// reads only the active document's frames. The probe by browsing context crashes the error
// page instead. Recovery stops, as for an active parent, and back to the inactive parent
// must rebuild an error page, not leave the frame on the closed error page.
fn frame_inactive_parent_error_page_failure(
    servo: &Servo,
    context: Rc<dyn RenderingContext>,
    deadline: Instant,
    engine_errors: &BackendErrors,
    survivor: (&WebView, DocumentIdentity),
) -> Result<String> {
    let failure = ParseFailure::ScriptThread;
    let reason = failure.reason();
    let delegate = Rc::new(Delegate::default());
    *delegate.frame_markup.borrow_mut() = Some((
        INACTIVE_PARENT.into(),
        format!(
            "{FRAME_LISTENER}<iframe {FRAME_LOADS} src='{FRAME_ORIGIN}{INACTIVE_CHILD}'></iframe>"
        ),
    ));
    let view = WebViewBuilder::new(servo, context.clone())
        .url(url::Url::parse(&format!("{ORIGIN}{INACTIVE_PARENT}"))?)
        .delegate(delegate.clone())
        .build();
    drive_until(servo, deadline, || delegate.active.get().is_some())?;
    wait_marker(servo, &view, deadline, INACTIVE_PARENT)?;
    let first = identity(servo, &view, deadline)?;
    wait_text(
        servo,
        &view,
        deadline,
        first,
        FRAME_VIEW,
        &format!("{INACTIVE_CHILD}|1|1|SecurityError"),
    )?;
    drive_until(servo, deadline, || {
        readiness(&delegate, first).contains(&"load-complete")
    })?;
    // This popup loads the frame's site, so it shares the frame's event loop.
    let (child_loop, child_loop_delegate, _) =
        open_popup(servo, &view, &delegate, context.clone(), deadline, first)?;
    child_loop.load(url::Url::parse(&format!("{FRAME_ORIGIN}{FRAME_SIBLING}"))?);
    wait_marker(servo, &child_loop, deadline, FRAME_SIBLING)?;
    let child_loop_document = identity(servo, &child_loop, deadline)?;
    let before = child_frames(&view);
    let (frame_context, _) = frame_ids(&view)?;
    ensure!(
        before.len() == 1
            && before[0].context == frame_context
            && before[0].live
            && before[0].crash.is_none()
            && !before[0].pending
            && before[0].event_loop.is_some(),
        "Unexpected child frames before the navigation: {before:?}"
    );
    let failed_loop = before[0].event_loop.clone();
    let failed_frame = frame_at(first, false, &[(frame_context, before[0].pipeline)]);
    // Navigate away. Session history keeps the first document and its live frame.
    load(servo, &view, deadline, INACTIVE_NEXT)?;
    let second = identity(servo, &view, deadline)?;
    ensure!(
        second != first,
        "The navigation kept an earlier document's scope"
    );
    stale(scoped(servo, &view, deadline, first, "'obsolete'")?)?;
    ensure!(
        same_frames(&child_frames(&view), &before)
            && view.frame_state_for_document_scope_probe().is_none(),
        "The inactive parent's frame did not stay live and apart from the active document: {:?}",
        child_frames(&view)
    );
    let ticket = delegate.ticket(second)?;
    let reply = scoped(
        servo,
        &view,
        deadline,
        second,
        "'before-inactive-error-page'",
    )?;
    ensure!(reply.is_ok(), "Inactive parent control failed");
    let child_loop_ticket = child_loop_delegate.ticket(child_loop_document)?;
    let child_loop_reply = scoped(
        servo,
        &child_loop,
        deadline,
        child_loop_document,
        "'child-loop-retained'",
    )?;
    ensure!(child_loop_reply.is_ok(), "Child-loop popup control failed");
    let second_readiness = readiness(&delegate, second);
    ensure!(
        second_readiness == ["dom-ready", "load-complete"],
        "Unexpected readiness of the active document: {second_readiness:?}"
    );
    let gone = |frames: &[ChildFrame]| {
        frames.iter().any(|frame| {
            frame.context == frame_context && frame.pipeline == before[0].pipeline && !frame.live
        })
    };
    // Hold the active document's script thread, so its callbacks cannot complete until the
    // constellation has handled the failure.
    let (audit, child_loop_audit, handled, held) = view
        .with_paused_script_for_document_scope_probe(|| {
            let audit = CleanupAudit::queue(&view, Some(second), &delegate, true);
            child_loop.crash_script_thread_for_document_scope_probe();
            let child_loop_audit = CleanupAudit::queue(
                &child_loop,
                Some(child_loop_document),
                &child_loop_delegate,
                true,
            );
            let barrier = deadline.min(Instant::now() + Duration::from_secs(4));
            let handled = drive_until(servo, barrier, || {
                child_loop_audit.calls.get() == 8
                    && (gone(&child_frames(&view))
                        || audit.calls.get() > 0
                        || delegate.crashed.get())
            })
            .and_then(|()| settle(servo, barrier, 200));
            let held = (
                audit.calls.get(),
                delegate.active.get(),
                delegate.crash_reasons.borrow().clone(),
                child_frames(&view),
                delegate.frame_failures.borrow().clone(),
            );
            (audit, child_loop_audit, handled, held)
        });
    handled.map_err(|error| {
        anyhow::anyhow!(
            "The inactive parent's frame was not handled within the barrier: {error}; frames={:?}",
            child_frames(&view)
        )
    })?;
    let (calls, active, crashes, frames_held, notices) = held;
    ensure!(
        (calls, active, crashes.as_slice()) == (0, Some(second), &[][..]),
        "The inactive parent's frame revoked the active document: calls={calls}, active={active:?}, crashes={crashes:?}"
    );
    frame_notice(&notices, second, &failed_frame, failure)?;
    ensure!(
        delegate.ticket(first).is_err() && delegate.active.get() == Some(second),
        "The notice's inactive root admitted host scope"
    );
    ensure!(
        gone(&frames_held),
        "The failed frame pipeline was not closed: {frames_held:?}"
    );
    drive_until(servo, deadline, || audit.calls.get() == 8)?;
    audit.check_completed(second)?;
    stale(scoped(servo, &view, deadline, first, "'after-notice'")?)?;
    child_loop_audit.check()?;
    drive_until(servo, deadline, || child_loop_delegate.crashed.get())?;
    ensure!(
        child_loop_delegate.crash_reasons.borrow().as_slice() == [reason]
            && child_loop.pending_evaluations_for_document_scope_probe() == 0,
        "Unexpected child-loop popup failure notifications: {:?}",
        child_loop_delegate.crash_reasons.borrow()
    );
    child_loop_delegate.reject(child_loop_ticket, child_loop_reply)?;
    // The inactive parent's frame gets Servo's error page in a new pipeline and event loop.
    let mut crashed = None;
    drive_until(servo, deadline, || {
        crashed = child_frames(&view).into_iter().find(|frame| {
            frame.context == frame_context
                && frame.pipeline != before[0].pipeline
                && frame.live
                && !frame.pending
                && frame.crash.is_some()
        });
        crashed.is_some()
    })
    .map_err(|error| {
        anyhow::anyhow!(
            "The inactive parent's frame did not activate an error page: {error}; frames={:?}",
            child_frames(&view)
        )
    })?;
    let crashed = crashed.unwrap();
    ensure!(
        crashed
            .crash
            .as_deref()
            .is_some_and(|crash| crash.starts_with(reason))
            && crashed.event_loop != failed_loop
            && child_frames(&view).len() == 1,
        "The inactive parent's frame did not get an error page: {crashed:?}"
    );
    ensure!(
        readiness(&delegate, second) == second_readiness
            && delegate.active.get() == Some(second)
            && delegate.generation.get() == ticket.generation
            && !delegate.crashed.get()
            && view.pending_evaluations_for_document_scope_probe() == 0,
        "The active document did not keep its document after the first failure"
    );
    ensure!(
        delegate.deliver(ticket, reply),
        "The active document's retained reply lost its scope"
    );
    // Fail the error page by its browsing context. Its event loop is unregistered, so no
    // popup can join it. Recovery stops: the notice, no crash load, and the closed error
    // page stays current in the inactive parent.
    ensure!(
        view.crash_child_frame_script_thread_for_document_scope_probe(frame_context) == Some(true),
        "Probe did not reach the error page in a separate event loop"
    );
    let barrier = deadline.min(Instant::now() + Duration::from_secs(10));
    drive_until(servo, barrier, || delegate.frame_failures.borrow().len() > 1).map_err(|error| {
        anyhow::anyhow!(
            "The failure of the inactive parent's error page was not reported: {error}; frame={:?}, notices={:?}",
            frame_state(&view).ok(),
            delegate.frame_failures.borrow()
        )
    })?;
    settle(servo, deadline, 2000)?;
    let expected = frame_at(first, false, &[(frame_context, crashed.pipeline)]);
    {
        let notices = delegate.frame_failures.borrow();
        ensure!(
            notices.len() == 2
                && notices[1].document == Some(second)
                && notices[1].frames.as_slice() == std::slice::from_ref(&expected)
                && expected.path.is_complete()
                && failure.reported(&notices[1].reason),
            "Unexpected notice for the failure of the inactive parent's error page 1: {notices:?}; expected {expected:?}"
        );
    }
    let frames = child_frames(&view);
    ensure!(
        frames.len() == 1
            && frames[0].pipeline == crashed.pipeline
            && !frames[0].live
            && !frames[0].pending,
        "The failed error page of an inactive parent was replaced or left another state: {frames:?}"
    );
    ensure!(
        delegate.active.get() == Some(second)
            && delegate.generation.get() == ticket.generation
            && !delegate.crashed.get()
            && delegate.crash_reasons.borrow().is_empty()
            && readiness(&delegate, second) == second_readiness
            && view.pending_evaluations_for_document_scope_probe() == 0,
        "The failure of the inactive parent's error page changed the active document"
    );
    text(
        scoped(servo, &view, deadline, second, "document.readyState")?,
        second,
        "complete",
    )
    .context("The active document's load did not stay complete after the error page failed")?;
    text(
        scoped(servo, &view, deadline, second, "'still-scoped'")?,
        second,
        "still-scoped",
    )?;
    // A traversal that stops at the second document must not rebuild the frame: the
    // first document is still inactive, even though the top-level browsing context is
    // the one this traversal activated. Only reaching the first document may rebuild it.
    load(servo, &view, deadline, "/inactive-parent-error-page-third")?;
    let third = identity(servo, &view, deadline)?;
    ensure!(
        third != second && third != first,
        "The third navigation kept an earlier document's scope"
    );
    stale(scoped(servo, &view, deadline, second, "'obsolete'")?)?;
    let errors_before = engine_errors.0.borrow().len();
    let middle_traversal = view.go_back(1);
    drive_until(servo, deadline, || {
        delegate.traversals.borrow().contains(&middle_traversal)
    })?;
    wait_marker(servo, &view, deadline, INACTIVE_NEXT)?;
    let restored_second = identity(servo, &view, deadline)?;
    ensure!(
        restored_second != second && restored_second != third && restored_second != first,
        "Back to the second document kept an old scope"
    );
    stale(scoped(servo, &view, deadline, second, "'obsolete'")?)?;
    stale(scoped(servo, &view, deadline, third, "'obsolete'")?)?;
    settle(servo, deadline, 2000)?;
    let frames = child_frames(&view);
    ensure!(
        frames.len() == 1
            && frames[0].context == frame_context
            && frames[0].pipeline == crashed.pipeline
            && !frames[0].live
            && !frames[0].pending
            && frames[0].crash.is_none()
            && frames[0].event_loop.is_none(),
        "Back to the second document rebuilt the frame while its parent was still inactive: {frames:?}"
    );
    ensure!(
        delegate.frame_failures.borrow().len() == 2
            && delegate.active.get() == Some(restored_second)
            && view.pending_evaluations_for_document_scope_probe() == 0,
        "Back to the second document changed the failure notifications or the active document"
    );
    // Back restores the first document with a fresh identity. Its frame must rebuild an
    // error page from the mark, not stay on the closed error page.
    let traversal = view.go_back(1);
    drive_until(servo, deadline, || {
        delegate.traversals.borrow().contains(&traversal)
    })?;
    wait_marker(servo, &view, deadline, INACTIVE_PARENT)?;
    let restored = identity(servo, &view, deadline)?;
    ensure!(
        restored != first && restored != second,
        "Traversal to the inactive parent kept an old scope"
    );
    stale(scoped(servo, &view, deadline, first, "'obsolete'")?)?;
    stale(scoped(servo, &view, deadline, second, "'obsolete'")?)?;
    let barrier = deadline.min(Instant::now() + Duration::from_secs(10));
    let mut rebuilt = None;
    drive_until(servo, barrier, || {
        rebuilt = child_frames(&view).into_iter().find(|frame| {
            frame.context == frame_context
                && frame.pipeline != crashed.pipeline
                && frame.live
                && !frame.pending
                && frame.crash.is_some()
        });
        rebuilt.is_some()
    })
    .map_err(|error| {
        anyhow::anyhow!(
            "Back to the inactive parent did not rebuild an error page: {error}; frames={:?}, closed error page {crashed:?}",
            child_frames(&view)
        )
    })?;
    let rebuilt = rebuilt.unwrap();
    ensure!(
        rebuilt.pipeline != before[0].pipeline
            && rebuilt
                .crash
                .as_deref()
                .is_some_and(|crash| crash.starts_with(reason))
            && rebuilt.event_loop != crashed.event_loop
            && child_frames(&view) == [rebuilt.clone()],
        "Back to the inactive parent did not rebuild an error page: {rebuilt:?}, closed error page {crashed:?}"
    );
    ensure!(
        frame_state(&view)? == (rebuilt.pipeline, true, rebuilt.crash.clone(), false),
        "Back did not restore the parent with a rebuilt error page: {:?}",
        child_frames(&view)
    );
    let load_data = frame_load_data(&view)?;
    ensure!(
        load_data
            == (
                rebuilt.pipeline,
                format!("{FRAME_ORIGIN}{INACTIVE_CHILD}"),
                None,
                None
            ),
        "The rebuilt error page was not for the frame's own document: {load_data:?}"
    );
    // The parent's load count after the rebuild is not asserted: the rebuilt pipeline may
    // or may not fire a frame load event. Its last child report, history length, and the
    // cross-origin access error are stable either way.
    wait_text(
        servo,
        &view,
        deadline,
        restored,
        "String(window.frameState) + '|' + history.length + '|' + (() => { try { return String(frames[0].location.href); } catch (error) { return error.name; } })()",
        &format!("{INACTIVE_CHILD}|3|SecurityError"),
    )?;
    let late_errors = engine_errors.0.borrow()[errors_before..].to_vec();
    ensure!(
        late_errors.is_empty(),
        "The traversal raised engine errors: {late_errors:?}"
    );
    ensure!(
        delegate.frame_failures.borrow().len() == 2
            && delegate.active.get() == Some(restored)
            && delegate.crash_reasons.borrow().is_empty()
            && view.pending_evaluations_for_document_scope_probe() == 0,
        "The traversal changed the failure notifications or the restored document"
    );
    // Reload loads the child again. A new URL recovers.
    view.reload();
    drive_until(servo, deadline, || {
        delegate.active.get().is_some_and(|id| id != restored)
    })?;
    wait_marker(servo, &view, deadline, INACTIVE_PARENT)?;
    let reloaded = identity(servo, &view, deadline)?;
    ensure!(
        reloaded != restored,
        "Reload kept the restored parent's scope"
    );
    stale(scoped(servo, &view, deadline, restored, "'obsolete'")?)?;
    wait_text(
        servo,
        &view,
        deadline,
        reloaded,
        FRAME_VIEW,
        &format!("{INACTIVE_CHILD}|1|3|SecurityError"),
    )?;
    ensure!(
        frame_state(&view)?.2.is_none(),
        "Reload kept the frame's crash page"
    );
    load(
        servo,
        &view,
        deadline,
        "/after-inactive-parent-error-page-failure",
    )?;
    stale(scoped(
        servo,
        &child_loop,
        deadline,
        child_loop_document,
        "'obsolete'",
    )?)?;
    load(
        servo,
        &child_loop,
        deadline,
        "/after-inactive-parent-error-page-sibling-failure",
    )?;
    let child_loop_recovered = identity(servo, &child_loop, deadline)?;
    text(
        scoped(
            servo,
            &child_loop,
            deadline,
            child_loop_recovered,
            "'child-loop-recovered'",
        )?,
        child_loop_recovered,
        "child-loop-recovered",
    )?;
    let (survivor, survivor_document) = survivor;
    text(
        scoped(
            servo,
            survivor,
            deadline,
            survivor_document,
            "'inactive-error-page-survivor'",
        )?,
        survivor_document,
        "inactive-error-page-survivor",
    )?;
    ensure!(
        audit.calls.get() == 8 && child_loop_audit.calls.get() == 8,
        "Inactive parent error page recovery repeated callbacks"
    );
    Ok(format!(
        "{}, frame got an error page in a new event loop while its parent was inactive, the error page's failure gave one more notice naming the inactive root and no crash load, back to the second document left the closed error page and back to the first rebuilt an error page in a new pipeline and event loop, reload and new URL recover, survivor usable",
        failure.how()
    ))
}

const TRAVERSAL_PARENT: &str = "/frame-traversal-parent";

// A history traversal inside a frame that is pending when the event loop of its target fails.
// A first failure ends the frame's event loop with two documents in its history, so the first
// document's entry must reload. Back then starts a traversal whose new pipeline waits for its
// response headers alone in a new event loop, and a second failure ends that event loop.
#[allow(clippy::too_many_arguments)]
fn frame_traversal_failure(
    servo: &Servo,
    context: Rc<dyn RenderingContext>,
    deadline: Instant,
    engine_errors: &BackendErrors,
    multiprocess: bool,
    survivor: (&WebView, DocumentIdentity),
    failure: ParseFailure,
) -> Result<String> {
    ensure!(!failure.is_send(), "Only frame paths cover a failed send");
    let reason = failure.reason();
    let delegate = Rc::new(Delegate::default());
    *delegate.frame_markup.borrow_mut() = Some((
        TRAVERSAL_PARENT.into(),
        format!(
            "{FRAME_LISTENER}<iframe {FRAME_LOADS} src='{FRAME_ORIGIN}{FRAME_HISTORY_FIRST}'></iframe>"
        ),
    ));
    let view = WebViewBuilder::new(servo, context.clone())
        .url(url::Url::parse(&format!("{ORIGIN}{TRAVERSAL_PARENT}"))?)
        .delegate(delegate.clone())
        .build();
    drive_until(servo, deadline, || delegate.active.get().is_some())?;
    wait_marker(servo, &view, deadline, TRAVERSAL_PARENT)?;
    let parent = identity(servo, &view, deadline)?;
    wait_text(
        servo,
        &view,
        deadline,
        parent,
        FRAME_VIEW,
        &format!("{FRAME_HISTORY_FIRST}|1|1|SecurityError"),
    )?;
    drive_until(servo, deadline, || {
        readiness(&delegate, parent).contains(&"load-complete")
    })?;
    // The frame's second document comes from the same site, so both documents share one
    // event loop, and the first failure ends both.
    text(
        scoped(
            servo,
            &view,
            deadline,
            parent,
            &format!(
                "document.querySelector('iframe').src = '{FRAME_ORIGIN}{FRAME_HISTORY_SECOND}'; 'navigating'"
            ),
        )?,
        parent,
        "navigating",
    )?;
    let second_view = format!("{FRAME_HISTORY_SECOND}|2|2|SecurityError");
    wait_text(servo, &view, deadline, parent, FRAME_VIEW, &second_view)?;
    // This popup's `about:blank` document shares the parent's event loop.
    let (parent_loop, parent_loop_delegate, parent_loop_document) =
        open_popup(servo, &view, &delegate, context.clone(), deadline, parent)?;
    let second = frame_state(&view)?;
    let (frame_context, _) = frame_ids(&view)?;
    ensure!(
        second.1 && second.2.is_none() && !second.3,
        "Unexpected child frame state before the first failure: {second:?}"
    );
    let first_failed = frame_at(parent, true, &[(frame_context, second.0)]);
    let processes = if multiprocess {
        let host = std::process::id();
        let parent_process = view.content_process_id_for_document_scope_probe();
        let frame_process = view.frame_content_process_id_for_document_scope_probe();
        ensure!(
            parent_process != host
                && frame_process != host
                && frame_process != parent_process
                && parent_loop.content_process_id_for_document_scope_probe() == parent_process
                && survivor.0.content_process_id_for_document_scope_probe() != frame_process,
            "The frame did not run in a process of its own"
        );
        Some((parent_process, frame_process))
    } else {
        None
    };
    // The first failure. Nothing waits at a barrier.
    match failure {
        ParseFailure::ScriptThread => {
            ensure!(
                view.crash_frame_script_thread_for_document_scope_probe() == Some(true),
                "Probe did not reach a frame pipeline in a separate event loop"
            );
        }
        ParseFailure::ProcessExit => {
            view.with_terminating_frame_content_process_for_document_scope_probe(|| ())
        }
        ParseFailure::ProcessKill => {
            view.with_killed_frame_content_process_for_document_scope_probe(|| ())
        }
        ParseFailure::Send | ParseFailure::DeadThreadSend | ParseFailure::DeadProcessSend => {
            unreachable!("Only frame paths cover a failed send")
        }
    }
    let mut first_page = None;
    drive_until(servo, deadline, || {
        first_page = frame_state(&view)
            .ok()
            .filter(|state| state.0 != second.0 && state.1 && !state.3);
        first_page.is_some()
    })
    .map_err(|error| {
        anyhow::anyhow!(
            "The first failure did not give the frame a crash page: {error}; frame={:?}",
            frame_state(&view).ok()
        )
    })?;
    let first_page = first_page.unwrap();
    ensure!(
        first_page
            .2
            .as_deref()
            .is_some_and(|crash| crash.starts_with(reason)),
        "The first failure's crash page has the wrong reason: {first_page:?}"
    );
    wait_text(
        servo,
        &view,
        deadline,
        parent,
        FRAME_VIEW,
        &format!("{FRAME_HISTORY_SECOND}|3|2|SecurityError"),
    )?;
    group_notice(
        &delegate.frame_failures.borrow(),
        parent,
        &[first_failed],
        failure,
    )?;
    // Back rebuilds the first document, and the host withholds its response. The traversal
    // stays pending, and the frame still shows the first crash page.
    delegate
        .hold_documents
        .borrow_mut()
        .push(FRAME_HISTORY_FIRST.to_owned());
    let traversal = view.go_back(1);
    drive_until(servo, deadline, || {
        held_count(&delegate, FRAME_HISTORY_FIRST) == 1
    })?;
    settle(servo, deadline, 300)?;
    let (_, pending) = frame_ids(&view)?;
    let before = frame_state(&view)?;
    ensure!(
        pending.is_some()
            && before == (first_page.0, true, first_page.2.clone(), true)
            && !delegate.traversals.borrow().contains(&traversal),
        "The back traversal is not pending: pending={pending:?}, frame={before:?}"
    );
    ensure!(
        delegate.active.get() == Some(parent)
            && delegate.crash_reasons.borrow().is_empty()
            && delegate.frame_failures.borrow().len() == 1
            && view
                .crash_pending_script_thread_for_document_scope_probe()
                .is_none(),
        "The pending traversal changed the parent or created a top-level pipeline"
    );
    let failed_pending = frame_at(parent, true, &[(frame_context, pending.unwrap())]);
    if let Some((parent_process, _)) = processes {
        let pending_process = view.pending_frame_content_process_id_for_document_scope_probe();
        ensure!(
            pending_process != std::process::id()
                && pending_process != parent_process
                && pending_process != view.frame_content_process_id_for_document_scope_probe(),
            "The pending traversal did not run in a process of its own"
        );
    }
    let ticket = delegate.ticket(parent)?;
    let reply = scoped(servo, &view, deadline, parent, "'before-traversal-failure'")?;
    ensure!(reply.is_ok(), "Frame traversal control failed");
    let parent_loop_ticket = parent_loop_delegate.ticket(parent_loop_document)?;
    let parent_loop_reply = scoped(
        servo,
        &parent_loop,
        deadline,
        parent_loop_document,
        "'parent-loop-retained'",
    )?;
    ensure!(
        parent_loop_reply.is_ok(),
        "Parent-loop popup control failed"
    );
    // The second failure ends the pending traversal's event loop. Hold the parent's script
    // thread, so its callbacks cannot complete until the constellation has handled it.
    let mut separate = None;
    let (audit, handled, held) = view.with_paused_script_for_document_scope_probe(|| {
        let audit = CleanupAudit::queue(&view, Some(parent), &delegate, true);
        match failure {
            ParseFailure::ScriptThread => {
                separate = view.crash_pending_frame_script_thread_for_document_scope_probe();
            }
            ParseFailure::ProcessExit => {
                view.with_terminating_pending_frame_content_process_for_document_scope_probe(|| ())
            }
            ParseFailure::ProcessKill => {
                view.with_killed_pending_frame_content_process_for_document_scope_probe(|| ())
            }
            ParseFailure::Send | ParseFailure::DeadThreadSend | ParseFailure::DeadProcessSend => {
                unreachable!("Only frame paths cover a failed send")
            }
        }
        let barrier = deadline.min(Instant::now() + Duration::from_secs(4));
        // A revocation of the parent also ends this wait, so the check below reports it.
        let handled = drive_until(servo, barrier, || {
            delegate.frame_failures.borrow().len() == 2
                || audit.calls.get() > 0
                || delegate.crashed.get()
        })
        .and_then(|()| settle(servo, barrier, 200));
        let held = (
            audit.calls.get(),
            delegate.active.get(),
            delegate.crash_reasons.borrow().clone(),
            frame_ids(&view).ok(),
            frame_state(&view).ok(),
            delegate.frame_failures.borrow().clone(),
            delegate.traversals.borrow().contains(&traversal),
        );
        (audit, handled, held)
    });
    ensure!(
        matches!(
            failure,
            ParseFailure::ProcessExit | ParseFailure::ProcessKill
        ) || separate == Some(true),
        "Probe did not reach the pending pipeline in a separate event loop: {separate:?}"
    );
    handled.map_err(|error| {
        anyhow::anyhow!(
            "The pending traversal's {} was not handled within the barrier: {error}; frame={:?}",
            failure.how(),
            frame_state(&view).ok(),
        )
    })?;
    let (calls, active, crashes, ids_held, frame_held, notices, completed) = held;
    ensure!(
        (calls, active, crashes.as_slice()) == (0, Some(parent), &[][..]),
        "The pending traversal's {} revoked the healthy parent: calls={calls}, active={active:?}, crashes={crashes:?}",
        failure.how()
    );
    // One notice per failure. The second names the traversal's pending pipeline.
    ensure!(
        notices.len() == 2
            && notices[1].document == Some(parent)
            && notices[1].frames == [failed_pending.clone()]
            && failure.reported(&notices[1].reason),
        "Unexpected frame failure notices: {notices:?}; expected {failed_pending:?} for {parent:?}"
    );
    ensure!(
        ids_held == Some((frame_context, None))
            && frame_held == Some((first_page.0, true, first_page.2.clone(), false)),
        "The failed pending pipeline was not closed, or the frame changed early: ids={ids_held:?}, frame={frame_held:?}"
    );
    // The constellation completes the traversal when its pending pipeline closes.
    ensure!(
        completed,
        "The host did not receive the traversal's completion inside the barrier"
    );
    // The parent's held callbacks then complete in the same document.
    drive_until(servo, deadline, || audit.calls.get() == 8)?;
    audit.check_completed(parent)?;
    ensure!(
        parent_loop_delegate.active.get() == Some(parent_loop_document)
            && parent_loop_delegate.generation.get() == parent_loop_ticket.generation
            && !parent_loop_delegate.crashed.get(),
        "The failure revoked a document in the parent's event loop"
    );
    ensure!(
        parent_loop_delegate.deliver(parent_loop_ticket, parent_loop_reply),
        "The parent loop's retained reply lost its scope"
    );
    // The frame's error page then replaces the first crash page.
    let mut second_page = None;
    drive_until(servo, deadline, || {
        second_page = frame_state(&view)
            .ok()
            .filter(|state| state.0 != first_page.0 && state.1 && !state.3);
        second_page.is_some()
    })
    .map_err(|error| {
        anyhow::anyhow!(
            "The failed traversal did not give the frame a new crash page: {error}; frame={:?}",
            frame_state(&view).ok()
        )
    })?;
    let second_page = second_page.unwrap();
    ensure!(
        second_page
            .2
            .as_deref()
            .is_some_and(|crash| crash.starts_with(reason))
            && child_frames(&view).len() == 1
            && child_frames(&view)[0].pipeline == second_page.0,
        "The failed traversal did not get a crash page: {second_page:?}"
    );
    let after = format!("{FRAME_HISTORY_SECOND}|4|2|SecurityError");
    wait_text(servo, &view, deadline, parent, FRAME_VIEW, &after)?;
    ensure!(
        readiness(&delegate, parent) == ["dom-ready", "load-complete"]
            && delegate.active.get() == Some(parent)
            && delegate.generation.get() == ticket.generation
            && !delegate.crashed.get()
            && view.pending_evaluations_for_document_scope_probe() == 0,
        "The parent did not keep its document: readiness={:?}, active={:?}, crashes={:?}",
        readiness(&delegate, parent),
        delegate.active.get(),
        delegate.crash_reasons.borrow()
    );
    ensure!(
        delegate.deliver(ticket, reply),
        "The parent's retained reply lost its scope"
    );
    if let Some((parent_process, _)) = processes {
        let crash_process = view.frame_content_process_id_for_document_scope_probe();
        ensure!(
            crash_process != parent_process && crash_process != std::process::id(),
            "The frame's crash page did not run in a content process of its own"
        );
    }
    // A late response for the traversal's document must not reach any live document.
    let errors_before_release = engine_errors.0.borrow().len();
    release_held_document(&delegate, FRAME_HISTORY_FIRST)?;
    settle(servo, deadline, 300)?;
    ensure!(
        identity(servo, &view, deadline)? == parent
            && frame_state(&view)? == second_page
            && readiness(&delegate, parent) == ["dom-ready", "load-complete"]
            && delegate.crash_reasons.borrow().is_empty()
            && !parent_loop_delegate.crashed.get(),
        "The late traversal response changed the parent or the frame's crash page: frame={:?}",
        frame_state(&view).ok()
    );
    text(
        scoped(servo, &view, deadline, parent, FRAME_VIEW)?,
        parent,
        &after,
    )?;
    let late_errors = engine_errors.0.borrow()[errors_before_release..].to_vec();
    ensure!(
        late_errors.is_empty(),
        "The late traversal response raised engine errors: {late_errors:?}"
    );
    // The parent has exactly one notice for each failure. Nothing else receives one.
    ensure!(
        delegate.frame_failures.borrow().len() == 2
            && delegate.frame_failures.borrow()[1].frames == [failed_pending.clone()],
        "Unexpected frame failure notices after the late response: {:?}",
        delegate.frame_failures.borrow()
    );
    no_frame_notice("parent-loop popup", &parent_loop_delegate)?;
    // Further traversals inside the frame complete without a hang, and the frame keeps its
    // crash page. This is the observed rule: the failed traversal's entry holds the crash page.
    for (name, traversal) in [("back", view.go_back(1)), ("forward", view.go_forward(1))] {
        drive_until(servo, deadline, || {
            delegate.traversals.borrow().contains(&traversal)
        })
        .map_err(|error| anyhow::anyhow!("A {name} traversal did not complete: {error}"))?;
        settle(servo, deadline, 200)?;
        ensure!(
            frame_state(&view)? == second_page && delegate.crash_reasons.borrow().is_empty(),
            "A {name} traversal changed the frame after the failed traversal: {:?}",
            frame_state(&view).ok()
        );
    }
    text(
        scoped(servo, &view, deadline, parent, FRAME_VIEW)?,
        parent,
        &after,
    )?;
    // Reload replaces the parent, and the first child loads again. A new URL recovers.
    delegate.hold_documents.borrow_mut().clear();
    view.reload();
    drive_until(servo, deadline, || {
        delegate.active.get().is_some_and(|id| id != parent)
    })?;
    wait_marker(servo, &view, deadline, TRAVERSAL_PARENT)?;
    let reloaded = identity(servo, &view, deadline)?;
    ensure!(reloaded != parent, "Reload kept the parent scope");
    stale(scoped(servo, &view, deadline, parent, "'obsolete'")?)?;
    wait_text(
        servo,
        &view,
        deadline,
        reloaded,
        FRAME_VIEW,
        &format!("{FRAME_HISTORY_FIRST}|1|1|SecurityError"),
    )?;
    ensure!(
        frame_state(&view)?.2.is_none() && !frame_state(&view)?.3,
        "Reload kept the frame's crash page"
    );
    load(servo, &view, deadline, "/after-frame-traversal-failure")?;
    text(
        scoped(
            servo,
            &parent_loop,
            deadline,
            parent_loop_document,
            "'parent-loop-survivor'",
        )?,
        parent_loop_document,
        "parent-loop-survivor",
    )?;
    let (survivor, survivor_document) = survivor;
    text(
        scoped(
            servo,
            survivor,
            deadline,
            survivor_document,
            "'frame-traversal-survivor'",
        )?,
        survivor_document,
        "frame-traversal-survivor",
    )?;
    ensure!(
        audit.calls.get() == 8,
        "Frame traversal recovery repeated callbacks"
    );
    Ok(format!(
        "{} twice, once for the frame's second document and once for the pending back traversal, parent kept its document, scope, and retained reply, one frame notice for each failure, the host received the traversal's completion, 8 held parent callbacks completed, parent-loop popup kept scope, the second crash page replaced the first, late response ignored, further back and forward completed without changing the frame, reload and new URL recover, survivor usable",
        failure.how(),
    ))
}

const VIEW_CRASH_PARENT: &str = "/frame-view-crash-parent";

// A whole view fails while its cross-site frame holds two entries of the joint session history.
// The frame runs in another event loop than the parent, so the failure ends only the parent's.
// The view has no frame notice, because its own document failed. Recovery drops the failed
// document's entries, including the frame's two. The history that remains is observed, not an
// owner decision: the crash page replaces both entries, back reaches the page before the
// parent, and forward rebuilds the crash page. No dead pipeline returns. Reload from the
// rebuilt crash page loads the parent and its frame again, and the frame's history restarts.
#[allow(clippy::too_many_arguments)]
fn frame_view_crash_history(
    servo: &Servo,
    context: Rc<dyn RenderingContext>,
    deadline: Instant,
    engine_errors: &BackendErrors,
    multiprocess: bool,
    survivor: (&WebView, DocumentIdentity),
    failure: ParseFailure,
) -> Result<String> {
    ensure!(!failure.is_send(), "Only frame paths cover a failed send");
    let reason = failure.reason();
    let delegate = Rc::new(Delegate::default());
    *delegate.frame_markup.borrow_mut() = Some((
        VIEW_CRASH_PARENT.into(),
        format!(
            "{FRAME_LISTENER}<iframe {FRAME_LOADS} src='{FRAME_ORIGIN}{FRAME_HISTORY_FIRST}'></iframe>"
        ),
    ));
    let view = WebViewBuilder::new(servo, context.clone())
        .url(url::Url::parse(&format!("{ORIGIN}{FUTURE_FIRST}"))?)
        .delegate(delegate.clone())
        .build();
    drive_until(servo, deadline, || delegate.active.get().is_some())?;
    wait_marker(servo, &view, deadline, FUTURE_FIRST)?;
    let plain = identity(servo, &view, deadline)?;
    load(servo, &view, deadline, VIEW_CRASH_PARENT)?;
    let parent = identity(servo, &view, deadline)?;
    ensure!(
        parent != plain,
        "Loading the parent kept the first page's scope"
    );
    // The history counts the plain page, the parent with its first child, and the second child.
    wait_text(
        servo,
        &view,
        deadline,
        parent,
        FRAME_VIEW,
        &format!("{FRAME_HISTORY_FIRST}|1|2|SecurityError"),
    )?;
    drive_until(servo, deadline, || {
        readiness(&delegate, parent).contains(&"load-complete")
    })?;
    text(
        scoped(
            servo,
            &view,
            deadline,
            parent,
            &format!(
                "document.querySelector('iframe').src = '{FRAME_ORIGIN}{FRAME_HISTORY_SECOND}'; 'navigating'"
            ),
        )?,
        parent,
        "navigating",
    )?;
    wait_text(
        servo,
        &view,
        deadline,
        parent,
        FRAME_VIEW,
        &format!("{FRAME_HISTORY_SECOND}|2|3|SecurityError"),
    )?;
    let before = child_frames(&view);
    ensure!(
        before.len() == 1
            && before[0].live
            && before[0].crash.is_none()
            && !before[0].pending
            && before[0].parent.is_some(),
        "The frame was not live before the failure: {before:?}"
    );
    let old_context = before[0].context;
    let old_pipeline = before[0].pipeline;
    if multiprocess {
        let host = std::process::id();
        let parent_process = view.content_process_id_for_document_scope_probe();
        let frame_process = view.frame_content_process_id_for_document_scope_probe();
        ensure!(
            parent_process != host && frame_process != host && frame_process != parent_process,
            "The frame did not run in its own process"
        );
    }
    let errors_before = engine_errors.0.borrow().len();
    let ticket = delegate.ticket(parent)?;
    let reply = scoped(servo, &view, deadline, parent, "'before-view-crash'")?;
    ensure!(reply.is_ok(), "View crash control failed");
    let queue = || CleanupAudit::queue(&view, Some(parent), &delegate, true);
    let audit = match failure {
        ParseFailure::ScriptThread => {
            view.crash_script_thread_for_document_scope_probe();
            queue()
        }
        ParseFailure::ProcessExit => {
            view.with_terminating_content_process_for_document_scope_probe(queue)
        }
        ParseFailure::ProcessKill => {
            view.with_killed_content_process_for_document_scope_probe(queue)
        }
        ParseFailure::Send | ParseFailure::DeadThreadSend | ParseFailure::DeadProcessSend => {
            unreachable!("Only frame paths cover a failed send")
        }
    };
    // Only revocation can complete these callbacks. The view fails as a whole.
    drive_until(servo, failure.wait(deadline), || {
        audit.calls.get() == 8 && delegate.crashed.get()
    })
    .map_err(|error| {
        anyhow::anyhow!(
            "View crash {} did not revoke: {error}; active={:?}, calls={}",
            failure.how(),
            delegate.active.get(),
            audit.calls.get()
        )
    })?;
    audit.check()?;
    ensure!(
        delegate.crash_reasons.borrow().as_slice() == [reason]
            && view.pending_evaluations_for_document_scope_probe() == 0,
        "Unexpected failure notifications: {:?}",
        delegate.crash_reasons.borrow()
    );
    delegate.reject(ticket, reply)?;
    drive_until(servo, deadline, || {
        delegate.active.get().is_some_and(|id| id != parent)
    })?;
    let crash = identity(servo, &view, deadline)?;
    crash_page(servo, &view, deadline, crash, reason)?;
    settle(servo, deadline, 300)?;
    // Observed: the crash page replaced the parent's and the frame's entries, so the joint
    // history has two entries and the crash document has no child frame.
    text(
        scoped(servo, &view, deadline, crash, "String(history.length)")?,
        crash,
        "2",
    )?;
    ensure!(
        child_frames(&view).is_empty(),
        "The crash document kept a child frame: {:?}",
        child_frames(&view)
    );
    no_frame_notice("failed view", &delegate)?;
    // Back reaches the page before the parent, in a new document. No parent entry is left.
    let traversal = view.go_back(1);
    drive_until(servo, deadline, || {
        delegate.traversals.borrow().contains(&traversal)
    })?;
    wait_marker(servo, &view, deadline, FUTURE_FIRST)?;
    let back = identity(servo, &view, deadline)?;
    ensure!(
        back != plain && back != parent && back != crash,
        "Back after the view crash kept an old scope"
    );
    for old in [plain, parent, crash] {
        stale(scoped(servo, &view, deadline, old, "'obsolete'")?)?;
    }
    text(
        scoped(servo, &view, deadline, back, "String(history.length)")?,
        back,
        "2",
    )?;
    ensure!(
        child_frames(&view).is_empty(),
        "The page before the parent has a child frame"
    );
    // Forward rebuilds the crash page in a new document. It has no frame.
    let traversal = view.go_forward(1);
    drive_until(servo, deadline, || {
        delegate.traversals.borrow().contains(&traversal)
    })?;
    drive_until(servo, deadline, || {
        delegate.active.get().is_some_and(|id| id != back)
    })?;
    let rebuilt = identity(servo, &view, deadline)?;
    ensure!(
        rebuilt != crash && rebuilt != back,
        "Forward after the view crash kept an old scope"
    );
    crash_page(servo, &view, deadline, rebuilt, reason)?;
    ensure!(
        child_frames(&view).is_empty(),
        "The rebuilt crash page has a child frame"
    );
    // Reload loads the parent and its frame again, without the crash page's sandboxing.
    view.reload();
    drive_until(servo, deadline, || {
        delegate.active.get().is_some_and(|id| id != rebuilt)
    })?;
    wait_marker(servo, &view, deadline, VIEW_CRASH_PARENT)?;
    let reloaded = identity(servo, &view, deadline)?;
    ensure!(
        reloaded != rebuilt && reloaded != parent,
        "Reload kept an old scope"
    );
    text(
        scoped(servo, &view, deadline, reloaded, "String(window.origin)")?,
        reloaded,
        ORIGIN,
    )?;
    wait_text(
        servo,
        &view,
        deadline,
        reloaded,
        FRAME_VIEW,
        &format!("{FRAME_HISTORY_FIRST}|1|2|SecurityError"),
    )?;
    let reloaded_frames = child_frames(&view);
    ensure!(
        reloaded_frames.len() == 1
            && reloaded_frames[0].live
            && reloaded_frames[0].crash.is_none()
            && !reloaded_frames[0].pending
            && reloaded_frames[0].context != old_context
            && reloaded_frames[0].pipeline != old_pipeline,
        "Reload did not load a new live frame: {reloaded_frames:?}"
    );
    if multiprocess {
        ensure!(
            view.frame_content_process_id_for_document_scope_probe()
                != view.content_process_id_for_document_scope_probe(),
            "The reloaded frame shares the parent's process"
        );
    }
    let first_pipeline = reloaded_frames[0].pipeline;
    // The frame's history restarts. A second child and a traversal inside the frame work, and
    // the parent keeps its identity through both traversals.
    text(
        scoped(
            servo,
            &view,
            deadline,
            reloaded,
            &format!(
                "document.querySelector('iframe').src = '{FRAME_ORIGIN}{FRAME_HISTORY_SECOND}'; 'navigating'"
            ),
        )?,
        reloaded,
        "navigating",
    )?;
    wait_text(
        servo,
        &view,
        deadline,
        reloaded,
        FRAME_VIEW,
        &format!("{FRAME_HISTORY_SECOND}|2|3|SecurityError"),
    )?;
    let second_frames = child_frames(&view);
    ensure!(
        second_frames.len() == 1
            && second_frames[0].live
            && second_frames[0].context == reloaded_frames[0].context
            && second_frames[0].pipeline != first_pipeline,
        "The frame's second child is not a live new pipeline: {second_frames:?}"
    );
    let second_pipeline = second_frames[0].pipeline;
    // Observed: back reactivates the first child's live pipeline, which posts no new path, so the
    // frame's reported path and load count stay the same.
    for (back, pipeline) in [(true, first_pipeline), (false, second_pipeline)] {
        let traversal = if back {
            view.go_back(1)
        } else {
            view.go_forward(1)
        };
        drive_until(servo, deadline, || {
            delegate.traversals.borrow().contains(&traversal)
        })?;
        settle(servo, deadline, 300)?;
        let frames = child_frames(&view);
        ensure!(
            frames.len() == 1
                && frames[0].live
                && frames[0].crash.is_none()
                && frames[0].pipeline == pipeline
                && delegate.active.get() == Some(reloaded),
            "A traversal inside the reloaded frame changed the wrong state: {frames:?}"
        );
        text(
            scoped(servo, &view, deadline, reloaded, FRAME_VIEW)?,
            reloaded,
            &format!("{FRAME_HISTORY_SECOND}|2|3|SecurityError"),
        )?;
    }
    ensure!(
        delegate.crash_reasons.borrow().as_slice() == [reason]
            && delegate.frame_failures.borrow().is_empty(),
        "Recovery repeated failure notifications"
    );
    let late_errors = engine_errors.0.borrow()[errors_before..].to_vec();
    ensure!(
        late_errors.is_empty(),
        "The view crash recovery raised engine errors: {late_errors:?}"
    );
    load(servo, &view, deadline, "/after-frame-view-crash")?;
    let recovered = identity(servo, &view, deadline)?;
    ensure!(
        recovered != reloaded,
        "A new URL kept the reloaded parent's scope"
    );
    stale(scoped(servo, &view, deadline, reloaded, "'obsolete'")?)?;
    text(
        scoped(servo, &view, deadline, recovered, "'view-crash-recovered'")?,
        recovered,
        "view-crash-recovered",
    )?;
    let (survivor, survivor_document) = survivor;
    text(
        scoped(
            servo,
            survivor,
            deadline,
            survivor_document,
            "'view-crash-survivor'",
        )?,
        survivor_document,
        "view-crash-survivor",
    )?;
    Ok(format!(
        "{}, the whole view failed with one crash notification and no frame notice, 8 held callbacks completed as stale, the crash page replaced the parent's entries and the frame's two (observed: history length 2, no child frame), back reached the page before the parent and forward rebuilt the crash page, reload loaded the parent and a new live frame with the origin {ORIGIN}, the frame's history restarted and back and forward inside it kept the parent's identity and reactivated its live pipelines, new URL recovers, survivor usable",
        failure.how(),
    ))
}

const INHERITED_OPENER: &str = "/inherited-sandbox-opener";
const INHERITED_FRAME: &str = "/inherited-sandbox-frame";
const INHERITED_POPUP: &str = "/inherited-sandbox-popup";
const INHERITED_SECOND: &str = "/inherited-sandbox-second";
const INHERITED_NEXT: &str = "/inherited-sandbox-next";
const INHERITED_LINK_OPENER: &str = "/inherited-sandbox-link-opener";
const INHERITED_LINK_FRAME: &str = "/inherited-sandbox-link-frame";
const INHERITED_CSP_OPENER: &str = "/inherited-sandbox-csp-opener";

// Where a popup's inherited sandboxing flags come from. The opener of each source asks for a
// popup at `INHERITED_POPUP`, which no source's response gives a sandboxing header of its own.
#[derive(Clone, Copy, PartialEq)]
enum InheritedSource {
    // `window.open()` in a frame with `sandbox='allow-scripts allow-popups'`.
    Frame,
    // Activation of a `target=_blank` link in that kind of frame.
    Link,
    // `window.open()` in a top-level document whose response has
    // `Content-Security-Policy: sandbox allow-scripts allow-popups`.
    Csp,
}

impl InheritedSource {
    fn opener_path(self) -> &'static str {
        match self {
            Self::Frame => INHERITED_OPENER,
            Self::Link => INHERITED_LINK_OPENER,
            Self::Csp => INHERITED_CSP_OPENER,
        }
    }

    // Markup of the opener page. The CSP opener has none: its header is the source.
    fn opener_markup(self) -> Option<String> {
        match self {
            Self::Frame => Some(format!(
                "{FRAME_LISTENER}<iframe sandbox='allow-scripts allow-popups' src='{INHERITED_FRAME}'></iframe>"
            )),
            // The opener's own link has no sandbox, so it opens an unsandboxed popup.
            Self::Link => Some(format!(
                "{FRAME_LISTENER}<iframe sandbox='allow-scripts allow-popups' src='{INHERITED_LINK_FRAME}'></iframe><a id='plain-link' target='_blank' href='{INHERITED_POPUP}'>plain</a>"
            )),
            Self::Csp => None,
        }
    }

    fn has_frame(self) -> bool {
        self != Self::Csp
    }

    // A script for the opener that opens the popup at `INHERITED_POPUP`.
    fn open_script(self) -> &'static str {
        match self {
            Self::Frame | Self::Link => "frames[0].postMessage('open', '*'); 'opening'",
            Self::Csp => "window.open('/inherited-sandbox-popup'); 'opening'",
        }
    }

    // A script that opens a popup with no URL. A link always has a URL.
    fn blank_script(self) -> Option<&'static str> {
        match self {
            Self::Frame => Some("frames[0].postMessage('open-blank', '*'); 'opening'"),
            Self::Link => None,
            Self::Csp => Some("window.open(); 'opening'"),
        }
    }

    fn inherited_from(self) -> &'static str {
        match self {
            Self::Frame => "a sandboxed frame's flags",
            Self::Link => "the flags of a sandboxed frame's target=_blank link",
            Self::Csp => "the flags of a document with a Content-Security-Policy sandbox directive",
        }
    }

    fn opener_kept(self) -> &'static str {
        if self.has_frame() {
            "the opener and its frame kept their documents"
        } else {
            "the opener kept its document"
        }
    }
}

// The origin, the page's own marker script, and an inserted script. A document with the
// sandboxed-scripts flag runs neither script. Call it once in each document.
fn sandbox_state() -> String {
    format!("String(window.origin) + '|' + String(window.marker) + '|' + {INSERTED_SCRIPT}")
}

// The popup's inherited sandboxing: an opaque origin, and scripts run.
fn inherited_state(path: &str) -> String {
    format!("null|{path}|true")
}
// Servo's error page has every sandboxing flag, so it runs no scripts.
const CRASH_STATE: &str = "null|undefined|undefined";

// Fail a view's own top-level document, so the view fails as a whole. Return its crash page.
fn fail_view(
    servo: &Servo,
    (view, delegate): (&WebView, &Rc<Delegate>),
    deadline: Instant,
    document: DocumentIdentity,
    failure: ParseFailure,
) -> Result<DocumentIdentity> {
    let reason = failure.reason();
    let before = delegate.crash_reasons.borrow().len();
    let ticket = delegate.ticket(document)?;
    let reply = scoped(servo, view, deadline, document, "'before-view-failure'")?;
    ensure!(reply.is_ok(), "View failure control failed");
    let queue = || CleanupAudit::queue(view, Some(document), delegate, true);
    let audit = match failure {
        ParseFailure::ScriptThread => {
            view.crash_script_thread_for_document_scope_probe();
            queue()
        }
        ParseFailure::ProcessExit => {
            view.with_terminating_content_process_for_document_scope_probe(queue)
        }
        ParseFailure::ProcessKill => {
            view.with_killed_content_process_for_document_scope_probe(queue)
        }
        ParseFailure::Send | ParseFailure::DeadThreadSend | ParseFailure::DeadProcessSend => {
            unreachable!("Only frame paths cover a failed send")
        }
    };
    drive_until(servo, failure.wait(deadline), || {
        audit.calls.get() == 8 && delegate.crash_reasons.borrow().len() > before
    })
    .map_err(|error| {
        anyhow::anyhow!(
            "View failure {} did not revoke: {error}; active={:?}, calls={}",
            failure.how(),
            delegate.active.get(),
            audit.calls.get()
        )
    })?;
    audit.check()?;
    ensure!(
        delegate.crash_reasons.borrow()[before..] == [reason]
            && view.pending_evaluations_for_document_scope_probe() == 0,
        "Unexpected failure notifications: {:?}",
        delegate.crash_reasons.borrow()
    );
    delegate.reject(ticket, reply)?;
    drive_until(servo, deadline, || {
        delegate.active.get().is_some_and(|id| id != document)
    })?;
    let crash = identity(servo, view, deadline)?;
    crash_page(servo, view, deadline, crash, reason)?;
    text(
        scoped(servo, view, deadline, crash, &sandbox_state())?,
        crash,
        CRASH_STATE,
    )?;
    stale(scoped(servo, view, deadline, document, "'obsolete'")?)?;
    Ok(crash)
}

// Reload a crash page and return the new document after its load event. A fetched reload
// activates at its response headers, before its scripts run.
fn reload_crash_page(
    servo: &Servo,
    (view, delegate): (&WebView, &Delegate),
    deadline: Instant,
    crash: DocumentIdentity,
) -> Result<DocumentIdentity> {
    view.reload();
    drive_until(servo, deadline, || {
        delegate.active.get().is_some_and(|id| id != crash)
    })?;
    let reloaded = identity(servo, view, deadline)?;
    drive_until(servo, deadline, || {
        readiness(delegate, reloaded).contains(&"load-complete")
    })?;
    Ok(reloaded)
}

// A popup that a sandboxed frame opens inherits the frame's sandboxing flags. The frame has
// `allow-scripts` and `allow-popups` but not `allow-popups-to-escape-sandbox`, so the popup has
// an opaque origin and runs scripts. Its own document fails, so the popup fails as a whole view.
// Reload from its crash page must restore the inherited flags. So must back to an earlier page
// whose pipeline recovery closed, and reload after a later failure closes that crash page in
// history and back rebuilds it in a new pipeline. The source selects how the popup is opened:
// the frame's `window.open()`, a `target=_blank` link in the frame, or `window.open()` in a
// top-level document whose response has a Content-Security-Policy sandbox directive.
#[allow(clippy::too_many_arguments)]
fn inherited_sandbox_failure(
    servo: &Servo,
    context: Rc<dyn RenderingContext>,
    deadline: Instant,
    engine_errors: &BackendErrors,
    multiprocess: bool,
    survivor: (&WebView, DocumentIdentity),
    failure: ParseFailure,
    source: InheritedSource,
) -> Result<String> {
    let reason = failure.reason();
    let (opener, opener_delegate, opener_document) =
        inherited_opener(servo, context.clone(), deadline, source)?;
    let frames = child_frames(&opener);
    ensure!(
        frames.len() == usize::from(source.has_frame())
            && frames
                .iter()
                .all(|frame| frame.live && frame.crash.is_none()),
        "The opener's frames were not as expected: {frames:?}"
    );
    let frame_pipeline = frames.first().map(|frame| frame.pipeline);
    let (popup, delegate) = open_inherited_popup(
        servo,
        context.clone(),
        deadline,
        (&opener, &*opener_delegate, opener_document),
        source.open_script(),
    )?;
    wait_marker(servo, &popup, deadline, INHERITED_POPUP).context("The popup did not load")?;
    let document = identity(servo, &popup, deadline)?;
    drive_until(servo, deadline, || {
        readiness(&delegate, document).contains(&"load-complete")
    })?;
    text(
        scoped(servo, &popup, deadline, document, &sandbox_state())?,
        document,
        &inherited_state(INHERITED_POPUP),
    )
    .context("The popup did not inherit the frame's flags")?;
    let processes = multiprocess.then(|| {
        (
            opener.content_process_id_for_document_scope_probe(),
            source
                .has_frame()
                .then(|| opener.frame_content_process_id_for_document_scope_probe()),
        )
    });
    if let Some((opener_process, frame_process)) = processes {
        let host = std::process::id();
        let popup_process = popup.content_process_id_for_document_scope_probe();
        if let Some(frame_process) = frame_process {
            ensure!(
                opener_process != host
                    && frame_process != host
                    && popup_process != host
                    && frame_process != opener_process
                    && popup_process != opener_process
                    && popup_process != frame_process,
                "The opener, its sandboxed frame, and the popup did not run in three processes"
            );
        } else {
            ensure!(
                opener_process != host && popup_process != host && popup_process != opener_process,
                "The CSP opener and the popup did not run in separate processes"
            );
        }
    }
    let errors_before = engine_errors.0.borrow().len();
    let view = (&popup, &delegate);
    // The popup navigates itself. The second page inherits the flags through its target
    // snapshot, and history keeps the first page.
    text(
        scoped(
            servo,
            &popup,
            deadline,
            document,
            &format!("location.href = '{INHERITED_SECOND}'; 'navigating'"),
        )?,
        document,
        "navigating",
    )?;
    wait_marker(servo, &popup, deadline, INHERITED_SECOND)?;
    let second = identity(servo, &popup, deadline)?;
    drive_until(servo, deadline, || {
        readiness(&delegate, second).contains(&"load-complete")
    })?;
    text(
        scoped(
            servo,
            &popup,
            deadline,
            second,
            &format!("{} + '|' + history.length", sandbox_state()),
        )?,
        second,
        &format!("{}|2", inherited_state(INHERITED_SECOND)),
    )
    .context("The popup's second page did not inherit the flags")?;

    // The first failure. Reload from the crash page restores the inherited flags.
    let first_crash = fail_view(servo, view, deadline, second, failure)?;
    let reloaded = reload_crash_page(servo, (&popup, &delegate), deadline, first_crash)?;
    ensure!(
        reloaded != second && reloaded != first_crash,
        "Reload kept an old scope"
    );
    text(
        scoped(servo, &popup, deadline, reloaded, &sandbox_state())?,
        reloaded,
        &inherited_state(INHERITED_SECOND),
    )
    .context("Reload from the crash page")?;
    stale(scoped(servo, &popup, deadline, first_crash, "'obsolete'")?)?;

    // Recovery also closed the first page's pipeline. Back rebuilds it in a new pipeline, and
    // it must keep its inherited flags. Forward then reactivates the reloaded page.
    let traversal = popup.go_back(1);
    drive_until(servo, deadline, || {
        delegate.traversals.borrow().contains(&traversal)
    })?;
    wait_marker(servo, &popup, deadline, INHERITED_POPUP)?;
    let back = identity(servo, &popup, deadline)?;
    ensure!(
        back != document && back != reloaded,
        "Back after recovery kept an old scope"
    );
    drive_until(servo, deadline, || {
        readiness(&delegate, back).contains(&"load-complete")
    })?;
    text(
        scoped(servo, &popup, deadline, back, &sandbox_state())?,
        back,
        &inherited_state(INHERITED_POPUP),
    )
    .context("Back to the first page after recovery")?;
    let traversal = popup.go_forward(1);
    drive_until(servo, deadline, || {
        delegate.traversals.borrow().contains(&traversal)
    })?;
    drive_until(servo, deadline, || {
        delegate.active.get().is_some_and(|id| id != back)
    })?;
    let forward = identity(servo, &popup, deadline)?;
    ensure!(
        forward != reloaded && forward != back,
        "Forward after recovery kept an old scope"
    );
    text(
        scoped(
            servo,
            &popup,
            deadline,
            forward,
            "String(window.origin) + '|' + String(window.marker)",
        )?,
        forward,
        &format!("null|{INHERITED_SECOND}"),
    )
    .context("Forward to the reloaded page")?;

    // The second failure leaves a crash page whose load is the restored page. A new URL from
    // the embedder pushes a page after it, and the third failure closes that crash page in
    // history. Back rebuilds it in a new pipeline. The next page is on another site: an
    // unsandboxed page of the opener's site would join the opener's event loop and fail it.
    let second_crash = fail_view(servo, view, deadline, forward, failure)?;
    popup.load(url::Url::parse(&format!("{FRAME_ORIGIN}{INHERITED_NEXT}"))?);
    wait_marker(servo, &popup, deadline, INHERITED_NEXT)?;
    let next = identity(servo, &popup, deadline)?;
    // The popup sandboxing flag set belongs to the browsing context, so an embedder load keeps
    // the inherited flags: an opaque origin, with the frame's `allow-scripts` running scripts.
    text(
        scoped(servo, &popup, deadline, next, &sandbox_state())?,
        next,
        &inherited_state(INHERITED_NEXT),
    )
    .context("The embedder's next page")?;
    let third_crash = fail_view(servo, view, deadline, next, failure)?;
    let traversal = popup.go_back(1);
    drive_until(servo, deadline, || {
        delegate.traversals.borrow().contains(&traversal)
    })?;
    drive_until(servo, deadline, || {
        delegate.active.get().is_some_and(|id| id != third_crash)
    })?;
    let rebuilt = identity(servo, &popup, deadline)?;
    ensure!(
        rebuilt != second_crash && rebuilt != third_crash,
        "Back did not rebuild the closed crash entry"
    );
    crash_page(servo, &popup, deadline, rebuilt, reason)?;
    text(
        scoped(servo, &popup, deadline, rebuilt, &sandbox_state())?,
        rebuilt,
        CRASH_STATE,
    )?;
    let restored = reload_crash_page(servo, (&popup, &delegate), deadline, rebuilt)?;
    ensure!(
        restored != forward && restored != rebuilt,
        "Reload from the rebuilt crash page kept an old scope"
    );
    text(
        scoped(servo, &popup, deadline, restored, &sandbox_state())?,
        restored,
        &inherited_state(INHERITED_SECOND),
    )
    .context("Reload from the rebuilt crash page")?;
    for old in [
        document,
        second,
        reloaded,
        back,
        forward,
        next,
        second_crash,
        third_crash,
        rebuilt,
    ] {
        stale(scoped(servo, &popup, deadline, old, "'obsolete'")?)?;
    }
    ensure!(
        delegate.crash_reasons.borrow().as_slice() == [reason; 3]
            && delegate.frame_failures.borrow().is_empty(),
        "Unexpected popup failure notifications: {:?}",
        delegate.crash_reasons.borrow()
    );

    // The opener and its sandboxed frame ran in other event loops and keep their documents.
    let frames = child_frames(&opener);
    ensure!(
        opener_delegate.active.get() == Some(opener_document)
            && !opener_delegate.crashed.get()
            && frames.len() == usize::from(source.has_frame())
            && frames
                .iter()
                .all(|frame| frame.live && frame.crash.is_none())
            && frames.first().map(|frame| frame.pipeline) == frame_pipeline,
        "The popup's failures reached its opener: {frames:?}"
    );
    no_frame_notice("opener", &opener_delegate)?;
    if let Some((opener_process, frame_process)) = processes {
        ensure!(
            opener.content_process_id_for_document_scope_probe() == opener_process
                && frame_process.is_none_or(|frame_process| opener
                    .frame_content_process_id_for_document_scope_probe()
                    == frame_process),
            "The popup's failures replaced the opener's or the frame's process"
        );
    }
    text(
        scoped(servo, &opener, deadline, opener_document, "'opener-kept'")?,
        opener_document,
        "opener-kept",
    )?;
    let late_errors = engine_errors.0.borrow()[errors_before..].to_vec();
    ensure!(
        late_errors.is_empty(),
        "The popup's recovery raised engine errors: {late_errors:?}"
    );
    load(servo, &popup, deadline, "/after-inherited-sandbox")?;
    let recovered = identity(servo, &popup, deadline)?;
    ensure!(
        recovered != restored,
        "A new URL kept the restored page's scope"
    );
    text(
        scoped(servo, &popup, deadline, recovered, "'inherited-recovered'")?,
        recovered,
        "inherited-recovered",
    )?;
    let (survivor, survivor_document) = survivor;
    text(
        scoped(
            servo,
            survivor,
            deadline,
            survivor_document,
            "'inherited-survivor'",
        )?,
        survivor_document,
        "inherited-survivor",
    )?;
    Ok(format!(
        "{} three times in a popup that inherited {}, each crash page had the origin null and ran no scripts, reload restored the origin null with running scripts, back rebuilt the closed first page with its inherited flags and forward reactivated the reloaded page, the embedder's next page kept the inherited flags (origin null, scripts run), back rebuilt the closed crash page and reload from it restored the inherited flags again, {}, new URL recovers, survivor usable",
        failure.how(),
        source.inherited_from(),
        source.opener_kept(),
    ))
}

// A view whose popups carry inherited sandboxing from the source: a frame with
// `sandbox='allow-scripts allow-popups'` that opens popups when the parent asks, the same
// frame with a `target=_blank` link, or a top-level document with a CSP sandbox header.
// Return the opener, its delegate, and its document.
fn inherited_opener(
    servo: &Servo,
    context: Rc<dyn RenderingContext>,
    deadline: Instant,
    source: InheritedSource,
) -> Result<(WebView, Rc<Delegate>, DocumentIdentity)> {
    let delegate = Rc::new(Delegate::default());
    if let Some(markup) = source.opener_markup() {
        *delegate.frame_markup.borrow_mut() = Some((source.opener_path().into(), markup));
    }
    let opener = WebViewBuilder::new(servo, context)
        .url(url::Url::parse(&format!(
            "{ORIGIN}{}",
            source.opener_path()
        ))?)
        .delegate(delegate.clone())
        .build();
    drive_until(servo, deadline, || delegate.active.get().is_some())?;
    wait_marker(servo, &opener, deadline, source.opener_path())
        .context("The opener did not load")?;
    let document = identity(servo, &opener, deadline)?;
    if source.has_frame() {
        wait_text(
            servo,
            &opener,
            deadline,
            document,
            "String(window.frameState)",
            "ready",
        )?;
    } else {
        // The response header sandboxes the opener's own document.
        text(
            scoped(
                servo,
                &opener,
                deadline,
                document,
                "String(window.origin) + '|' + String(window.marker)",
            )?,
            document,
            &format!("null|{}", source.opener_path()),
        )
        .context("The opener's Content-Security-Policy sandbox did not apply")?;
    }
    Ok((opener, delegate, document))
}

// Run a script in the opener that opens a popup, and return the popup with its delegate.
fn open_inherited_popup(
    servo: &Servo,
    context: Rc<dyn RenderingContext>,
    deadline: Instant,
    (opener, delegate, document): (&WebView, &Delegate, DocumentIdentity),
    script: &str,
) -> Result<(WebView, Rc<Delegate>)> {
    let before = delegate.popups.borrow().len();
    // A `window.open()` in the opener's own script waits for the embedder to build the popup.
    let opening = queue(opener, document, script);
    drive_until(servo, deadline, || delegate.popups.borrow().len() > before)?;
    let popup_delegate = Rc::new(Delegate::default());
    let popup = delegate
        .popups
        .borrow_mut()
        .pop()
        .unwrap()
        .builder(context)
        .delegate(popup_delegate.clone())
        .build();
    text(receive(servo, deadline, opening)?, document, "opening")?;
    // The popup has no top browsing context until its initial document activates.
    drive_until(servo, deadline, || popup_delegate.active.get().is_some())?;
    Ok((popup, popup_delegate))
}

// Embedder load in a popup: load a page, wait for its marker, and check its state. The state is
// the origin, the page's marker script, and an inserted script.
fn embedder_load_state(
    servo: &Servo,
    popup: &WebView,
    deadline: Instant,
    url: &str,
    path: &str,
    expected: &str,
) -> Result<DocumentIdentity> {
    popup.load(url::Url::parse(url)?);
    wait_marker(servo, popup, deadline, path)?;
    let document = identity(servo, popup, deadline)?;
    text(
        scoped(servo, popup, deadline, document, &sandbox_state())?,
        document,
        expected,
    )?;
    Ok(document)
}

// The popup sandboxing flag set belongs to the browsing context. It is set when the popup is
// created and applies to every navigation of the context, including a URL that the embedder
// loads. The first popup is `window.open()` without a URL, so its initial `about:blank` is the
// only document that carries the flags until the embedder's load. Two embedder loads follow.
// The second page is on the opener's own site, which an unsandboxed page would share an event
// loop with. A popup of an unsandboxed opener is not affected: its embedder load keeps an
// ordinary origin.
fn inherited_sandbox_embedder_load(
    servo: &Servo,
    context: Rc<dyn RenderingContext>,
    deadline: Instant,
    multiprocess: bool,
    source: InheritedSource,
) -> Result<String> {
    let (opener, opener_delegate, opener_document) =
        inherited_opener(servo, context.clone(), deadline, source)?;
    let opener_context = (&opener, &*opener_delegate, opener_document);
    // The first popup has no URL when the source can open one. Otherwise its first page is the
    // popup page that the source opens.
    let (popup, delegate) = open_inherited_popup(
        servo,
        context.clone(),
        deadline,
        opener_context,
        source.blank_script().unwrap_or(source.open_script()),
    )?;
    let first_state = if source.blank_script().is_some() {
        "null|undefined|true".to_owned()
    } else {
        wait_marker(servo, &popup, deadline, INHERITED_POPUP).context("The popup did not load")?;
        inherited_state(INHERITED_POPUP)
    };
    let blank = identity(servo, &popup, deadline)?;
    text(
        scoped(servo, &popup, deadline, blank, &sandbox_state())?,
        blank,
        &first_state,
    )
    .context(if source.blank_script().is_some() {
        "The blank popup did not inherit the frame's flags"
    } else {
        "The popup did not inherit the flags"
    })?;
    let opener_process = multiprocess.then(|| opener.content_process_id_for_document_scope_probe());

    let next = embedder_load_state(
        servo,
        &popup,
        deadline,
        &format!("{FRAME_ORIGIN}{INHERITED_NEXT}"),
        INHERITED_NEXT,
        &inherited_state(INHERITED_NEXT),
    )
    .context("The first embedder load in the popup")?;
    let same_site = embedder_load_state(
        servo,
        &popup,
        deadline,
        &format!("{ORIGIN}{INHERITED_SECOND}"),
        INHERITED_SECOND,
        &inherited_state(INHERITED_SECOND),
    )
    .context("The second embedder load in the popup")?;
    ensure!(
        blank != next && next != same_site,
        "An embedder load kept an old scope"
    );
    stale(scoped(servo, &popup, deadline, next, "'obsolete'")?)?;
    if let Some(opener_process) = opener_process {
        ensure!(
            popup.content_process_id_for_document_scope_probe() != opener_process
                && popup.content_process_id_for_document_scope_probe() != std::process::id(),
            "The sandboxed popup's page ran in the opener's process"
        );
    }

    // The initial about:blank of a sandboxed popup has an opaque origin, which is not same
    // origin-domain with the next document, so no window is reused and no entry is discarded.
    // Back twice reactivates the live initial document: its pipeline, under a fresh identity,
    // with the inherited flags.
    if source.blank_script().is_some() {
        let mut departed = same_site;
        for _ in 0..2 {
            let traversal = popup.go_back(1);
            drive_until(servo, deadline, || {
                delegate.traversals.borrow().contains(&traversal)
                    && delegate.active.get().is_some_and(|id| id != departed)
            })?;
            departed = identity(servo, &popup, deadline)?;
        }
        ensure!(
            departed != blank && departed.pipeline_id() == blank.pipeline_id(),
            "Back to a sandboxed popup's initial about:blank did not reactivate its own pipeline"
        );
        text(
            scoped(servo, &popup, deadline, departed, &sandbox_state())?,
            departed,
            &first_state,
        )
        .context("Back to a sandboxed popup's initial about:blank discarded its entry")?;
    }

    // A popup of the same opener that no sandbox applies to keeps an ordinary origin. The CSP
    // opener's own document is sandboxed, so it has no such popup.
    let plain_script = match source {
        InheritedSource::Frame => Some(format!("window.open('{INHERITED_POPUP}'); 'opening'")),
        InheritedSource::Link => {
            Some("document.getElementById('plain-link').click(); 'opening'".to_owned())
        }
        InheritedSource::Csp => None,
    };
    if let Some(script) = plain_script {
        let (plain, _plain_delegate) =
            open_inherited_popup(servo, context, deadline, opener_context, &script)?;
        wait_marker(servo, &plain, deadline, INHERITED_POPUP)?;
        let plain_document = identity(servo, &plain, deadline)?;
        text(
            scoped(servo, &plain, deadline, plain_document, &sandbox_state())?,
            plain_document,
            &format!("{ORIGIN}|{INHERITED_POPUP}|true"),
        )
        .context("The unsandboxed popup")?;
        embedder_load_state(
            servo,
            &plain,
            deadline,
            &format!("{FRAME_ORIGIN}{INHERITED_NEXT}"),
            INHERITED_NEXT,
            &format!("{FRAME_ORIGIN}|{INHERITED_NEXT}|true"),
        )
        .context("The unsandboxed popup's embedder load")?;
    }

    ensure!(
        delegate.crash_reasons.borrow().is_empty()
            && delegate.frame_failures.borrow().is_empty()
            && opener_delegate.active.get() == Some(opener_document)
            && !opener_delegate.crashed.get(),
        "An embedder load raised a failure"
    );
    text(
        scoped(servo, &opener, deadline, opener_document, "'opener-kept'")?,
        opener_document,
        "opener-kept",
    )?;
    Ok(match source {
        InheritedSource::Frame => format!(
            "a popup from a sandboxed frame's window.open() with no URL kept its inherited flags through two embedder loads (origin null, scripts run, the opener's own site included), an unsandboxed popup's embedder load kept the origin {FRAME_ORIGIN}, no failure, opener usable"
        ),
        InheritedSource::Link => format!(
            "a popup from a sandboxed frame's target=_blank link kept its inherited flags through two embedder loads (origin null, scripts run, the opener's own site included), an unsandboxed popup from the opener's own link kept the origin {FRAME_ORIGIN} through its embedder load, no failure, opener usable"
        ),
        InheritedSource::Csp => "a popup from a Content-Security-Policy sandboxed document's window.open() with no URL kept its inherited flags through two embedder loads (origin null, scripts run, the opener's own site included), no failure, opener usable".to_owned(),
    })
}

// A history entry that eviction closes outside crash recovery. A small session history limit
// closes the oldest entry's pipeline when a third page loads. Back then rebuilds it from its
// stored load data, and the rebuilt page must keep the popup's inherited flags. The page after
// the evicted one is still live, so back to it keeps its page state. The rebuilt page does not.
fn inherited_sandbox_evicted_entry(
    servo: &Servo,
    context: Rc<dyn RenderingContext>,
    deadline: Instant,
    source: InheritedSource,
) -> Result<String> {
    let (opener, opener_delegate, opener_document) =
        inherited_opener(servo, context.clone(), deadline, source)?;
    let (popup, delegate) = open_inherited_popup(
        servo,
        context,
        deadline,
        (&opener, &*opener_delegate, opener_document),
        source.open_script(),
    )?;
    wait_marker(servo, &popup, deadline, INHERITED_POPUP).context("The popup did not load")?;
    let first = identity(servo, &popup, deadline)?;
    drive_until(servo, deadline, || {
        readiness(&delegate, first).contains(&"load-complete")
    })?;
    let mark = |document: DocumentIdentity, value: &str| -> Result<()> {
        text(
            scoped(
                servo,
                &popup,
                deadline,
                document,
                &format!("window.kept = '{value}'; 'marked'"),
            )?,
            document,
            "marked",
        )
    };
    text(
        scoped(servo, &popup, deadline, first, &sandbox_state())?,
        first,
        &inherited_state(INHERITED_POPUP),
    )
    .context("The popup did not inherit the frame's flags")?;
    mark(first, "first")?;

    // Keep one entry in the past. The third page's activation then evicts the first entry.
    servo.set_preference("session_history_max_length", servo::PrefValue::Int(1));
    let result = (|| -> Result<()> {
        let mut pages = vec![first];
        for path in [INHERITED_SECOND, INHERITED_NEXT] {
            let before = *pages.last().unwrap();
            text(
                scoped(
                    servo,
                    &popup,
                    deadline,
                    before,
                    &format!("location.href = '{path}'; 'navigating'"),
                )?,
                before,
                "navigating",
            )?;
            wait_marker(servo, &popup, deadline, path)?;
            let page = identity(servo, &popup, deadline)?;
            ensure!(page != before, "A navigation kept the old scope");
            mark(page, &path[1..])?;
            pages.push(page);
        }
        let (second, third) = (pages[1], pages[2]);
        let step_back = |document: DocumentIdentity| -> Result<DocumentIdentity> {
            let traversal = popup.go_back(1);
            drive_until(servo, deadline, || {
                delegate.traversals.borrow().contains(&traversal)
            })?;
            drive_until(servo, deadline, || {
                delegate.active.get().is_some_and(|id| id != document)
            })?;
            identity(servo, &popup, deadline)
        };
        let state_and_mark = format!("{} + '|' + String(window.kept)", sandbox_state());

        // The second entry is live, so back to it keeps its page state.
        let back_second = step_back(third)?;
        ensure!(
            back_second != second && back_second != third,
            "Back reused an old scope"
        );
        text(
            scoped(servo, &popup, deadline, back_second, &state_and_mark)?,
            back_second,
            &format!(
                "{}|{}",
                inherited_state(INHERITED_SECOND),
                &INHERITED_SECOND[1..]
            ),
        )
        .context("Back to the live second entry")?;

        // The first entry's pipeline closed. Back rebuilds it with its stored flags.
        let rebuilt = step_back(back_second)?;
        ensure!(
            rebuilt != first && rebuilt != back_second,
            "Back kept an old scope"
        );
        wait_marker(servo, &popup, deadline, INHERITED_POPUP)?;
        drive_until(servo, deadline, || {
            readiness(&delegate, rebuilt).contains(&"load-complete")
        })?;
        text(
            scoped(servo, &popup, deadline, rebuilt, &state_and_mark)?,
            rebuilt,
            &format!("{}|undefined", inherited_state(INHERITED_POPUP)),
        )
        .context("Back to the evicted first entry")?;
        for old in [first, second, third, back_second] {
            stale(scoped(servo, &popup, deadline, old, "'obsolete'")?)?;
        }
        Ok(())
    })();
    servo.set_preference("session_history_max_length", servo::PrefValue::Int(20));
    result?;
    ensure!(
        delegate.crash_reasons.borrow().is_empty()
            && delegate.frame_failures.borrow().is_empty()
            && opener_delegate.active.get() == Some(opener_document)
            && !opener_delegate.crashed.get(),
        "The rebuild raised a failure"
    );
    Ok(format!(
        "a popup that inherited {} loaded three pages with a session history limit of one, the first entry's pipeline closed without a failure, back kept the live second entry's page state, back rebuilt the first entry with the origin null, running scripts, and no page state, no crash notification or frame notice, limit restored",
        source.inherited_from()
    ))
}

// A history entry that the engine discards outside crash recovery and without eviction. The
// popup's first page has an `unload` listener, so it is unsalvageable when the host's navigation
// replaces it. Its script thread then asks the constellation to discard it, and the entry keeps
// the load data of the discarded pipeline, not an evicted entry's. Back rebuilds the first entry
// from that load data, and the rebuilt page must keep the popup's inherited flags. The second
// page has no listener, so its pipeline stays live and back and forward keep its page state.
fn inherited_sandbox_discarded_entry(
    servo: &Servo,
    context: Rc<dyn RenderingContext>,
    deadline: Instant,
    source: InheritedSource,
) -> Result<String> {
    let (opener, opener_delegate, opener_document) =
        inherited_opener(servo, context.clone(), deadline, source)?;
    let (popup, delegate) = open_inherited_popup(
        servo,
        context,
        deadline,
        (&opener, &*opener_delegate, opener_document),
        source.open_script(),
    )?;
    wait_marker(servo, &popup, deadline, INHERITED_POPUP).context("The popup did not load")?;
    let first = identity(servo, &popup, deadline)?;
    drive_until(servo, deadline, || {
        readiness(&delegate, first).contains(&"load-complete")
    })?;
    let mark = |document: DocumentIdentity, script: &str, value: &str| -> Result<()> {
        text(
            scoped(servo, &popup, deadline, document, script)?,
            document,
            value,
        )
    };
    text(
        scoped(servo, &popup, deadline, first, &sandbox_state())?,
        first,
        &inherited_state(INHERITED_POPUP),
    )
    .context("The popup did not inherit the frame's flags")?;
    // The listener makes the first page unsalvageable. The page state shows a rebuild: a page
    // that history reactivates keeps it.
    mark(
        first,
        "window.kept = 'first'; addEventListener('unload', () => {}); 'marked'",
        "marked",
    )?;

    text(
        scoped(
            servo,
            &popup,
            deadline,
            first,
            &format!("location.href = '{INHERITED_SECOND}'; 'navigating'"),
        )?,
        first,
        "navigating",
    )?;
    wait_marker(servo, &popup, deadline, INHERITED_SECOND)?;
    let second = identity(servo, &popup, deadline)?;
    ensure!(second != first, "A navigation kept the old scope");
    mark(second, "window.kept = 'second'; 'marked'", "marked")?;
    let state_and_mark = format!("{} + '|' + String(window.kept)", sandbox_state());
    let step = |document: DocumentIdentity, back: bool| -> Result<DocumentIdentity> {
        let traversal = if back {
            popup.go_back(1)
        } else {
            popup.go_forward(1)
        };
        drive_until(servo, deadline, || {
            delegate.traversals.borrow().contains(&traversal)
        })?;
        drive_until(servo, deadline, || {
            delegate.active.get().is_some_and(|id| id != document)
        })?;
        identity(servo, &popup, deadline)
    };

    // The first entry's pipeline was discarded. Back rebuilds it with its stored flags.
    let rebuilt = step(second, true)?;
    ensure!(
        rebuilt != first && rebuilt != second,
        "Back reused an old scope"
    );
    wait_marker(servo, &popup, deadline, INHERITED_POPUP)?;
    drive_until(servo, deadline, || {
        readiness(&delegate, rebuilt).contains(&"load-complete")
    })?;
    text(
        scoped(servo, &popup, deadline, rebuilt, &state_and_mark)?,
        rebuilt,
        &format!("{}|undefined", inherited_state(INHERITED_POPUP)),
    )
    .context("Back to the discarded first entry")?;
    // The second page had no listener, so forward reactivates its live pipeline.
    let forward = step(rebuilt, false)?;
    ensure!(
        forward != rebuilt && forward != second,
        "Forward reused an old scope"
    );
    text(
        scoped(servo, &popup, deadline, forward, &state_and_mark)?,
        forward,
        &format!("{}|second", inherited_state(INHERITED_SECOND)),
    )
    .context("Forward to the live second entry")?;
    for old in [first, second, rebuilt] {
        stale(scoped(servo, &popup, deadline, old, "'obsolete'")?)?;
    }
    ensure!(
        delegate.crash_reasons.borrow().is_empty()
            && delegate.frame_failures.borrow().is_empty()
            && opener_delegate.active.get() == Some(opener_document)
            && !opener_delegate.crashed.get(),
        "The rebuild raised a failure"
    );
    Ok(format!(
        "a popup that inherited {} navigated away from a first page with an unload listener, back rebuilt that discarded entry with the origin null, running scripts, and no page state, forward kept the live second page's state, no crash notification or frame notice",
        source.inherited_from()
    ))
}

// Back to a popup's initial `about:blank` after a same-site embedder load. The embedder's load
// goes straight to the constellation with push history handling, so the rule that a navigation
// from an initial `about:blank` must replace (step 13 of navigate, which a script navigation
// takes) does not apply. The new document runs in the popup's event loop, and the script thread
// reuses the initial document's window for it (`window_for_replacement`) and detaches the old
// document from that window, so it can no longer find that document. Upstream kept the entry
// live, and back then sent only the identity from before the load, so the host could not read
// the restored document. The 2026-12-17 decision (option 3) discards the entry when its window
// is reused: the patch marks it for reload, so back rebuilds an empty `about:blank` from its
// load data, with a fresh identity in a new pipeline. The case asserts the new rule. A cross-site
// load never reuses the window, and a script navigation replaces the entry, so neither changes.
const BLANK_BACK_OPENER: &str = "/initial-blank-back-opener";
const BLANK_BACK_NEXT: &str = "/initial-blank-back-next";
const BLANK_BACK_RECOVERY: &str = "/initial-blank-back-recovery";
const BLANK_BACK_SCRIPT: &str = "/initial-blank-back-script";
const BLANK_BACK_CROSS: &str = "/initial-blank-back-cross";
const BLANK_BACK_MARKER: &str = "initial-blank-back";
// The popup's URL, origin, marker, joint session history length, and a property that the host
// sets on the initial document's window. The property survives only in a reused window.
const BLANK_BACK_STATE: &str = "String(location.href) + '|' + String(window.origin) + '|' + String(window.marker) + '|' + history.length + '|' + String(window.blankKept)";

fn initial_blank_same_site_back(
    servo: &Servo,
    context: Rc<dyn RenderingContext>,
    deadline: Instant,
) -> Result<String> {
    let opener_delegate = Rc::new(Delegate::default());
    let opener = WebViewBuilder::new(servo, context.clone())
        .url(url::Url::parse(&format!("{ORIGIN}{BLANK_BACK_OPENER}"))?)
        .delegate(opener_delegate.clone())
        .build();
    drive_until(servo, deadline, || opener_delegate.active.get().is_some())?;
    wait_marker(servo, &opener, deadline, BLANK_BACK_OPENER)?;
    let opener_document = identity(servo, &opener, deadline)?;
    let (popup, delegate) = open_inherited_popup(
        servo,
        context.clone(),
        deadline,
        (&opener, &*opener_delegate, opener_document),
        "window.open(); 'opening'",
    )?;
    let blank = identity(servo, &popup, deadline)?;
    ensure!(
        delegate.active.get() == Some(blank) && blank != opener_document,
        "The popup's initial about:blank did not activate"
    );
    let state = |document: DocumentIdentity, expected: &str, context: &str| -> Result<()> {
        text(
            scoped(servo, &popup, deadline, document, BLANK_BACK_STATE)?,
            document,
            expected,
        )
        .with_context(|| context.to_owned())
    };
    state(
        blank,
        &format!("about:blank|{ORIGIN}|undefined|1|undefined"),
        "The popup's initial about:blank before the build",
    )?;
    // The host marks the initial document's window, with no `document.open()`.
    text(
        scoped(
            servo,
            &popup,
            deadline,
            blank,
            &format!("window.marker = {BLANK_BACK_MARKER:?}; window.blankKept = 'kept'; 'built'"),
        )?,
        blank,
        "built",
    )?;
    ensure!(
        identity(servo, &popup, deadline)? == blank,
        "Marking the initial about:blank changed its document"
    );
    state(
        blank,
        &format!("about:blank|{ORIGIN}|{BLANK_BACK_MARKER}|1|kept"),
        "The popup's initial about:blank after the build",
    )?;
    let blank_ticket = delegate.ticket(blank)?;
    let blank_reply = scoped(servo, &popup, deadline, blank, "'before-load'")?;
    ensure!(blank_reply.is_ok(), "Expected a retained successful reply");

    // The same-site embedder load pushes an entry and reuses the initial document's window.
    let next_url = format!("{ORIGIN}{BLANK_BACK_NEXT}");
    let next_state = format!("{next_url}|{ORIGIN}|{BLANK_BACK_NEXT}|2|kept");
    popup.load(url::Url::parse(&next_url)?);
    wait_marker(servo, &popup, deadline, BLANK_BACK_NEXT)?;
    let next = identity(servo, &popup, deadline)?;
    ensure!(
        next != blank && next.pipeline_id() != blank.pipeline_id(),
        "The same-site load did not make a new document in a new pipeline"
    );
    state(
        next,
        &next_state,
        "The same-site load from the initial about:blank",
    )?;
    stale(scoped(servo, &popup, deadline, blank, "'obsolete'")?)?;
    delegate.reject(blank_ticket, blank_reply)?;

    // The engine discarded the entry when the new document reused its window. Back to it
    // rebuilds an empty about:blank from the entry's load data: a new pipeline with a fresh
    // identity that the host can read. Nothing of the old window survives.
    let rebuilt_state = format!("about:blank|{ORIGIN}|undefined|2|undefined");
    let go_back = |departed: DocumentIdentity| -> Result<(DocumentIdentity, usize, u64)> {
        let events_before = delegate.events.borrow().len();
        let generation_before = delegate.generation.get();
        let traversal = popup.go_back(1);
        drive_until(servo, deadline, || {
            delegate.traversals.borrow().contains(&traversal)
                && delegate.active.get().is_some_and(|id| id != departed)
        })?;
        let restored = identity(servo, &popup, deadline)?;
        settle(servo, deadline, 300)?;
        Ok((restored, events_before, generation_before))
    };
    let (rebuilt, events_before, generation_before) = go_back(next).context(
        "Back to the initial about:blank after a same-site load did not rebuild an empty about:blank",
    )?;
    drive_until(servo, deadline, || {
        readiness(&delegate, rebuilt).contains(&"load-complete")
    })?;
    let events = delegate.events.borrow()[events_before..].to_vec();
    ensure!(
        rebuilt != blank
            && ![blank.pipeline_id(), next.pipeline_id()].contains(&rebuilt.pipeline_id())
            && delegate.active.get() == Some(rebuilt)
            && !events.is_empty()
            && events.iter().all(|event| matches!(
                event,
                DocumentLifecycle::Active(Some(id))
                    | DocumentLifecycle::DomReady(id)
                    | DocumentLifecycle::LoadComplete(id) if *id == rebuilt
            ))
            && delegate.generation.get() == generation_before + 1,
        "Back to the initial about:blank after a same-site load did not rebuild an empty about:blank in a new pipeline: active={:?}, events={events:?}",
        delegate.active.get()
    );
    // The host can read it: the identity request succeeded, the state is empty, and a scoped
    // reply reaches allocation. Nothing of the old window (marker, property) is left.
    state(
        rebuilt,
        &rebuilt_state,
        "Back to the initial about:blank after a same-site load did not rebuild an empty about:blank",
    )?;
    let ticket = delegate.ticket(rebuilt)?;
    let reply = scoped(servo, &popup, deadline, rebuilt, "'restored'")?;
    ensure!(
        delegate.deliver(ticket, reply),
        "A scoped evaluation of the rebuilt about:blank did not reach allocation"
    );
    // The host marks the rebuilt document, to tell it from a second rebuild after forward.
    text(
        scoped(
            servo,
            &popup,
            deadline,
            rebuilt,
            "window.rebuiltKept = 'rebuilt'; 'marked'",
        )?,
        rebuilt,
        "marked",
    )?;
    for old in [blank, next] {
        stale(scoped(servo, &popup, deadline, old, "'obsolete'")?)?;
    }
    ensure!(
        delegate.crash_reasons.borrow().is_empty()
            && delegate.frame_failures.borrow().is_empty()
            && !delegate.closed.get(),
        "Back to the initial about:blank raised a failure or closed the popup"
    );
    let first_events = events.len();

    // Forward reactivates the live next document with a fresh identity in its own pipeline. Its
    // window is the initial document's reused window, so the host's property is still there.
    let traversal = popup.go_forward(1);
    drive_until(servo, deadline, || {
        delegate.traversals.borrow().contains(&traversal)
            && delegate
                .active
                .get()
                .is_some_and(|id| id != blank && id != next && id != rebuilt)
    })?;
    let forward = identity(servo, &popup, deadline)?;
    ensure!(
        forward != next && forward.pipeline_id() == next.pipeline_id(),
        "Forward did not reactivate the live next document with a fresh identity"
    );
    state(forward, &next_state, "Forward to the next document")?;
    for old in [blank, next, rebuilt] {
        stale(scoped(servo, &popup, deadline, old, "'obsolete'")?)?;
    }

    // A second back reaches the rebuilt entry, now live: the same pipeline and the host's mark,
    // under a fresh identity. It is not rebuilt again. As for any live entry, the engine first
    // sends the cached identity from before the traversal, and then the fresh one.
    let (again, events_before, generation_before) = go_back(forward)?;
    let events = delegate.events.borrow()[events_before..].to_vec();
    ensure!(
        again != rebuilt
            && again.pipeline_id() == rebuilt.pipeline_id()
            && delegate.active.get() == Some(again)
            && !events.is_empty()
            && events.last() == Some(&DocumentLifecycle::Active(Some(again)))
            && events.iter().all(|event| matches!(
                event,
                DocumentLifecycle::Active(Some(id)) if *id == rebuilt || *id == again
            ))
            && delegate.generation.get() > generation_before,
        "The second back to the rebuilt about:blank did not reactivate it with a fresh identity: active={:?}, events={events:?}",
        delegate.active.get()
    );
    state(
        again,
        &rebuilt_state,
        "The second back to the rebuilt about:blank",
    )?;
    text(
        scoped(servo, &popup, deadline, again, "String(window.rebuiltKept)")?,
        again,
        "rebuilt",
    )
    .context("The second back rebuilt the about:blank again")?;
    for old in [blank, rebuilt, forward] {
        stale(scoped(servo, &popup, deadline, old, "'obsolete'")?)?;
    }
    let second_events = events.len();

    // A new embedder load from the rebuilt entry works. The push prunes the forward entry.
    let recovery_url = format!("{ORIGIN}{BLANK_BACK_RECOVERY}");
    popup.load(url::Url::parse(&recovery_url)?);
    wait_marker(servo, &popup, deadline, BLANK_BACK_RECOVERY)?;
    let recovered = identity(servo, &popup, deadline)?;
    ensure!(
        delegate.active.get() == Some(recovered)
            && ![blank.pipeline_id(), next.pipeline_id(), again.pipeline_id()]
                .contains(&recovered.pipeline_id()),
        "The load from the rebuilt about:blank did not activate a new document"
    );
    state(
        recovered,
        &format!("{recovery_url}|{ORIGIN}|{BLANK_BACK_RECOVERY}|2|undefined"),
        "The load from the rebuilt about:blank",
    )?;
    for old in [blank, again, forward] {
        stale(scoped(servo, &popup, deadline, old, "'obsolete'")?)?;
    }

    // Contrast: a cross-site embedder load from a popup's initial about:blank runs in another
    // event loop and reuses no window, so nothing is discarded. Back reactivates the live
    // entry: the same pipeline under a fresh identity, with the host's property still set.
    let (cross_popup, cross_delegate) = open_inherited_popup(
        servo,
        context.clone(),
        deadline,
        (&opener, &*opener_delegate, opener_document),
        "window.open(); 'opening'",
    )?;
    let cross_blank = identity(servo, &cross_popup, deadline)?;
    text(
        scoped(
            servo,
            &cross_popup,
            deadline,
            cross_blank,
            "window.blankKept = 'kept'; 'built'",
        )?,
        cross_blank,
        "built",
    )?;
    let cross_url = format!("{FRAME_ORIGIN}{BLANK_BACK_CROSS}");
    cross_popup.load(url::Url::parse(&cross_url)?);
    wait_marker(servo, &cross_popup, deadline, BLANK_BACK_CROSS)?;
    let cross = identity(servo, &cross_popup, deadline)?;
    text(
        scoped(servo, &cross_popup, deadline, cross, BLANK_BACK_STATE)?,
        cross,
        &format!("{cross_url}|{FRAME_ORIGIN}|{BLANK_BACK_CROSS}|2|undefined"),
    )
    .context("The cross-site load from the initial about:blank")?;
    let traversal = cross_popup.go_back(1);
    drive_until(servo, deadline, || {
        cross_delegate.traversals.borrow().contains(&traversal)
            && cross_delegate.active.get().is_some_and(|id| id != cross)
    })?;
    let cross_back = identity(servo, &cross_popup, deadline)?;
    ensure!(
        cross_back != cross_blank
            && cross_back.pipeline_id() == cross_blank.pipeline_id()
            && cross_delegate.active.get() == Some(cross_back),
        "Back after a cross-site load did not reactivate the initial about:blank's pipeline"
    );
    text(
        scoped(servo, &cross_popup, deadline, cross_back, BLANK_BACK_STATE)?,
        cross_back,
        &format!("about:blank|{ORIGIN}|undefined|2|kept"),
    )
    .context("Back after a cross-site load discarded the initial about:blank")?;
    stale(scoped(
        servo,
        &cross_popup,
        deadline,
        cross_blank,
        "'obsolete'",
    )?)?;

    // Contrast: a script navigation from an initial about:blank replaces its entry, so no
    // history entry keeps the detached document. The window is reused here too.
    let (script_popup, script_delegate) = open_inherited_popup(
        servo,
        context,
        deadline,
        (&opener, &*opener_delegate, opener_document),
        "window.open(); 'opening'",
    )?;
    let script_blank = identity(servo, &script_popup, deadline)?;
    text(
        scoped(
            servo,
            &script_popup,
            deadline,
            script_blank,
            &format!(
                "window.blankKept = 'kept'; location.href = {BLANK_BACK_SCRIPT:?}; 'navigating'"
            ),
        )?,
        script_blank,
        "navigating",
    )?;
    wait_marker(servo, &script_popup, deadline, BLANK_BACK_SCRIPT)?;
    let navigated = identity(servo, &script_popup, deadline)?;
    ensure!(
        navigated != script_blank && script_delegate.active.get() == Some(navigated),
        "The script navigation did not activate a new document"
    );
    text(
        scoped(servo, &script_popup, deadline, navigated, BLANK_BACK_STATE)?,
        navigated,
        &format!("{ORIGIN}{BLANK_BACK_SCRIPT}|{ORIGIN}|{BLANK_BACK_SCRIPT}|1|kept"),
    )
    .context("The script navigation from the initial about:blank")?;
    stale(scoped(
        servo,
        &script_popup,
        deadline,
        script_blank,
        "'obsolete'",
    )?)?;

    // The opener is untouched.
    text(
        scoped(
            servo,
            &opener,
            deadline,
            opener_document,
            "String(window.marker)",
        )?,
        opener_document,
        BLANK_BACK_OPENER,
    )?;
    ensure!(
        opener_delegate.active.get() == Some(opener_document)
            && opener_delegate.crash_reasons.borrow().is_empty()
            && !opener_delegate.closed.get()
            && script_delegate.crash_reasons.borrow().is_empty()
            && cross_delegate.crash_reasons.borrow().is_empty(),
        "The popups' history changed the opener or raised a failure"
    );
    Ok(format!(
        "a same-site embedder load from a popup's initial about:blank reused its window and discarded its entry, back rebuilt an empty about:blank in a new pipeline with a fresh identity ({first_events} events) that the host could read, forward reactivated the live next document, a second back reactivated the rebuilt entry ({second_events} events) without a new rebuild, a new load worked, a cross-site load kept its entry and a script navigation replaced it"
    ))
}

fn redirect_fixture() -> Result<(u16, thread::JoinHandle<Result<()>>)> {
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let port = listener.local_addr()?.port();
    listener.set_nonblocking(true)?;
    let worker = thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(30);
        for expected in ["/redirect", "/redirect-final"] {
            let mut stream = loop {
                match listener.accept() {
                    Ok((stream, _)) => break stream,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        ensure!(
                            Instant::now() < deadline,
                            "Loopback fixture deadline exceeded"
                        );
                        thread::sleep(Duration::from_millis(1));
                    }
                    Err(error) => return Err(error.into()),
                }
            };
            // Accepted sockets can inherit the listener's nonblocking mode on macOS.
            stream.set_nonblocking(false)?;
            stream.set_read_timeout(Some(Duration::from_secs(2)))?;
            stream.set_write_timeout(Some(Duration::from_secs(2)))?;
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                stream.read_exact(&mut byte)?;
                request.push(byte[0]);
                ensure!(request.len() <= 16384, "Oversized loopback request");
            }
            ensure!(
                String::from_utf8_lossy(&request)
                    .starts_with(&format!("GET {expected} HTTP/1.1\r\n")),
                "Unexpected loopback request"
            );
            eprintln!("Loopback received {expected}");
            if expected == "/redirect" {
                stream.write_all(b"HTTP/1.1 302 Found\r\nLocation: /redirect-final\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")?;
            } else {
                let body = "<!doctype html><h1>Redirected</h1><script>window.marker='/redirect-final'</script>";
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )?;
            }
        }
        Ok(())
    });
    Ok((port, worker))
}

// Keep captures observable independently of engine replies. Every group mixes scoped
// and unscoped requests; no callback may retain its captures after terminal delivery.
struct CleanupAudit {
    released: std::rc::Weak<()>,
    calls: Rc<Cell<usize>>,
    // The host's active document at delivery, and the callback's outcome.
    replies: Receiver<(Option<DocumentIdentity>, CallbackOutcome)>,
}

// The scoped result's document, `None` for an unscoped result, or the error.
type CallbackOutcome = Result<Option<DocumentIdentity>, JavaScriptEvaluationError>;

impl CleanupAudit {
    fn queue(
        view: &WebView,
        document: Option<DocumentIdentity>,
        delegate: &Rc<Delegate>,
        retain_view: bool,
    ) -> Self {
        Self::queue_with_panics(view, document, delegate, retain_view, false)
    }

    fn queue_with_panics(
        view: &WebView,
        document: Option<DocumentIdentity>,
        delegate: &Rc<Delegate>,
        retain_view: bool,
        panic_after_delivery: bool,
    ) -> Self {
        let capture = Rc::new(());
        let released = Rc::downgrade(&capture);
        let calls = Rc::new(Cell::new(0));
        let (sender, replies) = mpsc::channel();
        for index in 0..8 {
            let capture = capture.clone();
            let calls = calls.clone();
            let sender = sender.clone();
            let delegate = delegate.clone();
            // Exercise the callback -> view -> Servo ownership cycle during explicit shutdown.
            let retained_view = retain_view.then(|| view.clone());
            let callback = move |outcome| {
                drop(capture);
                drop(retained_view);
                calls.set(calls.get() + 1);
                let _ = sender.send((delegate.active.get(), outcome));
                if panic_after_delivery {
                    panic!("{CALLBACK_PANIC}");
                }
            };
            if let Some(document) = document.filter(|_| index % 2 == 0) {
                view.evaluate_javascript_in_document(document, "'pending'", move |result| {
                    callback(result.map(|result| Some(result.document)));
                });
            } else {
                view.evaluate_javascript("'pending'", move |result| {
                    callback(result.map(|_| None));
                });
            }
        }
        Self {
            released,
            calls,
            replies,
        }
    }

    fn check(&self) -> Result<()> {
        ensure!(self.calls.get() == 8, "Expected eight terminal callbacks");
        for _ in 0..8 {
            let (active, outcome) = self.replies.try_recv()?;
            ensure!(
                active.is_none()
                    && matches!(outcome, Err(JavaScriptEvaluationError::StaleDocument)),
                "Cleanup callback preceded revocation or returned success"
            );
        }
        self.check_released()
    }

    // The document kept its scope. Every callback succeeds in it, and each scoped result
    // carries its identity.
    fn check_completed(&self, document: DocumentIdentity) -> Result<()> {
        ensure!(self.calls.get() == 8, "Expected eight terminal callbacks");
        let mut scoped = 0;
        for _ in 0..8 {
            let (active, outcome) = self.replies.try_recv()?;
            ensure!(
                active == Some(document)
                    && outcome
                        .as_ref()
                        .is_ok_and(|result| result.is_none_or(|id| id == document)),
                "A callback of a surviving document failed: active={active:?}, outcome={outcome:?}"
            );
            scoped += usize::from(matches!(outcome, Ok(Some(_))));
        }
        ensure!(scoped == 4, "Expected four scoped results");
        self.check_released()
    }

    fn check_released(&self) -> Result<()> {
        ensure!(
            self.replies.try_recv().is_err(),
            "Duplicate cleanup callback"
        );
        ensure!(
            self.released.upgrade().is_none(),
            "Cleanup retained callback captures"
        );
        Ok(())
    }
}

// Wait until the running script logs entry. This message arrives while the script runs.
fn wait_console(servo: &Servo, delegate: &Delegate, deadline: Instant, marker: &str) -> Result<()> {
    drive_until(servo, deadline, || {
        delegate
            .console
            .borrow()
            .iter()
            .any(|message| message == marker)
    })
}

fn expect_panic(expected: &str, action: impl FnOnce()) -> Result<()> {
    let payload = catch_unwind(AssertUnwindSafe(action))
        .expect_err("Panic did not propagate to the embedder");
    let message = payload
        .downcast_ref::<String>()
        .map(String::as_str)
        .or_else(|| payload.downcast_ref::<&str>().copied());
    ensure!(
        message == Some(expected),
        "Unexpected panic payload: {message:?}"
    );
    Ok(())
}

fn expect_callback_panic(action: impl FnOnce()) -> Result<()> {
    expect_panic(CALLBACK_PANIC, action)
}

pub(super) fn install_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        let message = info
            .payload()
            .downcast_ref::<&str>()
            .copied()
            .or_else(|| info.payload().downcast_ref::<String>().map(String::as_str))
            .unwrap_or("non-string panic");
        log::error!("{message}");
    }));
}

fn start(multiprocess: bool) -> Result<(Rc<SoftwareRenderingContext>, Servo)> {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let context = Rc::new(
        SoftwareRenderingContext::new((640, 480).into())
            .map_err(|error| anyhow::anyhow!("Software context: {error:?}"))?,
    );
    context
        .make_current()
        .map_err(|error| anyhow::anyhow!("GL context: {error:?}"))?;
    let servo = ServoBuilder::default()
        .opts(Opts {
            hard_fail: false,
            multiprocess,
            ..Opts::default()
        })
        .event_loop_waker(Box::new(Waker(thread::current())))
        .build();
    // Servo's own crash tests use this public logging path to report thread panics.
    servo.setup_logging();
    install_panic_hook();
    Ok((context, servo))
}

// Traverse two intercepted origins in a separate view, preserving the other fixtures' state.
fn cross_origin_history(
    servo: &Servo,
    context: Rc<SoftwareRenderingContext>,
    deadline: Instant,
) -> Result<()> {
    let delegate = Rc::new(Delegate::default());
    let view = WebViewBuilder::new(servo, context)
        .url(url::Url::parse("about:blank")?)
        .delegate(delegate.clone())
        .build();
    drive_until(servo, deadline, || delegate.loads.get() > 0)?;
    // Traverse between two locally intercepted origins and verify each activation's scope.
    load(servo, &view, deadline, "/cross-origin-history-a")?;
    let cross_a = identity(servo, &view, deadline)?;
    let ticket_a = delegate.ticket(cross_a)?;
    let reply_a = scoped(servo, &view, deadline, cross_a, "'from-a'")?;
    ensure!(
        reply_a
            .as_ref()
            .is_ok_and(|reply| reply.document == cross_a
                && reply.value == JSValue::String("from-a".into())),
        "First control failed"
    );
    view.load(url::Url::parse(&format!(
        "{FRAME_ORIGIN}/cross-origin-history-b"
    ))?);
    wait_marker(servo, &view, deadline, "/cross-origin-history-b")?;
    let cross_b = identity(servo, &view, deadline)?;
    let ticket_b = delegate.ticket(cross_b)?;
    let reply_b = scoped(servo, &view, deadline, cross_b, "'from-b'")?;
    ensure!(
        reply_b
            .as_ref()
            .is_ok_and(|reply| reply.document == cross_b
                && reply.value == JSValue::String("from-b".into())),
        "Second control failed"
    );
    ensure!(
        cross_a != cross_b,
        "Cross-origin navigation retained identity"
    );
    let traversal = view.go_back(1);
    drive_until(servo, deadline, || {
        delegate.traversals.borrow().contains(&traversal)
    })?;
    wait_marker(servo, &view, deadline, "/cross-origin-history-a")?;
    let back = identity(servo, &view, deadline)?;
    ensure!(
        back != cross_a && back != cross_b,
        "Back revived an old scope"
    );
    ensure!(
        back.pipeline_id() == cross_a.pipeline_id(),
        "Back did not retain the first pipeline"
    );
    ensure!(
        delegate.active.get() == Some(back),
        "Back activation missing"
    );
    stale(scoped(servo, &view, deadline, cross_a, "'obsolete'")?)?;
    stale(scoped(servo, &view, deadline, cross_b, "'obsolete'")?)?;
    delegate.reject(ticket_a, reply_a)?;
    text(
        scoped(servo, &view, deadline, back, "String(window.origin)")?,
        back,
        ORIGIN,
    )?;
    text(
        scoped(
            servo,
            &view,
            deadline,
            back,
            "document.querySelector('h1').textContent",
        )?,
        back,
        "/cross-origin-history-a",
    )?;
    let traversal = view.go_forward(1);
    drive_until(servo, deadline, || {
        delegate.traversals.borrow().contains(&traversal)
    })?;
    wait_marker(servo, &view, deadline, "/cross-origin-history-b")?;
    let restored = identity(servo, &view, deadline)?;
    ensure!(
        restored != cross_a && restored != cross_b && restored != back,
        "Forward revived an old scope"
    );
    ensure!(
        restored.pipeline_id() == cross_b.pipeline_id(),
        "Forward did not retain the second pipeline"
    );
    ensure!(
        delegate.active.get() == Some(restored),
        "Forward activation missing"
    );
    stale(scoped(servo, &view, deadline, back, "'obsolete'")?)?;
    stale(scoped(servo, &view, deadline, cross_b, "'obsolete'")?)?;
    delegate.reject(ticket_b, reply_b)?;
    text(
        scoped(servo, &view, deadline, restored, "String(window.origin)")?,
        restored,
        FRAME_ORIGIN,
    )?;
    text(
        scoped(
            servo,
            &view,
            deadline,
            restored,
            "document.querySelector('h1').textContent",
        )?,
        restored,
        "/cross-origin-history-b",
    )?;
    Ok(())
}

const REVOCATION_FIRST: &str = "/revocation-interrupt-a";
const REVOCATION_NEXT: &str = "/revocation-interrupt-b";

// Lifecycle revocation of a running evaluation. An embedder load of another site makes a pipeline
// in a new event loop without a message to the busy script thread, so the next document activates
// while the evaluation spins. The host then removes the evaluation's callback, which closes its
// permit, and the script thread's watcher interrupts the loop. The console marker only orders the
// fixture; it grants no host authority. Returns the time from the load to the revocation, and from
// the revocation to the next result of the revoked document.
fn lifecycle_revocation_interruption(
    servo: &Servo,
    context: Rc<SoftwareRenderingContext>,
    deadline: Instant,
) -> Result<(Duration, Duration)> {
    let delegate = Rc::new(Delegate::default());
    let view = WebViewBuilder::new(servo, context)
        .url(url::Url::parse("about:blank")?)
        .delegate(delegate.clone())
        .build();
    drive_until(servo, deadline, || delegate.loads.get() > 0)?;
    load(servo, &view, deadline, REVOCATION_FIRST)?;
    let first = identity(servo, &view, deadline)?;
    let ticket = delegate.ticket(first)?;
    let retained = scoped(servo, &view, deadline, first, "'before-revocation'")?;
    ensure!(retained.is_ok(), "Expected a retained successful reply");

    // The loop runs long enough for the next document to activate first. If it ends first, the
    // callback runs before the activation and the check below names that order.
    let calls = Rc::new(Cell::new(0));
    let seen_active = Rc::new(Cell::new(None));
    let (sender, running_reply) = mpsc::channel();
    let (callback_calls, callback_seen, callback_delegate) =
        (calls.clone(), seen_active.clone(), delegate.clone());
    view.evaluate_javascript_in_document(
        first,
        "window.mutations++;console.log('s1-revocation-entered');\
         try{const end=Date.now()+10000;while(Date.now()<end){}}\
         catch(e){window.mutations+=100}finally{window.mutations+=1000}\
         window.mutations++;'must-not-finish'",
        move |result| {
            callback_calls.set(callback_calls.get() + 1);
            callback_seen.set(callback_delegate.active.get());
            let _ = sender.send(result);
        },
    );
    wait_console(servo, &delegate, deadline, "s1-revocation-entered")?;
    ensure!(
        calls.get() == 0
            && view.pending_evaluations_for_document_scope_probe() == 1
            && delegate.active.get() == Some(first),
        "The running evaluation was not pending in an active scope before the navigation"
    );

    let loaded = Instant::now();
    view.load(url::Url::parse(&format!(
        "{FRAME_ORIGIN}{REVOCATION_NEXT}"
    ))?);
    drive_until(servo, deadline, || {
        calls.get() > 0 || delegate.active.get() != Some(first)
    })?;
    let revoked = Instant::now();
    if delegate.active.get() == Some(first) {
        let early = running_reply.try_recv();
        anyhow::bail!(
            "The running evaluation finished before the navigation revoked it (the 10-second loop ended first): {early:?}"
        );
    }
    let next = delegate
        .active
        .get()
        .context("The navigation revoked the view without a next document")?;
    ensure!(
        next != first && next.pipeline_id() != first.pipeline_id(),
        "The next document reused the running evaluation's pipeline"
    );
    ensure!(
        calls.get() == 1,
        "Activation of the next page did not revoke the running evaluation (calls {}, pending {})",
        calls.get(),
        view.pending_evaluations_for_document_scope_probe()
    );
    stale(running_reply.try_recv()?)?;
    ensure!(
        seen_active.get() == Some(next),
        "The revoked callback ran before the host saw the activation: {:?}",
        seen_active.get()
    );
    ensure!(
        view.pending_evaluations_for_document_scope_probe() == 0,
        "Revocation retained the running evaluation"
    );
    delegate.reject(ticket, retained)?;
    wait_marker(servo, &view, deadline, REVOCATION_NEXT)?;
    text(
        scoped(servo, &view, deadline, next, "String(window.marker)")?,
        next,
        REVOCATION_NEXT,
    )?;

    // Back reaches the revoked document in its own pipeline. Its script thread answers only after
    // the loop has ended, so the counter shows whether the loop was interrupted.
    let traversal = view.go_back(1);
    drive_until(servo, deadline, || {
        delegate.traversals.borrow().contains(&traversal)
    })?;
    wait_marker(servo, &view, deadline, REVOCATION_FIRST)?;
    let back = identity(servo, &view, deadline)?;
    ensure!(back != first && back != next, "Back revived an old scope");
    ensure!(
        back.pipeline_id() == first.pipeline_id(),
        "Back did not retain the revoked document's pipeline"
    );
    let counter = scoped(servo, &view, deadline, back, "String(window.mutations)")?;
    let elapsed = revoked.elapsed();
    text(counter, back, "1").context(
        "Lifecycle revocation did not interrupt the running evaluation (expected only the increment before the loop)",
    )?;
    stale(scoped(servo, &view, deadline, first, "'obsolete'")?)?;
    stale(scoped(servo, &view, deadline, next, "'obsolete'")?)?;
    ensure!(
        matches!(
            running_reply.try_recv(),
            Err(mpsc::TryRecvError::Disconnected)
        ) && calls.get() == 1
            && view.pending_evaluations_for_document_scope_probe() == 0
            && delegate.active.get() == Some(back)
            && !delegate.crashed.get(),
        "The revoked evaluation's callback ran again, work stayed pending, or the view crashed"
    );
    Ok((revoked - loaded, elapsed))
}

const CLOSE_OPENER: &str = "/close-interrupt-opener";

// A host evaluation that spins in a popup. The popup shares its opener's script thread, so the
// loop blocks the opener until the evaluation is interrupted, and the opener can then read what
// the loop left behind. The console marker only orders the fixture; it grants no host authority.
struct PopupLoop {
    calls: Rc<Cell<usize>>,
    // At the callback: whether the popup's delegate had seen `Active(None)`, and whether it had
    // been told that the view's last handle was released.
    seen: Rc<Cell<Option<(bool, bool)>>>,
    reply: Receiver<Evaluation>,
}

// The loop runs in the evaluation's own code, or, when `in_getter` is set, in a getter of the
// evaluation's result, which runs during result serialization after the evaluation has returned.
fn start_popup_loop(
    servo: &Servo,
    popup: &WebView,
    popup_delegate: &Rc<Delegate>,
    popup_document: DocumentIdentity,
    deadline: Instant,
    entry: usize,
    in_getter: bool,
) -> Result<PopupLoop> {
    let marker = if in_getter {
        format!("s1-close-getter-entered-{entry}")
    } else {
        format!("s1-close-entered-{entry}")
    };
    // The end time is stored before the loop starts, so the opener can tell an interrupt from a
    // loop that ran to its end. An interrupt cannot be caught and runs no finally block.
    let spin = format!(
        "console.log({marker:?});opener.entered=(opener.entered||0)+1;\
         try{{const end=Date.now()+10000;opener.loopEnd=end;while(Date.now()<end){{}}}}\
         catch(e){{opener.caught=(opener.caught||0)+1}}\
         finally{{opener.finalized=(opener.finalized||0)+1}}\
         opener.after=(opener.after||0)+1;'must-not-finish'"
    );
    // The getter runs only when the host serializes the result, so the marker also shows that the
    // evaluation itself has returned.
    let script = if in_getter {
        format!("({{get value(){{{spin}}}}})")
    } else {
        spin
    };
    start_popup_script(
        servo,
        popup,
        popup_delegate,
        popup_document,
        deadline,
        &marker,
        &script,
    )
}

// Start a scoped evaluation in a popup and wait for its console marker. The script must log the
// marker before it blocks.
fn start_popup_script(
    servo: &Servo,
    popup: &WebView,
    popup_delegate: &Rc<Delegate>,
    popup_document: DocumentIdentity,
    deadline: Instant,
    marker: &str,
    script: &str,
) -> Result<PopupLoop> {
    let calls = Rc::new(Cell::new(0));
    let seen = Rc::new(Cell::new(None));
    let (sender, reply) = mpsc::channel();
    let (callback_calls, callback_seen, callback_delegate) =
        (calls.clone(), seen.clone(), popup_delegate.clone());
    popup.evaluate_javascript_in_document(popup_document, script, move |result| {
        callback_calls.set(callback_calls.get() + 1);
        callback_seen.set(Some((
            callback_delegate.active.get().is_none(),
            callback_delegate.released.get(),
        )));
        let _ = sender.send(result);
    });
    wait_console(servo, popup_delegate, deadline, marker)?;
    ensure!(
        calls.get() == 0
            && popup.pending_evaluations_for_document_scope_probe() == 1
            && popup_delegate.active.get() == Some(popup_document),
        "The running evaluation was not pending in the popup's active scope"
    );
    Ok(PopupLoop { calls, seen, reply })
}

// What the opener holds after the loop of the `entry`th popup. The opener's script thread
// answers only after the loop has ended, so a loop that ran to its end is also reported.
fn check_opener_after_loop(
    servo: &Servo,
    view: &WebView,
    deadline: Instant,
    opener: DocumentIdentity,
    entry: usize,
) -> Result<Duration> {
    let started = Instant::now();
    let state = scoped(
        servo,
        view,
        deadline,
        opener,
        "String(Date.now() < window.loopEnd) + ':' + window.entered + ':' + (window.caught || 0) + ':' + (window.finalized || 0) + ':' + (window.after || 0)",
    )?;
    let elapsed = started.elapsed();
    text(state, opener, &format!("true:{entry}:0:0:0")).context(
        "The revocation did not interrupt the running evaluation (the opener's script thread answered after the loop's end time, or the loop's blocks ran)",
    )?;
    Ok(elapsed)
}

// Close of a view and final release of its handle during a running evaluation. The popup's
// evaluation spins in the opener's script thread, so only the permit drop can end it. Closing
// reaches `take_revoked` through the constellation's `Active(None)`, and the last handle's
// release reaches it from `Drop` on the embedder's thread, with no message. Returns the time from
// the close to the callback, and the times from each revocation to the opener's answer.
fn close_release_interruption(
    servo: &Servo,
    context: Rc<SoftwareRenderingContext>,
    deadline: Instant,
    in_getter: bool,
) -> Result<(Duration, Duration, Duration)> {
    let delegate = Rc::new(Delegate::default());
    let view = WebViewBuilder::new(servo, context.clone())
        .url(url::Url::parse("about:blank")?)
        .delegate(delegate.clone())
        .build();
    drive_until(servo, deadline, || delegate.loads.get() > 0)?;
    load(servo, &view, deadline, CLOSE_OPENER)?;
    let opener = identity(servo, &view, deadline)?;
    let events = delegate.events.borrow().len();

    // Close the view and keep the handle.
    let (popup, popup_delegate, popup_document) =
        open_popup(servo, &view, &delegate, context.clone(), deadline, opener)?;
    let running = start_popup_loop(
        servo,
        &popup,
        &popup_delegate,
        popup_document,
        deadline,
        1,
        in_getter,
    )?;
    let closing = Instant::now();
    popup.close_for_document_scope_probe();
    // The constellation sends `Active(None)` before the close notice, so the close notice without
    // a callback means that the close did not revoke the evaluation.
    drive_until(servo, deadline, || {
        running.calls.get() > 0 || popup_delegate.closed.get()
    })?;
    let revoked = closing.elapsed();
    ensure!(
        running.calls.get() == 1,
        "Close of the view did not revoke the running evaluation (calls {}, pending {}, closed {})",
        running.calls.get(),
        popup.pending_evaluations_for_document_scope_probe(),
        popup_delegate.closed.get()
    );
    stale(running.reply.try_recv()?)?;
    ensure!(
        running.seen.get() == Some((true, false)),
        "The revoked callback ran before the host saw the close, or after a release: {:?}",
        running.seen.get()
    );
    ensure!(
        popup.pending_evaluations_for_document_scope_probe() == 0,
        "Close retained the running evaluation"
    );
    let close_answer = check_opener_after_loop(servo, &view, deadline, opener, 1)?;
    drive_until(servo, deadline, || popup_delegate.closed.get())?;
    ensure!(
        matches!(
            running.reply.try_recv(),
            Err(mpsc::TryRecvError::Disconnected)
        ) && running.calls.get() == 1
            && !popup_delegate.released.get()
            && delegate.active.get() == Some(opener)
            && delegate.events.borrow().len() == events
            && !delegate.crashed.get(),
        "The closed view's callback ran again, or the opener's scope changed or crashed"
    );

    // Release the only handle. The host revokes before `drop` returns.
    let (second, second_delegate, second_document) =
        open_popup(servo, &view, &delegate, context.clone(), deadline, opener)?;
    let running = start_popup_loop(
        servo,
        &second,
        &second_delegate,
        second_document,
        deadline,
        2,
        in_getter,
    )?;
    drop(second);
    ensure!(
        running.calls.get() == 1 && second_delegate.released.get(),
        "Final release of the view did not revoke the running evaluation before it returned (calls {}, released {})",
        running.calls.get(),
        second_delegate.released.get()
    );
    stale(running.reply.try_recv()?)?;
    ensure!(
        running.seen.get() == Some((true, true)),
        "The revoked callback ran before the host saw the release: {:?}",
        running.seen.get()
    );
    let release_answer = check_opener_after_loop(servo, &view, deadline, opener, 2)?;
    ensure!(
        matches!(
            running.reply.try_recv(),
            Err(mpsc::TryRecvError::Disconnected)
        ) && running.calls.get() == 1
            && delegate.active.get() == Some(opener)
            && delegate.events.borrow().len() == events
            && view.pending_evaluations_for_document_scope_probe() == 0
            && !delegate.crashed.get(),
        "The released view's callback ran again, or the opener's scope changed or crashed"
    );
    Ok((revoked, close_answer, release_answer))
}

const SPARED_OPENER: &str = "/opener-close-popup-loop";
// How long the popup's loop runs. Nothing may end it earlier, and the host's close or release of
// the opener takes about a millisecond, so the loop outlasts it by far.
const SPARED_LOOP_MS: u64 = 2000;
// The loop's result: it ran to its end time, and the opener was still a live window while it ran,
// because the opener's exit waits behind the loop in the shared script thread.
const SPARED_VALUE: &str = "ran-to-end:true:opener-open:true";

// One variant of the case below: close the opener's view with its handle kept, or release its only
// handle, while the popup's evaluation spins in their shared script thread. Returns the time from
// the close or release to the callback.
fn opener_close_spares_popup(
    servo: &Servo,
    context: Rc<SoftwareRenderingContext>,
    deadline: Instant,
    release: bool,
) -> Result<Duration> {
    let delegate = Rc::new(Delegate::default());
    let view = WebViewBuilder::new(servo, context.clone())
        .url(url::Url::parse("about:blank")?)
        .delegate(delegate.clone())
        .build();
    drive_until(servo, deadline, || delegate.loads.get() > 0)?;
    load(servo, &view, deadline, SPARED_OPENER)?;
    let opener = identity(servo, &view, deadline)?;
    let (popup, popup_delegate, popup_document) =
        open_popup(servo, &view, &delegate, context, deadline, opener)?;
    let entry = if release { 2 } else { 1 };
    let marker = format!("s1-spared-entered-{entry}");
    // The loop is the popup's own work: it stores its state in the popup's global, and reads the
    // opener only to show that the opener was still a live window while the loop ran.
    let script = format!(
        "console.log({marker:?});window.entered=(window.entered||0)+1;\
         const end=Date.now()+{SPARED_LOOP_MS};window.loopEnd=end;while(Date.now()<end){{}}\
         window.after=(window.after||0)+1;\
         'ran-to-end:'+(Date.now()>=end)+':opener-open:'+(window.opener!==null&&!window.opener.closed)"
    );
    let running = start_popup_script(
        servo,
        &popup,
        &popup_delegate,
        popup_document,
        deadline,
        &marker,
        &script,
    )?;
    let popup_events = popup_delegate.events.borrow().len();
    let started = Instant::now();
    let popup_untouched = || {
        running.calls.get() == 0
            && popup.pending_evaluations_for_document_scope_probe() == 1
            && popup_delegate.active.get() == Some(popup_document)
            && popup_delegate.events.borrow().len() == popup_events
            && !popup_delegate.closed.get()
            && !popup_delegate.released.get()
            && !popup_delegate.crashed.get()
    };
    if release {
        // The host revokes the opener's evaluations before `drop` returns, with no engine drive.
        drop(view);
        ensure!(
            delegate.released.get() && popup_untouched(),
            "Final release of the opener revoked or ended the popup's running evaluation (calls {}, pending {}, opener released {})",
            running.calls.get(),
            popup.pending_evaluations_for_document_scope_probe(),
            delegate.released.get()
        );
    } else {
        view.close_for_document_scope_probe();
        // The constellation sends `Active(None)` for the opener before its close notice, and the
        // loop is still running when the notice arrives.
        drive_until(servo, deadline, || {
            delegate.closed.get() || running.calls.get() > 0
        })?;
        ensure!(
            delegate.closed.get()
                && delegate.active.get().is_none()
                && view.pending_evaluations_for_document_scope_probe() == 0
                && popup_untouched(),
            "Close of the opener revoked or ended the popup's running evaluation (calls {}, pending {}, opener closed {})",
            running.calls.get(),
            popup.pending_evaluations_for_document_scope_probe(),
            delegate.closed.get()
        );
    }
    // Nothing revokes the popup's permit, so the loop runs to its end.
    drive_until(servo, deadline, || running.calls.get() > 0)?;
    let elapsed = started.elapsed();
    text(running.reply.try_recv()?, popup_document, SPARED_VALUE)
        .context("The popup's evaluation did not run to its end after the opener closed")?;
    ensure!(
        running.seen.get() == Some((false, false)),
        "The callback saw a revoked or released popup: {:?}",
        running.seen.get()
    );
    // The opener's exit ran after the loop, before this ping, and the popup kept its scope.
    text(
        scoped(
            servo,
            &popup,
            deadline,
            popup_document,
            "String(window.entered)+':'+String(window.after)+':'+String(window.opener)",
        )?,
        popup_document,
        "1:1:null",
    )?;
    ensure!(
        matches!(
            running.reply.try_recv(),
            Err(mpsc::TryRecvError::Disconnected)
        ) && running.calls.get() == 1
            && popup.pending_evaluations_for_document_scope_probe() == 0
            && popup_delegate.active.get() == Some(popup_document)
            && popup_delegate.events.borrow().len() == popup_events
            && !popup_delegate.closed.get()
            && !popup_delegate.released.get()
            && !popup_delegate.crashed.get()
            && !popup_delegate.crashed_after_closed.get(),
        "The popup's callback ran again, or its scope changed or crashed"
    );
    Ok(elapsed)
}

// Close of a view, and final release of its handle, while another view's evaluation runs in the
// same script thread. The popup's loop blocks its opener, so the opener's close and release
// happen while the popup's evaluation runs. The revocation takes only the closed view's own
// evaluations (`take_revoked` filters by webview), so the popup's evaluation, which no revocation
// reaches, runs to its end and delivers its result. Returns the times from the close and from the
// release to the callback.
fn opener_close_spares_popup_evaluation(
    servo: &Servo,
    context: Rc<SoftwareRenderingContext>,
    deadline: Instant,
) -> Result<(Duration, Duration)> {
    let closed = opener_close_spares_popup(servo, context.clone(), deadline, false)?;
    let released = opener_close_spares_popup(servo, context, deadline, true)?;
    Ok((closed, released))
}

// One variant of the case below: close a popup's view with its handle kept, or release its only
// handle, while its opener's evaluation spins in their shared script thread. Returns the time from
// the close or release to the popup's revoked callback, and from there to the opener's callback.
fn popup_close_spares_opener(
    servo: &Servo,
    context: Rc<SoftwareRenderingContext>,
    deadline: Instant,
    release: bool,
) -> Result<(Duration, Duration)> {
    let delegate = Rc::new(Delegate::default());
    let view = WebViewBuilder::new(servo, context.clone())
        .url(url::Url::parse("about:blank")?)
        .delegate(delegate.clone())
        .build();
    drive_until(servo, deadline, || delegate.loads.get() > 0)?;
    load(servo, &view, deadline, SPARED_OPENER)?;
    let opener = identity(servo, &view, deadline)?;
    let (popup, popup_delegate, popup_document) =
        open_popup(servo, &view, &delegate, context, deadline, opener)?;
    let entry = if release { 2 } else { 1 };
    let marker = format!("s1-popup-close-entered-{entry}");
    // The loop is the opener's own work and stores its state in the opener's global.
    let script = format!(
        "console.log({marker:?});window.entered=(window.entered||0)+1;\
         const end=Date.now()+{SPARED_LOOP_MS};window.loopEnd=end;while(Date.now()<end){{}}\
         window.after=(window.after||0)+1;\
         'ran-to-end:'+(Date.now()>=end)"
    );
    let running = start_popup_script(servo, &view, &delegate, opener, deadline, &marker, &script)?;
    // The popup's evaluation queues behind the loop in the shared script thread. If it ever ran,
    // it would set a value in the opener.
    let popup_calls = Rc::new(Cell::new(0));
    let popup_seen = Rc::new(Cell::new(None));
    let (sender, popup_reply) = mpsc::channel();
    let (callback_calls, callback_seen, callback_delegate) = (
        popup_calls.clone(),
        popup_seen.clone(),
        popup_delegate.clone(),
    );
    popup.evaluate_javascript_in_document(
        popup_document,
        "opener.popupRan=(opener.popupRan||0)+1;'must-not-run'",
        move |result| {
            callback_calls.set(callback_calls.get() + 1);
            callback_seen.set(Some((
                callback_delegate.active.get().is_none(),
                callback_delegate.released.get(),
            )));
            let _ = sender.send(result);
        },
    );
    ensure!(
        popup_calls.get() == 0
            && popup.pending_evaluations_for_document_scope_probe() == 1
            && running.calls.get() == 0
            && view.pending_evaluations_for_document_scope_probe() == 1,
        "The popup's evaluation was not queued behind the opener's loop"
    );
    let events = delegate.events.borrow().len();
    let opener_untouched = || {
        running.calls.get() == 0
            && view.pending_evaluations_for_document_scope_probe() == 1
            && delegate.active.get() == Some(opener)
            && delegate.events.borrow().len() == events
            && !delegate.closed.get()
            && !delegate.released.get()
            && !delegate.crashed.get()
    };
    let started = Instant::now();
    if release {
        // The host revokes the popup's evaluations before `drop` returns, with no engine drive.
        drop(popup);
        ensure!(
            popup_delegate.released.get() && popup_calls.get() == 1 && opener_untouched(),
            "Final release of the popup did not revoke only its own evaluation (popup calls {}, popup released {}, opener calls {}, opener pending {})",
            popup_calls.get(),
            popup_delegate.released.get(),
            running.calls.get(),
            view.pending_evaluations_for_document_scope_probe()
        );
    } else {
        popup.close_for_document_scope_probe();
        // The constellation sends `Active(None)` for the popup before its close notice, and the
        // loop is still running when the notice arrives.
        drive_until(servo, deadline, || {
            popup_delegate.closed.get() || running.calls.get() > 0
        })?;
        ensure!(
            popup_delegate.closed.get()
                && popup_delegate.active.get().is_none()
                && popup_calls.get() == 1
                && popup.pending_evaluations_for_document_scope_probe() == 0
                && opener_untouched(),
            "Close of the popup did not revoke only its own evaluation (popup calls {}, popup pending {}, popup closed {}, opener calls {}, opener pending {})",
            popup_calls.get(),
            popup.pending_evaluations_for_document_scope_probe(),
            popup_delegate.closed.get(),
            running.calls.get(),
            view.pending_evaluations_for_document_scope_probe()
        );
    }
    let revoked = started.elapsed();
    stale(popup_reply.try_recv()?)?;
    ensure!(
        popup_seen.get() == Some((true, release)),
        "The revoked callback ran before the host saw the close, or after a release: {:?}",
        popup_seen.get()
    );
    // Nothing revokes the opener's permit, so the loop runs to its end.
    drive_until(servo, deadline, || running.calls.get() > 0)?;
    let finished = started.elapsed() - revoked;
    text(running.reply.try_recv()?, opener, "ran-to-end:true")
        .context("The opener's evaluation did not run to its end after the popup closed")?;
    ensure!(
        running.seen.get() == Some((false, false)),
        "The callback saw a revoked or released opener: {:?}",
        running.seen.get()
    );
    // The popup's queued script never ran, and the opener kept its scope.
    text(
        scoped(
            servo,
            &view,
            deadline,
            opener,
            "String(window.entered)+':'+String(window.after)+':'+String(window.popupRan)",
        )?,
        opener,
        "1:1:undefined",
    )
    .context("The popup's revoked evaluation ran, or the opener's loop did not complete once")?;
    ensure!(
        matches!(
            running.reply.try_recv(),
            Err(mpsc::TryRecvError::Disconnected)
        ) && matches!(
            popup_reply.try_recv(),
            Err(mpsc::TryRecvError::Disconnected)
        ) && running.calls.get() == 1
            && popup_calls.get() == 1
            && view.pending_evaluations_for_document_scope_probe() == 0
            && delegate.active.get() == Some(opener)
            && delegate.events.borrow().len() == events
            && !delegate.closed.get()
            && !delegate.released.get()
            && !delegate.crashed.get(),
        "A callback ran again, or the opener's scope changed or crashed"
    );
    Ok((revoked, finished))
}

// Close of a popup's view, and final release of its handle, while its opener's evaluation runs in
// the same script thread. The revocation takes only the popup's own evaluations
// (`take_revoked` filters by webview), so the opener's evaluation, which no revocation reaches,
// runs to its end and delivers its result, while the popup's queued evaluation receives
// `StaleDocument` and never runs. Returns the times from the close and from the release to the
// popup's callbacks.
fn popup_close_spares_opener_evaluation(
    servo: &Servo,
    context: Rc<SoftwareRenderingContext>,
    deadline: Instant,
) -> Result<(Duration, Duration)> {
    let (closed, _) = popup_close_spares_opener(servo, context.clone(), deadline, false)?;
    let (released, _) = popup_close_spares_opener(servo, context, deadline, true)?;
    Ok((closed, released))
}

// Replace a same-origin child document without changing the top-level scope.
fn srcdoc_replacement(
    servo: &Servo,
    context: Rc<SoftwareRenderingContext>,
    deadline: Instant,
) -> Result<()> {
    let delegate = Rc::new(Delegate::default());
    let view = WebViewBuilder::new(servo, context)
        .url(url::Url::parse("about:blank")?)
        .delegate(delegate.clone())
        .build();
    drive_until(servo, deadline, || delegate.loads.get() > 0)?;
    load(servo, &view, deadline, "/srcdoc-replacement")?;
    let parent = identity(servo, &view, deadline)?;
    let child_state = "frames[0]?.location.href + ':' + (frames[0]?.document.querySelector('#child')?.textContent || '')";
    wait_text(
        servo,
        &view,
        deadline,
        parent,
        child_state,
        "about:srcdoc:first",
    )?;
    let mut before = None;
    drive_until(servo, deadline, || {
        let frames = child_frames(&view);
        if frames.len() == 1 {
            before = frames
                .into_iter()
                .find(|frame| frame.live && !frame.pending && frame.crash.is_none());
        }
        before.is_some()
    })?;
    let before = before.unwrap();
    let ticket = delegate.ticket(parent)?;
    let generation = delegate.generation.get();
    let events = delegate.events.borrow().len();
    let notices = delegate.frame_failures.borrow().len();
    let reply = scoped(servo, &view, deadline, parent, "'retained-parent'")?;
    text(
        scoped(
            servo,
            &view,
            deadline,
            parent,
            "document.querySelector('iframe').setAttribute('srcdoc', '<p id=child>second</p>'); 'replaced'",
        )?,
        parent,
        "replaced",
    )?;
    wait_text(
        servo,
        &view,
        deadline,
        parent,
        child_state,
        "about:srcdoc:second",
    )?;
    let mut after = None;
    drive_until(servo, deadline, || {
        let frames = child_frames(&view);
        if frames.len() == 1 {
            after = frames.into_iter().find(|frame| {
                frame.live
                    && !frame.pending
                    && frame.crash.is_none()
                    && frame.pipeline != before.pipeline
            });
        }
        after.is_some()
    })?;
    ensure!(
        after.unwrap().context == before.context,
        "Replacement changed child context"
    );
    ensure!(
        !delegate.crashed.get() && delegate.frame_failures.borrow().len() == notices,
        "Child replacement reported a failure"
    );
    ensure!(
        identity(servo, &view, deadline)? == parent
            && delegate.active.get() == Some(parent)
            && delegate.generation.get() == generation,
        "Child replacement changed parent scope"
    );
    ensure!(
        !delegate.events.borrow()[events..]
            .iter()
            .any(|event| matches!(event, DocumentLifecycle::Active(_))),
        "Child replacement changed parent activation"
    );
    ensure!(
        delegate.deliver(ticket, reply),
        "Parent retained reply was rejected"
    );
    text(
        scoped(servo, &view, deadline, parent, child_state)?,
        parent,
        "about:srcdoc:second",
    )?;
    view.close_for_document_scope_probe();
    drive_until(servo, deadline, || delegate.closed.get())?;
    Ok(())
}

// A parser-inserted script calls open while Servo's parser script nesting is nonzero.
fn parser_open_guard(
    servo: &Servo,
    context: Rc<SoftwareRenderingContext>,
    deadline: Instant,
) -> Result<()> {
    let delegate = Rc::new(Delegate::default());
    let view = WebViewBuilder::new(servo, context)
        .url(url::Url::parse("about:blank")?)
        .delegate(delegate.clone())
        .build();
    drive_until(servo, deadline, || delegate.loads.get() > 0)?;
    view.load(url::Url::parse(&format!("{ORIGIN}/parser-open"))?);
    wait_marker(servo, &view, deadline, "/parser-open")?;
    drive_until(servo, deadline, || {
        held_count(&delegate, "/held-parser-open") >= 1
    })?;
    let original = identity(servo, &view, deadline)?;
    let ticket = delegate.ticket(original)?;
    let generation = delegate.generation.get();
    let events = delegate.events.borrow().len();
    let reply = scoped(servo, &view, deadline, original, "'retained'")?;
    text(
        scoped(
            servo,
            &view,
            deadline,
            original,
            "location.pathname + ':' + document.querySelector('h1').textContent + ':' + document.readyState + ':' + (document.getElementById('parser-tail') === null)",
        )?,
        original,
        "/parser-open:/parser-open:loading:true",
    )?;
    delegate.serve_held.set(true);
    let held = delegate.held.take();
    ensure!(
        !held.is_empty()
            && held
                .iter()
                .all(|load| load.request().url.path() == "/held-parser-open"),
        "Unexpected withheld requests"
    );
    for load in held {
        serve_counting_script(load);
    }
    wait_text(
        servo,
        &view,
        deadline,
        original,
        "document.readyState + ':' + Boolean(window.heldServed) + ':' + window.parserOpenRan + ':' + document.getElementById('parser-tail')?.textContent",
        "complete:true:true:original",
    )?;
    ensure!(
        identity(servo, &view, deadline)? == original
            && delegate.active.get() == Some(original)
            && delegate.generation.get() == generation,
        "Parser open changed scope"
    );
    ensure!(
        !delegate.events.borrow()[events..]
            .iter()
            .any(|event| matches!(event, DocumentLifecycle::Active(_))),
        "Parser open changed activation"
    );
    ensure!(
        delegate.deliver(ticket, reply.clone()),
        "Parser open rejected retained reply"
    );
    stale(scoped(
        servo,
        &view,
        deadline,
        original,
        "document.open();document.write('<p id=reset>reset</p>');document.close();'reset'",
    )?)?;
    let reset = identity(servo, &view, deadline)?;
    ensure!(
        reset != original && reset.pipeline_id() == original.pipeline_id(),
        "Completed reset did not create a fresh incarnation on the same pipeline"
    );
    ensure!(
        delegate.active.get() == Some(reset) && delegate.generation.get() > generation,
        "Completed reset did not activate a fresh scope"
    );
    delegate.reject(ticket, reply)?;
    stale(scoped(servo, &view, deadline, original, "'obsolete'")?)?;
    text(
        scoped(
            servo,
            &view,
            deadline,
            reset,
            "document.getElementById('reset').textContent + ':' + (document.getElementById('parser-tail') === null)",
        )?,
        reset,
        "reset:true",
    )?;
    view.close_for_document_scope_probe();
    drive_until(servo, deadline, || delegate.closed.get())?;
    Ok(())
}

#[derive(Clone, Copy)]
enum ParserActiveOpenTrigger {
    HostEvaluation,
    PageTimer,
}

// Code outside the parser calls open while the network parser waits for body data. Its
// script nesting level is zero, so the reset goes ahead during parsing. The fixture
// records observed Servo 0.7.0 behavior for the parser abort and later open.
fn parser_active_open_reset(
    servo: &Servo,
    context: Rc<SoftwareRenderingContext>,
    deadline: Instant,
    engine_errors: &BackendErrors,
    trigger: ParserActiveOpenTrigger,
) -> Result<String> {
    let delegate = Rc::new(Delegate::default());
    let view = WebViewBuilder::new(servo, context)
        .url(url::Url::parse("about:blank")?)
        .delegate(delegate.clone())
        .build();
    drive_until(servo, deadline, || delegate.loads.get() > 0)?;
    let blank = identity(servo, &view, deadline)?;
    let (path, timer_script) = match trigger {
        ParserActiveOpenTrigger::HostEvaluation => (ACTIVE_OPEN_PATH, ""),
        ParserActiveOpenTrigger::PageTimer => (TIMER_OPEN_PATH, TIMER_OPEN_SCRIPT),
    };
    // Pad with a comment so the parser starts before the stalled tail.
    let head = format!(
        "<!doctype html><!--{}--><h1>{path}</h1><script>window.marker={path:?}</script><p id='before-stall'>early</p>{timer_script}",
        "p".repeat(SNIFF_BYTES)
    );
    let (port, release, worker) = stalled_document_fixture(path, head, None)?;
    delegate.loopback_port.set(port);
    view.load(url::Url::parse(&format!("http://127.0.0.1:{port}{path}"))?);
    wait_marker(servo, &view, deadline, path)?;
    let original = identity(servo, &view, deadline)?;
    ensure!(
        original != blank && delegate.active.get() == Some(original),
        "Parser-active document was not activated"
    );
    wait_text(
        servo,
        &view,
        deadline,
        original,
        "document.readyState + ':' + document.getElementById('before-stall')?.textContent + ':' + (document.getElementById('parser-tail') === null)",
        "loading:early:true",
    )?;
    let ticket = delegate.ticket(original)?;
    let generation = delegate.generation.get();
    let reply = scoped(servo, &view, deadline, original, "'retained'")?;
    ensure!(reply.is_ok(), "Parser-active open control failed");
    match trigger {
        ParserActiveOpenTrigger::HostEvaluation => stale(scoped(
            servo,
            &view,
            deadline,
            original,
            "document.open();document.write('<p id=reset>reset</p>');document.close();'reset'",
        )?)?,
        ParserActiveOpenTrigger::PageTimer => {
            // The host only arms the page timer after it retains a reply from the loading scope.
            text(
                scoped(
                    servo,
                    &view,
                    deadline,
                    original,
                    "window.openTimerArmed = true; 'armed'",
                )?,
                original,
                "armed",
            )?;
            drive_until(servo, deadline, || {
                delegate
                    .active
                    .get()
                    .is_some_and(|document| document != original)
            })
            .context("Page timer did not activate a reset document")?;
        }
    }
    let reset = identity(servo, &view, deadline)?;
    ensure!(
        reset != original && reset.pipeline_id() == original.pipeline_id(),
        "Parser-active reset did not create a fresh incarnation on the same pipeline"
    );
    ensure!(
        delegate.active.get() == Some(reset) && delegate.generation.get() > generation,
        "Parser-active reset did not activate a fresh scope"
    );
    delegate.reject(ticket, reply)?;
    stale(scoped(servo, &view, deadline, original, "'obsolete'")?)?;
    // Observed in Servo 0.7.0: open aborts the document because it has a browsing context. The
    // abort sets the aborted-parser flag, so the write returns without writing. Close then ends
    // the empty script-created parser. The window keeps its properties.
    text(
        scoped(
            servo,
            &view,
            deadline,
            reset,
            "[document.readyState, document.getElementById('reset') === null, document.getElementById('before-stall') === null, String(document.body), String(window.marker)].join(':')",
        )?,
        reset,
        &format!("complete:true:true:[object HTMLBodyElement]:{path}"),
    )?;
    if matches!(trigger, ParserActiveOpenTrigger::PageTimer) {
        text(
            scoped(
                servo,
                &view,
                deadline,
                reset,
                "[window.stateBeforeTimerOpen, window.timerOpenReturnedDocument, window.timerOpenFinished].join(':')",
            )?,
            reset,
            "loading:early:true:true:true",
        )?;
    }
    // Late body data for the aborted parser must not reach the reset document.
    let errors_before_release = engine_errors.0.borrow().len();
    release.send(())?;
    drive_until(servo, deadline, || worker.is_finished())?;
    let tail_delivered = worker
        .join()
        .map_err(|_| anyhow::anyhow!("Parser-active open fixture panicked"))??;
    delegate.loopback_port.set(0);
    let settle = Instant::now() + Duration::from_millis(300);
    drive_until(servo, deadline, || Instant::now() >= settle)?;
    ensure!(
        identity(servo, &view, deadline)? == reset && delegate.active.get() == Some(reset),
        "Late body data replaced the reset document"
    );
    text(
        scoped(
            servo,
            &view,
            deadline,
            reset,
            "String(window.lateBody) + ':' + (document.getElementById('parser-tail') === null)",
        )?,
        reset,
        "undefined:true",
    )?;
    let late_errors = engine_errors.0.borrow()[errors_before_release..].to_vec();
    ensure!(
        late_errors.is_empty(),
        "Late body data raised engine errors: {late_errors:?}"
    );
    check_parser_abort_lifecycle(&delegate, original, reset, "parser-active")?;
    // A second open finds the aborted-parser flag and returns without a reset.
    let reset_ticket = delegate.ticket(reset)?;
    let reset_generation = delegate.generation.get();
    let reset_reply = scoped(servo, &view, deadline, reset, "'reset-retained'")?;
    let events = delegate.events.borrow().len();
    text(
        scoped(
            servo,
            &view,
            deadline,
            reset,
            "String(document.open() === document) + ':' + document.readyState",
        )?,
        reset,
        "true:complete",
    )?;
    ensure!(
        identity(servo, &view, deadline)? == reset
            && delegate.active.get() == Some(reset)
            && delegate.generation.get() == reset_generation,
        "Aborted-parser open changed scope"
    );
    ensure!(
        delegate.events.borrow().len() == events,
        "Aborted-parser open changed the document lifecycle"
    );
    ensure!(
        delegate.deliver(reset_ticket, reset_reply),
        "Aborted-parser open rejected the retained reply"
    );
    load(servo, &view, deadline, "/after-parser-active-open")?;
    let recovered = identity(servo, &view, deadline)?;
    ensure!(recovered != reset, "Navigation kept the reset identity");
    text(
        scoped(servo, &view, deadline, recovered, "'recovered'")?,
        recovered,
        "recovered",
    )?;
    stale(scoped(servo, &view, deadline, reset, "'obsolete'")?)?;
    view.close_for_document_scope_probe();
    drive_until(servo, deadline, || delegate.closed.get())?;
    Ok(format!(
        "open aborted the network parser and replaced scope, write ignored after the abort, late body ignored, aborted-parser open kept scope, tail_delivered={tail_delivered}"
    ))
}

// The aborted parser completes the original load before the new scope activates. Skip repeated
// snapshots of the original activation.
fn check_parser_abort_lifecycle(
    delegate: &Delegate,
    original: DocumentIdentity,
    reset: DocumentIdentity,
    case: &str,
) -> Result<()> {
    let events = delegate.events.borrow();
    let first = events
        .iter()
        .position(|event| *event == DocumentLifecycle::Active(Some(original)))
        .context("Missing original activation")?;
    let lifecycle: Vec<_> = events[first..]
        .iter()
        .filter(|event| **event != DocumentLifecycle::Active(Some(original)))
        .copied()
        .collect();
    ensure!(
        lifecycle
            == [
                DocumentLifecycle::LoadComplete(original),
                DocumentLifecycle::Active(Some(reset)),
                DocumentLifecycle::DomReady(reset),
                DocumentLifecycle::LoadComplete(reset),
            ],
        "Unexpected {case} reset lifecycle: {lifecycle:?}"
    );
    Ok(())
}

// A host evaluation calls open while an external script holds the parser.
fn parser_blocking_open_reset(
    servo: &Servo,
    context: Rc<SoftwareRenderingContext>,
    deadline: Instant,
    engine_errors: &BackendErrors,
) -> Result<()> {
    let path = "/parser-blocking-open";
    let script_path = "/held-parser-blocking-open";
    let delegate = Rc::new(Delegate::default());
    let view = WebViewBuilder::new(servo, context)
        .url(url::Url::parse("about:blank")?)
        .delegate(delegate.clone())
        .build();
    drive_until(servo, deadline, || delegate.loads.get() > 0)?;
    view.load(url::Url::parse(&format!("{ORIGIN}{path}"))?);
    wait_marker(servo, &view, deadline, path)?;
    // Servo 0.7.0 issues one prefetch and a second request from the real parser.
    drive_until(servo, deadline, || held_count(&delegate, script_path) >= 2)
        .context("Parser-blocking open did not intercept both script requests")?;
    let original = identity(servo, &view, deadline)?;
    text(
        scoped(
            servo,
            &view,
            deadline,
            original,
            "(() => { const script = document.getElementById('blocking-script'); return [document.readyState, window.marker, script?.getAttribute('src'), String(window.heldServed), document.getElementById('parser-tail') === null].join(':'); })()",
        )?,
        original,
        &format!("loading:{path}:{script_path}:undefined:true"),
    )?;
    let ticket = delegate.ticket(original)?;
    let reply = scoped(servo, &view, deadline, original, "'retained'")?;
    ensure!(reply.is_ok(), "Parser-blocking open control failed");
    let errors_before_reset = engine_errors.0.borrow().len();
    stale(scoped(
        servo,
        &view,
        deadline,
        original,
        "document.open();document.write('<p id=reset>reset</p>');document.close();'reset'",
    )?)?;
    let reset = identity(servo, &view, deadline)?;
    ensure!(
        reset != original && reset.pipeline_id() == original.pipeline_id(),
        "Parser-blocking reset did not create a fresh incarnation on the same pipeline"
    );
    ensure!(
        delegate.active.get() == Some(reset) && delegate.generation.get() > ticket.generation,
        "Parser-blocking reset did not activate a fresh scope"
    );
    delegate.reject(ticket, reply)?;
    stale(scoped(servo, &view, deadline, original, "'obsolete'")?)?;
    // Servo 0.7.0 ignores the write after it aborts the network parser.
    let reset_state = "[document.readyState, String(document.body), document.getElementById('reset') === null, document.getElementById('blocking-script') === null, document.getElementById('parser-tail') === null, String(window.heldServed), window.marker].join(':')";
    let expected = format!("complete:[object HTMLBodyElement]:true:true:true:undefined:{path}");
    wait_text(servo, &view, deadline, reset, reset_state, &expected)?;
    let reset_generation = delegate.generation.get();

    let held = delegate.held.take();
    ensure!(
        held.len() == 2
            && held
                .iter()
                .all(|load| load.request().url.path() == script_path),
        "Unexpected parser-blocking open requests: {:?}",
        held.iter()
            .map(|load| load.request().url.to_string())
            .collect::<Vec<_>>()
    );
    for load in held {
        serve_counting_script(load);
    }
    let settle = Instant::now() + Duration::from_millis(300);
    drive_until(servo, deadline, || Instant::now() >= settle)?;
    ensure!(
        identity(servo, &view, deadline)? == reset
            && delegate.active.get() == Some(reset)
            && delegate.generation.get() == reset_generation,
        "Late script response changed the reset scope"
    );
    text(
        scoped(servo, &view, deadline, reset, reset_state)?,
        reset,
        &expected,
    )?;
    check_parser_abort_lifecycle(&delegate, original, reset, "parser-blocking")?;
    let errors = engine_errors.0.borrow()[errors_before_reset..].to_vec();
    ensure!(
        !delegate.crashed.get() && errors.is_empty(),
        "Parser-blocking open raised engine errors: {errors:?}"
    );
    ensure!(
        delegate.held.borrow().is_empty(),
        "Reset document made another held request"
    );
    view.close_for_document_scope_probe();
    drive_until(servo, deadline, || delegate.closed.get())?;
    Ok(())
}

// The parent calls open on its same-origin child while the child's network parser waits.
fn parser_child_open_reset(
    servo: &Servo,
    context: Rc<SoftwareRenderingContext>,
    deadline: Instant,
    engine_errors: &BackendErrors,
) -> Result<bool> {
    let delegate = Rc::new(Delegate::default());
    let view = WebViewBuilder::new(servo, context)
        .url(url::Url::parse("about:blank")?)
        .delegate(delegate.clone())
        .build();
    drive_until(servo, deadline, || delegate.loads.get() > 0)?;
    let blank = identity(servo, &view, deadline)?;
    let parent_body = format!(
        "<!doctype html><h1>parent</h1><script>window.marker={CHILD_OPEN_PARENT_PATH:?}</script>"
    );
    // The console marker follows the early element and lets the host watch the worker too.
    let child_head = format!(
        "<!doctype html><!--{}--><p id='before-stall'>early</p><script>window.marker={CHILD_OPEN_PATH:?}; console.log(window.marker)</script>",
        "p".repeat(SNIFF_BYTES)
    );
    let (port, release, worker) = stalled_document_fixture(
        CHILD_OPEN_PATH,
        child_head,
        Some((CHILD_OPEN_PARENT_PATH, parent_body)),
    )?;
    let join_worker = |worker: thread::JoinHandle<Result<bool>>| {
        worker
            .join()
            .map_err(|_| anyhow::anyhow!("Child open fixture panicked"))?
    };
    let premature_exit = |worker| -> Result<bool> {
        join_worker(worker)?;
        anyhow::bail!("Child open fixture finished before tail release")
    };
    delegate.loopback_port.set(port);
    let origin = format!("http://127.0.0.1:{port}");
    view.load(url::Url::parse(&format!(
        "{origin}{CHILD_OPEN_PARENT_PATH}"
    ))?);
    drive_until(servo, deadline, || {
        worker.is_finished()
            || delegate.events.borrow().iter().any(|event| {
                matches!(event, DocumentLifecycle::LoadComplete(document) if *document != blank)
            })
    })
    .context("Child open parent did not load")?;
    if worker.is_finished() {
        return premature_exit(worker);
    }
    let parent = identity(servo, &view, deadline)?;
    // Finish the parent's load before inserting the frame, so its own load lifecycle is quiet.
    text(
        scoped(
            servo,
            &view,
            deadline,
            parent,
            &format!(
                "(() => {{ if (window.marker !== {CHILD_OPEN_PARENT_PATH:?}) return 'wrong parent'; const frame = document.createElement('iframe'); frame.src = {CHILD_OPEN_PATH:?}; document.body.append(frame); return 'appended'; }})()"
            ),
        )?,
        parent,
        "appended",
    )?;
    drive_until(servo, deadline, || {
        worker.is_finished()
            || delegate
                .console
                .borrow()
                .iter()
                .any(|message| message == CHILD_OPEN_PATH)
    })
    .context("Child open document did not parse its response head")?;
    if worker.is_finished() {
        return premature_exit(worker);
    }
    wait_text(
        servo,
        &view,
        deadline,
        parent,
        "(() => { const child = document.querySelector('iframe')?.contentDocument; return [child?.URL, child?.defaultView?.marker, child?.readyState, child?.getElementById('before-stall')?.textContent, child?.getElementById('parser-tail') === null].join('|'); })()",
        &format!("{origin}{CHILD_OPEN_PATH}|{CHILD_OPEN_PATH}|loading|early|true"),
    )?;
    let mut before = Vec::new();
    drive_until(servo, deadline, || {
        before = child_frames(&view);
        matches!(before.as_slice(), [frame] if frame.live && !frame.pending && frame.crash.is_none())
    })?;
    let ticket = delegate.ticket(parent)?;
    let reply = scoped(servo, &view, deadline, parent, "'retained-parent'")?;
    ensure!(reply.is_ok(), "Child open control failed: {reply:?}");
    let events = delegate.events.borrow().len();
    let errors = engine_errors.0.borrow().len();
    text(
        scoped(
            servo,
            &view,
            deadline,
            parent,
            r#"(() => {
                const child = document.querySelector('iframe').contentDocument;
                window.childBeforeOpen = child;
                const ready = child.readyState;
                const opened = child.open() === child;
                const cleared = child.getElementById('before-stall') === null;
                child.write('<p id="reset">reset</p>');
                child.close();
                return [ready, opened, cleared].join(':');
            })()"#,
        )?,
        parent,
        "loading:true:true",
    )?;
    // Servo 0.7.0 ignores write after it aborts the child's network parser.
    let child_state = r#"(() => {
        const child = document.querySelector('iframe')?.contentDocument;
        return [child === window.childBeforeOpen, child?.readyState, String(child?.body),
            child?.getElementById('reset') === null, child?.getElementById('before-stall') === null,
            child?.getElementById('parser-tail') === null, String(child?.defaultView?.lateBody)].join(':');
    })()"#;
    let reset_state = "true:complete:[object HTMLBodyElement]:true:true:true:undefined";
    wait_text(servo, &view, deadline, parent, child_state, reset_state)?;
    release.send(())?;
    drive_until(servo, deadline, || worker.is_finished())?;
    let tail_delivered = join_worker(worker)?;
    let settle = Instant::now() + Duration::from_millis(300);
    drive_until(servo, deadline, || Instant::now() >= settle)?;
    text(
        scoped(servo, &view, deadline, parent, child_state)?,
        parent,
        reset_state,
    )?;
    ensure!(
        child_frames(&view) == before,
        "Child open changed the live frame or pipeline"
    );
    ensure!(
        identity(servo, &view, deadline)? == parent && delegate.active.get() == Some(parent),
        "Child open changed parent scope"
    );
    ensure!(
        delegate.events.borrow().len() == events,
        "Child open emitted top-level lifecycle events: {:?}",
        &delegate.events.borrow()[events..]
    );
    ensure!(
        !delegate.crashed.get() && delegate.frame_failures.borrow().is_empty(),
        "Child open reported a failure"
    );
    ensure!(
        engine_errors.0.borrow().len() == errors,
        "Child open raised engine errors: {:?}",
        &engine_errors.0.borrow()[errors..]
    );
    ensure!(
        delegate.deliver(ticket, reply),
        "Child open invalidated the retained parent reply or generation"
    );
    view.close_for_document_scope_probe();
    drive_until(servo, deadline, || delegate.closed.get())?;
    Ok(tail_delivered)
}

// The documents-lifecycle part: lifecycle, host gate, cancellation, interruption, unwinds of
// top-level documents, crash recovery history, and inherited sandboxing flags.
fn run_documents_lifecycle(multiprocess: bool) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(if multiprocess { 80 } else { 30 });
    let (context, servo) = start(multiprocess)?;
    // Engine errors are observations only. A case asserts on them only where it says so.
    let engine_errors = Rc::new(BackendErrors::default());
    servo.set_delegate(engine_errors.clone());
    let delegate = Rc::new(Delegate::default());
    let view = WebViewBuilder::new(&servo, context.clone())
        .url(url::Url::parse("about:blank")?)
        .delegate(delegate.clone())
        .build();
    view.show();
    drive_until(&servo, deadline, || delegate.loads.get() > 0)?;
    let blank = identity(&servo, &view, deadline)?;
    load(&servo, &view, deadline, "/a")?;
    let a = identity(&servo, &view, deadline)?;
    ensure!(
        a != blank,
        "Initial about:blank identity survived replacement"
    );
    text(
        scoped(&servo, &view, deadline, a, "String(++mutations)")?,
        a,
        "1",
    )?;
    ensure!(
        delegate.active.get() == Some(a),
        "Missing activation notification"
    );
    drive_until(&servo, deadline, || {
        let events = delegate.events.borrow();
        events.contains(&DocumentLifecycle::DomReady(a))
            && events.contains(&DocumentLifecycle::LoadComplete(a))
    })?;
    let ticket = delegate.ticket(a)?;
    ensure!(
        delegate.deliver(ticket, scoped(&servo, &view, deadline, a, "'current'")?),
        "Current reply rejected"
    );
    let (sender, reentrant) = mpsc::channel();
    let callback_view = view.clone();
    view.evaluate_javascript_in_document(a, "'first'", move |first| {
        if first.is_err() {
            let _ = sender.send(first);
            return;
        }
        callback_view.evaluate_javascript_in_document(a, "'reentrant'", move |result| {
            let _ = sender.send(result);
        });
    });
    text(receive(&servo, deadline, reentrant)?, a, "reentrant")?;
    println!("S1 initial-blank-and-tagged-result: PASS");
    println!("S1 lifecycle-readiness-and-current-delivery: PASS");

    let same_generation = delegate.generation.get();
    evaluate(
        &servo,
        &view,
        deadline,
        "location.hash='fragment';'changed'",
    )?;
    ensure!(
        identity(&servo, &view, deadline)? == a,
        "Fragment replaced document identity"
    );
    evaluate(
        &servo,
        &view,
        deadline,
        "history.pushState({},'', '/a?state=1');'changed'",
    )?;
    ensure!(
        identity(&servo, &view, deadline)? == a,
        "pushState replaced document identity"
    );
    ensure!(
        delegate.generation.get() == same_generation,
        "Same-document navigation revoked activation"
    );
    println!("S1 same-document-navigation: PASS");

    // A script-created top-level initial document must have its own authenticated scope.
    let popup_open = queue(&view, a, "window.open('about:blank');'opened'");
    drive_until(&servo, deadline, || !delegate.popups.borrow().is_empty())?;
    let popup_delegate = Rc::new(Delegate::default());
    let popup = delegate
        .popups
        .borrow_mut()
        .pop()
        .unwrap()
        .builder(context.clone())
        .delegate(popup_delegate.clone())
        .build();
    text(receive(&servo, deadline, popup_open)?, a, "opened")?;
    let popup_blank = identity(&servo, &popup, deadline)?;
    ensure!(
        popup_blank != a,
        "Script-created initial document reused the opener scope"
    );
    ensure!(
        popup_delegate.active.get() == Some(popup_blank),
        "Initial popup activation missing"
    );
    let popup_ticket = popup_delegate.ticket(popup_blank)?;
    let popup_reply = scoped(&servo, &popup, deadline, popup_blank, "'initial'")?;
    ensure!(popup_reply.is_ok(), "Initial popup control failed");
    stale(scoped(
        &servo,
        &popup,
        deadline,
        popup_blank,
        "document.open();document.write('<h1>Script-created</h1>');document.close();'reset'",
    )?)?;
    let popup_reset = identity(&servo, &popup, deadline)?;
    ensure!(
        popup_reset != popup_blank,
        "Script-created reset preserved the initial scope"
    );
    popup_delegate.reject(popup_ticket, popup_reply)?;
    stale(scoped(&servo, &popup, deadline, popup_blank, "'obsolete'")?)?;
    ensure!(
        identity(&servo, &view, deadline)? == a,
        "Popup reset changed opener scope"
    );
    popup.close_for_document_scope_probe();
    drive_until(&servo, deadline, || popup_delegate.closed.get())?;
    println!("S1 script-created-initial-document: PASS");

    // Model a native command admitted for A but held in the host queue until B is active.
    let held_document = a;
    let held_ticket = delegate.ticket(a)?;
    let held_script = "document.querySelector('h1').textContent='WRONG';String(++mutations)";
    load(&servo, &view, deadline, "/b")?;
    let b = identity(&servo, &view, deadline)?;
    ensure!(a != b, "Replacement retained document identity");
    let held_reply = receive(&servo, deadline, queue(&view, held_document, held_script))?;
    stale(held_reply.clone())?;
    delegate.reject(held_ticket, held_reply)?;
    ensure!(
        evaluate(
            &servo,
            &view,
            deadline,
            "document.querySelector('h1').textContent+':'+mutations"
        )? == "/b:0",
        "Stale mutation ran in replacement document"
    );
    // The original public API is the negative control: it selects B at execution time.
    ensure!(
        evaluate(&servo, &view, deadline, held_script)? == "1",
        "Unscoped control did not execute"
    );
    println!("S1 held-A-after-B-and-unscoped-control: PASS");

    // FIFO script messages give a deterministic execution-boundary race: the reset executes
    // after both requests are queued, before the second expected-identity check.
    let reset = queue(
        &view,
        b,
        "document.open();document.write('<h1>Reset</h1>');document.close();'reset'",
    );
    let mutation = queue(
        &view,
        b,
        "document.querySelector('h1').textContent='WRONG';'mutated'",
    );
    stale(receive(&servo, deadline, reset)?)?;
    stale(receive(&servo, deadline, mutation)?)?;
    let reset_id = identity(&servo, &view, deadline)?;
    ensure!(reset_id != b, "document.open retained document incarnation");
    ensure!(
        reset_id.pipeline_id() == b.pipeline_id(),
        "Reset fixture did not preserve the pipeline"
    );
    text(
        scoped(
            &servo,
            &view,
            deadline,
            reset_id,
            "document.querySelector('h1').textContent",
        )?,
        reset_id,
        "Reset",
    )?;
    println!("S1 queued-reset-race-and-pipeline-collision: PASS");

    // WebDriver-style serialization invokes getters. A getter must not return a success
    // tagged with the document from before its reset.
    stale(scoped(
        &servo,
        &view,
        deadline,
        reset_id,
        "({get value(){document.open();document.write('<h1>Getter reset</h1>');document.close();return 'forged'}})",
    )?)?;
    let getter_id = identity(&servo, &view, deadline)?;
    ensure!(getter_id != reset_id, "Getter reset retained identity");
    println!("S1 serialization-reset: PASS");

    // Hold a successful callback across an engine-authenticated reset notification.
    let delayed_ticket = delegate.ticket(getter_id)?;
    let delayed = queue(&view, getter_id, "'old-document-data'");
    stale(scoped(
        &servo,
        &view,
        deadline,
        getter_id,
        "document.open();document.write('<h1>After delivery</h1>');document.close();'reset'",
    )?)?;
    let after_delivery = identity(&servo, &view, deadline)?;
    let obsolete = receive(&servo, deadline, delayed)?
        .map_err(|error| anyhow::anyhow!("Expected a retained success: {error:?}"))?;
    ensure!(
        obsolete.document == getter_id && obsolete.document != after_delivery,
        "Delayed result lost its obsolete identity"
    );
    ensure!(
        delegate.active.get() == Some(after_delivery),
        "Reset notification missing"
    );
    delegate.reject(delayed_ticket, Ok(obsolete))?;
    println!("S1 delayed-host-delivery: PASS (revoked before allocation)");

    let mut cancelled = delegate.ticket(after_delivery)?;
    let cancelled_reply = scoped(&servo, &view, deadline, after_delivery, "'cancelled'")?;
    ensure!(
        cancelled_reply.is_ok(),
        "Cancellation control did not succeed"
    );
    cancelled.cancelled = true;
    delegate.reject(cancelled, cancelled_reply)?;
    println!("S1 host-cancellation: PASS");

    // Hold the receiving script thread. Cancellation must prevent this queued mutation,
    // not merely suppress its reply. The host never pumps results inside the barrier.
    let cancel_delegate = Rc::new(Delegate::default());
    let cancel_view = WebViewBuilder::new(&servo, context.clone())
        .url(url::Url::parse(&format!("{ORIGIN}/cancellation"))?)
        .delegate(cancel_delegate.clone())
        .build();
    drive_until(&servo, deadline, || cancel_delegate.loads.get() > 0)?;
    let cancel_document = identity(&servo, &cancel_view, deadline)?;
    let cancel_ticket = cancel_delegate.ticket(cancel_document)?;
    let cancellation_calls = Rc::new(Cell::new(0));
    let capture = Rc::new(());
    let released_capture = Rc::downgrade(&capture);
    let (sender, cancellation_reply) = mpsc::channel();
    let (sender_survivor, cancel_survivor) = mpsc::channel();
    let survivor_view = view.clone();
    let calls = cancellation_calls.clone();
    let mut cancelled_id = None;
    cancel_view.with_paused_script_for_document_scope_probe(|| {
        let id = cancel_view
            .evaluate_cancellable_javascript_in_document(
                cancel_document,
                "window.mutations++;'must-not-run'",
                move |result| {
                    let _capture = capture;
                    calls.set(calls.get() + 1);
                    let _ = sender.send(result);
                    // Reentry must not hold the evaluator's RefCell borrow.
                    survivor_view.evaluate_javascript("'cancel-survivor'", move |result| {
                        let _ = sender_survivor.send(result);
                    });
                },
            )
            .unwrap();
        ensure!(
            !view.cancel_javascript_evaluation(id),
            "A foreign view cancelled the request"
        );
        ensure!(
            cancel_view.cancel_javascript_evaluation(id),
            "Cancellation missed pending work"
        );
        ensure!(
            !cancel_view.cancel_javascript_evaluation(id),
            "Repeated cancellation delivered twice"
        );
        cancelled_id = Some(id);
        Ok::<_, anyhow::Error>(())
    })?;
    ensure!(
        cancellation_calls.get() == 1,
        "Cancellation missed terminal delivery"
    );
    ensure!(
        released_capture.upgrade().is_none(),
        "Cancellation retained captures"
    );
    let cancelled_result = cancellation_reply.try_recv()?;
    ensure!(
        matches!(cancelled_result, Err(JavaScriptEvaluationError::Cancelled)),
        "Cancellation did not deliver Cancelled: {cancelled_result:?}"
    );
    cancel_delegate.reject(cancel_ticket, cancelled_result)?;
    ensure!(
        matches!(receive(&servo, deadline, cancel_survivor)?, Ok(JSValue::String(value)) if value == "cancel-survivor"),
        "Cancellation blocked reentrant evaluation"
    );
    text(
        scoped(
            &servo,
            &cancel_view,
            deadline,
            cancel_document,
            "String(window.mutations)",
        )?,
        cancel_document,
        "0",
    )?;
    ensure!(
        cancel_delegate.active.get() == Some(cancel_document)
            && cancel_delegate.generation.get() == cancel_ticket.generation
            && cancel_view.pending_evaluations_for_document_scope_probe() == 0
            && cancellation_calls.get() == 1
            && !cancel_view.cancel_javascript_evaluation(cancelled_id.unwrap()),
        "Late cancellation reply changed scope or repeated delivery"
    );
    println!(
        "S1 queued-engine-cancellation: PASS (mutation prevented, one callback, reentrant survivor)"
    );

    // Queue evaluation first, then the gate. Entry proves that JavaScript and result
    // serialization finished, while its callback remains pending in the embedder.
    let calls = cancellation_calls.clone();
    let (sender, completed_reply) = mpsc::channel();
    let completed = cancel_view
        .evaluate_cancellable_javascript_in_document(
            cancel_document,
            "window.mutations++;'already-ran'",
            move |result| {
                calls.set(calls.get() + 1);
                let _ = sender.send(result);
            },
        )
        .unwrap();
    let late_cancel = cancel_view.clone();
    cancel_view.with_paused_script_for_document_scope_probe(|| {
        ensure!(
            late_cancel.cancel_javascript_evaluation(completed),
            "Completed reply was not pending"
        );
        Ok::<_, anyhow::Error>(())
    })?;
    let completed_result = completed_reply.try_recv()?;
    ensure!(
        matches!(completed_result, Err(JavaScriptEvaluationError::Cancelled)),
        "Late cancellation returned a success"
    );
    cancel_delegate.reject(cancel_ticket, completed_result)?;
    text(
        scoped(
            &servo,
            &cancel_view,
            deadline,
            cancel_document,
            "String(window.mutations)",
        )?,
        cancel_document,
        "1",
    )?;
    ensure!(
        cancellation_calls.get() == 2,
        "Late reply repeated a terminal callback"
    );
    // Cancellation after host delivery is a no-op too.
    let (sender, delivered) = mpsc::channel();
    let delivered_id = cancel_view
        .evaluate_cancellable_javascript_in_document(
            cancel_document,
            "'delivered'",
            move |result| {
                let _ = sender.send(result);
            },
        )
        .unwrap();
    text(
        receive(&servo, deadline, delivered)?,
        cancel_document,
        "delivered",
    )?;
    ensure!(
        !cancel_view.cancel_javascript_evaluation(delivered_id),
        "Delivered request was cancelled"
    );
    println!(
        "S1 completed-engine-cancellation: PASS (delivery suppressed, existing mutation preserved)"
    );

    let capture = Rc::new(());
    let released_capture = Rc::downgrade(&capture);
    let calls = cancellation_calls.clone();
    let (sender, panic_cancelled) = mpsc::channel();
    cancel_view.with_paused_script_for_document_scope_probe(|| {
        let id = cancel_view
            .evaluate_cancellable_javascript_in_document(
                cancel_document,
                "window.mutations++;'must-not-run'",
                move |result| {
                    let _capture = capture;
                    calls.set(calls.get() + 1);
                    let _ = sender.send(result);
                    panic!("{CALLBACK_PANIC}");
                },
            )
            .unwrap();
        expect_callback_panic(|| {
            cancel_view.cancel_javascript_evaluation(id);
        })?;
        ensure!(
            !cancel_view.cancel_javascript_evaluation(id),
            "Panicking callback remained pending"
        );
        Ok::<_, anyhow::Error>(())
    })?;
    ensure!(
        released_capture.upgrade().is_none(),
        "Panicking cancellation retained captures"
    );
    ensure!(
        matches!(
            panic_cancelled.try_recv()?,
            Err(JavaScriptEvaluationError::Cancelled)
        ),
        "Panicking cancellation missed terminal delivery"
    );
    text(
        scoped(
            &servo,
            &cancel_view,
            deadline,
            cancel_document,
            "String(window.mutations)",
        )?,
        cancel_document,
        "1",
    )?;
    ensure!(
        cancellation_calls.get() == 3
            && cancel_view.pending_evaluations_for_document_scope_probe() == 0,
        "Panicking cancellation repeated delivery or retained work"
    );
    println!(
        "S1 engine-cancellation-callback-panic: PASS (permit closed before unwind, mutation prevented)"
    );

    // Interrupt JavaScript that already passed the execution check. The running script logs
    // entry, and the host cancels only after that message arrives. If interruption fails,
    // the bounded loop completes and the mutation counter records both later increments.
    let calls = cancellation_calls.clone();
    let (sender, interrupted_reply) = mpsc::channel();
    let interrupted = cancel_view
        .evaluate_cancellable_javascript_in_document(
            cancel_document,
            "window.mutations++;console.log('s1-interrupt-entered');\
             try{const end=Date.now()+4000;while(Date.now()<end){}}\
             catch(e){window.mutations+=100}finally{window.mutations+=1000}\
             window.mutations++;'must-not-finish'",
            move |result| {
                calls.set(calls.get() + 1);
                let _ = sender.send(result);
            },
        )
        .unwrap();
    wait_console(&servo, &cancel_delegate, deadline, "s1-interrupt-entered")?;
    let interrupt_started = Instant::now();
    ensure!(
        cancel_view.cancel_javascript_evaluation(interrupted),
        "Interruption missed running work"
    );
    let interrupted_result = interrupted_reply.try_recv()?;
    ensure!(
        matches!(
            interrupted_result,
            Err(JavaScriptEvaluationError::Cancelled)
        ),
        "Interruption did not deliver Cancelled: {interrupted_result:?}"
    );
    cancel_delegate.reject(cancel_ticket, interrupted_result)?;
    // The follow-up runs on the same script thread, so it waits for the interrupted script.
    text(
        scoped(
            &servo,
            &cancel_view,
            deadline,
            cancel_document,
            "String(window.mutations)",
        )?,
        cancel_document,
        "2",
    )?;
    let interrupt_elapsed = interrupt_started.elapsed();
    ensure!(
        interrupt_elapsed < Duration::from_secs(2),
        "Interruption waited for the loop: {interrupt_elapsed:?}"
    );
    ensure!(
        cancellation_calls.get() == 4
            && cancel_view.pending_evaluations_for_document_scope_probe() == 0
            && cancel_delegate.active.get() == Some(cancel_document)
            && cancel_delegate.generation.get() == cancel_ticket.generation
            && !cancel_delegate.crashed.get(),
        "Interruption repeated delivery, retained work, or changed scope"
    );
    println!(
        "S1 active-engine-interruption: PASS (loop and finally terminated, one callback, {} us to next result)",
        interrupt_elapsed.as_micros()
    );

    // A result getter runs during serialization, after the execution check.
    let (sender, serialization_reply) = mpsc::channel();
    let serialized = cancel_view
        .evaluate_cancellable_javascript_in_document(
            cancel_document,
            "window.mutations++;({get value(){console.log('s1-serialization-entered');\
             const end=Date.now()+4000;while(Date.now()<end){}\
             window.mutations++;return 'must-not-serialize'}})",
            move |result| {
                let _ = sender.send(result);
            },
        )
        .unwrap();
    wait_console(
        &servo,
        &cancel_delegate,
        deadline,
        "s1-serialization-entered",
    )?;
    let serialization_started = Instant::now();
    ensure!(
        cancel_view.cancel_javascript_evaluation(serialized),
        "Serialization interruption missed pending work"
    );
    ensure!(
        matches!(
            serialization_reply.try_recv()?,
            Err(JavaScriptEvaluationError::Cancelled)
        ),
        "Serialization interruption did not deliver Cancelled"
    );
    text(
        scoped(
            &servo,
            &cancel_view,
            deadline,
            cancel_document,
            "String(window.mutations)",
        )?,
        cancel_document,
        "3",
    )?;
    let serialization_elapsed = serialization_started.elapsed();
    ensure!(
        serialization_elapsed < Duration::from_secs(2),
        "Serialization interruption waited for the getter: {serialization_elapsed:?}"
    );
    println!(
        "S1 serialization-interruption: PASS (getter terminated, {} us to next result)",
        serialization_elapsed.as_micros()
    );

    // Interruption terminates the running script. It does not revoke work that the script
    // already scheduled: the microtask checkpoint follows termination, and timers still fire.
    let (sender, scheduled_reply) = mpsc::channel();
    let scheduled = cancel_view
        .evaluate_cancellable_javascript_in_document(
            cancel_document,
            "Promise.resolve().then(()=>{window.s1Microtask=true});\
             setTimeout(()=>{window.s1Timer=true},0);\
             console.log('s1-scheduled-entered');\
             {const end=Date.now()+4000;while(Date.now()<end){}}'must-not-finish'",
            move |result| {
                let _ = sender.send(result);
            },
        )
        .unwrap();
    wait_console(&servo, &cancel_delegate, deadline, "s1-scheduled-entered")?;
    ensure!(
        cancel_view.cancel_javascript_evaluation(scheduled),
        "Scheduled-work interruption missed pending work"
    );
    ensure!(
        matches!(
            scheduled_reply.try_recv()?,
            Err(JavaScriptEvaluationError::Cancelled)
        ),
        "Scheduled-work interruption did not deliver Cancelled"
    );
    text(
        scoped(
            &servo,
            &cancel_view,
            deadline,
            cancel_document,
            "String(window.s1Microtask===true)",
        )?,
        cancel_document,
        "true",
    )?;
    loop {
        let timer = scoped(
            &servo,
            &cancel_view,
            deadline,
            cancel_document,
            "String(window.s1Timer===true)",
        )?;
        if text(timer, cancel_document, "true").is_ok() {
            break;
        }
        ensure!(Instant::now() < deadline, "Scheduled timer never ran");
    }
    ensure!(
        cancel_delegate.active.get() == Some(cancel_document)
            && cancel_delegate.generation.get() == cancel_ticket.generation,
        "Scheduled work changed scope"
    );
    println!(
        "S1 interrupted-scheduled-work: PASS (prior microtask and timer survived interruption)"
    );

    // The 2026-11-30 interruption decision: interruption revokes the host callback and the
    // reply of the interrupted evaluation. Page-owned work that the script scheduled may
    // still run, and the document keeps its identity and scope.
    let allocations_before = cancel_delegate.allocations.get();
    let events_before = cancel_delegate.events.borrow().len();
    let calls_before = cancellation_calls.get();
    let calls = cancellation_calls.clone();
    let (sender, revoked_reply) = mpsc::channel();
    let revoked = cancel_view
        .evaluate_cancellable_javascript_in_document(
            cancel_document,
            "Promise.resolve().then(()=>{window.s1HostMicrotask='ran'});\
             setTimeout(()=>{window.s1HostTimer='ran';console.log('s1-host-timer-ran')},0);\
             console.log('s1-host-entered');\
             {const end=Date.now()+4000;while(Date.now()<end){}}'must-not-finish'",
            move |result| {
                calls.set(calls.get() + 1);
                let _ = sender.send(result);
            },
        )
        .unwrap();
    wait_console(&servo, &cancel_delegate, deadline, "s1-host-entered")?;
    ensure!(
        cancel_view.cancel_javascript_evaluation(revoked),
        "Host work revocation missed running work"
    );
    let revoked_result = revoked_reply.try_recv()?;
    ensure!(
        matches!(revoked_result, Err(JavaScriptEvaluationError::Cancelled)),
        "Interruption did not deliver Cancelled: {revoked_result:?}"
    );
    cancel_delegate.reject(cancel_ticket, revoked_result)?;
    // The script's own timer is page-owned work. Wait for it, so that the engine's late reply
    // for the interrupted evaluation has long reached the host before the checks below.
    wait_console(&servo, &cancel_delegate, deadline, "s1-host-timer-ran")?;
    let later = scoped(
        &servo,
        &cancel_view,
        deadline,
        cancel_document,
        "String(window.s1HostMicrotask)+':'+String(window.s1HostTimer)",
    )?;
    text(later.clone(), cancel_document, "ran:ran")?;
    ensure!(
        cancel_delegate.deliver(cancel_ticket, later)
            && cancel_delegate.allocations.get() == allocations_before + 1,
        "Only the later evaluation may pass the allocation check"
    );
    ensure!(
        matches!(
            revoked_reply.try_recv(),
            Err(mpsc::TryRecvError::Disconnected)
        ) && cancellation_calls.get() == calls_before + 1
            && cancel_view.pending_evaluations_for_document_scope_probe() == 0,
        "The interrupted evaluation's callback ran again or stayed pending"
    );
    ensure!(
        cancel_delegate.active.get() == Some(cancel_document)
            && cancel_delegate.generation.get() == cancel_ticket.generation
            && cancel_delegate.events.borrow().len() == events_before
            && !cancel_delegate.crashed.get(),
        "Interruption changed the document's scope"
    );
    println!(
        "S1 interruption-revokes-host-work: PASS (one Cancelled callback, no allocation, page microtask and timer ran, scope unchanged)"
    );

    // Revocation is per evaluation. An evaluation queued behind the interrupted one, and one
    // that the interrupted evaluation's own callback submits, keep their callbacks and replies.
    let allocations_before = cancel_delegate.allocations.get();
    let calls_before = cancellation_calls.get();
    let calls = cancellation_calls.clone();
    let reentrant_view = cancel_view.clone();
    let (sender, interrupted_reply) = mpsc::channel();
    let (sender_reentrant, reentrant_reply) = mpsc::channel();
    let interrupted = cancel_view
        .evaluate_cancellable_javascript_in_document(
            cancel_document,
            "console.log('s1-sibling-entered');\
             {const end=Date.now()+4000;while(Date.now()<end){}}'must-not-finish'",
            move |result| {
                calls.set(calls.get() + 1);
                let _ = sender.send(result);
                reentrant_view
                    .evaluate_cancellable_javascript_in_document(
                        cancel_document,
                        "window.s1Sibling+='c';'c-done'",
                        move |result| {
                            let _ = sender_reentrant.send(result);
                        },
                    )
                    .unwrap();
            },
        )
        .unwrap();
    wait_console(&servo, &cancel_delegate, deadline, "s1-sibling-entered")?;
    let (sender, queued_reply) = mpsc::channel();
    cancel_view
        .evaluate_cancellable_javascript_in_document(
            cancel_document,
            "window.s1Sibling='b';'b-done'",
            move |result| {
                let _ = sender.send(result);
            },
        )
        .unwrap();
    let sibling_started = Instant::now();
    ensure!(
        cancel_view.cancel_javascript_evaluation(interrupted),
        "Sibling interruption missed running work"
    );
    let interrupted_result = interrupted_reply.try_recv()?;
    ensure!(
        matches!(
            interrupted_result,
            Err(JavaScriptEvaluationError::Cancelled)
        ),
        "Interruption did not deliver Cancelled: {interrupted_result:?}"
    );
    cancel_delegate.reject(cancel_ticket, interrupted_result)?;
    let queued = receive(&servo, deadline, queued_reply)?;
    text(queued.clone(), cancel_document, "b-done")?;
    ensure!(
        cancel_delegate.deliver(cancel_ticket, queued),
        "The queued evaluation's reply did not pass the allocation check"
    );
    let reentrant = receive(&servo, deadline, reentrant_reply)?;
    text(reentrant.clone(), cancel_document, "c-done")?;
    ensure!(
        cancel_delegate.deliver(cancel_ticket, reentrant),
        "The reentrant evaluation's reply did not pass the allocation check"
    );
    let sibling_elapsed = sibling_started.elapsed();
    ensure!(
        sibling_elapsed < Duration::from_secs(2),
        "Siblings waited for the loop: {sibling_elapsed:?}"
    );
    text(
        scoped(
            &servo,
            &cancel_view,
            deadline,
            cancel_document,
            "String(window.s1Sibling)",
        )?,
        cancel_document,
        "bc",
    )?;
    ensure!(
        cancel_delegate.allocations.get() == allocations_before + 2
            && cancellation_calls.get() == calls_before + 1
            && cancel_view.pending_evaluations_for_document_scope_probe() == 0
            && cancel_delegate.active.get() == Some(cancel_document)
            && cancel_delegate.generation.get() == cancel_ticket.generation
            && !cancel_delegate.crashed.get(),
        "Interruption revoked a sibling evaluation or changed scope"
    );
    println!(
        "S1 interruption-spares-sibling-evaluations: PASS (queued and reentrant evaluations kept callbacks and replies, {} us)",
        sibling_elapsed.as_micros()
    );

    // The watcher must not interrupt work whose permit remains open.
    let (sender, long_reply) = mpsc::channel();
    let long_started = Instant::now();
    cancel_view
        .evaluate_cancellable_javascript_in_document(
            cancel_document,
            "{const end=Date.now()+300;while(Date.now()<end){}}\
             window.mutations++;'long-complete'",
            move |result| {
                let _ = sender.send(result);
            },
        )
        .unwrap();
    text(
        receive(&servo, deadline, long_reply)?,
        cancel_document,
        "long-complete",
    )?;
    // Date.now() has millisecond precision. The bound spans many watcher intervals.
    let long_elapsed = long_started.elapsed();
    ensure!(
        long_elapsed >= Duration::from_millis(250),
        "Long evaluation returned early: {long_elapsed:?}"
    );
    text(
        scoped(
            &servo,
            &cancel_view,
            deadline,
            cancel_document,
            "String(window.mutations)",
        )?,
        cancel_document,
        "4",
    )?;
    ensure!(
        cancel_view.pending_evaluations_for_document_scope_probe() == 0
            && !cancel_delegate.crashed.get(),
        "Long evaluation retained work or crashed"
    );
    drop(cancel_view);
    println!(
        "S1 uninterrupted-long-evaluation: PASS ({} ms loop completed with an open permit)",
        long_elapsed.as_millis()
    );

    let (activation, revocation_elapsed) =
        lifecycle_revocation_interruption(&servo, context.clone(), deadline)?;
    println!(
        "S1 lifecycle-revocation-interruption: PASS (StaleDocument after activation, loop and finally terminated, {} ms from the load to the revocation, {} ms to the revoked document's next result)",
        activation.as_millis(),
        revocation_elapsed.as_millis()
    );

    let (close_revoked, close_answer, release_answer) =
        close_release_interruption(&servo, context.clone(), deadline, false)?;
    println!(
        "S1 close-release-interruption: PASS (StaleDocument after the close and before the release returned, loops ended, {:.2} ms from the close to the callback, {:.2} ms and {:.2} ms to the opener's answers)",
        close_revoked.as_secs_f64() * 1000.0,
        close_answer.as_secs_f64() * 1000.0,
        release_answer.as_secs_f64() * 1000.0
    );

    let (spared_close, spared_release) =
        opener_close_spares_popup_evaluation(&servo, context.clone(), deadline)?;
    println!(
        "S1 opener-close-spares-popup-evaluation: PASS (the popup's evaluation ran to its end after the opener's close and release, {:.0} ms and {:.0} ms to the callbacks)",
        spared_close.as_secs_f64() * 1000.0,
        spared_release.as_secs_f64() * 1000.0
    );

    let (getter_revoked, getter_close_answer, getter_release_answer) =
        close_release_interruption(&servo, context.clone(), deadline, true)
            .context("During result serialization")?;
    println!(
        "S1 serialization-close-release-interruption: PASS (StaleDocument after the close and before the release returned, getters ended, {:.2} ms from the close to the callback, {:.2} ms and {:.2} ms to the opener's answers)",
        getter_revoked.as_secs_f64() * 1000.0,
        getter_close_answer.as_secs_f64() * 1000.0,
        getter_release_answer.as_secs_f64() * 1000.0
    );

    let (popup_close, popup_release) =
        popup_close_spares_opener_evaluation(&servo, context.clone(), deadline)?;
    println!(
        "S1 popup-close-spares-opener-evaluation: PASS (the opener's evaluation ran to its end after the popup's close and release, the popup's queued evaluation received StaleDocument and never ran, {:.2} ms and {:.2} ms to the popup's callbacks)",
        popup_close.as_secs_f64() * 1000.0,
        popup_release.as_secs_f64() * 1000.0
    );

    // A non-string JavaScript URL preserves the document. A string result replaces it.
    evaluate(
        &servo,
        &view,
        deadline,
        "location.href=\"javascript:window.marker='js-preserved';void 0\";'scheduled'",
    )?;
    wait_marker(&servo, &view, deadline, "js-preserved")?;
    ensure!(
        identity(&servo, &view, deadline)? == after_delivery,
        "Non-string JavaScript URL replaced the scope"
    );
    let js_ticket = delegate.ticket(after_delivery)?;
    let js_reply = scoped(&servo, &view, deadline, after_delivery, "'before-js-url'")?;
    ensure!(js_reply.is_ok(), "JavaScript URL control failed");
    evaluate(
        &servo,
        &view,
        deadline,
        "location.href=\"javascript:'<h1>JS replacement</h1><script>window.marker=\\\"js-replaced\\\"</script>'\";'scheduled'",
    )?;
    wait_marker(&servo, &view, deadline, "js-replaced")?;
    let after_js = identity(&servo, &view, deadline)?;
    ensure!(
        after_js != after_delivery,
        "JavaScript URL replacement preserved the scope"
    );
    delegate.reject(js_ticket, js_reply)?;
    stale(scoped(
        &servo,
        &view,
        deadline,
        after_delivery,
        "document.querySelector('h1').textContent='WRONG';'mutated'",
    )?)?;
    text(
        scoped(
            &servo,
            &view,
            deadline,
            after_js,
            "document.querySelector('h1').textContent",
        )?,
        after_js,
        "JS replacement",
    )?;
    println!("S1 javascript-url-replacement: PASS");

    let before_reload = after_js;
    view.reload();
    loop {
        ensure!(
            Instant::now() < deadline,
            "Reload did not replace the document before the deadline"
        );
        if let Ok(current) = identity(&servo, &view, deadline)
            && current != before_reload
        {
            break;
        }
        thread::park_timeout(Duration::from_millis(1));
    }
    stale(scoped(
        &servo,
        &view,
        deadline,
        before_reload,
        "'obsolete'",
    )?)?;
    println!("S1 reload: PASS");

    load(&servo, &view, deadline, "/history-a")?;
    let history_a = identity(&servo, &view, deadline)?;
    let history_ticket = delegate.ticket(history_a)?;
    let history_reply = scoped(&servo, &view, deadline, history_a, "'old-activation'")?;
    ensure!(history_reply.is_ok(), "History control did not succeed");
    load(&servo, &view, deadline, "/history-b")?;
    let history_b = identity(&servo, &view, deadline)?;
    let traversal = view.go_back(1);
    drive_until(&servo, deadline, || {
        delegate.traversals.borrow().contains(&traversal)
    })?;
    wait_marker(&servo, &view, deadline, "/history-a")?;
    let restored = identity(&servo, &view, deadline)?;
    ensure!(
        restored != history_b,
        "History selected the departed document"
    );
    stale(scoped(&servo, &view, deadline, history_b, "'obsolete'")?)?;
    text(
        scoped(&servo, &view, deadline, restored, "String(window.marker)")?,
        restored,
        "/history-a",
    )?;
    ensure!(
        restored != history_a,
        "History reactivation revived the old execution scope"
    );
    ensure!(
        history_reply
            .as_ref()
            .is_ok_and(|reply| reply.document == history_a),
        "History control lost its original identity"
    );
    ensure!(
        delegate.generation.get() != history_ticket.generation,
        "History revived the old activation generation"
    );
    stale(scoped(
        &servo,
        &view,
        deadline,
        history_a,
        "document.querySelector('h1').textContent='WRONG';'mutated'",
    )?)?;
    text(
        scoped(
            &servo,
            &view,
            deadline,
            restored,
            "document.querySelector('h1').textContent",
        )?,
        restored,
        "/history-a",
    )?;
    delegate.reject(history_ticket, history_reply)?;
    ensure!(
        delegate.active.get() == Some(restored),
        "History activation missing"
    );
    println!(
        "S1 history: PASS (retained_identity={})",
        restored == history_a
    );

    parser_open_guard(&servo, context.clone(), deadline)?;
    println!(
        "S1 parser-open-guard: PASS (parser open retained scope, completed reset replaced it)"
    );

    let detail = parser_active_open_reset(
        &servo,
        context.clone(),
        deadline,
        &engine_errors,
        ParserActiveOpenTrigger::HostEvaluation,
    )?;
    println!("S1 parser-active-open-reset: PASS ({detail})");

    let detail = parser_active_open_reset(
        &servo,
        context.clone(),
        deadline,
        &engine_errors,
        ParserActiveOpenTrigger::PageTimer,
    )?;
    println!("S1 parser-timer-open-reset: PASS (page timer ran while loading; {detail})");

    let tail_delivered =
        parser_child_open_reset(&servo, context.clone(), deadline, &engine_errors)?;
    println!(
        "S1 parser-child-open-reset: PASS (loading child reset on the same pipeline, late body ignored, tail_delivered={tail_delivered}, parent scope and retained reply survived)"
    );

    parser_blocking_open_reset(&servo, context.clone(), deadline, &engine_errors)?;
    println!(
        "S1 parser-blocking-open-reset: PASS (open reset the blocked parser, old scope rejected, late script and old parser tail ignored)"
    );

    srcdoc_replacement(&servo, context.clone(), deadline)?;
    println!("S1 srcdoc-replacement: PASS (child pipeline replaced, parent scope retained)");

    cross_origin_history(&servo, context.clone(), deadline)?;
    println!("S1 cross-origin-history: PASS (back and forward activate fresh scopes)");

    let before_redirect = restored;
    let redirect_ticket = delegate.ticket(before_redirect)?;
    let redirect_reply = scoped(
        &servo,
        &view,
        deadline,
        before_redirect,
        "'before-redirect'",
    )?;
    ensure!(
        redirect_reply.is_ok(),
        "Expected a retained successful reply"
    );
    let (port, redirect_worker) = redirect_fixture()?;
    delegate.loopback_port.set(port);
    view.load(url::Url::parse(&format!(
        "http://127.0.0.1:{port}/redirect"
    ))?);
    drive_until(&servo, deadline, || redirect_worker.is_finished())?;
    redirect_worker
        .join()
        .map_err(|_| anyhow::anyhow!("Loopback fixture panicked"))??;
    wait_marker(&servo, &view, deadline, "/redirect-final")?;
    delegate.loopback_port.set(0);
    let redirected = identity(&servo, &view, deadline)?;
    ensure!(redirected != before_redirect, "Redirect retained identity");
    delegate.reject(redirect_ticket, redirect_reply)?;
    stale(scoped(
        &servo,
        &view,
        deadline,
        before_redirect,
        "'obsolete'",
    )?)?;
    println!("S1 redirect: PASS");

    let failed_ticket = delegate.ticket(redirected)?;
    let failed_reply = scoped(&servo, &view, deadline, redirected, "'before-failure'")?;
    ensure!(failed_reply.is_ok(), "Expected a retained successful reply");
    view.load(url::Url::parse("s1-failure://fixture/failed")?);
    drive_until(&servo, deadline, || {
        delegate.active.get().is_some_and(|id| id != redirected)
    })?;
    let error_document = identity(&servo, &view, deadline)?;
    delegate.reject(failed_ticket, failed_reply)?;
    stale(scoped(&servo, &view, deadline, redirected, "'obsolete'")?)?;
    println!("S1 failed-load: PASS (error document replaces departed document)");

    let other_delegate = Rc::new(Delegate::default());
    let other = WebViewBuilder::new(&servo, context.clone())
        .url(url::Url::parse(&format!("{ORIGIN}/other"))?)
        .delegate(other_delegate.clone())
        .build();
    drive_until(&servo, deadline, || other_delegate.loads.get() > 0)?;
    let other_document = identity(&servo, &other, deadline)?;
    stale(scoped(
        &servo,
        &view,
        deadline,
        other_document,
        "'wrong-view'",
    )?)?;
    stale(scoped(
        &servo,
        &other,
        deadline,
        error_document,
        "'wrong-view'",
    )?)?;
    println!("S1 cross-view: PASS");
    let events_before_child_reset = other_delegate.events.borrow().len();
    text(
        scoped(
            &servo,
            &other,
            deadline,
            other_document,
            "const child=document.querySelector('iframe').contentDocument;child.open();child.write('<h1>Child reset</h1>');child.close();'child-reset'",
        )?,
        other_document,
        "child-reset",
    )?;
    ensure!(
        identity(&servo, &other, deadline)? == other_document,
        "Child reset changed top identity"
    );
    ensure!(
        other_delegate.events.borrow()[events_before_child_reset..]
            .iter()
            .all(|event| match event {
                DocumentLifecycle::Active(Some(id))
                | DocumentLifecycle::DomReady(id)
                | DocumentLifecycle::LoadComplete(id) => *id == other_document,
                DocumentLifecycle::Active(None) => false,
            }),
        "Child lifecycle escaped the top-document filter"
    );
    println!("S1 subframe-isolation: PASS");
    let close_ticket = other_delegate.ticket(other_document)?;
    let close_reply = scoped(&servo, &other, deadline, other_document, "'before-close'")?;
    ensure!(close_reply.is_ok(), "Expected a retained successful reply");
    other.close_for_document_scope_probe();
    let close_pending = queue(&other, other_document, "'must-not-deliver'");
    let (sender, close_unscoped) = mpsc::channel();
    other.evaluate_javascript("'must-not-deliver'", move |result| {
        let _ = sender.send(result);
    });
    let survivor = queue(&view, error_document, "'survived-close'");
    drive_until(&servo, deadline, || other_delegate.closed.get())?;
    ensure!(
        other_delegate.active.get().is_none(),
        "Close did not revoke identity"
    );
    other_delegate.reject(close_ticket, close_reply)?;
    ensure!(
        receive(&servo, deadline, close_pending)?.is_err(),
        "Close delivered a pending success"
    );
    ensure!(
        receive(&servo, deadline, close_unscoped)?.is_err(),
        "Close delivered an unscoped pending success"
    );
    text(
        receive(&servo, deadline, survivor)?,
        error_document,
        "survived-close",
    )?;
    ensure!(
        other.pending_evaluations_for_document_scope_probe() == 0,
        "Close retained pending callbacks"
    );
    println!("S1 close: PASS");

    let crash_ticket = delegate.ticket(error_document)?;
    let crash_reply = scoped(&servo, &view, deadline, error_document, "'before-crash'")?;
    ensure!(crash_reply.is_ok(), "Expected a retained successful reply");
    view.crash_for_document_scope_probe();
    drive_until(&servo, deadline, || delegate.crashed.get())?;
    ensure!(
        delegate.active.get() != Some(error_document),
        "Crash did not revoke identity"
    );
    delegate.reject(crash_ticket, crash_reply)?;
    println!("S1 injected-crash: PASS (constellation panic handler)");

    // Use an independent view for a real script-thread unwind. Never show a second view.
    let failure_delegate = Rc::new(Delegate::default());
    let failure = WebViewBuilder::new(&servo, context.clone())
        .url(url::Url::parse(&format!("{ORIGIN}/thread-failure"))?)
        .delegate(failure_delegate.clone())
        .build();
    drive_until(&servo, deadline, || failure_delegate.loads.get() > 0)?;
    let failure_id = identity(&servo, &failure, deadline)?;
    let failure_ticket = failure_delegate.ticket(failure_id)?;
    let failure_reply = scoped(&servo, &failure, deadline, failure_id, "'before-unwind'")?;
    ensure!(failure_reply.is_ok(), "Thread failure control failed");
    failure.crash_script_thread_for_document_scope_probe();
    let capture = Rc::new(());
    let released = Rc::downgrade(&capture);
    let calls = Rc::new(Cell::new(0));
    let (sender, pending) = mpsc::channel();
    for _ in 0..8 {
        let capture = capture.clone();
        let calls = calls.clone();
        let sender = sender.clone();
        let delegate = failure_delegate.clone();
        failure.evaluate_javascript_in_document(failure_id, "'must-not-execute'", move |result| {
            drop(capture);
            calls.set(calls.get() + 1);
            let _ = sender.send((delegate.active.get(), result));
        });
    }
    drop(capture);
    drop(sender);
    ensure!(
        failure.pending_evaluations_for_document_scope_probe() == 8,
        "Failure fixture did not retain eight callbacks"
    );
    drive_until(&servo, deadline, || failure_delegate.crashed.get())?;
    ensure!(
        failure_delegate
            .crash_reasons
            .borrow()
            .iter()
            .any(|reason| reason == "S1 probe actual script-thread panic"),
        "Thread failure did not reach the unwind notification path"
    );
    ensure!(
        failure_delegate.active.get() != Some(failure_id),
        "Thread unwind preserved the scope"
    );
    for _ in 0..8 {
        let (active_at_callback, result) = pending.recv_timeout(Duration::from_secs(1))?;
        ensure!(
            result.is_err(),
            "Unwound script thread returned a successful result"
        );
        if matches!(result, Err(JavaScriptEvaluationError::StaleDocument)) {
            ensure!(
                active_at_callback != Some(failure_id),
                "Callback preceded host revocation"
            );
        }
    }
    ensure!(
        calls.get() == 8 && pending.try_recv().is_err(),
        "Callback completed more than once"
    );
    ensure!(
        released.upgrade().is_none(),
        "Thread failure retained callback captures"
    );
    ensure!(
        failure.pending_evaluations_for_document_scope_probe() == 0,
        "Thread failure retained pending callbacks"
    );
    failure_delegate.reject(failure_ticket, failure_reply)?;
    // Recovery must accept new work after revocation and drain any late replies safely.
    drive_until(&servo, deadline, || {
        failure_delegate
            .active
            .get()
            .is_some_and(|id| id != failure_id)
    })?;
    let crash_document = identity(&servo, &failure, deadline)?;
    crash_page(
        &servo,
        &failure,
        deadline,
        crash_document,
        "S1 probe actual script-thread panic",
    )?;
    load(&servo, &failure, deadline, "/after-thread-failure")?;
    let recovered = identity(&servo, &failure, deadline)?;
    ensure!(recovered != failure_id, "Recovery revived the failed scope");
    stale(scoped(
        &servo,
        &failure,
        deadline,
        failure_id,
        "'obsolete'",
    )?)?;
    text(
        scoped(&servo, &failure, deadline, recovered, "'recovered'")?,
        recovered,
        "recovered",
    )?;
    ensure!(calls.get() == 8, "Recovery delivered a duplicate callback");
    println!("S1 script-thread-failure-and-callback-cleanup: PASS (8 callbacks released)");

    // Withhold the first navigation response. The view then has a pending pipeline, but
    // no document and no top browsing context in the constellation.
    let unbuilt_delegate = Rc::new(Delegate::default());
    let unbuilt = WebViewBuilder::new(&servo, context.clone())
        .url(url::Url::parse(&format!("{ORIGIN}/held-initial"))?)
        .delegate(unbuilt_delegate.clone())
        .build();
    drive_until(&servo, deadline, || {
        !unbuilt_delegate.held.borrow().is_empty()
    })?;
    ensure!(
        unbuilt_delegate.active.get().is_none() && unbuilt_delegate.ticket(recovered).is_err(),
        "Host admitted work before document construction"
    );
    // Every request form must fail at the constellation without a pending callback.
    // A foreign identity must not select another view's document.
    let early = Rc::new(RefCell::new(Vec::new()));
    let capture = Rc::new(());
    let early_released = Rc::downgrade(&capture);
    for index in 0..9 {
        let early = early.clone();
        let capture = capture.clone();
        let finish = move |error: Option<JavaScriptEvaluationError>| {
            drop(capture);
            early.borrow_mut().push(error);
        };
        match index % 3 {
            0 => unbuilt.request_document_identity(move |result| finish(result.err())),
            1 => unbuilt
                .evaluate_javascript("'must-not-execute'", move |result| finish(result.err())),
            _ => unbuilt.evaluate_javascript_in_document(
                recovered,
                "'must-not-execute'",
                move |result| finish(result.err()),
            ),
        }
    }
    drop(capture);
    drive_until(&servo, deadline, || early.borrow().len() == 9)?;
    ensure!(
        early
            .borrow()
            .iter()
            .all(|error| matches!(error, Some(JavaScriptEvaluationError::InternalError))),
        "Evaluation without a top browsing context did not fail: {:?}",
        early.borrow()
    );
    ensure!(
        early_released.upgrade().is_none()
            && unbuilt.pending_evaluations_for_document_scope_probe() == 0,
        "Evaluation without a top browsing context retained callbacks"
    );
    ensure!(
        unbuilt.crash_pending_script_thread_for_document_scope_probe() == Some(true),
        "Probe did not reach a pending pipeline without an active document"
    );
    // The panic handler revokes before it finds no top browsing context and returns early.
    // Pipeline exit then reports that no document is active. In multiprocess mode, the
    // second event can follow the crash notification. A request sent between them would
    // be revoked by it, so wait for both before the next request.
    drive_until(&servo, deadline, || {
        unbuilt_delegate.crashed.get() && unbuilt_delegate.events.borrow().len() >= 2
    })?;
    ensure!(
        unbuilt_delegate.crash_reasons.borrow().as_slice()
            == ["S1 probe actual script-thread panic"],
        "Unconstructed view missed the unwind notification: {:?}",
        unbuilt_delegate.crash_reasons.borrow()
    );
    // No crash document can follow, so the view never activates a document.
    ensure!(
        unbuilt_delegate.active.get().is_none()
            && unbuilt_delegate.generation.get() == 0
            && unbuilt_delegate.loads.get() == 0
            && unbuilt_delegate.events.borrow().as_slice() == [DocumentLifecycle::Active(None); 2],
        "Unconstructed view received a document: {:?}",
        unbuilt_delegate.events.borrow()
    );
    ensure!(
        cancel_held(&unbuilt_delegate) == 1,
        "Expected one withheld navigation"
    );
    let after = Rc::new(RefCell::new(None));
    let reply = after.clone();
    unbuilt.request_document_identity(move |result| *reply.borrow_mut() = Some(result));
    drive_until(&servo, deadline, || after.borrow().is_some())?;
    let after = after.take();
    ensure!(
        matches!(after, Some(Err(JavaScriptEvaluationError::InternalError))),
        "Failed unconstructed view accepted evaluation: {after:?}"
    );
    ensure!(
        unbuilt.pending_evaluations_for_document_scope_probe() == 0,
        "Failed unconstructed view retained callbacks"
    );
    // The view cannot navigate without a top browsing context. Close and release it.
    unbuilt.close_for_document_scope_probe();
    drive_until(&servo, deadline, || unbuilt_delegate.closed.get())?;
    drop(unbuilt);
    ensure!(
        unbuilt_delegate.released.get(),
        "Final release of the failed view did not notify the host"
    );
    text(
        scoped(&servo, &failure, deadline, recovered, "'unbuilt-survivor'")?,
        recovered,
        "unbuilt-survivor",
    )?;
    println!(
        "S1 unconstructed-view-failure: PASS (9 early requests failed without retention, pending pipeline unwound, no crash document)"
    );

    // A cross-site navigation uses another event loop. Withhold its response, then unwind
    // that loop while eight callbacks for the active document wait at a script barrier.
    let pending_delegate = Rc::new(Delegate::default());
    let pending_view = WebViewBuilder::new(&servo, context.clone())
        .url(url::Url::parse(&format!("{ORIGIN}/navigation-first"))?)
        .delegate(pending_delegate.clone())
        .build();
    drive_until(&servo, deadline, || pending_delegate.loads.get() > 0)?;
    let first = identity(&servo, &pending_view, deadline)?;
    load(&servo, &pending_view, deadline, "/navigation-source")?;
    let source = identity(&servo, &pending_view, deadline)?;
    let source_ticket = pending_delegate.ticket(source)?;
    let source_reply = scoped(
        &servo,
        &pending_view,
        deadline,
        source,
        "'before-pending-failure'",
    )?;
    ensure!(source_reply.is_ok(), "Pending navigation control failed");
    pending_view.load(url::Url::parse("https://pending.invalid/held-navigation")?);
    drive_until(&servo, deadline, || {
        !pending_delegate.held.borrow().is_empty()
    })?;
    ensure!(
        pending_delegate.active.get() == Some(source),
        "A pending navigation revoked the active document before failure"
    );
    let mut separate = None;
    let (audit, revoked) = pending_view.with_paused_script_for_document_scope_probe(|| {
        let audit = CleanupAudit::queue(&pending_view, Some(source), &pending_delegate, true);
        separate = pending_view.crash_pending_script_thread_for_document_scope_probe();
        // The active document's script thread stays healthy. Wait inside the barrier,
        // so only revocation can complete these callbacks.
        let revoked = drive_until(
            &servo,
            deadline.min(Instant::now() + Duration::from_secs(4)),
            || audit.calls.get() == 8,
        );
        (audit, revoked)
    });
    ensure!(
        separate == Some(true),
        "Probe did not reach a pending pipeline in a separate event loop: {separate:?}"
    );
    revoked.map_err(|error| {
        anyhow::anyhow!(
            "Pending pipeline failure did not revoke within the barrier: {error}; active={:?}, calls={}",
            pending_delegate.active.get(),
            audit.calls.get()
        )
    })?;
    audit.check()?;
    drive_until(&servo, deadline, || pending_delegate.crashed.get())?;
    ensure!(
        pending_delegate.crash_reasons.borrow().as_slice()
            == ["S1 probe actual script-thread panic"],
        "Pending pipeline failure missed the unwind notification: {:?}",
        pending_delegate.crash_reasons.borrow()
    );
    ensure!(
        pending_view.pending_evaluations_for_document_scope_probe() == 0,
        "Pending pipeline failure retained callbacks"
    );
    pending_delegate.reject(source_ticket, source_reply)?;
    ensure!(
        cancel_held(&pending_delegate) == 1,
        "Expected one withheld navigation"
    );
    // Upstream recovery replaces the healthy active document with a crash document.
    drive_until(&servo, deadline, || {
        pending_delegate.active.get().is_some_and(|id| id != source)
    })?;
    let pending_crash = identity(&servo, &pending_view, deadline)?;
    crash_page(
        &servo,
        &pending_view,
        deadline,
        pending_crash,
        "S1 probe actual script-thread panic",
    )?;
    // An error page must recover through reload, back, forward, and a new URL.
    // Recovery closes every history pipeline in the view, so no entry may keep one.
    // Reload of the crash page must load the failed view's previous URL again.
    pending_view.reload();
    drive_until(&servo, deadline, || {
        pending_delegate
            .active
            .get()
            .is_some_and(|id| id != pending_crash)
    })?;
    wait_marker(&servo, &pending_view, deadline, "/navigation-source")?;
    let reloaded = identity(&servo, &pending_view, deadline)?;
    // The crash page has every sandboxing flag. The reloaded page must not inherit them.
    text(
        scoped(
            &servo,
            &pending_view,
            deadline,
            reloaded,
            "String(window.origin)",
        )?,
        reloaded,
        ORIGIN,
    )?;
    let traversal = pending_view.go_back(1);
    drive_until(&servo, deadline, || {
        pending_delegate.traversals.borrow().contains(&traversal)
    })?;
    wait_marker(&servo, &pending_view, deadline, "/navigation-first")?;
    let back = identity(&servo, &pending_view, deadline)?;
    ensure!(
        back != first,
        "Back after crash recovery revived a closed pipeline's scope"
    );
    stale(scoped(
        &servo,
        &pending_view,
        deadline,
        first,
        "'obsolete'",
    )?)?;
    let traversal = pending_view.go_forward(1);
    drive_until(&servo, deadline, || {
        pending_delegate.traversals.borrow().contains(&traversal)
    })?;
    wait_marker(&servo, &pending_view, deadline, "/navigation-source")?;
    let forward = identity(&servo, &pending_view, deadline)?;
    ensure!(
        forward != reloaded,
        "Forward after crash recovery revived the old scope"
    );
    text(
        scoped(&servo, &pending_view, deadline, forward, "'forward'")?,
        forward,
        "forward",
    )?;
    println!(
        "S1 crash-recovery-history: PASS (reload, back to a closed history entry, and forward recover)"
    );
    load(&servo, &pending_view, deadline, "/after-pending-failure")?;
    let pending_recovered = identity(&servo, &pending_view, deadline)?;
    ensure!(
        pending_recovered != source,
        "Pending failure recovery revived the old scope"
    );
    stale(scoped(
        &servo,
        &pending_view,
        deadline,
        source,
        "'obsolete'",
    )?)?;
    text(
        scoped(
            &servo,
            &pending_view,
            deadline,
            pending_recovered,
            "'pending-recovered'",
        )?,
        pending_recovered,
        "pending-recovered",
    )?;
    text(
        scoped(&servo, &failure, deadline, recovered, "'pending-survivor'")?,
        recovered,
        "pending-survivor",
    )?;
    ensure!(
        audit.calls.get() == 8,
        "Pending failure recovery repeated callbacks"
    );
    println!(
        "S1 pending-navigation-failure: PASS (separate event loop unwound before construction, 8 callbacks released, recovery)"
    );
    // A crash page can stay in history. A later failure closes every history pipeline, so
    // back rebuilds that crash page in a new pipeline. Reload from the rebuilt page must
    // still load the failed document without the crash page's sandboxing.
    let history_delegate = Rc::new(Delegate::default());
    let history_view = WebViewBuilder::new(&servo, context.clone())
        .url(url::Url::parse(&format!("{ORIGIN}/crash-history-source"))?)
        .delegate(history_delegate.clone())
        .build();
    drive_until(&servo, deadline, || history_delegate.loads.get() > 0)?;
    let history_source = identity(&servo, &history_view, deadline)?;
    let probe_crashes = |count| {
        let reasons = history_delegate.crash_reasons.borrow();
        reasons.len() == count
            && reasons
                .iter()
                .all(|reason| reason == "S1 probe actual script-thread panic")
    };
    history_view.crash_script_thread_for_document_scope_probe();
    drive_until(&servo, deadline, || probe_crashes(1))?;
    drive_until(&servo, deadline, || {
        history_delegate
            .active
            .get()
            .is_some_and(|id| id != history_source)
    })?;
    let first_crash = identity(&servo, &history_view, deadline)?;
    crash_page(
        &servo,
        &history_view,
        deadline,
        first_crash,
        "S1 probe actual script-thread panic",
    )?;
    load(&servo, &history_view, deadline, "/crash-history-next")?;
    let history_next = identity(&servo, &history_view, deadline)?;
    history_view.crash_script_thread_for_document_scope_probe();
    drive_until(&servo, deadline, || probe_crashes(2))?;
    drive_until(&servo, deadline, || {
        history_delegate
            .active
            .get()
            .is_some_and(|id| id != history_next)
    })?;
    let second_crash = identity(&servo, &history_view, deadline)?;
    crash_page(
        &servo,
        &history_view,
        deadline,
        second_crash,
        "S1 probe actual script-thread panic",
    )?;
    let traversal = history_view.go_back(1);
    drive_until(&servo, deadline, || {
        history_delegate.traversals.borrow().contains(&traversal)
    })?;
    let rebuilt_crash = identity(&servo, &history_view, deadline)?;
    ensure!(
        rebuilt_crash != first_crash && rebuilt_crash != second_crash,
        "Back did not rebuild the closed crash entry"
    );
    stale(scoped(
        &servo,
        &history_view,
        deadline,
        first_crash,
        "'obsolete'",
    )?)?;
    crash_page(
        &servo,
        &history_view,
        deadline,
        rebuilt_crash,
        "S1 probe actual script-thread panic",
    )?;
    history_view.reload();
    drive_until(&servo, deadline, || {
        history_delegate
            .active
            .get()
            .is_some_and(|id| id != rebuilt_crash)
    })?;
    let history_reloaded = identity(&servo, &history_view, deadline)?;
    // Check the origin first. A reload that kept the sandboxing never runs the marker script.
    text(
        scoped(
            &servo,
            &history_view,
            deadline,
            history_reloaded,
            "String(window.origin)",
        )?,
        history_reloaded,
        ORIGIN,
    )?;
    wait_marker(&servo, &history_view, deadline, "/crash-history-source")?;
    ensure!(
        identity(&servo, &history_view, deadline)? == history_reloaded,
        "Reload from the rebuilt crash page activated another document"
    );
    println!(
        "S1 crash-history-reload: PASS (back rebuilt a closed crash entry, reload restored the failed load)"
    );
    drop(history_view);
    // A popup's inherited flags apply to an embedder load, and to an entry that eviction closed.
    let detail = inherited_sandbox_embedder_load(
        &servo,
        context.clone(),
        deadline,
        multiprocess,
        InheritedSource::Frame,
    )?;
    println!("S1 inherited-sandbox-embedder-load: PASS ({detail})");
    let detail =
        inherited_sandbox_evicted_entry(&servo, context.clone(), deadline, InheritedSource::Frame)?;
    println!("S1 inherited-sandbox-evicted-entry: PASS ({detail})");
    // The same cases for a popup from a link and from a document with a CSP sandbox header.
    for (source, name) in [
        (InheritedSource::Link, "link"),
        (InheritedSource::Csp, "csp"),
    ] {
        let detail = inherited_sandbox_embedder_load(
            &servo,
            context.clone(),
            deadline,
            multiprocess,
            source,
        )?;
        println!("S1 inherited-sandbox-{name}-embedder-load: PASS ({detail})");
        let detail = inherited_sandbox_evicted_entry(&servo, context.clone(), deadline, source)?;
        println!("S1 inherited-sandbox-{name}-evicted-entry: PASS ({detail})");
    }
    // An entry that the engine discards, not one that eviction closes, keeps the flags too.
    let detail = inherited_sandbox_discarded_entry(
        &servo,
        context.clone(),
        deadline,
        InheritedSource::Frame,
    )?;
    println!("S1 inherited-sandbox-discarded-entry: PASS ({detail})");
    // A popup inherits a sandboxed frame's flags. Reload from its crash page must restore them.
    let detail = inherited_sandbox_failure(
        &servo,
        context.clone(),
        deadline,
        &engine_errors,
        multiprocess,
        (&failure, recovered),
        ParseFailure::ScriptThread,
        InheritedSource::Frame,
    )?;
    println!("S1 inherited-sandbox-crash-reload: PASS ({detail})");
    for (source, name) in [
        (InheritedSource::Link, "link"),
        (InheritedSource::Csp, "csp"),
    ] {
        let detail = inherited_sandbox_failure(
            &servo,
            context.clone(),
            deadline,
            &engine_errors,
            multiprocess,
            (&failure, recovered),
            ParseFailure::ScriptThread,
            source,
        )?;
        println!("S1 inherited-sandbox-{name}-crash-reload: PASS ({detail})");
    }
    // Back to a popup's initial about:blank after a same-site embedder load (recorded baseline).
    let detail = initial_blank_same_site_back(&servo, context.clone(), deadline)?;
    println!("S1 initial-blank-same-site-back: PASS ({detail})");

    // The later cases run in the failures part. Check that the recovered view survived this one.
    ensure!(
        failure_delegate.active.get() == Some(recovered),
        "The documents-lifecycle part revoked the recovered view"
    );
    servo.start_shutdown_for_document_scope_probe();
    drive_until(&servo, deadline, || {
        servo.shutdown_complete_for_document_scope_probe()
    })?;
    println!(
        "S1 document-scope documents-lifecycle: PASS ({DOCUMENT_LIFECYCLE_CASES} cases; experimental lifecycle and host gate)"
    );
    Ok(())
}

// The documents-failures part: script-thread failure after response headers and in documents that
// Servo constructs without a fetch, release, callback and delegate panics, and explicit shutdown.
// A fresh view at the fixture origin is the survivor that each case checks.
fn run_documents_failures(multiprocess: bool) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(if multiprocess { 80 } else { 30 });
    let (context, servo) = start(multiprocess)?;
    // Engine errors are observations only. A case asserts on them only where it says so.
    let engine_errors = Rc::new(BackendErrors::default());
    servo.set_delegate(engine_errors.clone());
    let failure_delegate = Rc::new(Delegate::default());
    let failure = WebViewBuilder::new(&servo, context.clone())
        .url(url::Url::parse(&format!("{ORIGIN}/independent-survivor"))?)
        .delegate(failure_delegate.clone())
        .build();
    failure.show();
    drive_until(&servo, deadline, || failure_delegate.loads.get() > 0)?;
    let recovered = identity(&servo, &failure, deadline)?;

    // Fail the script thread after response headers. First the body is shorter than Servo's
    // MIME-sniffing buffer, so the active document has no DOM. Then the parser of an active
    // document waits for a withheld classic script. The main response stays open in both.
    for variant in [PartialFailure::BeforeParse, PartialFailure::ParserBlocked] {
        let detail = partial_failure(&servo, context.clone(), deadline, &engine_errors, variant)?;
        println!("S1 {}: PASS ({detail})", variant.name());
    }
    // Fail the script thread of documents that Servo constructs without a navigation fetch,
    // and of documents whose parser waits for a script that `document.write` inserted.
    for variant in [
        Construction::AboutBlank,
        Construction::AboutBlankWrite,
        Construction::Srcdoc,
        Construction::DocumentWrite,
        Construction::OpenWrite,
    ] {
        let detail = construction_failure(
            &servo,
            context.clone(),
            deadline,
            &engine_errors,
            (&failure, recovered),
            variant,
        )?;
        println!("S1 {}: PASS ({detail})", variant.name());
    }
    let detail = javascript_url_failure(&servo, context.clone(), deadline, (&failure, recovered))?;
    println!("S1 javascript-url-crash-recovery: PASS ({detail})");
    let detail =
        javascript_url_history_failure(&servo, context.clone(), deadline, (&failure, recovered))?;
    println!("S1 javascript-url-history-crash-recovery: PASS ({detail})");
    // Fail a cross-site navigation's document while its parser waits for a withheld script.
    let detail = cross_site_parse_failure(
        &servo,
        context.clone(),
        deadline,
        &engine_errors,
        multiprocess,
        (&failure, recovered),
        ParseFailure::ScriptThread,
    )?;
    println!("S1 cross-site-parser-blocked-failure: PASS ({detail})");
    // Releasing one clone must preserve the scope. Releasing the last handle must
    // revoke host state and callbacks without waiting for another event-loop drain.
    let release_delegate = Rc::new(Delegate::default());
    let release_view = WebViewBuilder::new(&servo, context.clone())
        .url(url::Url::parse(&format!("{ORIGIN}/final-release"))?)
        .delegate(release_delegate.clone())
        .build();
    drive_until(&servo, deadline, || release_delegate.loads.get() > 0)?;
    let release_id = identity(&servo, &release_view, deadline)?;
    let release_ticket = release_delegate.ticket(release_id)?;
    let release_reply = scoped(&servo, &release_view, deadline, release_id, "'retained'")?;
    ensure!(release_reply.is_ok(), "Final-release control failed");
    let release_audit =
        CleanupAudit::queue(&release_view, Some(release_id), &release_delegate, false);
    let clone = release_view.clone();
    drop(clone);
    ensure!(
        !release_delegate.released.get() && release_audit.calls.get() == 0,
        "Non-final handle release revoked the view"
    );
    let (sender, reentrant_release) = mpsc::channel();
    let survivor = failure.clone();
    release_view.evaluate_javascript_in_document(release_id, "'pending'", move |result| {
        if !matches!(result, Err(JavaScriptEvaluationError::StaleDocument)) {
            return;
        }
        survivor.evaluate_javascript_in_document(recovered, "'survived-release'", move |result| {
            let _ = sender.send(result);
        });
    });
    drop(release_view);
    ensure!(
        release_delegate.released.get(),
        "Missing synchronous final-release notification"
    );
    release_audit.check()?;
    release_delegate.reject(release_ticket, release_reply)?;
    text(
        receive(&servo, deadline, reentrant_release)?,
        recovered,
        "survived-release",
    )?;
    ensure!(
        release_audit.calls.get() == 8,
        "Late reply repeated a final-release callback"
    );
    println!(
        "S1 final-handle-release: PASS (mixed callbacks, host revocation, reentrant survivor)"
    );

    // No document identity or activation has reached the host yet.
    let initial_delegate = Rc::new(Delegate::default());
    let initial = WebViewBuilder::new(&servo, context.clone())
        .delegate(initial_delegate.clone())
        .build();
    let initial_audit = CleanupAudit::queue(&initial, None, &initial_delegate, false);
    ensure!(
        initial_delegate.events.borrow().is_empty(),
        "Initial-release fixture already activated"
    );
    drop(initial);
    initial_audit.check()?;
    ensure!(
        initial_delegate.released.get(),
        "Initial release did not notify the host"
    );
    println!("S1 release-before-document-activation: PASS (8 callbacks released)");

    // A normal result callback also runs without an evaluator borrow. Its unwind
    // must leave the pending table usable and its captures released.
    let capture = Rc::new(());
    let released_result = Rc::downgrade(&capture);
    let (sender, panicking_result) = mpsc::channel();
    failure.evaluate_javascript_in_document(recovered, "'before-callback-panic'", move |result| {
        let _capture = capture;
        let _ = sender.send(result);
        panic!("{CALLBACK_PANIC}");
    });
    expect_callback_panic(|| {
        loop {
            assert!(
                Instant::now() < deadline,
                "Callback panic deadline exceeded"
            );
            servo.spin_event_loop();
            thread::park_timeout(Duration::from_millis(1));
        }
    })?;
    text(
        panicking_result.try_recv()?,
        recovered,
        "before-callback-panic",
    )?;
    ensure!(
        released_result.upgrade().is_none(),
        "Result panic retained captures"
    );
    ensure!(
        failure.pending_evaluations_for_document_scope_probe() == 0,
        "Result panic retained a pending callback"
    );
    text(
        scoped(
            &servo,
            &failure,
            deadline,
            recovered,
            "'after-callback-panic'",
        )?,
        recovered,
        "after-callback-panic",
    )?;
    println!(
        "S1 result-callback-panic: PASS (unwind propagated, captures released, evaluation resumed)"
    );

    let panic_delegate = Rc::new(Delegate::default());
    let panic_view = WebViewBuilder::new(&servo, context.clone())
        .url(url::Url::parse(&format!("{ORIGIN}/callback-panic-close"))?)
        .delegate(panic_delegate.clone())
        .build();
    drive_until(&servo, deadline, || panic_delegate.loads.get() > 0)?;
    let panic_id = identity(&servo, &panic_view, deadline)?;
    let panic_ticket = panic_delegate.ticket(panic_id)?;
    let panic_reply = scoped(
        &servo,
        &panic_view,
        deadline,
        panic_id,
        "'before-panic-close'",
    )?;
    ensure!(panic_reply.is_ok(), "Panic-close control failed");
    panic_view.close_for_document_scope_probe();
    let panic_close =
        CleanupAudit::queue_with_panics(&panic_view, Some(panic_id), &panic_delegate, false, true);
    expect_callback_panic(|| {
        while panic_close.calls.get() == 0 {
            assert!(
                Instant::now() < deadline,
                "Callback panic deadline exceeded"
            );
            servo.spin_event_loop();
            thread::park_timeout(Duration::from_millis(1));
        }
    })?;
    panic_close.check()?;
    panic_delegate.reject(panic_ticket, panic_reply)?;
    drive_until(&servo, deadline, || panic_delegate.closed.get())?;
    ensure!(
        panic_view.pending_evaluations_for_document_scope_probe() == 0,
        "Lifecycle panic retained callbacks"
    );
    ensure!(
        panic_close.calls.get() == 8,
        "Lifecycle panic duplicated callbacks"
    );
    println!(
        "S1 lifecycle-callback-panics: PASS (8 terminal callbacks, host revoked, unwind propagated)"
    );

    let release_panic_delegate = Rc::new(Delegate::default());
    let release_panic_view = WebViewBuilder::new(&servo, context.clone())
        .url(url::Url::parse(&format!(
            "{ORIGIN}/callback-panic-release"
        ))?)
        .delegate(release_panic_delegate.clone())
        .build();
    drive_until(&servo, deadline, || release_panic_delegate.loads.get() > 0)?;
    let release_panic_id = identity(&servo, &release_panic_view, deadline)?;
    let release_panic = CleanupAudit::queue_with_panics(
        &release_panic_view,
        Some(release_panic_id),
        &release_panic_delegate,
        false,
        true,
    );
    expect_callback_panic(|| drop(release_panic_view))?;
    release_panic.check()?;
    ensure!(
        release_panic_delegate.released.get(),
        "Panic release missed host notification"
    );
    text(
        scoped(
            &servo,
            &failure,
            deadline,
            recovered,
            "'survived-callback-panics'",
        )?,
        recovered,
        "survived-callback-panics",
    )?;
    ensure!(
        release_panic.calls.get() == 8,
        "Late reply repeated panicking callbacks"
    );
    println!(
        "S1 release-callback-panics: PASS (8 terminal callbacks, captures released, survivor usable)"
    );

    // Destruction during a pre-existing host unwind must still finish the batch
    // without replacing the original panic or causing a double-panic abort.
    let unwind_delegate = Rc::new(Delegate::default());
    let unwind_view = WebViewBuilder::new(&servo, context.clone())
        .delegate(unwind_delegate.clone())
        .build();
    let unwind_audit =
        CleanupAudit::queue_with_panics(&unwind_view, None, &unwind_delegate, false, true);
    let outer = catch_unwind(AssertUnwindSafe(|| {
        let _owned_view = unwind_view;
        panic!("S1 probe outer unwind");
    }))
    .expect_err("Outer unwind disappeared");
    ensure!(
        outer.downcast_ref::<&str>() == Some(&"S1 probe outer unwind"),
        "Cleanup replaced the outer unwind"
    );
    unwind_audit.check()?;
    ensure!(
        unwind_delegate.released.get(),
        "Unwind release missed host notification"
    );
    println!(
        "S1 release-during-host-unwind: PASS (8 terminal callbacks, original panic preserved)"
    );

    // The delegate panics after it revokes host state. Its unwind must not drop removed
    // callbacks without delivery, and it takes precedence over later callback panics.
    let lifecycle_panic_delegate = Rc::new(Delegate::default());
    let lifecycle_panic_view = WebViewBuilder::new(&servo, context.clone())
        .url(url::Url::parse(&format!("{ORIGIN}/delegate-panic-close"))?)
        .delegate(lifecycle_panic_delegate.clone())
        .build();
    drive_until(&servo, deadline, || {
        lifecycle_panic_delegate.loads.get() > 0
    })?;
    let lifecycle_panic_id = identity(&servo, &lifecycle_panic_view, deadline)?;
    let lifecycle_panic_ticket = lifecycle_panic_delegate.ticket(lifecycle_panic_id)?;
    let lifecycle_panic_reply = scoped(
        &servo,
        &lifecycle_panic_view,
        deadline,
        lifecycle_panic_id,
        "'before-delegate-panic'",
    )?;
    ensure!(
        lifecycle_panic_reply.is_ok(),
        "Delegate-panic control failed"
    );
    lifecycle_panic_delegate.panic_on_revoke.set(true);
    lifecycle_panic_view.close_for_document_scope_probe();
    let lifecycle_panic = CleanupAudit::queue_with_panics(
        &lifecycle_panic_view,
        Some(lifecycle_panic_id),
        &lifecycle_panic_delegate,
        false,
        true,
    );
    expect_panic(DELEGATE_PANIC, || {
        while lifecycle_panic.calls.get() == 0 {
            assert!(
                Instant::now() < deadline,
                "Delegate panic deadline exceeded"
            );
            servo.spin_event_loop();
            thread::park_timeout(Duration::from_millis(1));
        }
    })?;
    ensure!(
        !lifecycle_panic_delegate.panic_on_revoke.get(),
        "Lifecycle revocation did not reach the delegate"
    );
    lifecycle_panic.check()?;
    lifecycle_panic_delegate.reject(lifecycle_panic_ticket, lifecycle_panic_reply)?;
    drive_until(&servo, deadline, || lifecycle_panic_delegate.closed.get())?;
    ensure!(
        lifecycle_panic_view.pending_evaluations_for_document_scope_probe() == 0
            && lifecycle_panic.calls.get() == 8,
        "Delegate panic retained or duplicated callbacks"
    );
    println!(
        "S1 lifecycle-delegate-panic: PASS (8 terminal callbacks, delegate panic preferred, close delivered)"
    );

    let release_delegate_panic = Rc::new(Delegate::default());
    let release_delegate_view = WebViewBuilder::new(&servo, context.clone())
        .url(url::Url::parse(&format!(
            "{ORIGIN}/delegate-panic-release"
        ))?)
        .delegate(release_delegate_panic.clone())
        .build();
    drive_until(&servo, deadline, || release_delegate_panic.loads.get() > 0)?;
    let release_delegate_id = identity(&servo, &release_delegate_view, deadline)?;
    let release_delegate_audit = CleanupAudit::queue(
        &release_delegate_view,
        Some(release_delegate_id),
        &release_delegate_panic,
        false,
    );
    release_delegate_panic.panic_on_revoke.set(true);
    expect_panic(DELEGATE_PANIC, || drop(release_delegate_view))?;
    ensure!(
        release_delegate_panic.released.get() && !release_delegate_panic.panic_on_revoke.get(),
        "Panic release missed host notification"
    );
    release_delegate_audit.check()?;
    text(
        scoped(
            &servo,
            &failure,
            deadline,
            recovered,
            "'survived-delegate-panic'",
        )?,
        recovered,
        "survived-delegate-panic",
    )?;
    ensure!(
        release_delegate_audit.calls.get() == 8,
        "Late reply repeated delegate-panic callbacks"
    );
    println!(
        "S1 release-delegate-panic: PASS (8 terminal callbacks, captures released, survivor usable)"
    );

    // A delegate panic inside a destructor during a host unwind must not abort the
    // process, replace the outer panic, or skip terminal delivery.
    let unwind_delegate_panic = Rc::new(Delegate::default());
    let unwind_delegate_view = WebViewBuilder::new(&servo, context.clone())
        .delegate(unwind_delegate_panic.clone())
        .build();
    let unwind_delegate_audit = CleanupAudit::queue_with_panics(
        &unwind_delegate_view,
        None,
        &unwind_delegate_panic,
        false,
        true,
    );
    unwind_delegate_panic.panic_on_revoke.set(true);
    expect_panic("S1 probe outer unwind", || {
        let _owned_view = unwind_delegate_view;
        panic!("S1 probe outer unwind");
    })?;
    ensure!(
        unwind_delegate_panic.released.get() && !unwind_delegate_panic.panic_on_revoke.get(),
        "Unwind release missed host notification"
    );
    unwind_delegate_audit.check()?;
    println!(
        "S1 delegate-panic-during-host-unwind: PASS (8 terminal callbacks, original panic preserved)"
    );

    let shutdown_ticket = failure_delegate.ticket(recovered)?;
    let shutdown_reply = scoped(&servo, &failure, deadline, recovered, "'before-shutdown'")?;
    ensure!(shutdown_reply.is_ok(), "Shutdown control failed");
    let shutdown_audit = CleanupAudit::queue(&failure, Some(recovered), &failure_delegate, true);
    let initial_shutdown_delegate = Rc::new(Delegate::default());
    let initial_shutdown = WebViewBuilder::new(&servo, context)
        .delegate(initial_shutdown_delegate.clone())
        .build();
    let initial_shutdown_audit =
        CleanupAudit::queue(&initial_shutdown, None, &initial_shutdown_delegate, true);
    let (sender, reentrant_shutdown) = mpsc::channel();
    let stopped_view = failure.clone();
    failure.evaluate_javascript_in_document(recovered, "'pending'", move |_| {
        stopped_view.request_document_identity(move |result| {
            let _ = sender.send(result);
        });
    });
    // Pending closures are now the only owners of this view. Explicit shutdown must
    // break their ownership cycle before Servo's destructor can ever become reachable.
    drop(initial_shutdown);
    ensure!(
        !initial_shutdown_delegate.released.get(),
        "Cycle fixture lost its retained view"
    );
    let shutdown_panics =
        CleanupAudit::queue_with_panics(&failure, Some(recovered), &failure_delegate, false, true);
    // Both delegates panic. The first delegate panic must not skip the other view.
    failure_delegate.panic_on_revoke.set(true);
    initial_shutdown_delegate.panic_on_revoke.set(true);
    expect_panic(DELEGATE_PANIC, || {
        servo.start_shutdown_for_document_scope_probe()
    })?;
    ensure!(
        !failure_delegate.panic_on_revoke.get() && !initial_shutdown_delegate.panic_on_revoke.get(),
        "A delegate panic skipped revocation of another view"
    );
    shutdown_panics.check()?;
    shutdown_audit.check()?;
    initial_shutdown_audit.check()?;
    ensure!(
        matches!(
            reentrant_shutdown.try_recv()?,
            Err(JavaScriptEvaluationError::StaleDocument)
        ),
        "Shutdown callback admitted new engine work"
    );
    failure_delegate.reject(shutdown_ticket, shutdown_reply)?;
    ensure!(
        failure.pending_evaluations_for_document_scope_probe() == 0
            && initial_shutdown_delegate.released.get(),
        "Shutdown retained pending callbacks"
    );
    // Admission after shutdown must reject scoped and legacy requests too.
    stale(scoped(
        &servo,
        &failure,
        deadline,
        recovered,
        "'after-shutdown'",
    )?)?;
    let (sender, unscoped_shutdown) = mpsc::channel();
    failure.evaluate_javascript("'after-shutdown'", move |result| {
        let _ = sender.send(result);
    });
    ensure!(
        matches!(
            unscoped_shutdown.try_recv()?,
            Err(JavaScriptEvaluationError::StaleDocument)
        ),
        "Legacy evaluator admitted work after shutdown"
    );
    let (sender, cancelled_shutdown) = mpsc::channel();
    ensure!(
        failure
            .evaluate_cancellable_javascript_in_document(
                recovered,
                "'after-shutdown'",
                move |result| {
                    let _ = sender.send(result);
                },
            )
            .is_none(),
        "Shutdown returned a cancellable admission id"
    );
    stale(cancelled_shutdown.try_recv()?)?;
    servo.start_shutdown_for_document_scope_probe();
    drive_until(&servo, deadline, || {
        servo.shutdown_complete_for_document_scope_probe()
    })?;
    ensure!(
        shutdown_audit.calls.get() == 8 && initial_shutdown_audit.calls.get() == 8,
        "Shutdown or late engine replies repeated callback delivery"
    );
    ensure!(
        failure_delegate.active.get().is_none() && initial_shutdown_delegate.active.get().is_none(),
        "Queued lifecycle messages reactivated a stopped engine"
    );
    println!(
        "S1 engine-shutdown-cleanup: PASS (16 callbacks, retained views, admission closed, shutdown complete)"
    );
    ensure!(
        shutdown_panics.calls.get() == 8,
        "Shutdown repeated panicking callbacks"
    );
    println!(
        "S1 shutdown-callback-panics: PASS (all terminal callbacks delivered, admission closed, shutdown complete)"
    );
    println!(
        "S1 shutdown-delegate-panics: PASS (both views revoked, delegate panic preferred, shutdown complete)"
    );
    println!(
        "S1 document-scope documents-failures: PASS ({DOCUMENT_FAILURE_CASES} cases; experimental lifecycle and host gate)"
    );
    Ok(())
}

// The frames-core part: failures during frame parsing, navigation, and sends, and a failure of the
// frame's error page.
#[allow(clippy::too_many_arguments)]
fn frame_core_cases(
    servo: &Servo,
    context: Rc<dyn RenderingContext>,
    deadline: Instant,
    engine_errors: &BackendErrors,
    multiprocess: bool,
    (failure, recovered): (&WebView, DocumentIdentity),
) -> Result<()> {
    for (frame, name) in [
        (
            FrameParse::CrossSite,
            "cross-site-subframe-parser-blocked-failure",
        ),
        (
            FrameParse::SandboxedSrcdoc,
            "sandboxed-srcdoc-parser-blocked-failure",
        ),
    ] {
        if case_selected(name) {
            let detail = frame_parse_failure(
                servo,
                context.clone(),
                deadline,
                engine_errors,
                multiprocess,
                (failure, recovered),
                frame,
                ParseFailure::ScriptThread,
            )?;
            println!("S1 {name}: PASS ({detail})");
        }
    }
    // Fail the event loop of a child frame's pending navigation before its response headers.
    for (site, name) in [
        (
            FrameSite::SameSite,
            "same-site-frame-pending-navigation-failure",
        ),
        (
            FrameSite::CrossSite,
            "cross-site-frame-pending-navigation-failure",
        ),
        (
            FrameSite::CrossSiteAlone,
            "cross-site-lone-frame-pending-navigation-failure",
        ),
    ] {
        if case_selected(name) {
            let detail = frame_pending_failure(
                servo,
                context.clone(),
                deadline,
                engine_errors,
                multiprocess,
                (failure, recovered),
                site,
                ParseFailure::ScriptThread,
            )?;
            println!("S1 {name}: PASS ({detail})");
        }
    }
    // Fail a frame's first navigation, a loaded child with a healthy pending navigation, and a
    // loaded child with an earlier frame document in history.
    for (path, name) in [
        (FramePath::Initial, "frame-initial-navigation-failure"),
        (
            FramePath::HealthyPending,
            "frame-healthy-pending-navigation-failure",
        ),
        (FramePath::History, "frame-history-failure"),
    ] {
        if case_selected(name) {
            let detail = frame_path_failure(
                servo,
                context.clone(),
                deadline,
                engine_errors,
                multiprocess,
                (failure, recovered),
                path,
                ParseFailure::ScriptThread,
            )?;
            println!("S1 {name}: PASS ({detail})");
        }
    }
    // A failed send to a loaded child's pipeline enters the constellation's send-error path.
    if case_selected("frame-send-failure") {
        let detail = frame_path_failure(
            servo,
            context.clone(),
            deadline,
            engine_errors,
            multiprocess,
            (failure, recovered),
            FramePath::Loaded,
            ParseFailure::Send,
        )?;
        println!("S1 frame-send-failure: PASS ({detail})");
    }
    // The same frame's script thread really dies, and a send reaches it before the report.
    if case_selected("frame-send-dead-thread") {
        let detail = frame_path_failure(
            servo,
            context.clone(),
            deadline,
            engine_errors,
            multiprocess,
            (failure, recovered),
            FramePath::Loaded,
            ParseFailure::DeadThreadSend,
        )?;
        println!("S1 frame-send-dead-thread: PASS ({detail})");
    }
    // The frame's error page is its current document, and its event loop fails. Recovery stops.
    if case_selected("frame-error-page-failure") {
        let detail = frame_path_failure(
            servo,
            context.clone(),
            deadline,
            engine_errors,
            multiprocess,
            (failure, recovered),
            FramePath::ErrorPage,
            ParseFailure::ScriptThread,
        )?;
        println!("S1 frame-error-page-failure: PASS ({detail})");
    }
    // The frame's error page fails before its load event, while the parent's load waits.
    if case_selected("frame-error-page-load-blocker") {
        EARLY_ERROR_PAGE_FAILURE.store(true, std::sync::atomic::Ordering::SeqCst);
        let result = frame_path_failure(
            servo,
            context.clone(),
            deadline,
            engine_errors,
            multiprocess,
            (failure, recovered),
            FramePath::Initial,
            ParseFailure::ScriptThread,
        );
        EARLY_ERROR_PAGE_FAILURE.store(false, std::sync::atomic::Ordering::SeqCst);
        println!("S1 frame-error-page-load-blocker: PASS ({})", result?);
    }
    Ok(())
}

// The frames-javascript-url part: `javascript:` URL results of frames, of popups, and of top-level
// documents with frames of their own, as the current document, an inactive entry, or an evicted or
// discarded entry.
#[allow(clippy::too_many_arguments)]
fn frame_javascript_url_cases(
    servo: &Servo,
    context: Rc<dyn RenderingContext>,
    deadline: Instant,
    engine_errors: &BackendErrors,
    multiprocess: bool,
    (failure, recovered): (&WebView, DocumentIdentity),
) -> Result<()> {
    // A loaded child's `javascript:` URL result is the frame's current document when its event
    // loop fails.
    if case_selected("frame-javascript-url-failure") {
        let detail = frame_path_failure(
            servo,
            context.clone(),
            deadline,
            engine_errors,
            multiprocess,
            (failure, recovered),
            FramePath::JavaScriptUrl,
            ParseFailure::ScriptThread,
        )?;
        println!("S1 frame-javascript-url-failure: PASS ({detail})");
    }
    // A `javascript:` URL result that is an inactive history entry of the frame when its event
    // loop fails. Recovery removes an entry that a diff enters, and cleans the reload data of
    // the first entry, which no diff enters.
    for (path, name) in [
        (
            FramePath::JavaScriptUrlEntry,
            "frame-javascript-url-entry-failure",
        ),
        (
            FramePath::JavaScriptUrlFirst,
            "frame-javascript-url-first-failure",
        ),
    ] {
        if case_selected(name) {
            let detail = frame_path_failure(
                servo,
                context.clone(),
                deadline,
                engine_errors,
                multiprocess,
                (failure, recovered),
                path,
                ParseFailure::ScriptThread,
            )?;
            println!("S1 {name}: PASS ({detail})");
        }
    }
    // A `javascript:` URL result that history eviction closes, outside crash recovery, in the
    // part's own fresh view. Back rebuilds the entry from its stored load data.
    if case_selected("javascript-url-evicted-entry") {
        let detail =
            javascript_url_evicted_entry(servo, context.clone(), deadline, (failure, recovered))?;
        println!("S1 javascript-url-evicted-entry: PASS ({detail})");
    }
    // A `javascript:` URL result at a popup's script-created `about:blank`, in the part's own
    // fresh views. The popup's failure takes its opener too.
    if case_selected("javascript-url-blank-failure") {
        let detail = javascript_url_blank_failure(
            servo,
            context.clone(),
            deadline,
            ParseFailure::ScriptThread,
            (failure, recovered),
        )?;
        println!("S1 javascript-url-blank-failure: PASS ({detail})");
    }
    // A top-level `javascript:` URL result with a frame of its own, in the part's own fresh
    // view: the current document, or an inactive history entry, when the view fails.
    for (variant, name) in [
        (NestedResult::Current, "javascript-url-nested-frame-failure"),
        (
            NestedResult::Inactive,
            "javascript-url-nested-frame-history-failure",
        ),
    ] {
        if case_selected(name) {
            let detail = javascript_url_nested_frame_failure(
                servo,
                context.clone(),
                deadline,
                engine_errors,
                multiprocess,
                ParseFailure::ScriptThread,
                (variant, NestedFrame::Loads),
                (failure, recovered),
            )?;
            println!("S1 {name}: PASS ({detail})");
        }
    }
    // The same result whose frame navigates itself to a second page after it loads, in the
    // part's own fresh views.
    for (variant, name) in [
        (
            NestedResult::Current,
            "javascript-url-nested-frame-navigated-failure",
        ),
        (
            NestedResult::Inactive,
            "javascript-url-nested-frame-navigated-history-failure",
        ),
    ] {
        if case_selected(name) {
            let detail = javascript_url_nested_frame_failure(
                servo,
                context.clone(),
                deadline,
                engine_errors,
                multiprocess,
                ParseFailure::ScriptThread,
                (variant, NestedFrame::Navigates),
                (failure, recovered),
            )?;
            println!("S1 {name}: PASS ({detail})");
        }
    }
    // A `javascript:` URL result at a frame's initial `about:blank`, in the part's own fresh
    // view. The frame shares its parent's event loop, so the failure takes the whole view.
    if case_selected("javascript-url-frame-blank-failure") {
        let detail = javascript_url_frame_blank_failure(
            servo,
            context.clone(),
            deadline,
            engine_errors,
            multiprocess,
            (failure, recovered),
        )?;
        println!("S1 javascript-url-frame-blank-failure: PASS ({detail})");
    }
    // A `javascript:` URL result that is an inactive entry of a same-site frame's history, in the
    // part's own fresh view. The frame's entries go with the whole view.
    if case_selected("javascript-url-frame-history-failure") {
        let detail = javascript_url_frame_history_failure(
            servo,
            context.clone(),
            deadline,
            engine_errors,
            multiprocess,
            (failure, recovered),
        )?;
        println!("S1 javascript-url-frame-history-failure: PASS ({detail})");
    }
    // A `javascript:` URL result at a same-site frame's navigated `about:blank` that is an
    // inactive entry of the frame's history, in the part's own fresh view.
    if case_selected("javascript-url-frame-about-history-failure") {
        let detail = javascript_url_frame_about_history_failure(
            servo,
            context.clone(),
            deadline,
            engine_errors,
            multiprocess,
            (failure, recovered),
        )?;
        println!("S1 javascript-url-frame-about-history-failure: PASS ({detail})");
    }
    // A top-level `javascript:` URL result that the engine discards, and a later failure of the
    // view, in the part's own fresh view. Recovery keeps the discarded entry, which holds no
    // result, and back fetches the entry's own URL.
    if case_selected("javascript-url-discarded-failure") {
        let detail = javascript_url_discarded_failure(
            servo,
            context.clone(),
            deadline,
            (failure, recovered),
        )?;
        println!("S1 javascript-url-discarded-failure: PASS ({detail})");
    }
    Ok(())
}

// The frame-paths-core part: frame groups, nested frames, and frame history.
fn frame_path_core_cases(
    servo: &Servo,
    context: Rc<dyn RenderingContext>,
    deadline: Instant,
    engine_errors: &BackendErrors,
    multiprocess: bool,
    (failure, recovered): (&WebView, DocumentIdentity),
) -> Result<()> {
    // One failure ends several frames of a view, or a frame and the frame inside it.
    for (group, name) in [
        (FrameGroup::Siblings, "frame-siblings-failure"),
        (FrameGroup::Nested, "frame-nested-failure"),
        (FrameGroup::NestedCross, "frame-nested-cross-failure"),
    ] {
        if case_selected(name) {
            let detail = frame_group_failure(
                servo,
                context.clone(),
                deadline,
                engine_errors,
                multiprocess,
                (failure, recovered),
                group,
                ParseFailure::ScriptThread,
            )?;
            println!("S1 {name}: PASS ({detail})");
        }
    }
    // A frame inside a healthy frame fails.
    if case_selected("frame-in-healthy-frame-failure") {
        let detail = frame_in_healthy_frame_failure(
            servo,
            context.clone(),
            deadline,
            engine_errors,
            multiprocess,
            (failure, recovered),
            NestedFrameDepth::TwoSteps,
            ParseFailure::ScriptThread,
        )?;
        println!("S1 frame-in-healthy-frame-failure: PASS ({detail})");
    }
    // A child frame fails while its parent is no longer the view's active document, while the
    // child's own navigation is pending, or while a history traversal inside the frame is pending.
    if case_selected("frame-inactive-parent-failure") {
        let detail = frame_inactive_parent_failure(
            servo,
            context.clone(),
            deadline,
            engine_errors,
            multiprocess,
            (failure, recovered),
            ParentEntry::Past,
            ParseFailure::ScriptThread,
        )?;
        println!("S1 frame-inactive-parent-failure: PASS ({detail})");
    }
    // The frame's error page fails while its parent is inactive, and back must rebuild it.
    if case_selected("frame-inactive-parent-error-page-failure") {
        let detail = frame_inactive_parent_error_page_failure(
            servo,
            context.clone(),
            deadline,
            engine_errors,
            (failure, recovered),
        )?;
        println!("S1 frame-inactive-parent-error-page-failure: PASS ({detail})");
    }
    // The failed frame's parent is a future history entry, which forward restores.
    if case_selected("frame-future-parent-failure") {
        let detail = frame_inactive_parent_failure(
            servo,
            context.clone(),
            deadline,
            engine_errors,
            multiprocess,
            (failure, recovered),
            ParentEntry::Future,
            ParseFailure::ScriptThread,
        )?;
        println!("S1 frame-future-parent-failure: PASS ({detail})");
    }
    for (path, name) in [
        (FramePath::ChildNavigation, "frame-child-navigation-failure"),
        (
            FramePath::ChildSameSite,
            "frame-child-same-site-navigation-failure",
        ),
    ] {
        if case_selected(name) {
            let detail = frame_path_failure(
                servo,
                context.clone(),
                deadline,
                engine_errors,
                multiprocess,
                (failure, recovered),
                path,
                ParseFailure::ScriptThread,
            )?;
            println!("S1 {name}: PASS ({detail})");
        }
    }
    if case_selected("frame-traversal-failure") {
        let detail = frame_traversal_failure(
            servo,
            context.clone(),
            deadline,
            engine_errors,
            multiprocess,
            (failure, recovered),
            ParseFailure::ScriptThread,
        )?;
        println!("S1 frame-traversal-failure: PASS ({detail})");
    }
    if case_selected("frame-view-crash-history") {
        let detail = frame_view_crash_history(
            servo,
            context.clone(),
            deadline,
            engine_errors,
            multiprocess,
            (failure, recovered),
            ParseFailure::ScriptThread,
        )?;
        println!("S1 frame-view-crash-history: PASS ({detail})");
    }
    if case_selected("frame-three-step-path-failure") {
        let detail = frame_in_healthy_frame_failure(
            servo,
            context.clone(),
            deadline,
            engine_errors,
            multiprocess,
            (failure, recovered),
            NestedFrameDepth::ThreeSteps,
            ParseFailure::ScriptThread,
        )?;
        println!("S1 frame-three-step-path-failure: PASS ({detail})");
    }
    Ok(())
}

// The frame-paths-results part: pending navigations of the failed frame's siblings and of the
// parent's event loop, and `javascript:` URL, sandboxed, and `about:blank` results in frame history.
fn frame_path_result_cases(
    servo: &Servo,
    context: Rc<dyn RenderingContext>,
    deadline: Instant,
    engine_errors: &BackendErrors,
    multiprocess: bool,
    (failure, recovered): (&WebView, DocumentIdentity),
) -> Result<()> {
    // The failed child's pending navigation is healthy in the top-level document's event loop.
    if case_selected("frame-parent-loop-pending-failure") {
        let detail = frame_path_failure(
            servo,
            context.clone(),
            deadline,
            engine_errors,
            multiprocess,
            (failure, recovered),
            FramePath::ParentLoopPending,
            ParseFailure::ScriptThread,
        )?;
        println!("S1 frame-parent-loop-pending-failure: PASS ({detail})");
    }
    // A sibling frame, not the failed frame, has the pending navigation in the parent's event loop.
    if case_selected("frame-sibling-pending-failure") {
        let detail = frame_path_failure(
            servo,
            context.clone(),
            deadline,
            engine_errors,
            multiprocess,
            (failure, recovered),
            FramePath::SiblingPending,
            ParseFailure::ScriptThread,
        )?;
        println!("S1 frame-sibling-pending-failure: PASS ({detail})");
    }
    // A sibling frame's pending navigation runs in the failed frame's event loop.
    if case_selected("frame-sibling-failed-loop-failure") {
        let detail = frame_sibling_failed_loop_failure(
            servo,
            context.clone(),
            deadline,
            engine_errors,
            multiprocess,
            (failure, recovered),
            ParseFailure::ScriptThread,
        )?;
        println!("S1 frame-sibling-failed-loop-failure: PASS ({detail})");
    }
    // A sibling frame's pending navigation runs in a third event loop.
    if case_selected("frame-sibling-third-loop-failure") {
        let detail = frame_path_failure(
            servo,
            context.clone(),
            deadline,
            engine_errors,
            multiprocess,
            (failure, recovered),
            FramePath::SiblingThirdLoop,
            ParseFailure::ScriptThread,
        )?;
        println!("S1 frame-sibling-third-loop-failure: PASS ({detail})");
    }
    // A `javascript:` URL result that holds a frame of its own, which navigated, is an inactive
    // history entry of a cross-site frame when its event loop fails. The frame's diff lies
    // between the result's entries.
    if case_selected("frame-javascript-url-nested-failure") {
        let detail = frame_path_failure(
            servo,
            context.clone(),
            deadline,
            engine_errors,
            multiprocess,
            (failure, recovered),
            FramePath::JavaScriptUrlNested,
            ParseFailure::ScriptThread,
        )?;
        println!("S1 frame-javascript-url-nested-failure: PASS ({detail})");
    }
    // The same result, but its frame navigates to the primary origin, which is cross-site from
    // the child, so the frame's current pipeline runs in another event loop than the failed one.
    if case_selected("frame-javascript-url-nested-cross-failure") {
        let detail = frame_path_failure(
            servo,
            context.clone(),
            deadline,
            engine_errors,
            multiprocess,
            (failure, recovered),
            FramePath::JavaScriptUrlNestedCross,
            ParseFailure::ScriptThread,
        )?;
        println!("S1 frame-javascript-url-nested-cross-failure: PASS ({detail})");
    }
    // A frame with a sandbox attribute fails with an earlier document in history. The earlier
    // document runs in an event loop of its own, so back reactivates it with no rebuild.
    if case_selected("frame-sandboxed-history-failure") {
        let detail = frame_path_failure(
            servo,
            context.clone(),
            deadline,
            engine_errors,
            multiprocess,
            (failure, recovered),
            FramePath::SandboxedHistory,
            ParseFailure::ScriptThread,
        )?;
        println!("S1 frame-sandboxed-history-failure: PASS ({detail})");
    }
    // The same sandboxed frame outside crash recovery: the engine discards its first page, and back
    // rebuilds that page from history with the flags stored with its load.
    if case_selected("frame-sandboxed-discarded-entry") {
        let detail = frame_sandboxed_discarded_entry(
            servo,
            context.clone(),
            deadline,
            engine_errors,
            (failure, recovered),
        )?;
        println!("S1 frame-sandboxed-discarded-entry: PASS ({detail})");
    }
    // A frame's `javascript:` URL result outside crash recovery: the engine discards it, and back
    // rebuilds its entry from load data without the result.
    if case_selected("frame-javascript-url-discarded-entry") {
        let detail = frame_javascript_url_discarded_entry(
            servo,
            context.clone(),
            deadline,
            engine_errors,
            (failure, recovered),
        )?;
        println!("S1 frame-javascript-url-discarded-entry: PASS ({detail})");
    }
    // The same result, but its frame navigates to a third site (`INNER_ORIGIN`), so the frame's
    // current pipeline runs in an event loop that is neither the failed one nor the child's.
    if case_selected("frame-javascript-url-nested-third-failure") {
        let detail = frame_path_failure(
            servo,
            context.clone(),
            deadline,
            engine_errors,
            multiprocess,
            (failure, recovered),
            FramePath::JavaScriptUrlNestedThird,
            ParseFailure::ScriptThread,
        )?;
        println!("S1 frame-javascript-url-nested-third-failure: PASS ({detail})");
    }
    // The same kind of result with no `unload` listener, outside crash recovery: a session history
    // limit of one evicts its entry, and back rebuilds the entry from load data without the result.
    if case_selected("frame-javascript-url-evicted-entry") {
        let detail = frame_javascript_url_evicted_entry(
            servo,
            context.clone(),
            deadline,
            engine_errors,
            (failure, recovered),
        )?;
        println!("S1 frame-javascript-url-evicted-entry: PASS ({detail})");
    }
    // The discarded result layout in a failure path: the engine discards the result, and then
    // the frame's event loop fails. Recovery keeps the discarded entry, and back rebuilds it from
    // load data without the result.
    if case_selected("frame-javascript-url-discarded-failure") {
        let detail = frame_javascript_url_discarded_failure(
            servo,
            context.clone(),
            deadline,
            engine_errors,
            multiprocess,
            (failure, recovered),
        )?;
        println!("S1 frame-javascript-url-discarded-failure: PASS ({detail})");
    }
    // The History layout with a parent that is a `javascript:` URL result: a cross-site frame
    // with an earlier document in history fails, and recovery must leave the parent's result
    // alone and rebuild only the frame's first page.
    if case_selected("frame-javascript-url-parent-history-failure") {
        let detail = frame_path_failure(
            servo,
            context.clone(),
            deadline,
            engine_errors,
            multiprocess,
            (failure, recovered),
            FramePath::JavaScriptUrlParent,
            ParseFailure::ScriptThread,
        )?;
        println!("S1 frame-javascript-url-parent-history-failure: PASS ({detail})");
    }
    // The History layout with a parent that is a popup's initial `about:blank`, which the host
    // builds: a cross-site frame with an earlier document in history fails, and recovery must
    // leave the parent and its opener alone and rebuild only the frame's first page.
    if case_selected("frame-blank-parent-history-failure") {
        let detail = frame_path_failure(
            servo,
            context.clone(),
            deadline,
            engine_errors,
            multiprocess,
            (failure, recovered),
            FramePath::BlankParent,
            ParseFailure::ScriptThread,
        )?;
        println!("S1 frame-blank-parent-history-failure: PASS ({detail})");
    }
    // The History layout with a parent that is a frame at `about:blank`, which the host builds:
    // first at the frame's initial `about:blank`, then at an `about:blank` that the host navigated
    // a sandboxed frame to.
    for (sandboxed, name) in [
        (false, "frame-blank-frame-parent-history-failure"),
        (true, "frame-sandboxed-blank-frame-parent-history-failure"),
    ] {
        if case_selected(name) {
            let detail = frame_in_blank_frame_history_failure(
                servo,
                context.clone(),
                deadline,
                multiprocess,
                (failure, recovered),
                sandboxed,
            )?;
            println!("S1 {name}: PASS ({detail})");
        }
    }
    Ok(())
}

// The processes-core part: content-process exit and kill of top-level documents and of the first
// frame cases. It runs only in multiprocess mode.
fn process_core_cases(
    servo: &Servo,
    context: Rc<dyn RenderingContext>,
    deadline: Instant,
    engine_errors: &BackendErrors,
    (failure, failure_delegate, recovered): (&WebView, &Delegate, DocumentIdentity),
) -> Result<()> {
    let multiprocess = true;
    for (kill, name, path, how) in [
        (
            false,
            "content-process-failure",
            "process-failure",
            "child exit",
        ),
        (true, "content-process-kill", "process-kill", "host SIGKILL"),
    ] {
        let process_delegate = Rc::new(Delegate::default());
        let process_view = WebViewBuilder::new(servo, context.clone())
            .url(url::Url::parse(&format!("{ORIGIN}/{path}"))?)
            .delegate(process_delegate.clone())
            .build();
        drive_until(servo, deadline, || process_delegate.loads.get() > 0)?;
        let process_document = identity(servo, &process_view, deadline)?;
        let process_ticket = process_delegate.ticket(process_document)?;
        let process_reply = scoped(
            servo,
            &process_view,
            deadline,
            process_document,
            "'before-process-exit'",
        )?;
        ensure!(process_reply.is_ok(), "Process failure control failed");
        let (shared, shared_delegate, shared_document) = open_popup(
            servo,
            &process_view,
            &process_delegate,
            context.clone(),
            deadline,
            process_document,
        )?;
        let process_id = process_view.content_process_id_for_document_scope_probe();
        ensure!(
            process_id != std::process::id()
                && shared.content_process_id_for_document_scope_probe() == process_id,
            "Popup did not share the opener's content process"
        );
        let shared_ticket = shared_delegate.ticket(shared_document)?;
        let shared_reply = scoped(servo, &shared, deadline, shared_document, "'shared'")?;
        ensure!(shared_reply.is_ok(), "Shared process control failed");

        // Retain the final host handle of a third view through ordinary close.
        // In kill mode, close it while the child is blocked, then kill that child
        // before it can acknowledge pipeline exit. This orders the teardown race.
        let (closing, closing_delegate, closing_document) = open_popup(
            servo,
            &process_view,
            &process_delegate,
            context.clone(),
            deadline,
            process_document,
        )?;
        ensure!(
            closing.content_process_id_for_document_scope_probe() == process_id,
            "Closing sibling did not share the content process"
        );
        let closing_ticket = closing_delegate.ticket(closing_document)?;
        let mut closing_reply = Some(scoped(
            servo,
            &closing,
            deadline,
            closing_document,
            "'before-close'",
        )?);
        if !kill {
            let closing_audit =
                process_view.with_paused_content_process_for_document_scope_probe(|| {
                    let audit = CleanupAudit::queue(
                        &closing,
                        Some(closing_document),
                        &closing_delegate,
                        true,
                    );
                    closing.close_for_document_scope_probe();
                    audit
                });
            drive_until(servo, deadline, || closing_delegate.closed.get())?;
            closing_audit.check()?;
            closing_delegate.reject(closing_ticket, closing_reply.take().unwrap())?;
            text(
                scoped(servo, &shared, deadline, shared_document, "'still-live'")?,
                shared_document,
                "still-live",
            )?;
            text(
                scoped(
                    servo,
                    &process_view,
                    deadline,
                    process_document,
                    "'opener-still-live'",
                )?,
                process_document,
                "opener-still-live",
            )?;
            ensure!(
                process_delegate.active.get() == Some(process_document)
                    && shared_delegate.active.get() == Some(shared_document)
                    && !closing_delegate.crashed.get()
                    && !process_delegate.crashed.get()
                    && !shared_delegate.crashed.get(),
                "Ordinary shared-process close entered crash recovery"
            );
            println!(
                "S1 shared-process-close: PASS (8 callbacks released, two siblings retain scope and remain usable)"
            );
        }
        let queue = || {
            let process_audit = CleanupAudit::queue(
                &process_view,
                Some(process_document),
                &process_delegate,
                true,
            );
            let shared_audit =
                CleanupAudit::queue(&shared, Some(shared_document), &shared_delegate, true);
            let closing_audit = kill.then(|| {
                let audit =
                    CleanupAudit::queue(&closing, Some(closing_document), &closing_delegate, true);
                assert_eq!(closing.pending_evaluations_for_document_scope_probe(), 8);
                closing.close_for_document_scope_probe();
                audit
            });
            (process_audit, shared_audit, closing_audit)
        };
        // Kill mode leaves the child no exit path of its own. The host sends SIGKILL.
        let (process_audit, shared_audit, closing_audit) = if kill {
            process_view.with_killed_content_process_for_document_scope_probe(queue)
        } else {
            process_view.with_terminating_content_process_for_document_scope_probe(queue)
        };
        ensure!(
            process_view.pending_evaluations_for_document_scope_probe() == 8
                && shared.pending_evaluations_for_document_scope_probe() == 8,
            "Process failure fixture did not retain eight callbacks per view"
        );
        // Do not send work to the dead process. Only its lifeline can trigger recovery.
        drive_until(
            servo,
            deadline.min(Instant::now() + Duration::from_secs(5)),
            || process_delegate.crashed.get() && shared_delegate.crashed.get(),
        )
        .map_err(|error| {
            anyhow::anyhow!(
                "Content lifeline recovery failed: {error}; active={:?}, pending={}, calls={}",
                process_delegate.active.get(),
                process_view.pending_evaluations_for_document_scope_probe(),
                process_audit.calls.get()
            )
        })?;
        ensure!(
            process_delegate.crash_reasons.borrow().as_slice() == ["Content process disconnected"],
            "Process failure did not use lifeline recovery: {:?}",
            process_delegate.crash_reasons.borrow()
        );
        process_audit.check()?;
        shared_audit.check()?;
        ensure!(
            shared_delegate.crash_reasons.borrow().as_slice() == ["Content process disconnected"]
                && shared.pending_evaluations_for_document_scope_probe() == 0,
            "Shared view missed lifeline cleanup: {:?}",
            shared_delegate.crash_reasons.borrow()
        );
        shared_delegate.reject(shared_ticket, shared_reply)?;
        ensure!(
            process_view.pending_evaluations_for_document_scope_probe() == 0,
            "Process failure retained callbacks"
        );
        process_delegate.reject(process_ticket, process_reply)?;
        drive_until(servo, deadline, || {
            process_delegate
                .active
                .get()
                .is_some_and(|id| id != process_document)
        })?;
        let crash_document = identity(servo, &process_view, deadline)?;
        crash_page(
            servo,
            &process_view,
            deadline,
            crash_document,
            "Content process disconnected",
        )?;
        load(servo, &process_view, deadline, &format!("/after-{path}"))?;
        let process_recovered = identity(servo, &process_view, deadline)?;
        ensure!(
            process_recovered != process_document,
            "Process recovery revived old scope"
        );
        stale(scoped(
            servo,
            &process_view,
            deadline,
            process_document,
            "'obsolete'",
        )?)?;
        text(
            scoped(
                servo,
                &process_view,
                deadline,
                process_recovered,
                "'recovered'",
            )?,
            process_recovered,
            "recovered",
        )?;
        drive_until(servo, deadline, || {
            shared_delegate
                .active
                .get()
                .is_some_and(|id| id != shared_document)
        })?;
        let shared_crash_document = identity(servo, &shared, deadline)?;
        // Servo loads about:blank synchronously and skips the crash fetch, so this
        // crash document is blank. The product's native error state must cover it.
        text(
            scoped(
                servo,
                &shared,
                deadline,
                shared_crash_document,
                "location.href + ' ' + document.documentElement.textContent.includes('Content process disconnected')",
            )?,
            shared_crash_document,
            "about:blank false",
        )?;
        load(servo, &shared, deadline, &format!("/shared-after-{path}"))?;
        let shared_recovered = identity(servo, &shared, deadline)?;
        ensure!(
            shared_recovered != shared_document,
            "Shared recovery revived old scope"
        );
        stale(scoped(
            servo,
            &shared,
            deadline,
            shared_document,
            "'obsolete'",
        )?)?;
        text(
            scoped(
                servo,
                &shared,
                deadline,
                shared_recovered,
                "'shared-recovered'",
            )?,
            shared_recovered,
            "shared-recovered",
        )?;
        ensure!(
            failure_delegate.active.get() == Some(recovered),
            "Process failure revoked an independent view"
        );
        text(
            scoped(servo, failure, deadline, recovered, "'survivor'")?,
            recovered,
            "survivor",
        )?;
        ensure!(
            process_audit.calls.get() == 8 && shared_audit.calls.get() == 8,
            "Process recovery repeated callbacks"
        );
        println!(
            "S1 {name}: PASS ({how}, lifeline revocation, 8 callbacks released, recovery and independent survivor)"
        );
        let shared_name = if kill {
            "shared-process-kill"
        } else {
            "shared-process-failure"
        };
        println!(
            "S1 {shared_name}: PASS (engine-reported shared PID, 16 callbacks released, both views recovered, independent survivor)"
        );
        if let Some(audit) = closing_audit {
            audit.check()?;
            closing_delegate.reject(closing_ticket, closing_reply.take().unwrap())?;
            ensure!(
                closing_delegate.closed.get()
                    && !closing_delegate.crashed.get()
                    && closing_delegate.active.get().is_none()
                    && closing.pending_evaluations_for_document_scope_probe() == 0,
                "Closed sibling entered crash recovery after lifeline failure: {:?}",
                closing_delegate.crash_reasons.borrow()
            );
            println!(
                "S1 shared-process-close-kill-race: PASS (close precedes kill, 8 callbacks released, closed view stays revoked without crash recovery)"
            );
        }
    }

    // The reverse of the close-then-kill race above: the host kills the shared child first and
    // closes a view of that process afterwards. The probe queues three groups of callbacks while
    // the child waits at a barrier, flushes them to the constellation, and sends SIGKILL, and
    // it returns only after `kill` has. The host then closes the third view at once, before it
    // drains any delegate event, so it has not observed recovery. The fixture cannot force which
    // of the lifeline error and the close request the constellation handles first, because they
    // arrive through different channels. The early case accepts both orders and asserts what
    // is common to them. A crash notice for the closed view is correct only if the
    // constellation still held the view when the lifeline error arrived, so the view's delegate
    // tells the orders apart: no crash notice means the close came first, one crash notice
    // before the close notice means the lifeline came first, and one after it fails. The late
    // case fixes the lifeline-first order. The host drains events until all three views report
    // the crash, and only then closes the third view, which holds a crash page.
    for (late, name, path) in [
        (
            false,
            "shared-process-kill-close-race",
            "process-kill-close",
        ),
        (
            true,
            "shared-process-kill-late-close",
            "process-kill-late-close",
        ),
    ] {
        let process_delegate = Rc::new(Delegate::default());
        let process_view = WebViewBuilder::new(servo, context.clone())
            .url(url::Url::parse(&format!("{ORIGIN}/{path}"))?)
            .delegate(process_delegate.clone())
            .build();
        drive_until(servo, deadline, || process_delegate.loads.get() > 0)?;
        let process_document = identity(servo, &process_view, deadline)?;
        text(
            scoped(
                servo,
                &process_view,
                deadline,
                process_document,
                "'before-kill-close'",
            )?,
            process_document,
            "before-kill-close",
        )?;
        let (shared, shared_delegate, shared_document) = open_popup(
            servo,
            &process_view,
            &process_delegate,
            context.clone(),
            deadline,
            process_document,
        )?;
        let (closing, closing_delegate, closing_document) = open_popup(
            servo,
            &process_view,
            &process_delegate,
            context.clone(),
            deadline,
            process_document,
        )?;
        let process_id = process_view.content_process_id_for_document_scope_probe();
        ensure!(
            process_id != std::process::id()
                && shared.content_process_id_for_document_scope_probe() == process_id
                && closing.content_process_id_for_document_scope_probe() == process_id,
            "Popups did not share the opener's content process"
        );
        let events =
            |delegates: [&Delegate; 3]| delegates.map(|delegate| delegate.events.borrow().len());
        let queued = std::cell::RefCell::new(None);
        process_view.with_killed_content_process_for_document_scope_probe(|| {
            let audits = (
                CleanupAudit::queue(
                    &process_view,
                    Some(process_document),
                    &process_delegate,
                    true,
                ),
                CleanupAudit::queue(&shared, Some(shared_document), &shared_delegate, true),
                CleanupAudit::queue(&closing, Some(closing_document), &closing_delegate, true),
            );
            *queued.borrow_mut() = Some(audits);
        });
        let (process_audit, shared_audit, closing_audit) = queued.into_inner().unwrap();
        // `kill` has returned: the child was killed before this point and before any close
        // request. The host has drained no event since, so none of the three views has
        // reported recovery, and no callback has run.
        let events_at_kill = events([&process_delegate, &shared_delegate, &closing_delegate]);
        ensure!(
            process_view.pending_evaluations_for_document_scope_probe() == 8
                && shared.pending_evaluations_for_document_scope_probe() == 8
                && closing.pending_evaluations_for_document_scope_probe() == 8
                && process_audit.calls.get() == 0
                && shared_audit.calls.get() == 0
                && closing_audit.calls.get() == 0
                && ![&process_delegate, &shared_delegate, &closing_delegate]
                    .iter()
                    .any(|delegate| delegate.crashed.get() || delegate.closed.get()),
            "The host observed recovery before the close request"
        );
        if late {
            // The host observes recovery of all three views, then closes the third.
            drive_until(
                servo,
                deadline.min(Instant::now() + Duration::from_secs(5)),
                || {
                    process_delegate.crashed.get()
                        && shared_delegate.crashed.get()
                        && closing_delegate.crashed.get()
                },
            )
            .map_err(|error| {
                anyhow::anyhow!("Lifeline recovery before a late close failed: {error}")
            })?;
            ensure!(
                !closing_delegate.closed.get()
                    && closing_audit.calls.get() == 8
                    && closing.pending_evaluations_for_document_scope_probe() == 0,
                "The crash did not release the third view's callbacks before its close"
            );
            closing.close_for_document_scope_probe();
            drive_until(servo, deadline, || closing_delegate.closed.get())?;
        } else {
            closing.close_for_document_scope_probe();
            drive_until(
                servo,
                deadline.min(Instant::now() + Duration::from_secs(5)),
                || {
                    closing_delegate.closed.get()
                        && process_delegate.crashed.get()
                        && shared_delegate.crashed.get()
                },
            )
            .map_err(|error| {
                anyhow::anyhow!(
                    "Close after a kill or lifeline recovery missing: {error}; closed={}, crashed={}/{}",
                    closing_delegate.closed.get(),
                    process_delegate.crashed.get(),
                    shared_delegate.crashed.get()
                )
            })?;
        }
        // A late crash notice, a second close notice, or a second release would arrive now.
        settle(servo, deadline, 300)?;
        let reason = "Content process disconnected";
        ensure!(
            process_delegate.crash_reasons.borrow().as_slice() == [reason]
                && shared_delegate.crash_reasons.borrow().as_slice() == [reason],
            "The kill did not use lifeline recovery once for the surviving views: {:?} {:?}",
            process_delegate.crash_reasons.borrow(),
            shared_delegate.crash_reasons.borrow()
        );
        ensure!(
            !closing_delegate.crashed_after_closed.get(),
            "A view that the host closed got a crash notice after its close notice"
        );
        // Lifeline first: one crash notice before the close notice. Close first: none.
        let lifeline_first = closing_delegate.crash_reasons.borrow().as_slice() == [reason];
        ensure!(
            lifeline_first || closing_delegate.crash_reasons.borrow().is_empty(),
            "The closed view's crash notices were not one disconnect reason: {:?}",
            closing_delegate.crash_reasons.borrow()
        );
        ensure!(
            !late || lifeline_first,
            "The late close missed the closed view's crash notice"
        );
        ensure!(
            closing_delegate.closed.get()
                && closing_delegate.active.get().is_none()
                && closing.pending_evaluations_for_document_scope_probe() == 0,
            "The closed view kept scope or callbacks"
        );
        // Every group is released once, with StaleDocument after revocation, with no capture
        // retained, and none is repeated after the close or the crash recovery.
        process_audit.check()?;
        shared_audit.check()?;
        closing_audit.check()?;
        ensure!(
            events([&process_delegate, &shared_delegate, &closing_delegate])
                .iter()
                .zip(events_at_kill)
                .all(|(now, before)| *now > before)
                && process_view.pending_evaluations_for_document_scope_probe() == 0
                && shared.pending_evaluations_for_document_scope_probe() == 0,
            "A kill and a close did not revoke every view or retained callbacks"
        );
        drive_until(servo, deadline, || {
            process_delegate
                .active
                .get()
                .is_some_and(|id| id != process_document)
        })?;
        let crash_document = identity(servo, &process_view, deadline)?;
        crash_page(
            servo,
            &process_view,
            deadline,
            crash_document,
            "Content process disconnected",
        )?;
        load(servo, &process_view, deadline, &format!("/after-{path}"))?;
        let process_recovered = identity(servo, &process_view, deadline)?;
        ensure!(
            process_recovered != process_document,
            "Recovery after a kill and a close revived old scope"
        );
        stale(scoped(
            servo,
            &process_view,
            deadline,
            process_document,
            "'obsolete'",
        )?)?;
        text(
            scoped(
                servo,
                &process_view,
                deadline,
                process_recovered,
                "'recovered'",
            )?,
            process_recovered,
            "recovered",
        )?;
        drive_until(servo, deadline, || {
            shared_delegate
                .active
                .get()
                .is_some_and(|id| id != shared_document)
        })?;
        let shared_crash_document = identity(servo, &shared, deadline)?;
        text(
            scoped(
                servo,
                &shared,
                deadline,
                shared_crash_document,
                "location.href + ' ' + document.documentElement.textContent.includes('Content process disconnected')",
            )?,
            shared_crash_document,
            "about:blank false",
        )?;
        load(servo, &shared, deadline, &format!("/shared-after-{path}"))?;
        let shared_recovered = identity(servo, &shared, deadline)?;
        ensure!(
            shared_recovered != shared_document,
            "Shared recovery after a kill and a close revived old scope"
        );
        text(
            scoped(
                servo,
                &shared,
                deadline,
                shared_recovered,
                "'shared-recovered'",
            )?,
            shared_recovered,
            "shared-recovered",
        )?;
        ensure!(
            failure_delegate.active.get() == Some(recovered),
            "A kill and a close revoked an independent view"
        );
        text(
            scoped(servo, failure, deadline, recovered, "'survivor'")?,
            recovered,
            "survivor",
        )?;
        ensure!(
            process_audit.calls.get() == 8
                && shared_audit.calls.get() == 8
                && closing_audit.calls.get() == 8
                && !closing_delegate.crashed_after_closed.get(),
            "Recovery after a kill and a close repeated callbacks or notices"
        );
        println!(
            "S1 {name}: PASS (kill returned before the close request and before any event was drained, {} order, 24 callbacks released once, closed view had {} crash notice, both views recovered, independent survivor)",
            if lifeline_first {
                "lifeline-first"
            } else {
                "close-first"
            },
            closing_delegate.crash_reasons.borrow().len()
        );
    }

    // The host kills the content process while it runs JavaScript, not at a barrier. A host
    // evaluation spins in a loop that ends 30 seconds after it starts. After 300 ms of spinning,
    // the loop logs `s1-kill-spinning` from inside itself, and the console message reaches the
    // host while the loop runs. The host reads the process id earlier, at a barrier, because a
    // barrier message cannot reach a script thread that spins. It queues two groups of
    // callbacks behind the loop, shows that no reply arrives in 300 ms, and only then sends
    // SIGKILL. The kill follows the marker by about 300 ms, and the loop ends 29.7 seconds after
    // the marker at the earliest, so the kill lands inside the loop. The loop's own reply is
    // never a success, and recovery comes from the lifeline well before the loop could end.
    // The child has no exit path of its own in the loop, so no exit variant exists: the barrier
    // message that asks a child to exit cannot reach a script thread that spins.
    {
        const SPIN: &str = "(() => { const start = Date.now(); const end = start + 30000; let logged = false; \
             while (Date.now() < end) { if (!logged && Date.now() - start >= 300) { console.log('s1-kill-spinning'); logged = true; } } \
             return 'loop-finished'; })()";
        let path = "process-kill-js";
        let process_delegate = Rc::new(Delegate::default());
        let process_view = WebViewBuilder::new(servo, context.clone())
            .url(url::Url::parse(&format!("{ORIGIN}/{path}"))?)
            .delegate(process_delegate.clone())
            .build();
        drive_until(servo, deadline, || process_delegate.loads.get() > 0)?;
        let process_document = identity(servo, &process_view, deadline)?;
        let process_ticket = process_delegate.ticket(process_document)?;
        text(
            scoped(
                servo,
                &process_view,
                deadline,
                process_document,
                "'before-js-kill'",
            )?,
            process_document,
            "before-js-kill",
        )?;
        let (shared, shared_delegate, shared_document) = open_popup(
            servo,
            &process_view,
            &process_delegate,
            context.clone(),
            deadline,
            process_document,
        )?;
        // Read the process id at a barrier, before the loop starts. The child resumes.
        let process_id = process_view.content_process_id_for_document_scope_probe();
        ensure!(
            process_id != std::process::id()
                && shared.content_process_id_for_document_scope_probe() == process_id,
            "Popup did not share the opener's content process"
        );
        ensure!(
            process_delegate.console.borrow().is_empty(),
            "A console message preceded the loop"
        );
        let loop_reply = queue(&process_view, process_document, SPIN);
        // The marker is logged inside the loop, after 300 ms of spinning.
        wait_console(
            servo,
            &process_delegate,
            deadline.min(Instant::now() + Duration::from_secs(10)),
            "s1-kill-spinning",
        )?;
        let spinning_seen = Instant::now();
        let process_audit = CleanupAudit::queue(
            &process_view,
            Some(process_document),
            &process_delegate,
            true,
        );
        let shared_audit =
            CleanupAudit::queue(&shared, Some(shared_document), &shared_delegate, true);
        // The script thread is busy: nothing queued behind the loop is answered.
        settle(servo, deadline, 300)?;
        ensure!(
            matches!(loop_reply.try_recv(), Err(mpsc::TryRecvError::Empty))
                && process_audit.calls.get() == 0
                && shared_audit.calls.get() == 0
                && process_view.pending_evaluations_for_document_scope_probe() == 9
                && shared.pending_evaluations_for_document_scope_probe() == 8
                && process_delegate.console.borrow().as_slice() == ["s1-kill-spinning"]
                && process_delegate.active.get() == Some(process_document)
                && shared_delegate.active.get() == Some(shared_document)
                && !process_delegate.crashed.get()
                && !shared_delegate.crashed.get(),
            "The child did not spin before the kill: console={:?}, pending={}",
            process_delegate.console.borrow(),
            process_view.pending_evaluations_for_document_scope_probe()
        );
        let status = std::process::Command::new("kill")
            .args(["-KILL", &process_id.to_string()])
            .status();
        ensure!(
            status.is_ok_and(|status| status.success()),
            "Could not kill content process {process_id}"
        );
        // Do not send work to the dead process. Only its lifeline can trigger recovery.
        drive_until(
            servo,
            deadline.min(Instant::now() + Duration::from_secs(5)),
            || process_delegate.crashed.get() && shared_delegate.crashed.get(),
        )
        .map_err(|error| {
            anyhow::anyhow!(
                "Lifeline recovery after a kill during JavaScript failed: {error}; active={:?}, pending={}, calls={}",
                process_delegate.active.get(),
                process_view.pending_evaluations_for_document_scope_probe(),
                process_audit.calls.get()
            )
        })?;
        let recovery = spinning_seen.elapsed();
        ensure!(
            recovery < Duration::from_secs(20),
            "Recovery took as long as the loop: {recovery:?}"
        );
        ensure!(
            process_delegate.crash_reasons.borrow().as_slice() == ["Content process disconnected"]
                && shared_delegate.crash_reasons.borrow().as_slice()
                    == ["Content process disconnected"],
            "A kill during JavaScript did not use lifeline recovery: {:?}",
            process_delegate.crash_reasons.borrow()
        );
        // The loop never completed. Its console and its reply show no end.
        ensure!(
            process_delegate.console.borrow().as_slice() == ["s1-kill-spinning"],
            "The loop reported more than its entry"
        );
        process_audit.check()?;
        shared_audit.check()?;
        let loop_result = loop_reply.try_recv();
        ensure!(
            matches!(
                loop_result,
                Ok(Err(JavaScriptEvaluationError::StaleDocument))
            ),
            "The running evaluation's reply was not a stale-document rejection: {loop_result:?}"
        );
        process_delegate.reject(process_ticket, loop_result.unwrap())?;
        ensure!(
            matches!(loop_reply.try_recv(), Err(mpsc::TryRecvError::Disconnected))
                && process_view.pending_evaluations_for_document_scope_probe() == 0
                && shared.pending_evaluations_for_document_scope_probe() == 0,
            "A kill during JavaScript retained or repeated callbacks"
        );
        drive_until(servo, deadline, || {
            process_delegate
                .active
                .get()
                .is_some_and(|id| id != process_document)
        })?;
        let crash_document = identity(servo, &process_view, deadline)?;
        crash_page(
            servo,
            &process_view,
            deadline,
            crash_document,
            "Content process disconnected",
        )?;
        load(servo, &process_view, deadline, &format!("/after-{path}"))?;
        let process_recovered = identity(servo, &process_view, deadline)?;
        ensure!(
            process_recovered != process_document,
            "Recovery after a kill during JavaScript revived old scope"
        );
        stale(scoped(
            servo,
            &process_view,
            deadline,
            process_document,
            "'obsolete'",
        )?)?;
        text(
            scoped(
                servo,
                &process_view,
                deadline,
                process_recovered,
                "'recovered'",
            )?,
            process_recovered,
            "recovered",
        )?;
        drive_until(servo, deadline, || {
            shared_delegate
                .active
                .get()
                .is_some_and(|id| id != shared_document)
        })?;
        let shared_crash_document = identity(servo, &shared, deadline)?;
        text(
            scoped(
                servo,
                &shared,
                deadline,
                shared_crash_document,
                "location.href + ' ' + document.documentElement.textContent.includes('Content process disconnected')",
            )?,
            shared_crash_document,
            "about:blank false",
        )?;
        load(servo, &shared, deadline, &format!("/shared-after-{path}"))?;
        let shared_recovered = identity(servo, &shared, deadline)?;
        ensure!(
            shared_recovered != shared_document,
            "Shared recovery after a kill during JavaScript revived old scope"
        );
        text(
            scoped(
                servo,
                &shared,
                deadline,
                shared_recovered,
                "'shared-recovered'",
            )?,
            shared_recovered,
            "shared-recovered",
        )?;
        ensure!(
            failure_delegate.active.get() == Some(recovered),
            "A kill during JavaScript revoked an independent view"
        );
        text(
            scoped(servo, failure, deadline, recovered, "'survivor'")?,
            recovered,
            "survivor",
        )?;
        ensure!(
            process_audit.calls.get() == 8 && shared_audit.calls.get() == 8,
            "Recovery after a kill during JavaScript repeated callbacks"
        );
        println!(
            "S1 content-process-kill-during-javascript: PASS (SIGKILL after the loop logged from inside, no reply to nine and eight queued callbacks before it, lifeline revocation in {} ms, 17 callbacks released, both views recovered, independent survivor)",
            recovery.as_millis()
        );
    }

    // The host kills the content process while page-owned script runs, with no host evaluation
    // in flight. A host evaluation only arms a page timer (`setTimeout` with delay 0) and
    // replies. The timer's loop then spins on the script thread for 30 seconds and logs
    // `s1-kill-page-spinning` from inside itself after 300 ms. The host reads the process id at
    // a barrier before the timer is armed. It queues two groups of callbacks behind the loop,
    // shows that no reply arrives in 300 ms, and only then sends SIGKILL. No exit variant
    // exists, for the reason given for the case above.
    {
        const ARM: &str = "(() => { setTimeout(() => { const start = Date.now(); const end = start + 30000; let logged = false; \
             while (Date.now() < end) { if (!logged && Date.now() - start >= 300) { console.log('s1-kill-page-spinning'); logged = true; } } }, 0); \
             return 'armed'; })()";
        let path = "process-kill-page-js";
        let process_delegate = Rc::new(Delegate::default());
        let process_view = WebViewBuilder::new(servo, context.clone())
            .url(url::Url::parse(&format!("{ORIGIN}/{path}"))?)
            .delegate(process_delegate.clone())
            .build();
        drive_until(servo, deadline, || process_delegate.loads.get() > 0)?;
        let process_document = identity(servo, &process_view, deadline)?;
        let (shared, shared_delegate, shared_document) = open_popup(
            servo,
            &process_view,
            &process_delegate,
            context.clone(),
            deadline,
            process_document,
        )?;
        // Read the process id at a barrier, before the timer exists. The child resumes.
        let process_id = process_view.content_process_id_for_document_scope_probe();
        ensure!(
            process_id != std::process::id()
                && shared.content_process_id_for_document_scope_probe() == process_id,
            "Popup did not share the opener's content process"
        );
        ensure!(
            process_delegate.console.borrow().is_empty(),
            "A console message preceded the timer"
        );
        text(
            scoped(servo, &process_view, deadline, process_document, ARM)?,
            process_document,
            "armed",
        )?;
        // The marker is logged inside the page's loop, after 300 ms of spinning.
        wait_console(
            servo,
            &process_delegate,
            deadline.min(Instant::now() + Duration::from_secs(10)),
            "s1-kill-page-spinning",
        )?;
        let spinning_seen = Instant::now();
        let process_audit = CleanupAudit::queue(
            &process_view,
            Some(process_document),
            &process_delegate,
            true,
        );
        let shared_audit =
            CleanupAudit::queue(&shared, Some(shared_document), &shared_delegate, true);
        // The script thread is busy: nothing queued behind the page's loop is answered.
        settle(servo, deadline, 300)?;
        ensure!(
            process_audit.calls.get() == 0
                && shared_audit.calls.get() == 0
                && process_view.pending_evaluations_for_document_scope_probe() == 8
                && shared.pending_evaluations_for_document_scope_probe() == 8
                && process_delegate.console.borrow().as_slice() == ["s1-kill-page-spinning"]
                && process_delegate.active.get() == Some(process_document)
                && shared_delegate.active.get() == Some(shared_document)
                && !process_delegate.crashed.get()
                && !shared_delegate.crashed.get(),
            "The child did not spin before the kill: console={:?}, pending={}",
            process_delegate.console.borrow(),
            process_view.pending_evaluations_for_document_scope_probe()
        );
        let status = std::process::Command::new("kill")
            .args(["-KILL", &process_id.to_string()])
            .status();
        ensure!(
            status.is_ok_and(|status| status.success()),
            "Could not kill content process {process_id}"
        );
        // Do not send work to the dead process. Only its lifeline can trigger recovery.
        drive_until(
            servo,
            deadline.min(Instant::now() + Duration::from_secs(5)),
            || process_delegate.crashed.get() && shared_delegate.crashed.get(),
        )
        .map_err(|error| {
            anyhow::anyhow!(
                "Lifeline recovery after a kill during page script failed: {error}; active={:?}, pending={}, calls={}",
                process_delegate.active.get(),
                process_view.pending_evaluations_for_document_scope_probe(),
                process_audit.calls.get()
            )
        })?;
        let recovery = spinning_seen.elapsed();
        ensure!(
            recovery < Duration::from_secs(20),
            "Recovery took as long as the page's loop: {recovery:?}"
        );
        ensure!(
            process_delegate.crash_reasons.borrow().as_slice() == ["Content process disconnected"]
                && shared_delegate.crash_reasons.borrow().as_slice()
                    == ["Content process disconnected"],
            "A kill during page script did not use lifeline recovery: {:?}",
            process_delegate.crash_reasons.borrow()
        );
        ensure!(
            process_delegate.console.borrow().as_slice() == ["s1-kill-page-spinning"],
            "The page's loop reported more than its entry"
        );
        process_audit.check()?;
        shared_audit.check()?;
        ensure!(
            process_view.pending_evaluations_for_document_scope_probe() == 0
                && shared.pending_evaluations_for_document_scope_probe() == 0,
            "A kill during page script retained callbacks"
        );
        drive_until(servo, deadline, || {
            process_delegate
                .active
                .get()
                .is_some_and(|id| id != process_document)
        })?;
        let crash_document = identity(servo, &process_view, deadline)?;
        crash_page(
            servo,
            &process_view,
            deadline,
            crash_document,
            "Content process disconnected",
        )?;
        load(servo, &process_view, deadline, &format!("/after-{path}"))?;
        let process_recovered = identity(servo, &process_view, deadline)?;
        ensure!(
            process_recovered != process_document,
            "Recovery after a kill during page script revived old scope"
        );
        stale(scoped(
            servo,
            &process_view,
            deadline,
            process_document,
            "'obsolete'",
        )?)?;
        text(
            scoped(
                servo,
                &process_view,
                deadline,
                process_recovered,
                "'recovered'",
            )?,
            process_recovered,
            "recovered",
        )?;
        drive_until(servo, deadline, || {
            shared_delegate
                .active
                .get()
                .is_some_and(|id| id != shared_document)
        })?;
        let shared_crash_document = identity(servo, &shared, deadline)?;
        text(
            scoped(
                servo,
                &shared,
                deadline,
                shared_crash_document,
                "location.href + ' ' + document.documentElement.textContent.includes('Content process disconnected')",
            )?,
            shared_crash_document,
            "about:blank false",
        )?;
        load(servo, &shared, deadline, &format!("/shared-after-{path}"))?;
        let shared_recovered = identity(servo, &shared, deadline)?;
        ensure!(
            shared_recovered != shared_document,
            "Shared recovery after a kill during page script revived old scope"
        );
        text(
            scoped(
                servo,
                &shared,
                deadline,
                shared_recovered,
                "'shared-recovered'",
            )?,
            shared_recovered,
            "shared-recovered",
        )?;
        ensure!(
            failure_delegate.active.get() == Some(recovered),
            "A kill during page script revoked an independent view"
        );
        text(
            scoped(servo, failure, deadline, recovered, "'survivor'")?,
            recovered,
            "survivor",
        )?;
        ensure!(
            process_audit.calls.get() == 8 && shared_audit.calls.get() == 8,
            "Recovery after a kill during page script repeated callbacks"
        );
        println!(
            "S1 content-process-kill-during-page-script: PASS (SIGKILL after a page timer's loop logged from inside, no reply to eight and eight queued callbacks before it, lifeline revocation in {} ms, 16 callbacks released, both views recovered, independent survivor)",
            recovery.as_millis()
        );
    }

    // A child that hosts only a pending pipeline fails before any document exists.
    for (kill, kind) in [(false, "exit"), (true, "kill")] {
        let terminate = |view: &WebView| {
            if kill {
                view.with_killed_pending_content_process_for_document_scope_probe(|| ());
            } else {
                view.with_terminating_pending_content_process_for_document_scope_probe(|| ());
            }
        };
        let lifeline = || deadline.min(Instant::now() + Duration::from_secs(5));

        let unbuilt_delegate = Rc::new(Delegate::default());
        let unbuilt = WebViewBuilder::new(servo, context.clone())
            .url(url::Url::parse(&format!("{ORIGIN}/held-process-{kind}"))?)
            .delegate(unbuilt_delegate.clone())
            .build();
        drive_until(servo, deadline, || {
            !unbuilt_delegate.held.borrow().is_empty()
        })?;
        terminate(&unbuilt);
        // Send no further work. Only the lifeline can report this failure.
        drive_until(servo, lifeline(), || {
            unbuilt_delegate.crashed.get() && unbuilt_delegate.events.borrow().len() >= 2
        })
        .map_err(|error| {
            anyhow::anyhow!(
                "Unconstructed process {kind} missed lifeline recovery: {error}; events={:?}, crashes={:?}",
                unbuilt_delegate.events.borrow(),
                unbuilt_delegate.crash_reasons.borrow()
            )
        })?;
        ensure!(
            unbuilt_delegate.crash_reasons.borrow().as_slice() == ["Content process disconnected"]
                && unbuilt_delegate.events.borrow().as_slice()
                    == [DocumentLifecycle::Active(None); 2]
                && unbuilt_delegate.active.get().is_none(),
            "Unconstructed process {kind} reported the wrong failure: events={:?}, crashes={:?}",
            unbuilt_delegate.events.borrow(),
            unbuilt_delegate.crash_reasons.borrow()
        );
        ensure!(
            cancel_held(&unbuilt_delegate) == 1,
            "Expected one withheld navigation"
        );
        unbuilt.close_for_document_scope_probe();
        drive_until(servo, deadline, || unbuilt_delegate.closed.get())?;
        drop(unbuilt);
        ensure!(
            unbuilt_delegate.released.get(),
            "Final release of the failed view did not notify the host"
        );
        println!(
            "S1 unconstructed-process-{kind}: PASS (lifeline crash notification, revocation, view closed)"
        );

        // The active document lives in another child. The barrier holds its callbacks.
        let pending_delegate = Rc::new(Delegate::default());
        let pending_view = WebViewBuilder::new(servo, context.clone())
            .url(url::Url::parse(&format!("{ORIGIN}/process-source-{kind}"))?)
            .delegate(pending_delegate.clone())
            .build();
        drive_until(servo, deadline, || pending_delegate.loads.get() > 0)?;
        let source = identity(servo, &pending_view, deadline)?;
        let source_ticket = pending_delegate.ticket(source)?;
        let source_reply = scoped(servo, &pending_view, deadline, source, "'before'")?;
        ensure!(source_reply.is_ok(), "Pending process control failed");
        pending_view.load(url::Url::parse(&format!(
            "https://pending.invalid/held-process-navigation-{kind}"
        ))?);
        drive_until(servo, deadline, || {
            !pending_delegate.held.borrow().is_empty()
        })?;
        let (audit, revoked) = pending_view.with_paused_script_for_document_scope_probe(|| {
            let audit = CleanupAudit::queue(&pending_view, Some(source), &pending_delegate, true);
            terminate(&pending_view);
            let revoked = drive_until(
                servo,
                deadline.min(Instant::now() + Duration::from_secs(4)),
                || audit.calls.get() == 8,
            );
            (audit, revoked)
        });
        revoked.map_err(|error| {
            anyhow::anyhow!(
                "Pending process {kind} did not revoke within the barrier: {error}; active={:?}, crashes={:?}, calls={}",
                pending_delegate.active.get(),
                pending_delegate.crash_reasons.borrow(),
                audit.calls.get()
            )
        })?;
        audit.check()?;
        ensure!(
            pending_delegate.crash_reasons.borrow().as_slice() == ["Content process disconnected"]
                && pending_view.pending_evaluations_for_document_scope_probe() == 0,
            "Pending process {kind} reported the wrong failure: {:?}",
            pending_delegate.crash_reasons.borrow()
        );
        pending_delegate.reject(source_ticket, source_reply)?;
        ensure!(
            cancel_held(&pending_delegate) == 1,
            "Expected one withheld navigation"
        );
        drive_until(servo, deadline, || {
            pending_delegate.active.get().is_some_and(|id| id != source)
        })?;
        let crash_document = identity(servo, &pending_view, deadline)?;
        crash_page(
            servo,
            &pending_view,
            deadline,
            crash_document,
            "Content process disconnected",
        )?;
        // The failed navigation must not block a new one.
        load(
            servo,
            &pending_view,
            deadline,
            &format!("/after-process-{kind}"),
        )?;
        let recovered_view = identity(servo, &pending_view, deadline)?;
        stale(scoped(
            servo,
            &pending_view,
            deadline,
            source,
            "'obsolete'",
        )?)?;
        text(
            scoped(
                servo,
                &pending_view,
                deadline,
                recovered_view,
                "'recovered'",
            )?,
            recovered_view,
            "recovered",
        )?;
        println!(
            "S1 pending-navigation-process-{kind}: PASS (lifeline revocation, 8 callbacks released, crash document, navigation recovers)"
        );
    }

    // A child exits or is killed while a top-level document or a child frame in it parses.
    for (mode, kind) in [
        (ParseFailure::ProcessExit, "exit"),
        (ParseFailure::ProcessKill, "kill"),
    ] {
        let detail = cross_site_parse_failure(
            servo,
            context.clone(),
            deadline,
            engine_errors,
            multiprocess,
            (failure, recovered),
            mode,
        )?;
        println!("S1 cross-site-parser-blocked-process-{kind}: PASS ({detail})");
        let detail = frame_parse_failure(
            servo,
            context.clone(),
            deadline,
            engine_errors,
            multiprocess,
            (failure, recovered),
            FrameParse::CrossSite,
            mode,
        )?;
        println!("S1 cross-site-subframe-process-{kind}: PASS ({detail})");
    }

    // A child exits or is killed while a sandboxed srcdoc child in it parses, or while it
    // holds a child frame's pending pipeline.
    for (mode, kind) in [
        (ParseFailure::ProcessExit, "exit"),
        (ParseFailure::ProcessKill, "kill"),
    ] {
        let detail = frame_parse_failure(
            servo,
            context.clone(),
            deadline,
            engine_errors,
            multiprocess,
            (failure, recovered),
            FrameParse::SandboxedSrcdoc,
            mode,
        )?;
        println!("S1 sandboxed-srcdoc-process-{kind}: PASS ({detail})");
        for (site, name) in [
            (FrameSite::SameSite, "same-site"),
            (FrameSite::CrossSite, "cross-site"),
            (FrameSite::CrossSiteAlone, "cross-site-lone"),
        ] {
            let detail = frame_pending_failure(
                servo,
                context.clone(),
                deadline,
                engine_errors,
                multiprocess,
                (failure, recovered),
                site,
                mode,
            )?;
            println!("S1 {name}-frame-pending-process-{kind}: PASS ({detail})");
        }
    }
    // A child exits or is killed in the three frame paths above.
    for (mode, kind) in [
        (ParseFailure::ProcessExit, "exit"),
        (ParseFailure::ProcessKill, "kill"),
    ] {
        for (path, name) in [
            (FramePath::Initial, "frame-initial-navigation"),
            (FramePath::HealthyPending, "frame-healthy-pending"),
            (FramePath::History, "frame-history"),
        ] {
            let detail = frame_path_failure(
                servo,
                context.clone(),
                deadline,
                engine_errors,
                multiprocess,
                (failure, recovered),
                path,
                mode,
            )?;
            println!("S1 {name}-process-{kind}: PASS ({detail})");
        }
        // The same failures end a group of frames.
        for (group, name) in [
            (FrameGroup::Siblings, "frame-siblings"),
            (FrameGroup::Nested, "frame-nested"),
            (FrameGroup::NestedCross, "frame-nested-cross"),
        ] {
            let detail = frame_group_failure(
                servo,
                context.clone(),
                deadline,
                engine_errors,
                multiprocess,
                (failure, recovered),
                group,
                mode,
            )?;
            println!("S1 {name}-process-{kind}: PASS ({detail})");
        }
    }
    Ok(())
}

// The processes-nested part: content process exit or kill under healthy ancestor frames, an inactive
// or future parent, pending frame navigation, history, javascript: URL results, and inherited
// sandboxing flags, and a send that reaches a killed content process.
fn process_nested_cases(
    servo: &Servo,
    context: Rc<dyn RenderingContext>,
    deadline: Instant,
    engine_errors: &BackendErrors,
    (failure, recovered): (&WebView, DocumentIdentity),
) -> Result<()> {
    let multiprocess = true;
    // A child exits or is killed inside one or two healthy ancestor frames, while its frame's
    // parent is inactive, while its own navigation is pending (alone, or in the top-level
    // document's event loop), or while a history traversal inside the frame is pending.
    for (mode, kind) in [
        (ParseFailure::ProcessExit, "exit"),
        (ParseFailure::ProcessKill, "kill"),
    ] {
        if case_selected(&format!("frame-in-healthy-frame-process-{kind}")) {
            let detail = frame_in_healthy_frame_failure(
                servo,
                context.clone(),
                deadline,
                engine_errors,
                multiprocess,
                (failure, recovered),
                NestedFrameDepth::TwoSteps,
                mode,
            )?;
            println!("S1 frame-in-healthy-frame-process-{kind}: PASS ({detail})");
        }
        if case_selected(&format!("frame-three-step-path-process-{kind}")) {
            let detail = frame_in_healthy_frame_failure(
                servo,
                context.clone(),
                deadline,
                engine_errors,
                multiprocess,
                (failure, recovered),
                NestedFrameDepth::ThreeSteps,
                mode,
            )?;
            println!("S1 frame-three-step-path-process-{kind}: PASS ({detail})");
        }
        if case_selected(&format!("frame-inactive-parent-process-{kind}")) {
            let detail = frame_inactive_parent_failure(
                servo,
                context.clone(),
                deadline,
                engine_errors,
                multiprocess,
                (failure, recovered),
                ParentEntry::Past,
                mode,
            )?;
            println!("S1 frame-inactive-parent-process-{kind}: PASS ({detail})");
        }
        if case_selected(&format!("frame-future-parent-process-{kind}")) {
            let detail = frame_inactive_parent_failure(
                servo,
                context.clone(),
                deadline,
                engine_errors,
                multiprocess,
                (failure, recovered),
                ParentEntry::Future,
                mode,
            )?;
            println!("S1 frame-future-parent-process-{kind}: PASS ({detail})");
        }
        for (path, name) in [
            (FramePath::ChildNavigation, "frame-child-navigation"),
            (FramePath::ChildSameSite, "frame-child-same-site-navigation"),
            (FramePath::ParentLoopPending, "frame-parent-loop-pending"),
            (FramePath::SiblingPending, "frame-sibling-pending"),
        ] {
            if case_selected(&format!("{name}-process-{kind}")) {
                let detail = frame_path_failure(
                    servo,
                    context.clone(),
                    deadline,
                    engine_errors,
                    multiprocess,
                    (failure, recovered),
                    path,
                    mode,
                )?;
                println!("S1 {name}-process-{kind}: PASS ({detail})");
            }
        }
        if case_selected(&format!("frame-error-page-process-{kind}")) {
            let detail = frame_path_failure(
                servo,
                context.clone(),
                deadline,
                engine_errors,
                multiprocess,
                (failure, recovered),
                FramePath::ErrorPage,
                mode,
            )?;
            println!("S1 frame-error-page-process-{kind}: PASS ({detail})");
        }
        if case_selected(&format!("frame-sibling-failed-loop-process-{kind}")) {
            let detail = frame_sibling_failed_loop_failure(
                servo,
                context.clone(),
                deadline,
                engine_errors,
                multiprocess,
                (failure, recovered),
                mode,
            )?;
            println!("S1 frame-sibling-failed-loop-process-{kind}: PASS ({detail})");
        }
        if case_selected(&format!("frame-sibling-third-loop-process-{kind}")) {
            let detail = frame_path_failure(
                servo,
                context.clone(),
                deadline,
                engine_errors,
                multiprocess,
                (failure, recovered),
                FramePath::SiblingThirdLoop,
                mode,
            )?;
            println!("S1 frame-sibling-third-loop-process-{kind}: PASS ({detail})");
        }
        if case_selected(&format!("frame-javascript-url-process-{kind}")) {
            let detail = frame_path_failure(
                servo,
                context.clone(),
                deadline,
                engine_errors,
                multiprocess,
                (failure, recovered),
                FramePath::JavaScriptUrl,
                mode,
            )?;
            println!("S1 frame-javascript-url-process-{kind}: PASS ({detail})");
        }
        for (path, name) in [
            (FramePath::JavaScriptUrlEntry, "frame-javascript-url-entry"),
            (FramePath::JavaScriptUrlFirst, "frame-javascript-url-first"),
        ] {
            if case_selected(&format!("{name}-process-{kind}")) {
                let detail = frame_path_failure(
                    servo,
                    context.clone(),
                    deadline,
                    engine_errors,
                    multiprocess,
                    (failure, recovered),
                    path,
                    mode,
                )?;
                println!("S1 {name}-process-{kind}: PASS ({detail})");
            }
        }
        if case_selected(&format!("javascript-url-blank-process-{kind}")) {
            let detail = javascript_url_blank_failure(
                servo,
                context.clone(),
                deadline,
                mode,
                (failure, recovered),
            )?;
            println!("S1 javascript-url-blank-process-{kind}: PASS ({detail})");
        }
        for (variant, frame, name) in [
            (
                NestedResult::Current,
                NestedFrame::Loads,
                "javascript-url-nested-frame",
            ),
            (
                NestedResult::Inactive,
                NestedFrame::Loads,
                "javascript-url-nested-frame-history",
            ),
            (
                NestedResult::Current,
                NestedFrame::Navigates,
                "javascript-url-nested-frame-navigated",
            ),
            (
                NestedResult::Inactive,
                NestedFrame::Navigates,
                "javascript-url-nested-frame-navigated-history",
            ),
        ] {
            if case_selected(&format!("{name}-process-{kind}")) {
                let detail = javascript_url_nested_frame_failure(
                    servo,
                    context.clone(),
                    deadline,
                    engine_errors,
                    multiprocess,
                    mode,
                    (variant, frame),
                    (failure, recovered),
                )?;
                println!("S1 {name}-process-{kind}: PASS ({detail})");
            }
        }
        if case_selected(&format!("frame-traversal-process-{kind}")) {
            let detail = frame_traversal_failure(
                servo,
                context.clone(),
                deadline,
                engine_errors,
                multiprocess,
                (failure, recovered),
                mode,
            )?;
            println!("S1 frame-traversal-process-{kind}: PASS ({detail})");
        }
        if case_selected(&format!("frame-view-crash-history-process-{kind}")) {
            let detail = frame_view_crash_history(
                servo,
                context.clone(),
                deadline,
                engine_errors,
                multiprocess,
                (failure, recovered),
                mode,
            )?;
            println!("S1 frame-view-crash-history-process-{kind}: PASS ({detail})");
        }
        if case_selected(&format!("inherited-sandbox-process-{kind}")) {
            let detail = inherited_sandbox_failure(
                servo,
                context.clone(),
                deadline,
                engine_errors,
                multiprocess,
                (failure, recovered),
                mode,
                InheritedSource::Frame,
            )?;
            println!("S1 inherited-sandbox-process-{kind}: PASS ({detail})");
        }
        for (source, name) in [
            (InheritedSource::Link, "link"),
            (InheritedSource::Csp, "csp"),
        ] {
            if case_selected(&format!("inherited-sandbox-{name}-process-{kind}")) {
                let detail = inherited_sandbox_failure(
                    servo,
                    context.clone(),
                    deadline,
                    engine_errors,
                    multiprocess,
                    (failure, recovered),
                    mode,
                    source,
                )?;
                println!("S1 inherited-sandbox-{name}-process-{kind}: PASS ({detail})");
            }
        }
    }
    // The constellation kills a child frame's content process and sends to it before the
    // lifeline can report. The failed send alone recovers the frame.
    if case_selected("frame-send-dead-process") {
        let detail = frame_path_failure(
            servo,
            context.clone(),
            deadline,
            engine_errors,
            multiprocess,
            (failure, recovered),
            FramePath::Loaded,
            ParseFailure::DeadProcessSend,
        )?;
        println!("S1 frame-send-dead-process: PASS ({detail})");
    }
    Ok(())
}

// Case counts of each part. The runner checks each part and the total.
const DOCUMENT_LIFECYCLE_CASES: usize = 55;
const DOCUMENT_FAILURE_CASES: usize = 22;
const FRAME_CORE_CASES: usize = 12;
const FRAME_JAVASCRIPT_URL_CASES: usize = 13;
const FRAME_PATH_CORE_CASES: usize = 12;
const FRAME_PATH_RESULT_CASES: usize = 16;
const PROCESS_CORE_CASES: usize = 38;
const PROCESS_NESTED_CASES: usize = 49;

// A negative control runs one case alone (`run_document_scope.py --controls`). It names the case in
// S1_ONLY_CASE. Then every case of the part that has a `case_selected` gate is skipped except that
// one, and the part prints an isolated summary in place of its case count, so a normal run's
// check cannot accept it. Without the variable every gate is open and a part runs as before.
// Only the parts whose cases are one helper call each have gates: the four frame parts and
// processes-nested.
fn only_case() -> Option<&'static str> {
    static ONLY: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    ONLY.get_or_init(|| {
        std::env::var("S1_ONLY_CASE")
            .ok()
            .filter(|name| !name.is_empty())
    })
    .as_deref()
}

thread_local! {
    static ISOLATED_CASE_RAN: Cell<bool> = const { Cell::new(false) };
}

fn case_selected(name: &str) -> bool {
    match only_case() {
        None => true,
        Some(only) if only == name => {
            ISOLATED_CASE_RAN.set(true);
            true
        }
        Some(_) => false,
    }
}

enum ScopePart {
    FramesCore,
    FramesJavaScriptUrl,
    FramePathsCore,
    FramePathsResults,
    ProcessesCore,
    ProcessesNested,
}

// Each part runs in its own engine process, so each part has its own deadline.
pub(super) fn run(multiprocess: bool, part: Option<&str>) -> Result<()> {
    if let Some(only) = only_case() {
        ensure!(
            matches!(
                part,
                Some(
                    "frames-core"
                        | "frames-javascript-url"
                        | "frame-paths-core"
                        | "frame-paths-results"
                        | "processes-nested"
                )
            ),
            "S1_ONLY_CASE ({only}) isolates a case of a frame part or processes-nested only"
        );
    }
    match part {
        Some("documents-lifecycle") => run_documents_lifecycle(multiprocess),
        Some("documents-failures") => run_documents_failures(multiprocess),
        Some("frames-core") => run_part(multiprocess, ScopePart::FramesCore),
        Some("frames-javascript-url") => run_part(multiprocess, ScopePart::FramesJavaScriptUrl),
        Some("frame-paths-core") => run_part(multiprocess, ScopePart::FramePathsCore),
        Some("frame-paths-results") => run_part(multiprocess, ScopePart::FramePathsResults),
        Some("processes-core") if multiprocess => run_part(multiprocess, ScopePart::ProcessesCore),
        Some("processes-nested") if multiprocess => {
            run_part(multiprocess, ScopePart::ProcessesNested)
        }
        Some("processes-core" | "processes-nested") => {
            anyhow::bail!("The processes parts require multiprocess mode")
        }
        _ => anyhow::bail!(
            "Select a document-scope part: documents-lifecycle, documents-failures, frames-core, \
             frames-javascript-url, frame-paths-core, frame-paths-results, processes-core, or \
             processes-nested"
        ),
    }
}

// A fresh view at the fixture origin is the independent survivor that each case checks.
fn run_part(multiprocess: bool, part: ScopePart) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(if multiprocess { 80 } else { 30 });
    let (context, servo) = start(multiprocess)?;
    // Engine errors are observations only. A case asserts on them only where it says so.
    let engine_errors = Rc::new(BackendErrors::default());
    servo.set_delegate(engine_errors.clone());
    let survivor_delegate = Rc::new(Delegate::default());
    let survivor = WebViewBuilder::new(&servo, context.clone())
        .url(url::Url::parse(&format!("{ORIGIN}/independent-survivor"))?)
        .delegate(survivor_delegate.clone())
        .build();
    survivor.show();
    drive_until(&servo, deadline, || survivor_delegate.loads.get() > 0)?;
    let survivor_document = identity(&servo, &survivor, deadline)?;
    let (name, count) = match part {
        ScopePart::FramesCore => {
            frame_core_cases(
                &servo,
                context,
                deadline,
                &engine_errors,
                multiprocess,
                (&survivor, survivor_document),
            )?;
            ("frames-core", FRAME_CORE_CASES)
        }
        ScopePart::FramesJavaScriptUrl => {
            frame_javascript_url_cases(
                &servo,
                context,
                deadline,
                &engine_errors,
                multiprocess,
                (&survivor, survivor_document),
            )?;
            ("frames-javascript-url", FRAME_JAVASCRIPT_URL_CASES)
        }
        ScopePart::FramePathsCore => {
            frame_path_core_cases(
                &servo,
                context,
                deadline,
                &engine_errors,
                multiprocess,
                (&survivor, survivor_document),
            )?;
            ("frame-paths-core", FRAME_PATH_CORE_CASES)
        }
        ScopePart::FramePathsResults => {
            frame_path_result_cases(
                &servo,
                context,
                deadline,
                &engine_errors,
                multiprocess,
                (&survivor, survivor_document),
            )?;
            ("frame-paths-results", FRAME_PATH_RESULT_CASES)
        }
        ScopePart::ProcessesCore => {
            process_core_cases(
                &servo,
                context,
                deadline,
                &engine_errors,
                (&survivor, &survivor_delegate, survivor_document),
            )?;
            ("processes-core", PROCESS_CORE_CASES)
        }
        ScopePart::ProcessesNested => {
            process_nested_cases(
                &servo,
                context,
                deadline,
                &engine_errors,
                (&survivor, survivor_document),
            )?;
            ("processes-nested", PROCESS_NESTED_CASES)
        }
    };
    ensure!(
        survivor_delegate.active.get() == Some(survivor_document)
            && !survivor_delegate.crashed.get(),
        "The {name} part revoked the independent survivor"
    );
    no_frame_notice("independent survivor", &survivor_delegate)?;
    text(
        scoped(
            &servo,
            &survivor,
            deadline,
            survivor_document,
            "'part-survivor'",
        )?,
        survivor_document,
        "part-survivor",
    )?;
    servo.start_shutdown_for_document_scope_probe();
    drive_until(&servo, deadline, || {
        servo.shutdown_complete_for_document_scope_probe()
    })?;
    if let Some(only) = only_case() {
        ensure!(
            ISOLATED_CASE_RAN.get(),
            "The {name} part has no case named {only}"
        );
        println!("S1 document-scope {name}: PASS (isolated case {only}; no case count)");
        return Ok(());
    }
    println!(
        "S1 document-scope {name}: PASS ({count} cases; experimental lifecycle and host gate)"
    );
    Ok(())
}

#[derive(Default)]
struct BackendErrors(RefCell<Vec<String>>);
impl ServoDelegate for BackendErrors {
    fn notify_error(&self, error: ServoError) {
        self.0.borrow_mut().push(format!("{error:?}"));
    }
}

// Backend loss ends the engine, so this audit needs its own process and engine.
pub(super) fn run_backend(multiprocess: bool) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(if multiprocess { 60 } else { 25 });
    let (context, servo) = start(multiprocess)?;
    let errors = Rc::new(BackendErrors::default());
    servo.set_delegate(errors.clone());
    let delegate = Rc::new(Delegate::default());
    let view = WebViewBuilder::new(&servo, context.clone())
        .url(url::Url::parse(&format!("{ORIGIN}/backend"))?)
        .delegate(delegate.clone())
        .build();
    let other_delegate = Rc::new(Delegate::default());
    let other = WebViewBuilder::new(&servo, context)
        .url(url::Url::parse(&format!("{ORIGIN}/backend-other"))?)
        .delegate(other_delegate.clone())
        .build();
    drive_until(&servo, deadline, || {
        delegate.loads.get() > 0 && other_delegate.loads.get() > 0
    })?;
    let document = identity(&servo, &view, deadline)?;
    let other_document = identity(&servo, &other, deadline)?;
    ensure!(
        other_delegate.active.get() == Some(other_document),
        "Second view activation missing"
    );
    let ticket = delegate.ticket(document)?;
    let reply = scoped(&servo, &view, deadline, document, "'before-backend-loss'")?;
    ensure!(reply.is_ok(), "Backend loss control failed");
    // The paused script thread cannot answer before the constellation unwinds.
    // The constellation forwards all eight requests before it reads the crash message.
    let mut crashed = Instant::now();
    let audit = view.with_paused_script_for_document_scope_probe(|| {
        let audit = CleanupAudit::queue(&view, Some(document), &delegate, true);
        crashed = Instant::now();
        servo.crash_constellation_for_document_scope_probe();
        audit
    });
    ensure!(
        view.pending_evaluations_for_document_scope_probe() == 8,
        "Backend loss fixture did not retain eight callbacks"
    );
    // Send no further work. Only the closed constellation channel can trigger cleanup.
    drive_until(
        &servo,
        deadline.min(Instant::now() + Duration::from_secs(5)),
        || audit.calls.get() == 8,
    )
    .map_err(|error| {
        anyhow::anyhow!(
            "Backend loss cleanup failed: {error}; active={:?}, pending={}, calls={}, errors={:?}",
            delegate.active.get(),
            view.pending_evaluations_for_document_scope_probe(),
            audit.calls.get(),
            errors.0.borrow()
        )
    })?;
    let cleanup = crashed.elapsed();
    audit.check()?;
    ensure!(
        other_delegate.active.get().is_none(),
        "Backend loss left another view active"
    );
    ensure!(
        view.pending_evaluations_for_document_scope_probe() == 0,
        "Backend loss retained callbacks"
    );
    delegate.reject(ticket, reply)?;
    // Admission after loss fails synchronously and retains no callback.
    let (sender, after) = mpsc::channel();
    view.evaluate_javascript_in_document(document, "'after-backend-loss'", move |result| {
        let _ = sender.send(result);
    });
    stale(after.try_recv()?)?;
    let (sender, legacy) = mpsc::channel();
    other.evaluate_javascript("'after-backend-loss'", move |result| {
        let _ = sender.send(result);
    });
    ensure!(
        matches!(
            legacy.try_recv()?,
            Err(JavaScriptEvaluationError::StaleDocument)
        ),
        "Legacy evaluator admitted work after backend loss"
    );
    ensure!(
        view.pending_evaluations_for_document_scope_probe() == 0
            && other.pending_evaluations_for_document_scope_probe() == 0
            && audit.calls.get() == 8,
        "Backend loss admitted or repeated callbacks"
    );
    println!(
        "S1 backend-disconnection: PASS (constellation unwind, 2 views revoked, 8 callbacks released, admission closed; cleanup after {} ms)",
        cleanup.as_millis()
    );

    // The destructor previously waited for a completion message that a lost constellation cannot send.
    // Check completion after the destructor so that the watchdog reports that wait directly.
    for _ in 0..10 {
        servo.spin_event_loop();
    }
    let complete = servo.shutdown_complete_for_document_scope_probe();
    let (finished, watchdog) = mpsc::channel::<()>();
    let watchdog = thread::spawn(move || {
        if watchdog.recv_timeout(Duration::from_secs(5)) == Err(mpsc::RecvTimeoutError::Timeout) {
            eprintln!("Engine drop waited for the lost constellation");
            std::process::exit(1);
        }
    });
    let dropping = Instant::now();
    drop((view, other));
    drop(servo);
    let _ = finished.send(());
    let _ = watchdog.join();
    ensure!(complete, "Backend loss left engine shutdown incomplete");
    ensure!(
        errors.0.borrow().as_slice() == ["LostConnectionWithBackend"],
        "Expected one backend loss report: {:?}",
        errors.0.borrow()
    );
    println!(
        "S1 drop-after-backend-loss: PASS (local shutdown completion, one loss report, destructor returned after {} ms)",
        dropping.elapsed().as_millis()
    );
    println!("S1 backend-loss prototype: PASS (2 cases; constellation unwind)");
    Ok(())
}

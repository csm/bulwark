# P3.1 mechanism evaluation

Status: initial probes and contract drafts complete, 2026-11-22. P3.1 remains open on the prerequisites listed here.
The owner authorized P3.1 after preparation of the [Phase 3 draft plan](phase-3-plan.md).
That instruction starts the mechanism work. It does not settle the remaining scope decisions by itself.

The baseline is `main` at `b9b0ded`, with accepted Phase 2 product source at `cf3e6be`.
Servo remains at `0.7.0`. Clojurust moved from `540e4218` to `50dbee1116af5ee2903decf4461c24b19067de2e` on 2026-12-07 (owner decision).
This checkpoint adds diagnostic examples, local fixtures, an E4 contract mode, and documentation.
The installed product natives, engine behavior, capability policy, dependency pins, and transport limits do not change.

## Results

| Mechanism | Evidence | Disposition |
|---|---|---|
| Product DOM round trip | Two sequential DOM requests pass through the existing native table, product bridge, runtime worker, and real Servo. Both evaluator modes pass. | Channel works. Structured handles and C6 remain pending. |
| Document replacement | Replacement clears a page-local node slot. The first probe also reproduced stale `Complete` status immediately after navigation admission. | JavaScript slots and host load status do not establish authenticated document identity. |
| Deferred navigation | A retained `NavigationRequest` leaves the old document active. Page timers progress. Explicit allow and deny produce the expected results. | Public pinned API supports asynchronous decisions. |
| Deferred resources | A retained `WebResourceLoad` keeps a fetch pending. A later response completes it. Explicit cancellation reaches the page's rejection handler. | Public pinned API supports deferred response and block decisions. |
| Source-frame provenance | The top document and its same-origin iframe issue the same fetch with referrers suppressed. Their complete public request metadata is identical. | Resource interception cannot authenticate the source frame or document. |
| Protocol-source provenance | The custom protocol receives distinct pipelines for top, same-origin, remote, and sandboxed-frame fetches. Client origins and nested-frame status remain distinct. | Public API candidate exists. Current-document binding and obsolete-message rejection remain pending. |
| Observer transport | A 500-mutation burst retains 64 records and terminal overflow. A second drain has no repeated records and retains the overflow result. | Bounded request/reply drain is a viable prototype. Product scheduling remains pending. |
| Agent integrity | Page JavaScript replaces the agent and returns an unauthenticated successful batch. | Agent data provides no host authority or authenticated lifecycle evidence. |
| Restricted evaluation | An empty-capability namespace navigates through a direct native, uses a captured native after await, mutates trusted state, and reads a local fixture. | Namespace-only restriction fails in both evaluator modes. No restricted loader is exposed. |
| Local custom protocol | A public `ProtocolHandler` serves `bulwark://` HTML. Switching back preserves the hidden web document. The custom page reports `origin=null` and no `navigator.servo`. | One-visible-view rendering works in software. Privileged bridge, physical input, and the D6 clarification remain pending. |

Every successful product probe joins its runtime worker.
All pages are local files or intercepted fixtures. The probes require no remote websites or services.
The first Servo run inside the coding agent's execution environment failed during macOS rendering initialization, because that environment has no window-server access.
These graphics runs require native macOS graphics and window-server access. Run them on the host.
Do not change or attempt to circumvent the agent's execution environment.
If that access is unavailable, complete static checks and leave the graphical execution commands for the owner.
Servo emitted its previously observed GL texture warning. Debug linking also emitted a compact-unwind size warning.
Neither warning changed a probe assertion.

## Product-channel latency

Hardware: Apple M3 Max, 16 CPU cores, 48 GB RAM.
Software: macOS 26.5.2, Rust 1.97.1, single-process Servo 0.7.0, software rendering.
The product worker and engine retain their separate threads.
The example has no profile load, init file, nREPL, or live-site traffic.

Timing starts in Clojure before the query request and ends after the text result returns to Clojure.
It includes two sequential native futures, engine requests, callbacks, bridge transfers, and Clojure result assertions.
Each run uses 20 warmup operations and 200 measured operations.
The query stores one heading in a page-local slot. The text request reads that slot.
This prototype has no native node registry, JSON result schema, or public `bulwark.dom` API.
These timings do not establish C6 or a latency guarantee.

| Build | Evaluator | p50 | p95 | Maximum |
|---|---|---|---|---|
| Debug | Tiered | 0.404125 ms | 0.426292 ms | 0.484584 ms |
| Debug | TreeWalk | 0.397375 ms | 0.417667 ms | 0.471000 ms |
| Release | Tiered | 0.098083 ms | 0.145000 ms | 0.225416 ms |
| Release | TreeWalk | 0.120917 ms | 0.149250 ms | 0.180917 ms |
| Release, final protocol run | Tiered | 0.095333 ms | 0.130125 ms | 0.155125 ms |
| Release, final protocol run | TreeWalk | 0.090500 ms | 0.100083 ms | 0.112000 ms |

The final E4 baseline uses the debug engine-only binary.
Its trivial-call p50 is 49.875 µs. Its 5,000-element subtree p50 is 22.677250 ms.
The subtree contains 232,781 UTF-8 bytes and passes the original content assertions.
The original intercepted Unicode message and acknowledgement also pass.
The release runner uses the release product example and the debug E4 binary. It does not imply a release E4 measurement.

Raw timing samples, binary/source hashes, and final case results are retained in the [evidence file](../experiments/phase3/evidence-2026-11-22.json).
Final local logs reside under `target/phase3-final-evidence/`.
The first release run remains under `target/phase3-evidence-release/`.
The earlier successful debug product run resides under `target/phase3-evidence/`.

## Navigation race and source audit

The initial DOM fixture awaited a successful navigation reply and then inspected `webview-info` until its status was `:complete`.
Both modes reached the subsequent assertion before the old page-local node slot disappeared.
Their retained logs report `Replacement unexpectedly retained the old page slot`.
The failed run remains under `target/phase3-evidence-initial/`.

Pinned `WebView::load` sends `LoadUrl` without synchronously changing the view's load status.
Therefore, the next information reply can still describe the old complete document.
The corrected diagnostic waits for a marker that the replacement fixture sets during parsing.
The marker is an assertion barrier for this controlled fixture. It does not authenticate arbitrary web content.
No production wait, deadline, or assertion changed.

Pinned-source inspection identifies the following constraints:

| Pinned source | Observation |
|---|---|
| `servo/webview.rs`: `evaluate_javascript` | The public request supplies a webview and script, without an expected document token. |
| `servo/javascript_evaluator.rs`: `evaluate` and `finish_evaluation` | The callback receives a result correlated by evaluation id, without source-document metadata. |
| `servo-constellation/constellation.rs`: `handle_evaluate_javascript` | The constellation selects the active pipeline when it handles the message. The embedder cannot bind an expected pipeline through the public API. |
| `servo-script/event_loop/script_thread.rs`: `handle_evaluate_javascript` | Script execution uses that internal pipeline. This internal identity does not reach the public callback. |
| `servo-embedder-traits/lib.rs`: `WebResourceRequest` | Public fields contain target URL, method, headers, destination, referrer, main-frame destination flag, and redirect flag. They omit source-document identity. |
| `servo/webview_delegate.rs`: `NavigationRequest` | The target URL is public. The pipeline is private. Allow and deny exist, while frame-preserving redirect does not. Dropping the request allows navigation. |
| `servo/webview_delegate.rs`: `WebResourceLoad` | Interception can replace a response or cancel it. It has no outbound URL, method, or header replacement operation. Dropping the load permits normal continuation. |
| `servo/lib.rs`: `protocol_handler` | Public reexports supply the handler, request, response, and timing types. Custom protocol HTML needs no direct dependency on Servo component crates. |
| `servo-net-traits/request.rs`: `Request` and `RequestClient` | The custom handler receives source pipeline, target view, client origin, and nested-frame status that ordinary interception omits. |
| `servo-script/fetch/fetch.rs`: `with_global_scope` | The fetch builder attaches the source global's pipeline and request client. The final protocol probe checks those fields across four source contexts. |
| `cljrs-runtime/runtime.rs`: `RuntimeBuilder::build` | Default construction registers core builtins. A new default runtime alone does not establish a restricted evaluator. |
| `cljrs-runtime/env/policy.rs`: transaction policy | The current policy rejects `await`, namespace changes, and selected effects. It does not provide the required asynchronous extension profile. |
| `bulwark-runtime/src/native.rs`: `install` | Product closures capture the bridge client and accept calls without an extension-principal check. Shared globals expose those closures across namespaces. |

These observations refer to the installed exact pins, rather than current upstream branches.
No pin update or upstream fix is claimed here.

## Required upstream and integration contracts

S1, S3, and R1 identify gaps in the current public integration.
S2 has a public protocol-handler candidate and needs further integration evidence before an upstream change becomes necessary.

### S1: Engine document identity and scoped evaluation

The engine must expose an opaque document identity with top-frame activation and revocation notifications.
DOM-ready and load-complete notifications must carry that identity and distinguish the top document from frames.
An evaluation request must accept an expected identity and reject a mismatch before JavaScript execution.
The callback must return the identity that actually executed the script.
The identity must distinguish reloads, redirects, replacement, and history activation.
The API must define same-document navigation and initial `about:blank` behavior.
It must also define handle behavior after `document.open` and other script-driven document resets.

Required regression evidence includes:

1. Queue a mutation for document A, then activate document B before execution.
2. Assert that the mutation neither runs in B nor returns a successful result for B.
3. Deliver A's callback after replacement and assert that no host node handle is allocated.
4. Repeat with reload, history, redirects, failed load, close, and crash.
5. Assert the documented identity behavior for fragments and `pushState`.

This contract gates restricted read-only DOM results as well as mutation. Incorrect document scope can disclose another document's data.

### S2: Protocol message provenance and current-document binding

Page-to-host messages must include engine-authenticated source view, document, frame, origin, and top-frame status.
The public custom-protocol request already supplies source pipeline, target view, client origin, and nested-frame status in the four-context probe.
It remains a candidate channel, rather than a privileged bridge.
The origin must describe the sender, rather than the requested destination or a payload claim.
Source identity must remain attached to queued messages after replacement.
The public API must distinguish opaque origins without treating every serialized `null` origin as equivalent.

The final probe covers top, same-origin, remote, and sandboxed-frame source metadata.
Required authorization regressions still cover ordinary pages, copied messages, redirects, replacement, and obsolete documents.
The host must connect the source pipeline to the current instance's document identity from S1.
If that binding works through the public interface, S2 needs no separate source-metadata patch.
A registered custom scheme alone cannot satisfy those checks.
This contract gates the privileged action bridge. Untrusted subscription data can still use a nonprivileged drain channel.

### S3: Navigation redirect and outbound request rewrite

A redirect mechanism must retain the original navigation target, including an iframe target.
It must document method, request-body, referrer, history, and redirect-loop behavior.
A resource rewrite mechanism must apply checked URL, method, and header changes to the actual outbound request.
Changing a public metadata copy or replacement response URL is insufficient.

Required regressions cover top-level and iframe links, forms, script navigation, POST bodies, redirects, and target-scope enforcement.
Deferred allow/deny and response substitution can use the current public responders.
Full redirect/rewrite semantics remain gated by this contract or an explicit scope decision.

### R1: Evaluator authority across asynchronous work

The runtime must attach opaque host authority to each evaluation context and continuation.
Native calls must consult caller authority even through aliases, higher-order calls, trusted helpers, and `eval`.
Spawned tasks, parked fibers, timers, callbacks, and command dispatch must retain the originating authority.
Interleaved principals must not inherit one another's grants.

The restriction must also prevent trusted-global mutation and uncontrolled filesystem, process, loader, interop, and concurrency effects.
The API must define namespace visibility, callback ownership, revocation, and structured denial errors.
TreeWalk, Tiered, and any supported AOT path require equivalent enforcement at their final effect boundaries.
The host cannot implement this contract with a caller-supplied map or namespace prefix.

Required regressions convert the current counterexamples into denials and add interleaved restricted/trusted fibers, nested helpers, and cancellation.
A separately restricted runtime remains an alternative only after its complete effect surface passes those checks.
General isolate infrastructure is outside this checkpoint. The existing shared trusted runtime remains unchanged.

## Contract and scope disposition

The [native contract draft](phase-3-contracts.md) proposes operations, structured errors, ownership, and bounds.
The [trust ADR](adr/0007-phase-3-trust-boundaries.md) keeps agent data separate from host authority.
The [events ADR](adr/0008-phase-3-events-and-decisions.md) proposes bounded drains and explicit responder cleanup.
All three documents remain proposals until their mechanisms and applicable owner decisions pass review.

The proposed global node cap is 16,384, with explicit release and per-document/principal limits.
Native registry and retained-node memory measurements remain pending because this checkpoint adds no node registry.
The proposed drain scheduler also needs idle-CPU, fair-admission, payload, and hostile-agent checks.
The probe's 64-record cap alone does not satisfy those product requirements.

The custom-protocol result supports a D6 clarification for one visible Servo buffer.
It does not pass E5 or authorize simultaneous visible web splits.
The owner must still settle that clarification, extension format, reader tasks, grant procedure, and ordinary-traffic timeout policy.
The small Linux investigation remains deferred.

P3.2 cannot claim document-scoped restricted DOM access until S1 and the relevant authority mechanism exist.
P3.4 remains gated by R1. The P3.7 bridge remains gated by S2 and the D6 disposition.
P3.5 can use deferred allow/deny, while its complete redirect/rewrite API depends on S3.
The next mechanism work targets scoped engine evaluation, evaluator authority, and protocol-source binding, with the listed regressions.

The document scope follow-up adds an isolated Servo patch and 99 shared regression cases. [Document scope follow-up](phase-3-document-scope.md)
The parser-time open, parser-active open, cross-origin history, and `srcdoc` replacement cases passed natively in both modes. Each has a negative control.
The page timer, loading child, and parser-blocking open cases passed natively in both modes, with no negative control. [Page timer open](phase-3-document-scope.md#page-timer-open) [Loading child open](phase-3-document-scope.md#loading-child-open) [Parser-blocking open](phase-3-document-scope.md#parser-blocking-open)
Multiprocess mode adds seventy-one cases, for unexpected content-process exit, forced termination of a fixture-owned child process, shared-process teardown, pending-process failure, process loss during parsing, process loss of a child frame's pending pipeline, process loss in three more frame paths, process loss of a group of sibling frames and of a frame inside a failed frame, a send that reaches a killed content process before the lifeline, process loss of a frame in an inactive parent, process loss of a child frame that has started its own navigation, process loss of a child frame whose own next navigation waits in the top-level document's event loop, process loss of a frame whose sibling's navigation waits there, process loss of a frame whose sibling's navigation waits in the frame's own event loop, process loss of a frame whose sibling's navigation waits in a third event loop, process loss of a frame whose current document is a `javascript:` URL result, process loss of a frame whose history holds a `javascript:` URL result as an inactive entry, process loss of a pending traversal inside a frame, process loss of a frame that closes with a failed parent in another event loop, process loss of a frame inside one or two healthy frames, process loss of a frame in a parent that is a future history entry, process loss of a whole view that has a frame in history, and process loss of a popup that inherited a sandboxed frame's flags, including a popup from a `target=_blank` link in a sandboxed frame and a popup from a document with a Content-Security-Policy `sandbox` directive.
Both modes run three shared parts. Multiprocess mode runs one additional part. Each part runs in its own engine process.
The prototype checks document incarnations at execution and after serialization.
Lifecycle snapshots identify the top document and invalidate obsolete replies at a host allocation check.
History reactivation receives a fresh incarnation before script resumes.
One upstream exception is changed by the patch (step 44, the owner's 2026-12-17 decision): back to a popup's initial `about:blank` after a same-site embedder load. The load pushes an entry and reuses the initial document's window, so the script thread can no longer find the old document, and upstream's back left the host with only the old identity and `WebViewNotReady`. The patch discards the entry when the window is reused (the script thread sends `DiscardDocument` for the old pipeline after the new pipeline's activation, for top-level browsing contexts), so back rebuilds an empty `about:blank` in a new pipeline with a fresh identity that the host can read. [Back to a popup's initial about:blank](phase-3-document-scope.md#back-to-a-popups-initial-aboutblank-after-a-same-site-load)
Redirects use a local HTTP fixture. Failed loads, close, nested frames, host cancellation, and injected crash recovery have dedicated cases.
The actual script-thread unwind releases eight queued callbacks and accepts new work after recovery.
JavaScript URLs and script-created initial documents have dedicated cases.
Final handle release revokes host scope and pending callbacks synchronously.
Explicit shutdown releases callback captures, breaks a retained-view cycle, and rejects new evaluation before the engine stops.
The callback audit found that one panic skipped terminal delivery to the rest of a revoked batch.
The prototype now attempts every terminal callback before it resumes the first panic.
Five new cases cover result delivery, lifecycle revocation, final release, release during a host unwind, and shutdown.
The delegate audit found the same defect when a host revocation handler panicked.
The prototype now attempts every delegate notification and terminal callback before it resumes the first panic.
Four new cases cover lifecycle revocation, final release, release during a host unwind, and shutdown with two views.
Queued execution cancellation now closes a private permit before callback delivery.
Three new cases cover queued mutations, cancellation after execution, and callback panics.
A per-script-thread watcher now interrupts running JavaScript when its permit closes.
Four new cases cover a running loop, a serialization getter, scheduled work, and an uninterrupted control.
Interruption cannot undo earlier effects or revoke promise reactions and timers that the script already scheduled. The owner's 2026-11-30 decision accepts that, and two further cases check that interruption revokes only the interrupted evaluation's host callback and reply.
One more case closes the permit through lifecycle revocation: a cross-site document activates while a scoped evaluation runs, the callback receives `StaleDocument`, and the watcher interrupts the loop.
Another case closes it by the close of a view and by the release of its last handle: a popup's evaluation spins in its opener's script thread, and the opener answers before the loop's end time.
A last case checks the other side: when the opener of such a popup closes or is released, the revocation takes only the opener's own evaluations, so the popup's evaluation runs to its end and delivers its result.
One more case runs the close and the release with the loop in a result getter, during serialization: the revocation reaches it the same way, because the host never distinguishes execution from serialization.
A final case closes a popup's view and releases its last handle while the opener's evaluation spins: the revocation takes only the popup's evaluations, so the opener's evaluation runs to its end, and an evaluation queued in the popup behind the loop receives `StaleDocument` and never runs.
The close case failed once in 54 multiprocess runs of its part (step 31). An instrumented scratch build did not reproduce the failure in 220 runs, so the cause is not established and the mechanism is unchanged (see [Close-case flake diagnosis](phase-3-document-scope.md#close-case-flake-diagnosis)).
Both process modes pass queued cancellation and active interruption.
The process audit found that child reaping alone left host scope and callbacks live until another send failed.
The experimental patch now connects the process lifeline to scope revocation and callback cleanup.
Its exit and kill fixtures check eight pending callbacks, retained replies, recovery, and an independent surviving view.
The backend loss audit found that constellation loss left host scope and callbacks live and made the engine destructor wait forever.
The experimental patch now revokes every view and callback when the constellation channel closes, then finishes shutdown locally.
A separate engine process checks an actual constellation unwind in both process modes.
Script-thread unwinds before document construction now cover a new view and a pending cross-site navigation.
A new view that fails before its first document cannot recover, and evaluation fails with `InternalError`.
A failed pending navigation replaces the healthy active document with a crash document after revocation.
Child exit and kill before construction were silent, because the lifeline did not treat pending pipelines as live.
A live view also kept a stale pending change and could not navigate again. The patch now treats pending pipelines as live.
Crash recovery left history entries on closed pipelines, so back and forward wedged the view.
The patch now marks those entries for reload before recovery closes them. Reload, back, forward, and a new URL recover.
The patch now covers `servo-net`, so embedder interception cannot replace Servo's crash error page.
Reload from that page inherited its sandboxing. The patch now reloads the failed document's original load instead.
The crash page's load data carries the original sandboxing flags, so reload also works after history rebuilds the page.
Reload dropped sandboxing that a popup inherited from a sandboxed frame, and so did back to a page that recovery closed.
The load data now also stores the target snapshot sandboxing flags, and reload and the rebuilt top-level entry restore them.
Script-thread unwinds after response headers cover a top-level document before its DOM exists and while its parser is blocked.
Late response data after either failure reaches no live document, and reload and a new URL recover.
Script-thread unwinds also cover `about:blank`, a same-thread `srcdoc` child, `document.write`, and `document.open()` construction.
A crash document at `about:blank` is blank, has the origin `null`, and runs inserted scripts, because Servo's synchronous load ignores the crash details.
Crash recovery of a `javascript:` URL document rendered its result again, with its real origin and running scripts.
The patch now drops that result from the crash load. The crash document is Servo's error page, and reload fetches the document's URL.
Script-thread unwinds, child exit, and child kill now cover a parsing cross-site document and a parsing cross-site subframe in their own event loops.
A script-thread unwind also covers a parsing sandboxed `srcdoc` child, which Servo always places in a new event loop.
Servo activates a top-level document at its response headers, so no pending top-level document parses.
Child exit and kill also cover the parsing sandboxed `srcdoc` child.
Script-thread unwinds, child exit, and child kill now cover a child frame's pending navigation before its response headers.
The pending pipeline shares the parent's event loop, joins a child-site popup's event loop, or runs alone in a new event loop.
Upstream recovery replaced the whole view after a child frame's failure, including a healthy parent in another event loop.
The patch now keeps such a parent's document and scope. Only the failed frame shows Servo's error page.
A view whose own top-level document ran in the failed event loop still fails, so one failure can notify several views.
A frame's crash load always fetches the error page, so a `srcdoc` frame does not render its markup again.
Containment also holds for a frame's first navigation, a failed frame with a healthy pending navigation, and frame history after the failure.
These paths need no engine change. Back inside the frame rebuilds a closed history entry, and forward restores the error page.
A frame's error page that itself fails is not recovered again, as the top-level path does not recover its crash page. The frame gets the notice and no crash load, and its history entry is marked for reload, so that back rebuilds an error page. The frame stays empty until its parent navigates it or the view reloads.
The same holds when the top-level parent is itself a `javascript:` URL result: recovery of the frame never reads the parent's load data, so the result renders once and is not rendered again by the frame's recovery, back, or forward.
It holds too when the top-level parent is a popup's initial `about:blank` that script filled: the parent pipeline stays alive in its opener's event loop, and back after a top-level load reactivates it, so its load data, which cannot rebuild the frame, is never used.
It holds too when the parent of the failed frame is itself a frame at `about:blank`, initial or navigated there under a sandbox that keeps its origin: that frame keeps its document through the failure, traversal inside the inner frame, and a top-level load and back.
A contained failure now sends one frame failure notice for the surviving view. The notice revokes nothing.
The notice names each failed frame by a path from the document that holds the frame tree, which can be an inactive back or forward entry. The path grants no scope.
A failed send to a frame's pipeline now stays inside that frame. Servo's send-error path had replaced the whole view.
Crash recovery now removes an inactive `javascript:` URL history entry, so back and forward cannot render its result again.
Other construction failures and remaining replacement paths stay open.
Shared-process fixtures cover close, exit, kill, and one ordered close-kill race for views in one child.
That race found crash recovery for a closed view. The patch now ignores views that the constellation no longer holds.
Kills outside a barrier and other teardown orders still need dedicated evidence.
The reset case also proves that S2 cannot bind the current incarnation through pipeline equality alone.
Product pins and installed behavior remain unchanged.

## Reproduction and checks

Build the probes:

```sh
cargo build --locked -p bulwark-experiment-e4 --features servo
cargo build --locked -p bulwark-shell --no-default-features --features servo --example phase3
cargo build --locked --release -p bulwark-shell --no-default-features --features servo --example phase3
```

Run the local checks with independent 35-second process deadlines:

```sh
python3 experiments/run_phase3.py
python3 experiments/run_phase3.py --binary target/release/examples/phase3 --output target/phase3-evidence-release
```

The runtime-only counterexamples need no graphics services:

```sh
cargo build --locked -p bulwark-shell --no-default-features --example phase3
python3 experiments/run_phase3.py --runtime-only --output target/phase3-authority-evidence
```

The final six-case runner passes both runtime modes, both release DOM modes, the Servo contracts, and the original E4 baseline.
Formatting, portable Clippy, Servo-probe Clippy, and the 61 portable workspace tests pass locally.
Clippy runs with warnings denied. Python syntax and documentation links receive separate checks.
Offline builds and checks use cached dependencies at the exact lockfile revisions.
No remote CI, physical native-input, new AOT, or Linux result is claimed for this checkpoint.

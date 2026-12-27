# P3.1 document scope prototype

Status: experimental S1 slice. The product keeps Servo 0.7.0 and all pinned dependency versions.
The [mechanism contract](phase-3-mechanisms.md#s1-engine-document-identity-and-scoped-evaluation) remains open.

## Mechanism

The [engine patch](../experiments/phase3/patches/servo-0.7-document-scope.patch) adds document scope to the existing evaluation channel.
The identity contains a pipeline and an engine-issued incarnation.
A checked counter allocates each incarnation without reuse within its process.
The pipeline distinguishes different processes. Page data does not supply either field.

`request_document_identity` returns the active top document's identity through an empty script evaluation.
`evaluate_javascript_in_document` carries the expected identity through the constellation to the script thread.
The constellation rejects a different active pipeline.
Immediately before execution, the script thread rejects a different incarnation or an inactive document.
A successful result includes the identity that executed the script.

Document construction and a successful `document.open()` reset allocate fresh incarnations.
Top-document reactivation also allocates a fresh incarnation before script resumes.
This conservative prototype policy prevents an old request from regaining validity after a history round trip.
Fragments and `pushState` preserve the incarnation.
The script thread checks the identity again after result serialization because getters can reset the document.
The constellation also rejects successful replies whose complete identity no longer matches its active document.

The original public evaluation signature remains available for the negative control.
The prototype changes its internal result channel and can reject replies after replacement.
This patch is an experiment against published sources, not an upstream submission or a product dependency override.
The modified engine files retain their MPL-2.0 license headers.

## Lifecycle and host delivery

The experimental delegate receives `DocumentLifecycle` events through the same constellation channel as evaluation replies:

- `Active(Some(identity))` activates a top document and revokes its predecessor.
- `Active(None)` revokes the current top document on close or crash recovery.
- `DomReady(identity)` and `LoadComplete(identity)` identify the top document at those lifecycle points.

A separate [frame failure notice](#frame-failure-notice) reports a failure that stayed inside child frames. It is not a lifecycle event and revokes nothing.

Construction registers the identity before activation.
A reset sends the new incarnation before the engine clears the DOM.
The constellation forwards reset and readiness events only for its current top document.
Events from inactive documents and nested frames cannot change the host's active document.
The constellation deletes identity records when pipelines exit and rejects later reset events from those pipelines.

The probe maintains a host activation generation for each view.
Admission records the current identity and generation in a request ticket.
Delivery checks the ticket, result identity, current activation, and cancellation state before the allocation counter changes.
The counter models the allocation boundary. It is not a node registry or a public DOM API.
History never revives a ticket from an earlier activation.
Repeated snapshots of the same active identity preserve the generation.

The delegate processes events as the embedder drains the channel.
These events do not provide a synchronous snapshot of concurrent engine activity.
A production registry must revoke existing handles on every observed transition and check scope again when operations execute.
The final view handle invokes `notify_document_scope_released` synchronously, without a view argument.
The host delegate must revoke its local state in this notification.
The close probe retains the view handle so it can observe the engine's close notification.

## Pending callbacks and script-thread failure

The evaluator records the view and expected document for each pending callback.
An activation change removes callbacks for obsolete scoped requests.
`Active(None)` removes every pending callback for that view, including unscoped requests.
The delegate receives revocation before those callbacks receive `StaleDocument`.
The evaluator removes callbacks before it calls them, so a callback can submit another request.
Later engine replies for removed requests have no effect.

This cleanup rejects pending results and closes their execution permits.
The script thread rejects a closed permit before execution.
A closed permit also interrupts the evaluation while it runs.
Effects that happened before the interrupt remain in the document.
Terminal callbacks from one revocation have no specified order.

The actual failure fixture sends a diagnostic message that panics on the active script thread.
The fixture enables Servo recovery with `Opts::hard_fail = false`.
It uses `Servo::setup_logging()` and a panic hook that reports through `log::error!`, as the published Servo crash test does.
The engine logger attaches the current event-loop identity and forwards the panic to the constellation.
That path revokes every view whose own top-level document ran in the failed event loop and creates the engine crash document.
A failure inside a child frame of another view stays in that frame, as the [frame failure containment](#frame-failure-containment) section describes.
Before the [crash error page audit](#crash-error-page-audit), the fixture's interceptor replaced that document's error content.
Earlier checkpoints therefore evaluated the failed view's previous URL served again, not Servo's error page.
The fixture requires the unwind notification, eight terminal errors, released callback captures, an empty pending table, and successful recovery.
A retained successful reply from before the unwind must also fail the host allocation check.

This fixture covers a Rust unwind after document construction in both process modes.
The [construction failure audit](#construction-failure-audit) covers unwinds before construction.
The process audit below covers child exit without an unwind.
Aborts, constructor failures, and failures inside the failsafe remain untested.
The report path uses published engine APIs. Only the panic trigger and document-scope mechanisms require the experimental patch.
The default Servo option exits the process on a reported panic, so this recovery result requires the explicit fixture configuration.

## Final handle release and shutdown

The experimental patch removes pending callbacks when the host releases its final view handle.
It calls `notify_document_scope_released` before it returns `StaleDocument` to those callbacks.
No view handle exists for this notification.
Release of an earlier handle preserves the scope and pending callbacks.
Callback removal precedes invocation, so a callback can submit work to a surviving view.

The final-release fixture holds a successful reply across release and rejects it before host allocation.
Eight pending callbacks mix scoped and unscoped evaluation.
A separate callback submits work to a surviving view.
The fixture requires synchronous host revocation, terminal errors, released callback captures, and successful survivor evaluation.
Another fixture releases a new view before the host receives any document activation.
That fixture requires cleanup of eight unscoped callbacks without a known document identity.

The experimental shutdown entry point starts the engine's existing `Exit` path with live view handles.
It closes evaluation admission, removes all pending callbacks, and revokes every retained view before callback delivery.
It rejects reentrant and subsequent evaluation with `StaleDocument` without an evaluator borrow.
Queued lifecycle messages cannot reactivate a stopped engine.
Repeated shutdown admission has no effect.
The engine destructor uses the same cleanup path.

The shutdown fixture retains sixteen callbacks across two views.
One view has an active document.
The other view has no host activation, and only its pending callbacks retain its handles.
Explicit shutdown breaks this ownership cycle and releases the final handle.
The fixture also requires rejection of new work and actual engine shutdown completion.

A pending callback can retain a view or Servo handle and prevent the engine destructor from starting.
The explicit experimental shutdown entry point handles this cycle.
Destructor cleanup alone cannot handle a destructor that ownership prevents from starting.
This entry point is probe instrumentation, not an installed product API.
The prototype closes execution permits for queued and running embedder evaluations.
Unresponsive page tasks outside embedder evaluation remain outside these cleanup checks.
The [backend loss audit](#backend-loss-audit) covers constellation loss in a separate engine.

## Callback unwind audit

The earlier cleanup loop removed all callbacks before delivery.
If one callback panicked, Rust dropped the remaining callbacks without terminal delivery.
Rust dropped their captures even though their terminal handlers never ran.
The new fixture checks callback counts as well as capture release.

The experimental patch catches each callback unwind in a revoked batch.
It attempts every terminal callback before it resumes the first panic.
The host receives scope revocation before the first terminal callback.
The evaluator holds no callback-table borrow during delivery.
If cleanup starts during an existing host unwind, it preserves that outer panic after terminal delivery.
These rules apply to lifecycle revocation, final handle release, and explicit shutdown.

A normal result callback still propagates its panic directly after removal from the pending table.

Five fixtures cover normal results, lifecycle revocation, final release, release during a host unwind, and shutdown.
Each new group contains eight callbacks that panic after they record terminal delivery.
The shutdown fixture also retains the existing sixteen ordinary callbacks and the reentrant admission check.
The fixtures require terminal delivery exactly once, host revocation, capture release, and successful continuation where the engine remains active.
The shutdown fixture requires actual engine shutdown after the embedder catches the panic.

The negative control restores the earlier cleanup loop in the candidate engine.
It fails at lifecycle revocation with `Expected eight terminal callbacks`.
Both existing Servo controls still pass with that loop.

These fixtures use Rust unwinds with string panic payloads.
They do not cover process aborts, panicking panic hooks, panic-payload destructors, or delegate panics.
This experimental policy still needs upstream review before product integration.

## Delegate unwind audit

The callback fix did not cover the host delegate.
Each revocation path removed callbacks from the pending table before it notified the delegate.
If `notify_document_lifecycle` or `notify_document_scope_released` panicked, Rust dropped the removed callbacks without terminal delivery.
During shutdown, one panicking delegate also prevented revocation of the remaining views.

The experimental patch now catches each delegate unwind in these three paths.
Shutdown notifies every retained view before it delivers terminal callbacks.
The first panic propagates to the embedder after delivery. A delegate panic precedes any callback panic in the same batch.
Later panics in that batch are dropped. Cleanup during an existing host unwind still preserves the outer panic.
The ordering rule does not change: the delegate receives revocation before the first terminal callback.

The engine cannot verify host state after a delegate panic.
The host must revoke its local scope before any fallible work in these notifications.
The fixture delegate records revocation and then panics once.
A delegate that panics before it revokes can still admit a retained reply at its own allocation check.

Four fixtures cover these paths:

- Lifecycle revocation on close, with eight panicking callbacks.
  The delegate panic reaches the embedder, all callbacks receive terminal errors, and the close notification follows.
- Final handle release, with eight ordinary callbacks. A surviving view still accepts evaluation.
- Final release during an existing host unwind, with eight panicking callbacks. The outer panic reaches its handler.
- Explicit shutdown, where the delegates of both retained views panic.
  Both views receive revocation, all twenty-five callbacks receive terminal errors, and engine shutdown completes.

The shutdown fixture now propagates a delegate panic. It still requires delivery to its eight panicking callbacks.
Callback-panic propagation without a delegate panic remains covered by the lifecycle and release fixtures.

The negative control restores the three engine files from the callback checkpoint.
It fails at lifecycle revocation with `Expected eight terminal callbacks`.
Both existing Servo controls still pass with those files.
These fixtures do not cover panics in other delegate methods, panic hooks, or panic-payload destructors.

## Shutdown integration review

**Host shutdown order**

1. Close host admission. Reject queued replies at the host allocation check.
2. Keep an independent engine handle. While that handle and the event loop are live, call explicit shutdown.
3. Drive the embedder event loop until shutdown completes.
   If you catch a delegate or terminal callback unwind from explicit shutdown, continue to drive the event loop. [Callback unwind audit](#callback-unwind-audit) [Shutdown fixture](../experiments/e4-dom-channel/src/document_scope.rs#L13069)
4. After shutdown completes, release the remaining host handles.

On revocation in either delegate notification, revoke local tickets and handles before fallible work.
For `notify_document_scope_released`, use the state stored by the delegate because the notification supplies no view handle.
If the host has yet to receive an activation, still revoke the view state during release.
Make repeated revocation harmless.

**Ownership and reentry.** Servo owns the pending callbacks. A strong capture can keep Servo alive directly or through a `WebView`.
The cycle can prevent the engine destructor from starting. The fixture breaks the cycle for a view that only its pending callbacks own.
During final release, a callback can submit evaluation to a surviving view. [Final handle release and shutdown](#final-handle-release-and-shutdown) [Cleanup evidence](../experiments/phase3/document-cleanup-evidence-2026-11-23.json)

Explicit shutdown closes engine admission and sends `Exit`. It removes pending callbacks, which closes their permits.
It then notifies every retained view with `Active(None)` before it delivers `StaleDocument` to the removed callbacks.
During shutdown, reentrant and later evaluation calls receive `StaleDocument` synchronously, with no evaluator borrow or evaluation ID.
Repeated shutdown requests have no effect. The engine ignores queued lifecycle events after shutdown starts. [Engine patch](../experiments/phase3/patches/servo-0.7-document-scope.patch)

**Panic policy.** The prototype catches each unwind so that it can attempt every revocation notification and terminal callback.
If a delegate panics, the prototype resumes the first delegate panic after delivery. If only callbacks panic, it resumes the first callback panic.
The order among views or among terminal callbacks is unspecified. The prototype discards the other panic payloads.
During an existing host unwind, the prototype preserves the outer panic after terminal delivery.
A normal result callback propagates its panic directly after the engine removes it from the pending table. [Callback unwind audit](#callback-unwind-audit) [Delegate unwind audit](#delegate-unwind-audit)

**Open decisions and evidence.** The product needs a shutdown owner, a registry that revokes host scope, and a boundary for handling host panics.
Upstream review must settle the public shutdown API and whether to adopt the prototype's propagation, precedence, and suppression rules.
The fixtures use string panic payloads and delegates that revoke scope before they panic. A panic before local revocation can leave host scope live.
Direct `Servo` captures and explicit shutdown during an existing unwind lack dedicated cases.
Aborts, panics in hooks or payload destructors, and panics in other delegate methods remain outside the evidence. [Callback evidence](../experiments/phase3/document-callback-evidence-2026-11-24.json) [Delegate evidence](../experiments/phase3/document-delegate-evidence-2026-11-24.json)

## Queued execution cancellation

The experimental `evaluate_cancellable_javascript_in_document` method returns a pending evaluation id.
Admission after shutdown returns no id and delivers `StaleDocument` synchronously.
The view can cancel its own pending id through `cancel_javascript_evaluation`.
Cancellation removes the callback, closes its execution permit, and delivers `Cancelled` synchronously.
The callback runs without an evaluator borrow. A callback panic propagates after removal and permit closure.
Repeated, revoked, and foreign-view cancellation attempts return false.
A request whose callback already ran also returns false.
Cancellation preserves the active document and its host generation.

Each pending evaluation retains the sender of a private channel from Servo's generic transport.
The request carries the receiver through the constellation to the script thread.
The script thread requires an open, empty channel immediately before JavaScript execution.
A closed channel or transport error rejects execution. Later closure interrupts execution or result serialization.
Callback removal also closes the permit during lifecycle revocation, final release, and shutdown.
The prototype does not queue a cancellation message behind the JavaScript that it must cancel.

Cancellation cannot undo an existing mutation.
The [interruption section](#active-javascript-interruption) describes cancellation after the execution check.
The host removes the callback before terminal delivery, so later engine replies cannot deliver it twice.
Replies that already reached a host queue still need the host ticket's cancellation check before allocation.
The channel uses Servo's generic transport.
The original cancellation checkpoint covers its single-process backend. The process audit below adds multiprocess evidence.
Channel allocation failure remains untested.
This experimental contract needs upstream review before product integration.

Three new fixtures use a script-thread barrier with a five-second deadline.
The barrier releases on normal return or host unwind and requires no page timer or busy loop.
The queued fixture cancels a mutation while the receiving thread waits at the barrier.
It requires an unchanged mutation counter, one terminal callback, released captures, and successful reentrant evaluation.
It also rejects foreign-view and repeated cancellation without changing the active document.
The completed fixture places the barrier after execution and serialization, before the host drains the reply.
Cancellation suppresses delivery, but the mutation counter still records the completed operation.
The callback-panic fixture requires permit closure before the panic and an unchanged mutation counter after recovery.

The negative control disables only the script thread's check before execution.
Host cancellation and the check after serialization remain active.
The queued fixture detects the mutation despite successful host cancellation. Both existing Servo controls still pass.

## Active JavaScript interruption

The script thread starts one watcher thread when it receives its first embedder evaluation.
After the execution check, the script thread records the evaluation as active and sends its permit to the watcher.
The watcher waits on that permit. Closure wakes it immediately.
If the evaluation is still active, the watcher marks it interrupted and calls SpiderMonkey's thread-safe interrupt request.
The engine's existing interrupt callback then returns false for that evaluation only.
SpiderMonkey terminates the script without a catchable exception, so `catch` and `finally` blocks do not run.
The script thread reports `Cancelled`. The host has already removed and called the callback.
The script thread, its other documents, and later evaluations continue.

The interrupt covers JavaScript execution and result serialization, including getters.
It does not undo effects that happened before the interrupt check.
It does not revoke work that the script scheduled before termination.
A promise reaction runs at the microtask checkpoint after termination, and a timer runs later.
The owner's 2026-11-30 decision tolerates it. See [Interruption of host-bound work](#interruption-of-host-bound-work).

The interrupt request is asynchronous. Straight-line code can finish before SpiderMonkey checks for an interrupt.
The execution check therefore remains necessary for queued work.
The watcher clears its state on every exit path, including a Rust unwind.
A late interrupt request after the evaluation finishes has no effect.
Interrupt requests become no-ops after the JavaScript runtime is destroyed.
Embedder evaluations do not nest. An inner request would run without interruption.

The watcher polls a completed evaluation's permit for at most 10 milliseconds.
A new evaluation can wait that long before the watcher observes its permit.
The check after serialization now uses the watcher's observation rather than a direct channel read.
A closure that the watcher has not yet observed can produce a success reply.
The host has already removed that callback, so it cannot receive the reply.

The permit uses Servo's generic transport, and the watcher runs in the script's process.
The interruption checkpoint covers the single-process backend.
The process audit below also checks interruption through multiprocess transport.
This experimental mechanism needs upstream review before product integration.

Four new fixtures use page console messages only to establish test order.
Each running script logs entry before a bounded four-second loop. The host cancels only after that message arrives.
If interruption fails, the loop completes and the mutation counter records the later increments.
The active fixture requires a skipped `finally` block, one callback, unchanged scope, and no crash.
The serialization fixture interrupts a result getter.
The scheduled-work fixture records the microtask and waits for the timer after interruption.
The control fixture runs a 300-millisecond loop with an open permit and requires its success.
In the final runs, the next result arrived 77 to 7,491 microseconds after cancellation.
Those values only confirm that the follow-up did not wait for the four-second loop. They are not latency measurements.

One negative control makes the interrupt callback ignore closed permits.
Host cancellation still delivers `Cancelled`, but the loop, `finally` block, and trailing increment all run.
The second negative control disables only the execution check, with the watcher still active.
The cancelled queued mutation runs, so asynchronous interruption does not replace that check.
Both existing Servo controls pass with each negative control.

## Interruption of host-bound work

The owner decided on 2026-11-30 what interruption must revoke.
When the host interrupts running JavaScript, the product revokes host-bound work tied to the interrupted evaluation: its host callback and its evaluation reply.
Page-owned work that the script scheduled, such as timers and promise jobs, may still run.
The document stays live and keeps its scope.

The audit started from the existing fixtures.
`active-engine-interruption` checks that the loop and `finally` block stop, that one callback receives `Cancelled`, that the host rejects that reply, and that scope is unchanged.
`serialization-interruption` checks the same for a getter, except the callback count and the host rejection.
`interrupted-scheduled-work` checks that the promise reaction and the timer ran.
`completed-engine-cancellation` checks that cancellation suppresses a reply that would have succeeded.
None of them checked three things.
First, no case ran after the page timer to look for a second delivery, a pending entry, or an allocation from the interrupted evaluation.
Second, no case cancelled one evaluation while another of the same view was pending, so no case showed that revocation covers one evaluation only.
Third, no case showed that a callback that the interruption delivers can submit new work that survives.

The source reading found the following about the engine patch.
The evaluation's callback exists only in the host's evaluator, keyed by an evaluation id.
Cancellation removes that entry and drops its permit before it calls the callback, so the callback runs once.
The script thread's later reply for the id finds no entry and is dropped.
The reply that the interrupted evaluation would have delivered never exists: the script thread reports `Cancelled`, and the host has already delivered that.
The interrupt callback ends only the running evaluation, through a flag that the evaluation clears when it finishes.
The microtask checkpoint and the timers run after that, so they are not terminated.
The patch therefore already enforces the contract, and the fixture runs agree.
The engine patch is unchanged.

Two shared cases in `documents` cover the gaps.
Both use the `cancel_view` of the cancellation fixtures. They use page console messages only to order the test, as the other interruption cases do.

- `interruption-revokes-host-work` interrupts a running script that has scheduled a promise reaction and a timer.
  It requires one `Cancelled` callback, and a host rejection of that reply that leaves the allocation counter unchanged.
  It waits for the script's timer, so the engine's late reply has long reached the host.
  It then requires that the callback was not called again and its sender dropped, that no evaluation is pending, and that the host's lifecycle events and activation generation did not change.
  A later evaluation must see that both page jobs ran, and its reply must pass the allocation check, once.
- `interruption-spares-sibling-evaluations` interrupts a running script while a second evaluation of the same view is queued behind it.
  The interrupted evaluation's callback submits a third evaluation. The callback runs in the middle of the cancellation, with no evaluator borrow.
  The queued and the reentrant evaluation must each succeed, in order, with the right document identity, and each reply must pass the allocation check.
  The interrupted evaluation's callback must run once, and the allocation counter must rise by exactly two.

The two cases add markers, and the `documents` part's summary count changed. The part now has 70 cases, single-process mode 96, and multiprocess mode 163.
Both cases passed on the first run with the unchanged patch. They also run in multiprocess mode, through the multiprocess transport, because they are shared cases.

One part of the contract has no fixture.
A timer or promise job of the interrupted script cannot call a host-bound callback tied to that evaluation, because the page has no way to reach one.
The callback and the evaluation id live only in the host and in one engine reply message. No page API names either.
Producing the refusal would need a contrived engine change, such as a test-only page function that sends a second reply for a chosen id.
The fixture records the nearest evidence instead: the page's timer and promise reaction run, and the host still sees exactly one delivery and no allocation for the interrupted evaluation.
Interruption by lifecycle revocation of a running evaluation, which delivers `StaleDocument` instead of `Cancelled`, had no fixture either, because the embedder's cancellation was the only host action that the fixture used to interrupt. Next step 29 added one: see [Lifecycle revocation of a running evaluation](#lifecycle-revocation-of-a-running-evaluation). A close or a final handle release during a running evaluation had none until next step 30: see [Close and final release during a running evaluation](#close-and-final-release-during-a-running-evaluation). A close of the opener while a popup's evaluation spins in its script thread had none until next step 31: see [Opener close and release while a popup's evaluation runs](#opener-close-and-release-while-a-popups-evaluation-runs).
The page's own console messages are page-owned work that reaches a host delegate. They are not tied to the evaluation, and the contract does not revoke them.

The negative control makes cancellation of one evaluation drop every pending evaluation of its view.
It adds one statement to `take_cancelled` in the copied evaluator, after it takes the interrupted callback: `self.pending_evaluations.retain(|_, pending| pending.webview_id != webview_id)`.
The queued evaluation then loses its callback and its permit, so the fixture reports `Document callback dropped` at the queued evaluation of `interruption-spares-sibling-evaluations`.
In its own preparation of the unchanged patch, `documents` failed there in all six runs, three in each mode, with exit status 1, after 16 markers had passed, `interruption-revokes-host-work` among them.
`frames`, `frame-paths`, and `processes` passed in all six runs.
`interruption-revokes-host-work` has no control. The edits that would fail it are changes of the engine's interrupt flag or of the single-delivery removal, and existing cases detect those first.

## Lifecycle revocation of a running evaluation

The interruption cases above close a running evaluation's permit through the embedder's cancellation only. The other way to close it is lifecycle revocation. No case covered it while the evaluation ran.
The source reading found this path:

- An embedder load goes straight to `load_url`. For another site, `new_pipeline` makes a pipeline in a new event loop (and a new content process in multiprocess mode). Nothing is sent to the busy script thread of the current document.
- The new document sends `ActivateDocument`. `change_session_history` sends `UnloadDocument` to the old pipeline and calls `update_activity`, which sends `Active(Some(next))` to the embedder. Neither waits for the old script thread.
- In the embedder, `take_revoked` removes each pending evaluation of the view whose expected document is not the new one. Removal drops the evaluation's permit. The delegate receives the event first, and `deliver_revoked` then gives each removed callback `StaleDocument`.
- On the old script thread, the watcher sees the closed permit and requests an interrupt. The interrupt ends the evaluation without its `catch` or `finally` block, and the script thread reports `Cancelled`, which finds no callback.
- The constellation also turns a success from a replaced pipeline into `StaleDocument`. So the callback's error alone does not show the revocation. Only its timing and the interrupt do.

The prediction was written to the new evidence file before the case existed and before the first run (sha256 `887e7bd0…`, with only its `prediction` and `recorded_utc` fields). It held, for the case and for the control.

`lifecycle-revocation-interruption` is a shared case in `documents-lifecycle`, after `uninterrupted-long-evaluation` and before `javascript-url-replacement`. It uses a view of its own, and `documents-lifecycle` has no case gates. The case shows the path with these steps:

- The view loads `/revocation-interrupt-a` on the fixture origin. The host takes a retained successful reply for that document.
- A scoped evaluation for the document adds 1 to `window.mutations`, logs `s1-revocation-entered`, and spins for 10 seconds in a `try` block. Its `catch` block adds 100, its `finally` block adds 1000, and one more increment follows the block.
- After the console message, the host requires no callback call, one pending evaluation, and the same active document. Then it loads `/revocation-interrupt-b` from the frame site.
- The host drives the engine until the callback runs or the active document changes. If the callback ran first, the case fails at "The running evaluation finished before the navigation revoked it (the 10-second loop ended first)". No run reached it.
- The next document must be active in another pipeline. The callback must have run once, with `StaleDocument`, and it must have seen the next document already active in the delegate. No evaluation stays pending. Otherwise the case fails at "Activation of the next page did not revoke the running evaluation". The retained reply must fail the allocation check, and the next document must accept a scoped evaluation.
- Back must reach the first document in its own pipeline with a fresh identity. Its script thread answers only after the loop has ended, so `window.mutations` there shows whether the interrupt worked. It must read `1` ("Lifecycle revocation did not interrupt the running evaluation" otherwise). Both older identities are stale, the callback is not called again, and the view has no crash notice.

The case passed on its first native run in both modes. On the final build, the whole `documents-lifecycle` part ran 20 times in each mode, because the part has no case gates. 20 of 20 passed in each mode, all with exit 0. The case reported 5 to 6 ms from the load to the revocation and 7 to 9 ms from the revocation to the revoked document's next result in single-process mode, and 44 to 48 ms and 12 to 13 ms in multiprocess mode. The runner's three repeats in each mode reported the same ranges, with 43 ms once in multiprocess mode. So the next document activated about 200 times sooner than the loop could end, and the revoked document answered within milliseconds, not after the loop. The case adds no measurable time to the part.

Control `activation-keeps-running-evaluation` changes one condition in `take_revoked`: only `Active(None)` revokes, so an activation change no longer revokes the view's scoped evaluations. In the control mode, `documents-lifecycle` then fails at "Activation of the next page did not revoke the running evaluation (calls 0, pending 1)" in both modes, after the 19 earlier cases of the part pass. The same control binary passed every other part in direct runs (`documents-failures`, `frames`, and `frame-paths` in single-process mode, and those three, `processes-core`, and `processes-nested` in multiprocess mode, each exit 0). So no other case detects the edit. Pending scoped requests of other cases meet the engine's own document check at execution, so they still receive `StaleDocument` without the host's revocation.

The case does not cover an evaluation that is not scoped (activation does not revoke it), a same-site navigation (its pipeline shares the busy event loop, so the next document cannot activate before the loop ends), or a revocation during result serialization. A close of the view and a final handle release during a running evaluation have a case since next step 30: see [Close and final release during a running evaluation](#close-and-final-release-during-a-running-evaluation).
The [evidence](../experiments/phase3/document-lifecycle-revocation-interruption-evidence-2026-12-10.json) has the prediction, the observations, the control runs, the hashes, and the runs.

## Close and final release during a running evaluation

The two cases above close a running evaluation's permit through the embedder's cancellation and through an activation change. A view can also end while an evaluation runs: the host closes it and keeps its handle, or it releases the last handle. No case covered either one with a running evaluation. Every close and release case had queued or held work, which the script thread's execution check refuses without any interrupt, so the watcher was never needed.
The source reading found two paths to the same permit drop:

- The close: `handle_close_top_level_browsing_context` sends `DocumentLifecycle(Active(None))` to the embedder first, then closes the browsing context (`ExitPipelineMode::Normal`), and sends `WebViewClosed` last. The embedder's `DocumentLifecycle` arm takes the view's callbacks before it looks for the view's handle (`active.is_none()` matches every pending evaluation of the view), publishes the event to the delegate, and then delivers `StaleDocument`. Removing a pending evaluation drops its permit, and the script thread's watcher requests the interrupt.
- The final release: `Drop` of the last `WebView` handle sends `CloseWebView`, removes the paint view, and calls `take_revoked` with `Active(None)` itself. It then calls `notify_document_scope_released` and delivers `StaleDocument`, all on the embedder's thread and before `drop` returns. The constellation's later `Active(None)` finds no handle and no pending evaluation.
- Both paths use the `active.is_none()` branch of `take_revoked`. The activation case used the other branch (an expected document that differs from the new one), and its control keeps the `active.is_none()` branch, so no case or control checked the interrupt through this branch.

A closed view has no document to read back, so the interrupt needs another observer. A popup that `window.open('about:blank')` creates is a second top-level view whose pipeline takes its opener's event loop (`handle_script_new_auxiliary` uses `pipeline.event_loop.clone()`). A loop in the popup therefore blocks the opener's script thread, and the opener answers a scoped evaluation only after the loop ends or is interrupted.

The prediction was written to the new evidence file before the case existed and before the first run (sha256 `a18fbe37…`, with only its `prediction` and `recorded_utc` fields). It held, for the case and for both controls.

`close-release-interruption` is a shared case in `documents-lifecycle`, after `lifecycle-revocation-interruption` and before `javascript-url-replacement`, with no exit or kill variant. It uses a view of its own, and `documents-lifecycle` has no case gates. It runs two variants in one opener:

- The view loads `/close-interrupt-opener` and takes its identity. The host opens a popup with `window.open('about:blank')` and takes the popup's identity.
- A scoped evaluation in the popup logs `s1-close-entered-1`, adds 1 to `opener.entered`, stores the loop's end time in `opener.loopEnd`, and spins for 10 seconds in a `try` block. Its `catch` and `finally` blocks add to `opener.caught` and `opener.finalized`, and `opener.after` follows the block. After the console message the host requires no callback call, one pending evaluation, and the popup's scope active.
- Close variant: the host calls the close probe, which keeps the handle, and drives the engine until the callback runs or the close notice arrives. The constellation sends `Active(None)` before the close notice, so a close notice without a callback names the failure ("Close of the view did not revoke the running evaluation"). The callback must have run once with `StaleDocument`, after the popup's delegate saw `Active(None)` and before any release, and no evaluation stays pending.
- Then a scoped evaluation of the opener reads `Date.now() < window.loopEnd`, `entered`, `caught`, `finalized`, and `after`. It must read `true:1:0:0:0`: the opener's script thread answered before the loop's end time, so the interrupt freed it, and an interrupt cannot be caught and runs no `finally` block (the same observation as the activation case). The assertion names the failure ("The revocation did not interrupt the running evaluation").
- Release variant: a second popup runs the same loop (`opener.entered` becomes 2). The host drops its only handle. Directly after `drop`, with no engine drive, the callback must have run once and the delegate must be released ("Final release of the view did not revoke the running evaluation before it returned"). The callback must have seen `Active(None)` and the release notice. The opener must read `true:2:0:0:0`.
- After each variant the callback's sender is dropped (it was not called again), the opener keeps its document and scope with no new lifecycle event and no crash notice, and the opener has no pending evaluation.

The order the case depends on is the revocation before the loop's end time, a margin of 10 seconds against about a millisecond. The opener's check has no race: its script thread answers only after the loop has ended, interrupted or not, and the stored end time shows which.

The case passed on its first native run in both modes. On the final build, the whole `documents-lifecycle` part ran 20 times in each mode, because the part has no case gates. 20 of 20 passed in each mode, all with exit 0 and the full 51-case summary (single-process 5.7 to 5.8 seconds of wall time after a cold first run of 10.6; multiprocess 37.6 to 38.0 seconds). The case reported 0.03 to 1.13 ms from the close to the callback and 0.12 to 1.06 ms from each revocation to the opener's answer in single-process mode, and 0.03 to 0.04 ms and 0.17 to 0.60 ms in multiprocess mode, so the opener's script thread was free about 10,000 times sooner than the loop could end. The runner's three repeats put `documents-lifecycle` at 37.7 seconds in multiprocess mode (was 36.2 to 36.5) and 5.8 in single-process mode (was 5.6 to 5.7). The parts that the case does not touch also took 0.7 to 1.6 seconds longer than at step 29, so the host drifted by about that much, and the case's own cost cannot be separated from it. It is at most about 1.3 seconds, and the prediction was about 1 second or less.

Two controls each fail the case at their own assertion. `close-keeps-running-evaluation` removes the constellation's `Active(None)` send from `handle_close_top_level_browsing_context`, so the close does not revoke. The control mode fails the case at "Close of the view did not revoke the running evaluation (calls 0, pending 1, closed true)" in both modes, after the 19 earlier cases of the part pass. `release-keeps-running-evaluation` makes `Drop` take no revoked evaluations, so the host revokes them only when the constellation's later `Active(None)` arrives. The loop still ends a message later, so only the check straight after `drop` fails, at "Final release of the view did not revoke the running evaluation before it returned (calls 0, released true)", in both modes. The control binaries also ran the other parts directly in single-process mode. Neither control is detected by this case only: with the `Drop` edit, `documents-failures` fails at "Expected eight terminal callbacks" (the existing `final-handle-release` case), and with the close edit the existing `lifecycle-callback-panics` case fails, in single-process and multiprocess mode, with exit 101 and no assertion message. Its eight panicking callbacks are queued after the close. With no `Active(None)` the constellation finds no browsing context and answers each with `InternalError`, so only the first callback runs inside the case's catch, and the case's check would fail at "Expected eight terminal callbacks". The case then returns that error, `Servo`'s `Drop` delivers the other seven callbacks, their panics are caught and the first is resumed out of the destructor, and the process ends with a panic before the error prints. This is by source reading and the log (eight callback-panic lines for the case, none after it); no debugger was available. It is a legitimate detection by an existing case, and the masked message is existing behavior that was not changed. `frames` and `frame-paths` passed with both, and in multiprocess mode `documents-failures` gave the same two results. Within `documents-lifecycle`, no earlier case detects either edit, because no earlier case closes or releases a view that has a running evaluation.

The case covers a popup's scoped evaluation that spins in its opener's script thread, revoked by the close of the popup's view and by the release of its last handle. It does not cover a close or a release during result serialization, an evaluation that is not scoped, a view in an event loop of its own (the fixture has no observer that reads the interrupt there, because nothing outlives the closed view's pipeline in that loop), a release while a clone of the handle exists (it revokes nothing, as `final-handle-release` checks for queued work), or exit and kill variants. A close of the opener while the popup's evaluation spins has a case since next step 31: see [Opener close and release while a popup's evaluation runs](#opener-close-and-release-while-a-popups-evaluation-runs).
The [evidence](../experiments/phase3/document-lifecycle-close-interruption-evidence-2026-12-10.json) has the prediction, the observations, the control runs, the hashes, and the runs.

## Opener close and release while a popup's evaluation runs

The two cases before this one revoke an evaluation of the view that closed, activated, or was released. A revocation of one view must also spare the running evaluations of other views, and no case checked that. Two views share one script thread when one is a popup of the other, so a closed view's revocation can meet another view's running evaluation there.
The source reading found three decisions that keep the popup's evaluation running:

- `take_revoked` keeps only pending evaluations with `pending.webview_id == webview_id`, so the opener's `Active(None)` takes none of the popup's. `Drop` of the opener's last handle calls it with the opener's own id for the same reason.
- `handle_close_top_level_browsing_context` sends `Active(None)` for the closed webview only, and `close_browsing_context` closes the view's own pipelines and frame children. A popup is a separate top-level browsing context in the same browsing context group, so closing its opener does not close it.
- The popup's pipeline shares the opener's event loop (`handle_script_new_auxiliary`), so the opener's `ExitPipeline` waits in the script thread behind the popup's running loop. `handle_exit_pipeline_msg` then discards the opener's browsing context and window proxy, and only a closed permit sets the watcher's interrupt flag, so nothing interrupts the loop.

The prediction was written to the new evidence file before the case existed and before the first run (sha256 `dec255ac…`, with only its `prediction` and `recorded_utc` fields). The behavior held on the first native run. Two parts of its controls estimate did not (see the controls below).

`opener-close-spares-popup-evaluation` is a shared case in `documents-lifecycle`, after `close-release-interruption` and before `javascript-url-replacement`, with no exit or kill variant. Each variant uses a view of its own, and the part has no case gates.

- The view loads `/opener-close-popup-loop` and takes its identity. The host opens a popup with `window.open('about:blank')` and takes the popup's identity.
- A scoped evaluation in the popup logs `s1-spared-entered-N`, sets `window.entered` and `window.loopEnd` in the popup's own global, spins for 2 seconds, sets `window.after`, and returns `'ran-to-end:' + (Date.now() >= end) + ':opener-open:' + (window.opener !== null && !window.opener.closed)`. After the console message the host requires no callback call, one pending evaluation, and the popup's scope active.
- Close variant: the host calls the close probe on the opener's view, which keeps the handle, and drives the engine until the opener's closed notice arrives. The opener's delegate must be at `Active(None)` with no pending evaluation, and the popup must still have zero callback calls, one pending evaluation, its scope, no new lifecycle event, and no closed, release, or crash notice ("Close of the opener revoked or ended the popup's running evaluation" otherwise).
- Release variant: a second opener and popup run the same loop, and the host drops the opener's only handle. Directly after `drop`, with no engine drive, the opener's delegate must be released and the popup must be untouched in the same way ("Final release of the opener revoked or ended the popup's running evaluation" otherwise).
- After each variant the host drives the engine until the callback runs. The callback must receive `Ok` with the popup's document identity and the value `ran-to-end:true:opener-open:true`: the loop ran to its end time, and the opener was still a live window while it ran, because its exit waits behind the loop. The callback must have seen the popup's delegate not at `Active(None)` and not released.
- A scoped ping to the popup must then read `1:1:null`: `entered` and `after` are 1, and `window.opener` is `null`, so the opener's exit ran after the loop and before the ping. The callback's sender must be dropped (no second call), and the popup keeps its document and scope with no new lifecycle event and no crash notice.

The case depends on one order in each variant: the opener's close notice or release before the 2-second loop ends, a margin of about 2 seconds against about a millisecond. A lost order fails at the assertion above that names the calls and pending counts. No ordering uses a settle or a sleep.

Native runs: the case passed on its first run in both modes. `documents-lifecycle` has no case gates, so the whole part ran as direct runs of the final binary: 21 of 21 in single-process mode (9 to 10 seconds each after a cold run of 14), and 50 of 51 in multiprocess mode (41 to 42 seconds each). The runner passed in three repeats of each mode. The case reported 1998 to 2002 ms from the close or release to the callback. By runner elapsed time `documents-lifecycle` took 41.0 to 41.3 seconds in multiprocess mode (was 37.7 to 37.8) and 9.7 to 10.0 in single-process mode (was 5.8), so the case adds about 3.4 and 4.2 seconds, and the prediction was about 4.2.
The one failed multiprocess run failed in the existing `close-release-interruption` case, before this case ran (exit 1, 13 seconds): the opener read `false:1:0:1:1` after the close variant's loop, so the loop ran to its end although the popup's callback had run once with `StaleDocument`. That is 1 of 54 multiprocess runs of the part in this checkpoint (0 of 24 in single-process mode), and 0 of 40 at step 30. The cause is not established. Neither a debugger nor an instrumented build was run. (Step 32 later ran an instrumented scratch build and did not reproduce the failure; see [Close-case flake diagnosis](#close-case-flake-diagnosis).) The multiprocess permit is an ipc-channel pair, so a lost or late disconnect notice of the permit's receiver in the content process is a hypothesis, and a skipped interrupt request of the watcher is another. The failure is of existing behavior and the unchanged patch, not of the new case.

One control passes, and the close variant has none. `release-revokes-every-view` makes `Drop` of the last handle take every view's pending evaluations (`take_all`). The control mode fails the case at "Final release of the opener revoked or ended the popup's running evaluation (calls 1, pending 0, opener released true)" in both modes, after the close variant passes. The control binary passed `documents-failures`, `frames`, and `frame-paths` in both modes, and `processes-core` and `processes-nested` in multiprocess mode, so only this case detects the edit.
Three edits of the close path were tried and not recorded, because none fails this case at its own assertion. Removing the webview comparison from `take_revoked` fails an earlier case, `script-created-initial-document`, in both modes ("Scoped evaluation: StaleDocument"): the activation of a popup's view revokes the opener's pending evaluation. A filter that revokes every view's evaluations only on `Active(None)`, and a `take_all` for a view that still has a handle in the embedder's `DocumentLifecycle` arm, each fail the existing `close-release-interruption` case ("The revocation did not interrupt the running evaluation", with `StaleDocument` for its scoped ping to the opener, which is pending when the constellation's `Active(None)` for the second popup arrives). So the close variant's sparing is checked by this case's assertions, and no control of the close path isolates it. The three runs of the control mode that contained these edits exited 1, each for the reason named here.
The full control mode then passed on the final build with the changed manifest: 22 of 22 controls, 86 runs, exit 0, 21:53.

The case covers a close and a release of the opener while a popup's scoped evaluation spins in their shared script thread. It does not cover a close or a release during result serialization, an evaluation that is not scoped, a view in an event loop of its own, a release while a clone of the handle exists, a close of a popup's view while its opener's evaluation spins, or exit and kill variants.
The [evidence](../experiments/phase3/document-lifecycle-opener-close-evidence-2026-12-10.json) has the prediction, the observations, the control runs, the hashes, and the runs.

## Close and release during result serialization

The result of a scoped evaluation is serialized after the script returns, and the serialization can run page code: a getter on the returned object runs in the host's call. `serialization-interruption` showed that a cancel ends such a getter. A revocation by the close of a view or by the release of its last handle reaches the same permit through the host (steps 29 and 30), but no case ran it during serialization.
The source reading found the same two paths as in [Close and final release during a running evaluation](#close-and-final-release-during-a-running-evaluation), and one reason to expect no difference:

- `evaluate_js` calls `begin_active_evaluation` after the execution check and ends the active evaluation with `finish` only after `jsval_to_webdriver` returns, so the watcher's interrupt covers the getter. The interrupt callback answers `false` (an uncatchable termination) while the evaluation is active and interrupted.
- The host removes a pending evaluation, and so drops its permit, in `take_revoked` for both the close (`Active(None)`) and the release (`Drop`). It revokes by webview and document and never by the script thread's phase, so execution and serialization take the same path.
- After serialization, `finish` reports an interrupted evaluation as `Cancelled`. The host has already delivered `StaleDocument` and dropped the callback, so the reply is ignored.

The prediction was written to the new evidence file before the case existed and before the first run (sha256 `c79e037c…`, with only its `prediction` and `recorded_utc` fields). It held on the first native run in both modes.

`serialization-close-release-interruption` is a shared case in `documents-lifecycle`, after `opener-close-spares-popup-evaluation` and before `javascript-url-replacement`, with no exit or kill variant. It runs the fixture function of `close-release-interruption` with an `in_getter` flag, so it uses a view of its own and the part has no case gates:

- The view loads `/close-interrupt-opener` and takes its identity. The host opens a popup with `window.open('about:blank')`, which shares the opener's script thread, and takes the popup's identity.
- The popup's scoped evaluation is `({get value(){…}})`. The expression returns at once, and the host's serialization invokes the getter, which logs `s1-close-getter-entered-N`, adds 1 to `opener.entered`, stores the loop's end time in `opener.loopEnd`, and spins up to 10 seconds in a `try` block (`catch` and `finally` count in `opener.caught` and `opener.finalized`; `opener.after` follows the block). The marker therefore also shows that the evaluation has returned. After the marker the host requires no callback call, one pending evaluation, and the popup's scope active.
- Close variant: the host calls the close probe on the popup and keeps the handle. The callback must run once with `StaleDocument`, after the popup's delegate saw `Active(None)` and before any release, and nothing stays pending. A scoped evaluation of the opener must read `true:1:0:0:0`.
- Release variant: a second popup runs the same getter and the host drops its only handle. Directly after `drop`, with no engine drive, the callback must have run once and the delegate be released, and the opener must read `true:2:0:0:0`.
- The shared function's error texts are unchanged, and the case adds the context "During result serialization" to them.

The order the case depends on is the revocation before the loop's end time, a margin of 10 seconds against about a millisecond. The opener's check has no race: its script thread answers only after the loop ended, interrupted or not, and the stored end time shows which.

Native runs: the case passed on its first run in both modes. `documents-lifecycle` has no case gates, so the whole part ran as direct runs of the final binary: 21 of 21 in single-process mode and 31 of 31 in multiprocess mode, all exit 0. The existing `close-release-interruption` case passed in all of them and in the six runner repeats, so step 31's failure of that case did not recur (1 failure in 328 whole-part multiprocess runs across steps 30 to 33, cause open). The case reported 0.01 to 0.98 ms from the close to the callback. The runner passed in three repeats of each mode (121 and 206 cases). By runner elapsed time `documents-lifecycle` took 40.5 to 40.6 seconds in multiprocess mode (was 41.0 to 41.3) and 9.8 to 9.9 in single-process mode (was 9.7 to 10.0), so the case adds less than the variation.

No control is recorded. The one edit tried ends the active evaluation before `jsval_to_webdriver` (`let ended = active.finish();`), so no getter is interruptible. It fails the earlier case `serialization-interruption` in both modes ("Unexpected result", with the cancelled getter's evaluation returning `Ok`), so it does not fail the new case at its own assertion. The control-mode run with a temporary manifest entry passed 0 of 1 controls; the entry and its diff are not kept. No edit that only this case detects was found, because the host never distinguishes execution from serialization, and the two mechanisms are checked by `close-release-interruption` and `serialization-interruption`. The full control mode passed on the final build with the unchanged manifest: 22 of 22 controls, 86 runs, exit 0, 21:52.

The case covers a popup's scoped evaluation whose getter spins during serialization, revoked by the close of the popup's view and by the release of its last handle. It does not cover an evaluation that is not scoped, a view in an event loop of its own, a release while a clone of the handle exists, a getter in a page timer or promise job, a close of the opener or of a popup's view while another evaluation serializes, or exit and kill variants. The [evidence](../experiments/phase3/document-lifecycle-serialization-revocation-evidence-2026-12-10.json) has the prediction, the observations, the control attempt, the hashes, and the runs.

## Popup close while the opener's evaluation runs

Step 34 checks the close and the release of a popup's view from the other side of [the opener case](#opener-close-and-release-while-a-popups-evaluation-runs). The opener's scoped evaluation spins in the script thread that it shares with its popup, and the host closes the popup's view, or releases its last handle. The revocation takes only the popup's own evaluations, so the opener's evaluation must run to its end and deliver its result, and an evaluation that the host queued in the popup behind the loop must be revoked and never run.

The patch did not change (hash `bb0ebd07…`). The mechanisms are the ones of the earlier close cases:

- `take_revoked` removes the pending evaluations whose `webview_id` equals the closed view's, so the constellation's `Active(None)` for the popup takes the popup's evaluations and not the opener's. The embedder's `Drop` of the last handle calls it with the dropped view's own id before it returns.
- Removing a pending evaluation drops its execution permit. The script thread reads the permit with `try_recv` in `handle_evaluate_javascript` before it checks the document, so an evaluation that the host revoked while it waited behind the loop answers `Cancelled` and runs no script. The host has already delivered `StaleDocument` and dropped the callback, so the reply is ignored.
- The opener's permit stays open, so `begin_active_evaluation` and the watcher leave its loop alone.

The prediction was written to the new evidence file before the case existed and before the first run (sha256 `4e571733…`, with only its `prediction` and `recorded_utc` fields). It held. The first native run failed at one assertion of the new fixture, and that was an error of the fixture: for the release variant the case had required that the popup's delegate still had an active document when the callback ran, but the release notice sets `Active(None)` too, so the delegate sees both. The assertion was corrected, and the runs below are on the corrected build.

`popup-close-spares-opener-evaluation` is a shared case in `documents-lifecycle`, after `serialization-close-release-interruption` and before `javascript-url-replacement`, with no exit or kill variant. Each variant uses a view of its own, and the part has no case gates:

- The view loads `/opener-close-popup-loop` and takes its identity. The host opens a popup with `window.open('about:blank')` and takes the popup's identity.
- The opener's scoped evaluation logs `s1-popup-close-entered-N`, adds 1 to `window.entered`, stores the loop's end time in `window.loopEnd`, spins for 2 seconds, adds 1 to `window.after`, and returns `ran-to-end:` and whether the end time passed. After the marker, the host queues `opener.popupRan=(opener.popupRan||0)+1;'must-not-run'` in the popup. It requires no callback call, one pending evaluation in each view, and the opener's scope active.
- Close variant: the host calls the close probe on the popup and keeps the handle. When the popup's delegate sees the closed notice (the loop is still running), the popup's callback must have run once with `StaleDocument`, after the delegate saw `Active(None)` and before any release, and nothing may be pending in the popup. The opener must be untouched: no callback call, one pending evaluation, the same active document, no new delegate event, and not closed, released, or crashed.
- Release variant: a second popup, and the host drops its only handle. Directly after `drop`, with no engine drive, the popup's callback must have run once with `StaleDocument` and its delegate be released, with the opener untouched.
- Then, in both variants, the opener's callback must run once with `ran-to-end:true`, and its delegate must not have seen `Active(None)` or a release. A scoped ping to the opener must read `1:1:undefined`, that is, the loop ran once and finished and the popup's queued script never ran. No callback may run again, and nothing may stay pending.

The order the case depends on is the revocation before the loop's end, a margin of 2 seconds against about a millisecond. No race decides a result: the host revokes by webview, and the popup's queued script runs only if the script thread starts it, which the closed permit prevents.

Native runs: `documents-lifecycle` has no case gates, so the whole part ran as direct runs of the final binary: 21 of 21 in single-process mode and 31 of 31 in multiprocess mode, all exit 0. The existing `close-release-interruption` case passed in all of them and in the six runner repeats (1 failure in 362 whole-part multiprocess runs across steps 30 to 34, cause open). The case reported 0.02 to 0.82 ms from the close to the popup's callback and 0.04 to 0.06 ms from the release to it, over 50 direct runs. The runner passed three repeats of each mode (122 and 207 cases). By runner elapsed time `documents-lifecycle` took 44.3 to 44.4 seconds in multiprocess mode (was 40.5 to 40.6) and 13.8 to 14.0 in single-process mode (was 9.8 to 9.9), so the case adds about 4 seconds in each mode, like the opener case.

No control is recorded. Two edits were tried as temporary manifest entries, one control-mode run each:

- The permit check at the top of `handle_evaluate_javascript` removed. It fails the earlier case `queued-engine-cancellation` in both modes ("Unexpected result", value `1`), so the revoked queued evaluation's script never gets to run in the new case. 0 of 1 controls passed, 65 seconds.
- The `take_all` of `release-revokes-every-view` in `Drop`. It fails `opener-close-spares-popup-evaluation` of step 31 in both modes ("Final release of the opener revoked or ended the popup's running evaluation"), before the new case runs. 0 of 1 controls passed.

No edit that only this case detects was found, so its own assertions are the check of the combination. The entries and the new diff are not kept. The full control mode passed on the final build with the unchanged manifest: 22 of 22 controls, 86 runs, exit 0, 22:18.

The case covers an opener's scoped evaluation that spins while the host closes the popup's view and releases its last handle, with one evaluation queued in the popup. It does not cover an unscoped evaluation, a view in an event loop of its own, a release while a clone of the handle exists, a result getter that spins in the opener while the popup closes, a queued evaluation that is already running, or exit and kill variants. The [evidence](../experiments/phase3/document-lifecycle-popup-close-evidence-2026-12-10.json) has the prediction, the observations, the control attempts, the hashes, and the runs.

## Close-case flake diagnosis

Step 31 recorded one failure of the existing `close-release-interruption` case (step 30) in multiprocess mode: the opener read `false:1:0:1:1`, so the close variant's 10-second loop ran to its end, with its `finally` block and trailing statement, although the popup's callback had run once with `StaleDocument`. A revoked evaluation that keeps running breaks the recorded requirement that revocation interrupts a running evaluation, and it makes the suite flaky. Step 32 investigated it. **The failure did not reproduce, the cause is not established, and the patch did not change.** The [evidence](../experiments/phase3/document-close-interruption-flake-evidence-2026-12-10.json) has the runs, the measurements, and the hypotheses. It cross-references step 31's evidence, whose content is unchanged.

The path under test: the host's `take_revoked` removes the pending entry, which drops the permit's sender (`PendingEvaluation::_execution_permit`). In multiprocess mode the permit is an ipc-channel pair, with its receiver in the content process. The script thread's watcher thread polls the receiver with a 10 ms `try_recv_timeout`. When it gets anything but `Empty` while the evaluation is still the active one, it sets the interrupt flag and calls `request_interrupt_callback`. SpiderMonkey then runs the interrupt callback on the script thread, which returns false for the flagged evaluation, and the evaluation ends with an uncatchable exception. The watcher serves one permit at a time, and `begin_active_evaluation` refuses a second active evaluation.

Method. A copy of the step 31 preparation (patch unchanged) was built in an isolated scratch directory with an APFS clone of `target/debug` as its Cargo target. Timestamped lines were added there only, at the watcher's permit results and interrupt requests, at `begin_active_evaluation` and `ActiveEvaluation::finish`, at the interrupt callback, and at the host's removal and drop of the pending entry. Two scratch-only hooks were added to find a rare failure faster: `S32_LOOP=N` repeats the case N more times in the part's process, and `S32_DECOY=1` makes the watcher hammer the interrupt request while the permit is open, so that the real request can overlap a `handleInterrupt` call on the script thread. A standalone program with ipc-channel 0.23.1 (the lockfile's pin) moved a receiver to a child process, dropped its sender in the parent, and polled with a 10 ms `try_recv_timeout` in the child. No instrumentation is in the working tree.

Reproduction. In multiprocess mode, `documents-lifecycle` ran 220 times as a whole part (179 on an unloaded host, 41 beside 16 busy-loop processes at nice 15), the case ran 1,500 more times in one process, and 3,300 more times under the decoy request. All passed. With step 30 (0 of 20) and step 31 (1 of 54) that is 1 failure in 294 whole-part multiprocess runs. At step 31's own rate of 1 in 54, 0 failures in 220 runs has a probability of about 1.6 percent, so that rate was probably too high, or the failing condition did not recur on this host. No single-process run was made.

Observations. 12,723 revocations were observed. In each one the host dropped the permit, the watcher saw the closure and requested the interrupt, and the evaluation ended through it. No request lacked its finish, and `begin_active_evaluation` refused no evaluation. With no load the closure reached the watcher 64 microseconds after the drop (median, at most 3.6 ms) and the evaluation ended 60 to 95 microseconds after the request (median). Under CPU stress the closure was noticed late: half of 420 events came 8 to 10 ms after the drop, the watcher's poll interval, at most 14.0 ms. So a wake-up on the closure notice can be late under load, but it is bounded. One interrupt callback ran with no flag set, as a request left pending by an evaluation that ended as the request arrived; it returned true and the next evaluation went on. The standalone program saw the disconnect in 1,200 of 1,200 trials (at most 201 microseconds with no load, 9.3 ms under stress).

Hypotheses.

- A lost or late disconnect notice of the permit in the content process: not observed, not excluded. The standalone structure (one receiver moved to a child) is simpler than the engine's, where the receiver passes through the constellation and an event-loop channel.
- `begin_active_evaluation` returning no watch because `state.active` was still set: not observed (0 refusals), not excluded for the failing run, which had no instrumentation.
- The watcher serving an earlier evaluation's permit: not observed. By reading, it leaves an earlier permit within one 10 ms poll after `state.active` changes.
- A permit sender kept alive somewhere else: not observed. The pending entry is the only holder in the sources.
- An interrupt request that is consumed or ignored: **open, and the only hypothesis with a mechanism in the sources.** `JSContext::handleInterrupt` (mozjs_sys 153.3.0-1, `js/src/vm/Runtime.cpp`) reads the pending bits, then clears all bits and resets the JIT stack limit in separate steps. A request from another thread between the read and the clear is lost, and a loop in JIT code is not interrupted until another request arrives. That would give the failure's signature. The window is a few instructions, another interrupt must overlap it (the background hang monitor's exit signal and SpiderMonkey's garbage collection requests are the other requesters, and one leftover request reached the callback in the logs), and 6,600 revocations with a thread that hammered the request did not lose one. So the mechanism is possible and not demonstrated.

No fix was made. A fix must make revocation reliably interrupt the evaluation, which is a recorded requirement, but no failure could be shown to disappear. The two candidate hardenings each cover one open cause only. Repeating the interrupt request at each poll while the evaluation is active and its permit is closed covers a lost SpiderMonkey request, not a missed closure. An explicit cancel message from the host before it drops the permit covers a missed closure only if the message's path does not use the permit's receiver, and it changes the engine messages. They are options for the owner; no owner decision is recorded. No pin changes. To capture the failure, run the instrumented scratch build in a loop of whole-part multiprocess runs until one fails. A missing `watch-closed` line in the failing evaluation points to ipc-channel or the transport, a `watch-request-interrupt` line with no later interrupt callback or finish points to SpiderMonkey's request handling, and a missing `watch-start` line points to the watcher or its request channel.

The [evidence](../experiments/phase3/document-close-interruption-flake-evidence-2026-12-10.json) has the runs, the timings, the hypotheses, and the options.

## Content-process failure audit

The process audit uses Servo's public multiprocess feature and content-process entry point.
The fixture enables `Opts::multiprocess` and keeps `hard_fail = false`.
Content processes use the same panic hook as the host for the existing script-thread unwind case.
Servo content-process sandboxing is disabled only in this local experimental fixture configuration on macOS arm64. The product keeps its existing single-process configuration.

The source audit found that the process manager only reaped a child after its lifeline closed.
It did not notify the affected views. Host scope and pending callbacks remained live until another send failed.
The experimental patch records each child's script event-loop identity beside its lifeline.
An unexpected lifeline closure now enters the existing panic recovery path for that event loop.
Recovery revokes affected views before terminal callbacks and creates a crash document.
Service-worker processes have no script event-loop identity and retain their existing behavior.

Ordinary close removes each pipeline from its browsing context before script teardown.
The patch checks that connection before recovery because normal pipeline-exit messages can still be queued.
During engine shutdown, the patch completes pipeline teardown without new crash recovery.
These checks preserve normal teardown. Dedicated race controls for these checks remain open.

The new fixture blocks an independent content process at an experimental barrier.
The host retains a successful reply and queues eight callbacks, with both scoped and legacy requests.
A constellation acknowledgment proves that those requests reached the blocked child before release.
The child then calls `std::process::exit(86)` without an unwind, panic report, or destructor cleanup.
The host sends no further work until the lifeline delivers the crash notification.
The fixture requires that notification within five seconds and checks its exact recovery reason.

A second fixture forces termination from outside the child.
The barrier reports the child's process id, and the host checks that it differs from its own.
After the same acknowledgment, the host runs `kill -KILL` on that id while the child is still blocked.
In this mode the child does not exit on release, so only the signal can end it.
The fixture then applies every assertion of the exit fixture to a new view and content process.

The fixture requires host revocation before all eight terminal callbacks and release of their captures.
It rejects the retained reply before host allocation and requires an empty pending table.
It evaluates the crash document, navigates to a new document, and rejects the failed document's identity.
An independent view keeps its scope and accepts evaluation.

All 99 shared cases also run in multiprocess mode. They include queued cancellation, active interruption, construction failures, and history recovery.
The exit and kill fixtures add two cases in that mode. The [shared-process audit](#shared-process-audit) adds four more.
The [recovery audit](#pending-process-and-recovery-audit) adds four pending-process cases.
The [cross-site parsing audit](#cross-site-parsing-audit) adds four parsing-process cases.
The [pending frame audit](#pending-frame-audit) adds eight cases.
The [frame failure containment](#frame-failure-containment) change converts eight of those multiprocess cases.
The [frame path audit](#frame-path-audit) adds six cases.
The [frame group failure](#frame-group-failure) cases add four more.
The [dead event loop](#frame-send-to-a-dead-event-loop) cases add one in each part.
The [inactive parent](#frame-in-an-inactive-parent), [child-started navigation](#navigation-that-a-frame-starts), and [pending traversal](#pending-traversal-inside-a-frame) cases add four shared cases and eight multiprocess cases, for one hundred nine cases in total with the shared cases of that checkpoint.
The [nested failure across event loops](#nested-failure-across-event-loops) and [frame inside a healthy frame](#frame-inside-a-healthy-frame) cases add two shared cases and four multiprocess cases, for one hundred fifteen cases in total with the shared cases of that checkpoint.
The [future-entry parent](#frame-in-a-future-entry-parent) cases add one shared case and two multiprocess cases, for one hundred eighteen cases in total with the shared cases of that checkpoint.
The [whole-view crash history](#whole-view-crash-with-a-frame-in-history) cases add one shared case and two multiprocess cases. That checkpoint totals 121 cases in multiprocess mode.
The [three-step frame path](#three-step-frame-path) adds one shared case, for a total of 122 cases in multiprocess mode.
The [healthy pending navigation in the parent's event loop](#healthy-pending-navigation-in-the-parents-event-loop) adds one shared case, for a total of 123 cases in multiprocess mode.
The [exit and kill variants of that layout](#healthy-pending-navigation-in-the-parents-event-loop) add two multiprocess cases, for a total of 125.
The [sibling frame with a pending navigation in the parent's event loop](#sibling-frame-with-a-pending-navigation-in-the-parents-event-loop) adds one shared case and two multiprocess cases, for a total of 128.
The [exit and kill variants of the three-step frame path](#exit-and-kill-variants-of-the-three-step-path) add two multiprocess cases, for a total of 130.
The [inherited sandboxing audit](#inherited-sandboxing-audit) adds one shared case and two multiprocess cases, for a total of 133.
The [sibling frame with a pending navigation in the failed event loop](#sibling-frame-with-a-pending-navigation-in-the-failed-event-loop) adds one shared case and two multiprocess cases, for a total of 143.
The [sibling frame with a pending navigation in a third event loop](#sibling-frame-with-a-pending-navigation-in-a-third-event-loop) adds one shared case and two multiprocess cases, for a total of 146.
The [`javascript:` URL document in a frame](#javascript-url-document-in-a-frame) adds one shared case and two multiprocess cases, for a total of 149.
The [embedder load and evicted entry cases](#embedder-load-and-evicted-entry) add two shared cases. Multiprocess mode now runs 151 cases.
The [link and CSP sources](#link-and-content-security-policy-sources) add six shared cases and four multiprocess cases. Multiprocess mode now runs 161 cases.
The [interruption cases](#interruption-of-host-bound-work) add two shared cases. Multiprocess mode now runs 163 cases.
The [frame history cases](#frame-history-with-a-javascript-url-entry) add two shared cases and four multiprocess cases. Multiprocess mode now runs 169 cases.
The [evicted entry case](#evicted-javascript-url-entry) adds one shared case in `frames`. Multiprocess mode now runs 170 cases.
The exit checkpoint's negative control disables only lifeline recovery after process reaping.
It reaches the process fixture deadline with eight callbacks and obsolete host scope still live.
The kill negative control keeps the barrier, process id report, and acknowledgment, but sends no signal.
The child then resumes and answers all eight evaluations normally, and the fixture fails at the crash deadline.
Recovery in the passing kill case therefore depends on the signal.
Both existing Servo controls pass with each negative control.

The runner uses an independent process group for each case.
It stops the group after each case, including a deadline, so child processes cannot survive a failed probe.
Eight portable runner tests check mode admission, marker rejection, and child cleanup after a deadline.
The marker test rejects a multiprocess run that omits any multiprocess-only case.
Two tests reject a backend loss run with a missing, reordered, or misplaced marker.
Single-process cases retain a 35-second deadline. Multiprocess scope and backend loss cases use a 90-second deadline for child startup and recovery.

## Shared-process audit

The earlier process fixtures each placed one affected view in its own content process.
These fixtures open two popups from the affected view. A popup shares its opener's content process.
A barrier in the child reports its process id to the host. Page JavaScript cannot supply this value.
The fixture requires the same process id for all three views, and a different id from the host.

In exit mode, the third view closes normally while the shared child waits at a barrier.
The closed view receives revocation before eight terminal callbacks, and the host rejects its retained reply.
The opener and the other popup keep their scope and accept evaluation. No view enters crash recovery.

The exit and kill fixtures then queue eight callbacks for both the opener and the popup.
The lifeline must revoke both views, release all sixteen callbacks, and report the exact recovery reason for each view.
Both views must evaluate their crash documents, navigate to new documents, and reject their failed identities.
The independent view keeps its scope.

The kill fixture also orders a teardown race.
It queues eight callbacks for the third view and closes that view while the child is blocked.
The host then kills the child before the child can acknowledge pipeline exit.
The constellation still holds the closed view's pipeline when the lifeline closes.
Without a guard, the panic handler created crash recovery for the closed view and sent it a crash notification.
The experimental patch now ignores views that the constellation no longer holds in this handler.
Close has already revoked those views. The fixture requires that revocation, released callbacks, and no crash notification.

The negative control removes only that guard. It fails the race with the exact crash reason `Content process disconnected` on the closed view.
The ordinary close, shared exit, and shared kill cases still pass with that control.
This race orders close before kill at a barrier. The [reverse order](#kill-before-close) is covered by two more cases, with the limits stated there. Other timing remains untested.

## Kill before close

The cases above close a view and then kill the child. Two multiprocess cases in `processes-core` kill the child and then close a view of that process. They are `shared-process-kill-close-race` (the early case) and `shared-process-kill-late-close` (the late case). Neither has an exit variant, because the host kills the child, and neither has a case gate (`processes-core` has none).

The source reading, before the first run: `close_pipeline` sends the exit message to the child, and a failed send ends that pipeline at once, without a panic. The close handler sends `Active(None)`, closes the view's browsing context, removes the view from the constellation, and sends the close notice. `handle_content_process_disconnected` counts a pipeline as live only if a browsing context or a pending change of a view still holds it, so a closed view's lingering pipeline is not live. `handle_panic_in_webview` returns at once for a view that the constellation no longer holds. A view that the constellation still holds when the lifeline error arrives gets a crash notice, as every view of the process does. The prediction, in full, is in the [evidence](../experiments/phase3/document-kill-close-race-evidence-2026-12-07.json). It was written to that file before the cases existed and before any run.

Each case opens a view and two popups that share its content process, and reads the process id at a barrier. The probe `with_killed_content_process_for_document_scope_probe` queues eight callbacks for each of the three views (24 in all) while the child waits at the barrier. It flushes the constellation, sends `kill -KILL`, and returns after `kill` has returned. The host then requires, before it drains any engine event, no crash or close notice for any view, no callback called, and eight pending evaluations for each view.

- The early case closes the second popup at once, with the retained handle, before the host observes any recovery.
- The late case drives the engine until all three views report the crash, and only then closes the second popup, which holds a crash page.

The kill precedes the close by program order. The fixture cannot force the order in which the constellation handles the lifeline error and the close request, because they arrive through different channels and no probe delays either. The closed view's delegate shows the order afterwards. If the constellation closed the view first, the guard skips it and it has no crash notice. If the lifeline came first, the view has one crash notice, `Content process disconnected`, and the close notice follows. The delegate records a crash notice that follows the close notice, which no order may produce, and the fixture fails on it. The early case accepts both orders and prints the one it saw. The late case requires the lifeline first, because the host has seen the crash before it closes.

Both cases require:

- one crash reason, `Content process disconnected`, for the opener and the first popup,
- 24 callbacks, each released once with `StaleDocument` after revocation, with no captured value retained and no repeat after the close or the crash,
- no pending evaluation and no scope for the closed view, and one close notice,
- the opener's crash document names the reason, and the first popup's is blank,
- a new load recovers both, the failed identities are stale, and the independent survivor keeps its scope.

Both cases passed with the unchanged patch on their first native run. The early case took the lifeline-first order in all six runs (three direct runs and three runner repeats), and none took the close-first order. The prediction expected the close-first order in most runs, so that part did not hold. The rest held. So these cases do not reach the guard in `handle_panic_in_webview`, and the case that closes before the kill remains the only one that does. A close-first run with a dead child (where the exit message to the child may fail to send) has no observation.

In the lifeline-first order the host receives a crash notice for a view that it asked to close. The constellation cannot know of the request before it handles it, and the patch's guard covers only views that it no longer holds. The probe keeps the handle after the request, so its delegate is still reachable. A product close drops the last handle, and then no delegate exists to notify. The owner accepted this behavior on 2026-12-07. A crash notice after the close notice still fails the cases. See the [recorded decisions](phase-3-plan.md#recorded-decisions-2026-12-07).

No negative control is recorded. The only edit that the order bears on is the removal of the closed-view guard, which these cases do not reach, and the case that closes before the kill fails first on it. The other edits of recovery fail the barrier cases first, because the lifeline-first order takes the same host path as any kill.

## Kill during JavaScript execution

The kill fixtures above end a child that waits at a script-thread barrier. This case ends a child that runs JavaScript.
`content-process-kill-during-javascript` is a multiprocess case in `processes-core`. It has no exit variant, because the barrier message that asks a child to exit cannot reach a script thread that spins. IPC writes are not covered.

The source reading, before the first run: the lifeline path does not read the child's state. `handle_content_process_disconnected` looks for pipelines of the closed event loop that still belong to a browsing context or a pending change. It then calls `handle_panic` with the reason `Content process disconnected`. The host's pending callbacks are held by the host's evaluator, not by the child. `deliver_revoked` gives each one `StaleDocument` after `Active(None)`. A running evaluation is one more pending callback. The prediction, in full, is in the [evidence](../experiments/phase3/document-kill-during-javascript-evidence-2026-12-07.json). In short: the same outcome as the barrier kill, with nine callbacks for the opener (the running evaluation and eight queued ones) and eight for the popup, and no success reply for the running evaluation.

The fixture opens a view and a popup that shares its content process. It reads the process id at a barrier, before the loop, because a barrier message cannot reach a script thread that spins. The popup's id must equal the opener's and differ from the host's.
The host then queues one evaluation in the opener. The script spins in a loop that ends 30 seconds after it starts. After 300 ms of spinning, the loop logs `s1-kill-spinning` from inside itself. The host waits for that console message. A page console message grants no host authority, and the active interruption cases use the same ordering.
The host then queues eight callbacks for the opener and eight for the popup, behind the loop. It drives the engine for 300 ms and requires:

- no reply to the running evaluation, and no call of any of the 16 queued callbacks,
- nine pending evaluations for the opener (the loop and the eight) and eight for the popup,
- exactly one console message, the marker, and no crash notification,
- the opener's and the popup's scope still active.

Only then does the host run `kill -KILL` on the recorded process id. It sends no further work.

The ordering argument: the loop logs the marker only after 300 ms of its own spinning, so the script thread was inside the loop when the host received it. The loop ends 30 seconds after its start, so it had at least 29.7 seconds left at that moment. The host waited 300 ms more and sent the signal. The checks above show that the thread did not answer queued work in that time, so it still spun. The fixture then requires lifeline recovery within five seconds and from the marker within 20 seconds, so the loop cannot have ended first. The running evaluation's reply must be `StaleDocument`, and no `loop-finished` result can arrive. A trial that sends signal 0 in place of `KILL` (scratch, not checked in) fails the case with "Lifeline recovery after a kill during JavaScript failed: E4 process deadline exceeded", with the opener's scope still active, nine pending evaluations, and no callback called. So the case depends on the signal.

After the signal the fixture requires, as the barrier kill cases do:

- the opener and the popup each report the single crash reason `Content process disconnected`,
- the host's revocation precedes every terminal callback, and each of the 16 queued callbacks gets `StaleDocument` once and releases its captures,
- the running evaluation's callback gets `StaleDocument` once, its reply is rejected before host allocation, and both views hold no pending evaluation,
- the opener's crash document names the reason, and the popup's is blank (`about:blank`, without the reason, as in the shared-process case),
- a new load recovers each view, each failed identity is stale, and the independent survivor keeps its scope.

The case passed with the unchanged patch on its first native run. The prediction held, so no baseline constant, no patch change, and no owner decision follows. Lifeline recovery took 337 ms from the marker, which includes the 300 ms wait.
The background hang monitor may report a hang of the spinning script thread. The fixture does not assert on it.

No negative control is recorded. The host path after the lifeline closes is the same as in the barrier kill cases, so every edit of that path fails those cases first. No one-line edit was found that only this case detects, because the child's state is not read after the signal. The case runs as part of `processes-core`, which has no case gate.

## Kill during page script

The case above ends a child that runs a host evaluation's loop. This case ends a child that runs page-owned script, with no host evaluation in flight.
`content-process-kill-during-page-script` is a multiprocess case in `processes-core`, after `content-process-kill-during-javascript`. It has no exit variant, for the same reason. IPC writes are not covered. A page event handler and parser-run script are not covered either. The fixture arms a page timer, and a timer's callback runs the way an event handler does, on the script thread. The case does not show that the paths are equal.

The source reading, before the first run: the host path of a kill reads no child state, so a child in a page-owned loop takes the same path as a child in a host evaluation's loop. The only difference at the host is the pending table. The loop is not a host evaluation, so the host holds no callback for it. The prediction, in full, is in the [evidence](../experiments/phase3/document-kill-during-page-script-evidence-2026-12-09.json). It was written to that file, with only its `prediction` field, before the case existed and before any run.

The fixture opens a view and a popup that share a content process, and reads the process id at a barrier, before the timer exists. A host evaluation then calls `setTimeout` with delay 0 and replies `armed`. The timer's callback spins for 30 seconds and logs `s1-kill-page-spinning` from inside the loop after 300 ms. The host waits for that console message. It then queues eight callbacks for each view, drives the engine for 300 ms, and requires no call of any callback, eight pending evaluations for each view, exactly the one console message, and both scopes active. Only then does it run `kill -KILL`.

The ordering argument is the one of the previous case. The host holds no reply to wait for, so the console marker and the unanswered callbacks are the only signs that the script thread is inside the loop. After the signal the fixture requires the same results as the previous case, with 16 callbacks and no loop reply: one reason `Content process disconnected` for both views within five seconds, `StaleDocument` once for each callback after revocation, the opener's crash document naming the reason, the popup's blank, recovery by a new load, stale old identities, and the independent survivor's scope.

The case passed with the unchanged patch on its first native run, and the prediction held. No negative control is recorded, for the reason given for the previous case. The background hang monitor may report a hang. The fixture does not assert on it.

## Construction failure audit

The script thread constructs a document only after the navigation response headers arrive.
The fixture host withholds selected navigation responses, so their pipelines exist without a document.
A new probe message sends the existing script-thread panic to a view's newest pending top-level pipeline.
Its acknowledgment reports whether that pipeline runs in an event loop other than the active document's.
Both fixtures require a separate event loop and the exact unwind reason. These checks prevent a vacuous pass.

The first fixture withholds a new view's first response.
The constellation has no top browsing context for that view until activation.
Nine identity, unscoped, and foreign-scoped requests fail with `InternalError` and retain no callback or capture.
The host also refuses admission, because no document is active.
After the unwind, the panic handler sends `Active(None)` and the crash notification.
It then finds no top browsing context and returns before crash recovery. Pipeline exit sends a second `Active(None)`.
The view then has no browsing context and no pending change.
Evaluation still fails with `InternalError`. Load and reload also require a top browsing context, so the view cannot recover.
Close and final release still notify the host. An independent view remains usable.

The first multiprocess run found an ordering hazard in the fixture.
The second `Active(None)` can arrive after the crash notification.
That event revoked the next request with `StaleDocument` instead of `InternalError`.
Both outcomes are terminal denials. A host must not assume that the crash notification is the last revocation from that failure.
The fixture now waits for the crash notification and both events, and requires exactly that sequence.

The second fixture withholds a cross-site navigation from a live view.
The pending pipeline runs in a separate event loop, and the active document stays live.
The host queues eight callbacks while the active document's script thread waits at a barrier.
It unwinds the pending pipeline's thread and drives the engine inside the barrier.
The barrier makes revocation the only path that can complete those callbacks.
Upstream recovery treats the failure as a failure of the whole view.
The panic handler revokes the healthy active document and releases all eight callbacks. A crash document then replaces it.
The host rejects the retained reply, the view navigates normally, and the engine rejects the old scope.
The owner accepted this replacement as product behavior.

These fixtures characterize existing engine and patch behavior. The only engine change is the probe message, so they have no negative control.
The [partial response audit](#partial-response-audit) covers failures after the response headers.
The [synchronous construction audit](#synchronous-construction-audit) covers `about:blank`, `srcdoc`, and `document.write` documents.
The recovery audit below covers content-process exit and kill before construction.

## Partial response audit

Servo activates a navigation's document when the response headers arrive, before the body is complete.
Its parser buffers the first 1,445 body bytes for MIME sniffing. It creates the DOM only after that buffer fills or the body ends.
Servo's request interceptor buffers an intercepted body until the load finishes, so an intercepted response cannot stream.
These fixtures therefore serve the document from a loopback HTTP server through the real loader.
The server sends the headers and part of the body, then holds the connection open.

The first case sends a body shorter than the sniffing buffer.
The active document has no document element, and its inline script has not run.
The second case pads the body past the buffer. The parser runs an inline script and then blocks on a classic script that the host withholds.
Servo's prefetch tokenizer and the parser each request that script, so the host withholds two requests.
The case requires the `loading` state and requires that the element after the script does not exist.

In each case, the host unwinds the script thread and then queues eight callbacks.
Revocation precedes all eight terminal callbacks, and the retained reply cannot allocate. The crash page shows the failure reason.
The host then releases the withheld scripts and the rest of the main body.
After 300 milliseconds the crash page keeps its identity, no other failure occurs, and the engine reports no error.
The failed document never reports DOM readiness or load completion, and its identity is stale.
Reload from the crash page restores the failed URL with its loopback origin. A new URL also recovers.
The server's write of the held tail succeeded in every run. This shows only that the socket accepted the bytes.
The fixture cannot tell whether Servo cancels or drains the failed document's open fetches.

These cases characterize existing behavior. The engine patch is unchanged, so they have no negative control.
Both use a top-level navigation from a new view and a script-thread unwind.
The [synchronous construction audit](#synchronous-construction-audit) covers `about:blank`, `srcdoc`, and `document.write`.
The [cross-site parsing audit](#cross-site-parsing-audit) covers a cross-site navigation, a cross-site subframe, a sandboxed `srcdoc` child, and process exit and kill during parsing.

## Synchronous construction audit

Servo constructs `about:blank` and `srcdoc` documents in the script thread without a navigation fetch.
The task that receives the load builds the document, so a script-thread unwind cannot reach such a pipeline before construction.
These fixtures therefore unwind the script thread of a complete `about:blank` document or of a document whose parser waits for a withheld script.
Five shared cases use a new view and the existing script-thread panic:

- `about-blank-failure`: The view's initial `about:blank` document unwinds after it reports DOM readiness and load completion.
- `about-blank-write-failure`: `document.write` into that document opens a script-created parser. The written script stays withheld.
- `srcdoc-parser-blocked-failure`: A `srcdoc` child waits for a withheld script.
  The parent reads the child's `loading` state synchronously, so both documents run in one script thread.
  The parent reports DOM readiness, but its load event waits for the child.
- `document-write-parser-blocked-failure`: An inline script writes an external script during the initial parse.
  The parser waits for that script, and the document reports no readiness.
- `document-open-write-failure`: `document.open()` resets a complete document, and the written script stays withheld.

Both write-after-load cases allocate a fresh incarnation in the same pipeline. The engine rejects the reset script's result.
Each parser-blocked case received exactly one request for its withheld script.
Each case requires revocation before eight terminal callbacks, released captures, and an empty pending table.
The host rejects the retained reply before allocation. The engine rejects the failed identity and, after a reset, the source identity.
The host then releases the withheld script. After 300 milliseconds the crash document keeps its identity.
No other failure occurs, the engine reports no error, and the failed document reports no further readiness.
Reload restores the original load. A new URL recovers, and an independent view stays usable.
For `document.open()` and `about:blank`, reload restores the document without the written content.

The crash document depends on the failed document's URL.
For an HTTP URL, the crash document is Servo's error page with the failure reason. Its origin is `null`, and an inserted script does not run.
For `about:blank`, Servo uses its synchronous load, which ignores the crash details. The crash document is blank.
That load also sets the active sandboxing flags from the target snapshot parameters and the CSP list.
Crash recovery uses default snapshot parameters, so these flags are empty.
The blank crash document has the origin `null`, and it runs inserted scripts. The reloaded `about:blank` document also has the origin `null`.
The error-page path skips that step and keeps the crash load's creation flags.
A host cannot tell a blank crash document from an ordinary `about:blank` document by content.
Only the crash notification and the fresh identity identify it. The product's native error state must cover these views.

A sixth shared case, `javascript-url-crash-recovery`, checks the same synchronous path for a document that a `javascript:` URL created.
The JavaScript result replaces the source document in a new pipeline. That pipeline's load data keeps the result.
The case requires the same revocation before eight terminal callbacks, released captures, and rejection of the retained reply.
At this audit, crash recovery rendered the JavaScript result again as the crash document.
That document had the source URL and the page's real origin, `https://bulwark.invalid`. It did not contain the failure reason.
Its own inline script and an inserted script both ran.
Reload replaced the crash document with its original load, and that load rendered the same result again with the same origin.
A new URL recovered, and an independent view stayed usable. The behavior was the same in both modes.
The [JavaScript URL crash page](#javascript-url-crash-page) section supersedes this finding. The patch now drops the result from the crash load.

The first five cases characterize existing behavior. The engine patch was unchanged at this audit, so they have no negative control.
They do not cover process exit or kill during these parses.
The [cross-site parsing audit](#cross-site-parsing-audit) covers cross-site subframes and a `srcdoc` child in another event loop.

## Cross-site parsing audit

This audit fails documents while their parser waits for a withheld script in an event loop of their own.
A loopback HTTP server serves each cross-site document through the real loader and holds the response open.
The server sends the headers and a body that is longer than the sniffing buffer.
The parser runs the first script and then waits for a withheld classic script.

Servo has no pending top-level document that parses.
The script thread creates the document when the response headers arrive and asks the constellation to activate it at that time.
The parser receives body bytes only after that request.
The cross-site navigation case checks this. While its document parses, the probe for a pending top-level pipeline finds none.
A failure before the headers is the [pending navigation failure](#construction-failure-audit).

The engine patch adds two probe messages and four probe methods. They select the newest child frame of the active top-level document.
One method unwinds that frame's script thread and reports whether its event loop differs from the top-level document's.
The other three use the existing barrier on that frame's content process to exit it, kill it, or read its process id.
The probes do not change engine behavior outside the fixture. A frame's state reaches the parent only through `postMessage`, which orders the fixture.

Three shared cases unwind a script thread:

- `cross-site-parser-blocked-failure`: A view loads two documents at the fixture origin, opens a popup, and navigates to the loopback site.
  The popup's `about:blank` document shares the source document's event loop.
  The parsing document runs in another event loop, and the source document stays in history.
- `cross-site-subframe-parser-blocked-failure`: A parent at the fixture origin has a child frame from the loopback site.
  The child waits for its withheld script, and the parent's load event waits for the child.
  One popup stays at `about:blank` in the parent's event loop. A second popup loads the loopback site, so it shares the child's event loop.
- `sandboxed-srcdoc-parser-blocked-failure`: A parent has a `srcdoc` child with `sandbox="allow-scripts"`.
  The child has an opaque origin. Servo never reuses an event loop for such a load, so the child runs in a new event loop.
  One popup stays at `about:blank` in the parent's event loop.

In both frame cases, the probe reports a separate event loop. The parent cannot read the child's document and receives `SecurityError`.
The cross-site child requested its withheld script twice, and the `srcdoc` child requested it once.

Four multiprocess cases end a content process at the barrier instead:

- `cross-site-parser-blocked-process-exit` and `cross-site-parser-blocked-process-kill` end the parsing document's process.
- `cross-site-subframe-process-exit` and `cross-site-subframe-process-kill` end the child frame's process.

In multiprocess mode, every case checks the engine-reported process ids.
The parsing document's process differs from the host's and from the source-loop popup's process.
A child frame's process differs from the host's and from the parent's process.
The parent-loop popup shares the parent's process, and the child-site popup shares the child's process.

A failure of an event loop revokes every view that has a pipeline in that event loop.
Upstream recovery then replaces each of those views with a crash document.
Views whose pipelines all run in other event loops keep their scope.
The cases assert these scope results:

- Cross-site navigation: The parsing document loses scope. The popup in the source event loop keeps its scope, and its retained reply still passes the host allocation check.
  Recovery also closes the source document's history pipeline, although that event loop stays healthy.
- Cross-site subframe: The healthy parent loses scope, although it runs in another event loop. The child is gone with its event loop.
  The child-site popup in the child's event loop loses scope. The parent-loop popup keeps its scope and its retained reply.
- Sandboxed `srcdoc` child: The healthy parent loses scope. The parent-loop popup keeps its scope and its retained reply.
- An independent view keeps its scope in every case.

The host holds each revoked document's eight callbacks. For a frame failure, a barrier on the healthy parent's script thread holds them, so only revocation can complete them.
For the subframe process cases, the child-site popup's eight callbacks reach the blocked child before it ends.
Each revoked view receives revocation before its terminal callbacks and the exact reason.
The reason is `S1 probe actual script-thread panic` for an unwind and `Content process disconnected` for exit and kill.
Captures release, the pending tables are empty, and each revoked view's retained reply fails the host allocation check.
Each crash document is Servo's error page with the failure reason.

The host then releases the withheld scripts and the held response tail.
After 300 milliseconds the crash document keeps its identity, no other failure occurs, and the engine reports no error.
The failed document never reports load completion. The server's write of the held tail succeeded in every run.
The engine rejects each failed identity.
For the navigation, reload restores the loopback document with its loopback origin. Back rebuilds the source document with a fresh identity and the fixture origin.
For the frames, reload restores the parent with the fixture origin, and the parent reports load completion after the child completes.
A new URL recovers each revoked view, and the independent view stays usable.

These cases characterized the behavior before the [frame failure containment](#frame-failure-containment) change.
That change replaces the frame results. The healthy parent now keeps its document and its scope, and only the frame shows an error page.
The navigation results do not change.
The [pending frame audit](#pending-frame-audit) covers a pending navigation in a child frame and process loss of the sandboxed `srcdoc` child.
The [frame path audit](#frame-path-audit) covers history traversal inside a frame after a contained failure.

## Pending frame audit

This audit fails a child frame whose navigation waits for its response headers.
It also ends the process of the sandboxed `srcdoc` child while its parser waits.

A parent at the fixture origin loads a same-site child frame and completes its load.
A host evaluation then sets the frame's `src` attribute.
The constellation creates a new pipeline for the frame's browsing context. That pipeline stays a pending change until its document activates.
The host withholds the navigation response, so the pending pipeline has no document.
The old child document stays active, and the parent still reads its marker.
The parent keeps its identity and reports no further readiness.
The probe for a pending top-level pipeline finds none.

The engine patch adds one probe message and four probe methods. They select the view's newest pending change for a child browsing context.
One method unwinds the script thread of that pending pipeline and reports whether its event loop differs from the top-level document's.
The other three use the existing barrier on that pipeline's content process to exit it, kill it, or read its process id.
The script thread accepts the unwind and the barrier for a pipeline without a document.
The probes do not change engine behavior outside the fixture.

Three shared cases unwind the event loop of the pending pipeline:

- `same-site-frame-pending-navigation-failure`: The frame navigates within the fixture origin.
  The pending pipeline shares the parent's event loop, so the parent's script thread unwinds.
  One popup stays at `about:blank` in the parent's event loop.
- `cross-site-frame-pending-navigation-failure`: The frame navigates to the loopback site.
  A popup loaded that site before the navigation, so the pending pipeline joins the popup's event loop.
  A second popup stays at `about:blank` in the parent's event loop.
- `cross-site-lone-frame-pending-navigation-failure`: The frame navigates to a site that no other document uses.
  The pending pipeline is the only pipeline in a new event loop.
  One popup stays at `about:blank` in the parent's event loop.

The probe reports the parent's event loop for the same-site case and a separate event loop for both cross-site cases.
The host withholds the cross-site navigations before they reach a network. The loopback server receives only the popup's request.

Six multiprocess cases end the process of the pending pipeline at the barrier instead:

- `same-site-frame-pending-process-exit` and `same-site-frame-pending-process-kill`.
- `cross-site-frame-pending-process-exit` and `cross-site-frame-pending-process-kill`.
- `cross-site-lone-frame-pending-process-exit` and `cross-site-lone-frame-pending-process-kill`.

In multiprocess mode, every case checks the engine-reported process ids.
The parent, its active child, and the parent-loop popup share one process. The same-site pending pipeline also runs in that process.
The cross-site pending pipeline runs in another process, which it shares with the child-site popup.
The lone pending pipeline runs in a process that differs from the host's, the parent's, and the independent view's.

The panic handler and the lifeline handler select every pipeline in the failed event loop, including pending pipelines.
Each view that owns one of those pipelines is revoked and recovered.
The cases assert these scope results:

- Same-site: The parent and the parent-loop popup lose scope. Both run in the failed event loop.
  The popup's crash document is blank, because the popup was at `about:blank`.
- Cross-site: The healthy parent loses scope. Its only pipeline in the failed event loop is the pending pipeline.
  The child-site popup loses scope. The parent-loop popup keeps its scope and its retained reply.
- Cross-site, alone: The healthy parent loses scope. The parent-loop popup keeps its scope and its retained reply.
- An independent view keeps its scope in every case.

The host holds eight callbacks for the parent and for each popup that loses scope.
In the cross-site cases, a barrier on the healthy parent's script thread holds the parent's callbacks, so only revocation can complete them.
In the process cases, the barrier holds the callbacks of each view in the failed process before that process ends.
Each revoked view receives revocation before its terminal callbacks and the exact reason.
Captures release, the pending tables are empty, and each revoked view's retained reply fails the host allocation check.
The parent's crash document is Servo's error page with the failure reason. So is the child-site popup's crash document.

The host then answers the withheld navigation with a document that sets a marker and posts a message to its parent.
After 300 milliseconds each crash document keeps its identity, no other failure occurs, and the engine reports no error.
The failed parent reports no further readiness. The engine rejects each failed identity.
Reload restores the parent with the fixture origin, and its frame loads the original child document.
A new URL recovers the parent and each revoked popup. The independent view stays usable.

In the lone process cases, no active document shares the failed process.
The source shows that the lifeline handler then treats the process as live only through the pending-change clause of the [recovery audit](#pending-process-and-recovery-audit).
In the other process cases, an active document in the failed process also makes it live.
That clause's negative control stops at the first pending-process case.
The [frame failure containment](#frame-failure-containment) section adds a control that isolates the clause for frames.

Two more multiprocess cases end the process of the sandboxed `srcdoc` child from the [cross-site parsing audit](#cross-site-parsing-audit):
`sandboxed-srcdoc-process-exit` and `sandboxed-srcdoc-process-kill`.
The child's process differs from the host's and from the parent's process. The parent-loop popup shares the parent's process.
The lifeline revokes the healthy parent before eight callbacks that a barrier holds on the parent's script thread.
The reason is `Content process disconnected`. The parent-loop popup keeps its scope and its retained reply.
The crash page, late-data, reload, new URL, and survivor checks of the unwind case also pass.

These cases characterized the behavior before the [frame failure containment](#frame-failure-containment) change.
That change replaces the healthy parent's results in both cross-site layouts and in the sandboxed `srcdoc` process cases.
The same-site results do not change.
Each case navigates a loaded frame through its `src` attribute.
The [frame path audit](#frame-path-audit) covers a frame's first navigation and history traversal inside a frame.
A navigation that the child starts and a pending traversal inside a frame remain unchecked.

## Frame failure containment

The owner decided that a child frame's failure must stay inside that frame, per the [recorded decisions](phase-3-plan.md#recorded-decisions-2026-11-26).
A healthy parent in another event loop keeps its document and its scope. Only the failed frame shows an error state.
This applies to an active frame and to a frame whose navigation is pending.

The panic handler selected every view with a pipeline in the failed event loop.
It then replaced each of those views with a crash page, as for a failure of the view's own document.
The experimental patch now sorts those views into two groups.
A view fails if its active top-level pipeline or a pending top-level pipeline ran in the failed event loop.
A view without a top-level browsing context also fails. Each failed view keeps the existing recovery.
It receives revocation, a crash notification, and a crash page, as before.
Every other view keeps its document and its scope. It receives no lifecycle event and no crash notification.
It receives one [frame failure notice](#frame-failure-notice) instead.
One failure can therefore send crash notifications to several views, and a host must expect each of them.
The lifeline handler uses the same panic handler, so process exit and kill follow the same rules.
A failed send to a frame's pipeline now follows the same rules for its view, per the [frame send failure](#frame-send-failure) section.
A send that fails against a really dead script thread or killed content process follows them too, per the [dead event loop](#frame-send-to-a-dead-event-loop) section.

In a surviving view, the patch finds each outermost frame whose current or pending pipeline ran in the failed event loop.
It builds a crash load from that pipeline's load data, with every sandboxing flag, as the top-level recovery does.
After the failed pipelines close, the constellation sends the existing `NavigateIframe` message to the frame's parent.
That message replaces the frame's current history entry.
The parent's frame element then starts this navigation as its own, so it accepts the new pipeline at activation.
The source shows that a crash pipeline created only in the constellation would not match the frame element's pending pipeline.
The patch also closes any other pending pipeline of that frame, so a later activation cannot replace the crash page.
Inactive history pipelines of a surviving view in the failed event loop are marked for reload before they close, as the top-level recovery does.
The [frame path audit](#frame-path-audit) checks both paths.

The frame's error state is Servo's error page with the failure reason.
The page has every sandboxing flag, so it has an opaque origin and runs no scripts.
Servo never reuses an event loop for a sandboxed origin, so the page runs in a new event loop. In multiprocess mode, it runs in a new content process.
For a failed pending navigation, the error page replaces the old child document. Its load data is that of the failed navigation.
The parent cannot read the error page, and the host has no evaluation path into a frame.

The script thread loads `about:blank`, `about:srcdoc`, and `javascript:` URL documents synchronously, without the crash fetch.
For a `srcdoc` frame, that path would parse the frame's markup again as the crash document.
The patch therefore sends every crash load of a child frame through the fetch path.
Top-level crash loads keep the synchronous `about:blank` path. The owner's decision for failed views at `about:blank` applies to them.
The [JavaScript URL crash page](#javascript-url-crash-page) section removes a `javascript:` URL result from every crash load.

A new probe reports the constellation's record of the active top-level document's newest child frame.
It returns the frame's current pipeline, whether that pipeline is live, its crash details, and whether the frame has a pending pipeline.
Page JavaScript cannot supply these values.

Four shared cases and eight multiprocess cases now assert the contained behavior:

- `cross-site-subframe-parser-blocked-failure`, `cross-site-subframe-process-exit`, and `cross-site-subframe-process-kill`.
- `sandboxed-srcdoc-parser-blocked-failure`, `sandboxed-srcdoc-process-exit`, and `sandboxed-srcdoc-process-kill`.
- `cross-site-frame-pending-navigation-failure`, `cross-site-frame-pending-process-exit`, and `cross-site-frame-pending-process-kill`.
- `cross-site-lone-frame-pending-navigation-failure`, `cross-site-lone-frame-pending-process-exit`, and `cross-site-lone-frame-pending-process-kill`.

Each case holds the healthy parent's script thread at a barrier and queues eight callbacks there.
Inside the barrier, the host waits until the probe shows that the failed pipeline is gone.
For a pending navigation, the old child pipeline is still current and live, and the frame has no pending pipeline.
The host also waits for revocation of each other view in the failed event loop, and then for 200 milliseconds.
The parent has no terminal callback, no revocation, and no crash notification at that point.
It has exactly one frame failure notice.
After release, all eight callbacks succeed in the same document. Each scoped result carries the parent's identity.
The parent's retained reply passes the host allocation check, and its pending table is empty.
The probe then shows a new, live frame pipeline whose crash details begin with the exact reason.
The frame has no pending pipeline.

The parent keeps its identity. For a parsing child, its load event waited for the child.
That event now fires after the error page loads, and the host receives `LoadComplete` for the parent.
A parent with a pending frame navigation had already completed its load. Its readiness events do not change.
The parent still receives `SecurityError` when it reads the frame, because the error page has an opaque origin.
In the pending cases, this shows that the error page replaced the old same-origin child.
In multiprocess mode, the error page's process differs from the host's, the parent's, and the failed process.

The child-site popup's own top-level document ran in the failed event loop.
It still receives revocation before its eight terminal callbacks, the exact reason, and a crash page.
The parent-loop popup keeps its scope and its retained reply. An independent view keeps its scope.

The host then releases the withheld scripts, the held response tail, or the withheld navigation response.
After 300 milliseconds, the parent keeps its identity and readiness, and the frame keeps the same error page pipeline.
No crash notification reaches the parent, no other failure occurs, and the engine reports no error.
A late navigation response does not reach the parent's message listener.
Reload replaces the parent with a fresh identity and rejects the old scope. The frame then loads its original child.
A new URL recovers the parent, and the child-site popup recovers with a new URL.

The same-site pending cases keep their earlier assertions.
The pending pipeline shares the parent's event loop, so the parent's own top-level document fails.
The parent and the parent-loop popup receive revocation, crash notifications, and crash documents.
The cross-site navigation parse cases also keep their assertions, because the parsing document is the view's own top-level document.

Three negative controls each use a separate preparation. Each keeps the new probe and the converted fixture.
The first control restores the previous panic handler and the previous synchronous loads.
It passes thirty-nine cases in each mode and fails at `cross-site-subframe-parser-blocked-failure`.
Inside the barrier, the parent had eight terminal callbacks and the crash notification `S1 probe actual script-thread panic`.
The second control counts only top-level pending pipelines as live in the lifeline handler.
It passes all fifty-six shared cases, because single-process mode has no lifeline.
In multiprocess mode, it passes seventy cases and fails at `cross-site-lone-frame-pending-process-exit`.
The wait inside the barrier reached its four-second bound. The probe still reported the frame's pending pipeline.
The lone pending frame cases therefore depend on the lifeline's pending-change clause.
The third control keeps containment and restores the synchronous loads for frame crash loads.
It passes forty cases in each mode and fails at `sandboxed-srcdoc-parser-blocked-failure`.
The frame's crash load parsed the `srcdoc` markup again and requested the withheld script a second time. The parent's load never completed.
The first and third controls failed in all three runs of each mode. The second failed in all three multiprocess runs.
Each control stops at its first failure.
Both existing Servo controls pass with each control.

## Frame path audit

This audit checks three paths of the [frame failure containment](#frame-failure-containment) change.
Each case holds the healthy parent's script thread at a barrier and queues eight callbacks there, as the containment cases do.
One popup stays at `about:blank` in the parent's event loop.
A second intercepted site, `https://frame-site.invalid`, serves cross-site child documents. Each child posts its path to its parent.
The parent also counts its frame's load events in a page variable. These page values only order the fixture.

Three shared cases unwind a script thread:

- `frame-initial-navigation-failure`: The parent's markup contains a frame whose first navigation goes to a site that no other document uses.
  The host withholds that response, so the frame's first pipeline stays pending alone in a new event loop.
- `frame-healthy-pending-navigation-failure`: A loaded cross-site child runs in an event loop of its own.
  A host evaluation then navigates the frame to a third site, and the host withholds that response. The child's event loop fails.
- `frame-history-failure`: The frame loads a cross-site child and then a second child from the same site.
  Servo places both children in one event loop, because they share a site. That event loop fails while the second child is current.

Six multiprocess cases end the same process at the barrier instead:
`frame-initial-navigation-process-exit`, `frame-initial-navigation-process-kill`, `frame-healthy-pending-process-exit`,
`frame-healthy-pending-process-kill`, `frame-history-process-exit`, and `frame-history-process-kill`.
The failed pipeline's process differs from the host's, the parent's, and the independent view's.
The parent-loop popup shares the parent's process. In the healthy pending cases, the pending pipeline runs in a third process.

In every case, the parent has no terminal callback, no revocation, and no crash notification inside the barrier.
It has exactly one frame failure notice there.
After release, all eight callbacks succeed in the same document, and the parent's retained reply passes the host allocation check.
The frame then shows Servo's error page in a new pipeline, whose crash details begin with the exact reason.
In multiprocess mode, the error page's process differs from the host's, the parent's, and the failed process.
The parent-loop popup keeps its scope and its retained reply. An independent view keeps its scope.
No path needs an engine change. These cases characterize the existing containment patch.

### First navigation

Servo creates a frame's browsing context with an initial `about:blank` document in the parent's event loop.
The frame's first navigation is then an ordinary pending change of that browsing context.
`contained_failed_frames` skips a pending pipeline that creates a new browsing context.
That skip applies only to the initial `about:blank` pipeline, and that pipeline always runs in the parent's event loop.
Before the failure, the probe reports the `about:blank` pipeline as current and a pending pipeline for the frame.
The parent reads `about:blank` from its frame. The frame element has fired no load event.
The parent reports DOM readiness, but its load event waits for the frame.
The failure closes the pending pipeline. Inside the barrier, the `about:blank` document is still current and live.
The error page then replaces the `about:blank` document. The parent reads `SecurityError` from its frame.
The frame element fires one load event, and the host receives `LoadComplete` for the parent.
The source shows that the element fires its load event before it releases the parent's load blocker.
The joint session history keeps one entry. A late navigation response reaches no live document.
Reload replaces the parent, and its frame's first navigation waits again. A new URL recovers.
In multiprocess mode, no active document shares the failed process.
The source shows that only the lifeline's pending-change clause makes it live, as in the lone pending frame cases.

### Healthy pending navigation

Before the failure, the probe reports the child's pipeline as current and a pending pipeline for the frame.
The failure closes the child's pipeline. The patch also closes the healthy pending pipeline in the third event loop.
Inside the barrier, the probe reports no live current pipeline and no pending pipeline.
The error page replaces the child. The frame element fires its second load event, and the joint session history keeps one entry.
The host then answers the withheld navigation. That document reaches no live document, and the parent receives no message from it.
The frame keeps the same error page pipeline. No crash notification follows, and the engine reports no error.
Reload replaces the parent, and its frame loads the original child. A new URL recovers.

### Frame history

Before the failure, the parent's joint session history has two entries, and the frame element has fired two load events.
The first child is an inactive history entry in the failed event loop.
The patch marks that entry for reload before its pipeline closes, as the top-level recovery does.
The error page replaces the second child's entry. The history keeps two entries, and the frame element fires a third load event.
Back rebuilds the first child in a new pipeline. That pipeline differs from the error page and from the first child's original pipeline, which closed with the failed event loop.
In multiprocess mode, the rebuilt child runs outside the failed process.
The rebuilt child posts its path again, but the frame element fires no load event for it.
The source shows that the element accepts a load only from a navigation that it started, and a traversal rebuild is not such a navigation.
Forward restores the same error page pipeline with its crash details.
The parent keeps its identity, its activation generation, and its scope through both traversals.
A top-level navigation and back then restore the parent with a fresh identity, and the engine rejects the old one.
The restored parent's frame shows the same error page pipeline, and its history has three entries.

### Isolation controls

Two controls each use a separate preparation and the final fixture. Each removes one existing part of the containment patch.
The first control keeps a failed frame's healthy pending pipeline open.
The second control does not mark a contained frame's inactive history entries for reload.
Each control failed in all three runs of each mode.
The first control fails at `frame-healthy-pending-navigation-failure` in each mode, and at `frame-healthy-pending-process-exit` in multiprocess mode.
After the four-second barrier wait, the probe still reported a pending pipeline for the frame.
The second control fails at `frame-history-failure` in each mode, and at `frame-history-process-exit` in multiprocess mode, at the fixture deadline.
A diagnostic rerun with constellation logs showed no reload of the first child's entry after the error page activated.
Every earlier case passed with each control, including all fifty-one documents cases of that checkpoint.
The frame path cases therefore depend on both existing parts of the containment patch.
The [frame path evidence](../experiments/phase3/document-frame-paths-evidence-2026-11-27.json) records these controls.

## Frame failure notice

The owner decided that a contained frame failure must send an engine notification for the view that keeps its document, per the [recorded decisions](phase-3-plan.md#recorded-decisions-2026-11-27).
The view keeps its document and its scope. The notification does not revoke the view and does not replace it.

The experimental patch adds `WebViewDelegate::notify_frame_failure` and a `FrameFailure` record.
The record holds the active document identity, the outermost failed frames, the failure reason, and an optional backtrace.
Each `FailedFrame` has a browsing context, a failed pipeline, an optional failed pending pipeline, and a structured path.
The patch exports `BrowsingContextId` and `PipelineId` from the `servo` crate for this record.
The record's `document` field holds an optional snapshot of the active document identity at the time of sending.
Each path has its own optional root identity.

### Frame path

The owner decided on 2026-11-28 that the notice must name each failed frame by a structured path, not by the top-level document alone.
The patch adds two plain data types to `servo-embedder-traits`, and `servo` re-exports them:

- `FramePath { document: Option<DocumentIdentity>, active: bool, frames: Vec<FramePathStep>, resolution: FramePathResolution }`
- `FramePathStep { browsing_context_id, pipeline_id }`
- `FramePathResolution`: `Complete`, `RootWithoutIdentity`, or `UnresolvedChain`

`FailedFrame` gains a `path: FramePath` field. Its two earlier fields stay, and they equal the path's last step. `FailedFrame` is no longer `Copy`, because the path holds a vector.
It also gains `pending_pipeline_id: Option<PipelineId>`. See [Two failed pipelines of one frame](#two-failed-pipelines-of-one-frame).

The path's root is the top-level document that contains the frame tree. This can be the active entry or an inactive back or forward entry.
The constellation calls `contained_failed_frames` before it closes the failed pipelines.
This function calls `frame_path` with the failed frame's browsing context and selected pipeline.
`frame_path` starts at that frame and follows parent pipeline links to the view's top-level browsing context.
It reverses the steps to put the outermost frame first. Each intermediate step names the browsing context and pipeline that contain the next frame.
The last step repeats the browsing context and pipeline in `FailedFrame`. A direct child has one step. A frame inside a healthy frame has two.
The [three-step fixture](#three-step-frame-path) adds a second healthy ancestor to the path.

For a resolved root, `frame_path` reads the last identity for its pipeline.
It sets `active` by comparing the root pipeline with the current top-level pipeline.
The owner decided on 2026-11-30 that a path with an unresolved root must be marked, and that the mark must tell two causes apart.
`FramePath.resolution` carries the mark:

- `Complete`: the chain reached the top-level pipeline, and the engine issued that pipeline an identity. `document` holds it.
- `RootWithoutIdentity`: the chain reached the top-level pipeline, but the engine has yet to issue it an identity. `document` is `None`. `frames` is the whole chain, and `active` is set by the pipeline comparison.
- `UnresolvedChain`: the parent chain ended before the top-level browsing context. The function warns and returns `document: None` and `active: false`.
  `frames` holds the steps that the engine could follow, which can include known ancestors before the failed frame and can start below the root.

`FramePath::is_complete` is true only for `Complete`. The host must not treat a path with another mark as a complete location.
A partial path is a diagnostic. The type comments describe every case, not only a single step.

No fixture layout produces either mark. The engine closes a frame with its parent, so a surviving frame has no broken chain.
The engine issues the root's identity when it activates the document, before any frame of that document can fail. A whole-view failure removes the identity, but then the view fails and sends no frame notice.
A fixture would need a contrived engine change, such as an artificial gap in the pipeline table.
The fixture checks every notice path for `Complete`. It also checks, on copies of each real path that carry each mark, that the host rule treats a marked path as incomplete.
That check tests the host rule only. The engine's production of the marks is checked by compilation and by reading the source. See the [engine patch](../experiments/phase3/patches/servo-0.7-document-scope.patch).

### Two failed pipelines of one frame

A frame can have a current pipeline and one or more pending pipelines in the failed event loop.
`contained_failed_frames` visits the crashed pipelines in `FxHashMap` order. It now merges those of one browsing context by a fixed rule, so the result does not depend on that order:

- If the current pipeline failed, it is `pipeline_id`, and the path's last step names it. Its load data is the error page's crash load.
  The newest failed pending pipeline is `pending_pipeline_id`. The position in the view's pending changes tells which is newest.
- If the current pipeline did not fail, the newest failed pending pipeline is `pipeline_id`, and `pending_pipeline_id` is `None`.
- If the current pipeline is the only one that failed, `pending_pipeline_id` is `None`.

The notice names no more than two pipelines for one frame. A frame whose several pending pipelines fail without its current pipeline names only the newest. No fixture covers that layout.
The notice's `frames` list for several frames still has no defined order.

#### Identity of an inactive root

The root of an inactive back or forward entry carries its last issued identity and `active: false`.
The engine keeps the pipeline and incarnation from the earlier activation until the pipeline exits.
History reactivation issues a fresh incarnation. `DocumentLifecycle` governs the current scope.

The inactive-root fixtures reject a ticket for the inactive identity and reject a reply with that identity at the host allocation check.
The engine returns a stale-document error for a scoped evaluation of that identity. See the [retained frame path evidence](../experiments/phase3/document-frame-path-evidence-2026-11-28.json).

### Notice delivery

`handle_event_loop_failure` separates whole-view failures from contained ones. It collects contained candidates before recovery closes their pipelines.
For a frame, the selected pipeline can be the current pipeline or a pending navigation. An inactive frame pipeline alone goes through history recovery.
After it closes the failed pipelines, the handler keeps candidates whose view, browsing context, and parent pipeline still exist.
It sends one notice per surviving view with candidates. The notice groups those outermost failed frames in unspecified order.

For a whole-view failure, the handler queues revocation and a crash notification for that view.
It sends both before any frame notice for the same failure. Only surviving views receive frame notices.
It queues all contained frame notices before it requests their error-page navigations through the parent script threads.
These steps describe the send order. The retained fixtures hold the parent script thread and observe the notice before the error page can load.

If shutdown has yet to start and the webview handle still exists, Servo calls `notify_frame_failure`.
The default delegate method does nothing. This dispatch makes no change to the evaluation registry or document scope.
See the [engine patch](../experiments/phase3/patches/servo-0.7-document-scope.patch).

### Fixture evidence for the notice

A probe reports the browsing context of the active top-level document's newest child frame and that frame's newest pending pipeline.
Page JavaScript cannot supply these values.

Each contained case requires a notice with the expected reason and exact path.
After the error page loads and the fixture waits for late data, the parent still has exactly one notice.
The parent-loop popup, the child-site popup, and the independent view receive no notice.
In the same-site pending cases, the parent's own document fails. Neither the parent nor the parent-loop popup receives a notice.
The [frame group failure](#frame-group-failure) section covers a view with several failed frames in one failure, and a failed frame inside a failed frame.
The [inactive parent](#frame-in-an-inactive-parent), [future-entry parent](#frame-in-a-future-entry-parent), and [frame inside a healthy frame](#frame-inside-a-healthy-frame) sections record the path for a failed frame of an inactive document and for a failed frame whose parent is another frame.
The [nested failure across event loops](#nested-failure-across-event-loops) section covers a failed frame whose inner frame runs in a healthy event loop.
The [failed-loop sibling](#sibling-frame-with-a-pending-navigation-in-the-failed-event-loop) section covers one notice that names one frame by its current pipeline and its sibling by its pending pipeline.
The [third-loop sibling](#sibling-frame-with-a-pending-navigation-in-a-third-event-loop) section covers a notice that does not name a sibling whose pending navigation runs in a third event loop.
The [frame JavaScript URL](#javascript-url-document-in-a-frame) section covers a notice that names a `javascript:` URL result by its pipeline.
The [local evidence](#local-evidence) section describes both path controls. One substituted the active root. The other removed the intermediate step.
The [three-step fixture](#three-step-frame-path) passed static checks at `4b8d00b`. It then passed natively in the [parent-loop pending evidence](../experiments/phase3/document-parent-loop-pending-evidence-2026-11-28.json).
Its [exit and kill variants](#exit-and-kill-variants-of-the-three-step-path) passed natively in the [three-step process evidence](../experiments/phase3/document-three-step-process-evidence-2026-11-29.json).

### Frame failure notice integration review

The host mapping is a proposal for owner review. It uses the receiving webview and each complete path to find a location in the host's model.
The top-level `FrameFailure.document` supplies context for the notice. An inactive path can refer to an entry that the view does not currently display.
The `active` flag records the state at path construction. Scope, callback admission, and handle lifetime remain governed by `DocumentLifecycle`.
The path and diagnostic text carry no authority. A notice with an absent or unmapped root can remain a view-level diagnostic without a frame location.

The owner decided both open questions on 2026-11-30. See the [recorded decisions](phase-3-plan.md#recorded-decisions-2026-11-30). Both are implemented:

- If the root is unavailable, the notice may carry a partial path, but it marks the path as unresolved.
  The mark distinguishes an unresolved chain from a root pipeline that has yet to receive an identity. See [Frame path](#frame-path).
- The current and pending pipelines of one frame can both fail. The notice names both pipelines for that frame, and the error page uses the current pipeline's load data.
  Before this change, `contained_failed_frames` took the first eligible pipeline for that browsing context in hash-map iteration order.
  The same-site navigation fixture then accepted both choices, and the [retained frame path evidence](../experiments/phase3/document-frame-path-evidence-2026-11-28.json) observed both. It now requires both pipelines. See [Two failed pipelines of one frame](#two-failed-pipelines-of-one-frame).

The retained group fixtures check notice membership without a sibling order. A failed send to a group still lacks a fixture.
The split suite and the three-step case have since passed native runs. See [Local evidence](#local-evidence).

## Frame send failure

The owner decided that a failed send to a frame's pipeline must also stay inside that frame.
Servo's `handle_send_error` treated every failed send to a known pipeline as a panic of that pipeline's whole view.
It called `handle_panic_in_webview` for the view, so the healthy parent lost its document and its scope.
`send_message_to_pipeline` calls it, and so do direct sends for focus, frame load events, frame navigation, and pipeline creation.

The experimental patch keeps that path when the view's active or pending top-level pipeline uses the failed event loop.
Otherwise the failed send follows the panic handler's rules for that view only.
The patch moves the body of the panic handler into `handle_event_loop_failure`, which can select one view.
That view's pipelines in the event loop close. Each outermost failed frame gets Servo's error page.
The view keeps its document and scope, and it receives one frame failure notice.
The reason is still `Send failed (...)` with the channel's error.
As before, the send path does not enter hard-fail mode and does not change other views in that event loop.

A new probe closes the constellation's channel to the event loop of the newest child frame.
Every later send to that event loop goes to a real channel whose receiver is already dropped. That channel returns its own error.
The probe then sends one message to the frame's pipeline through `send_message_to_pipeline`.
No script thread unwinds and no content process exits, so neither the panic handler nor the lifeline reports this failure.
Only `handle_send_error` builds the reason `Send failed (`. The frame's crash details and the notice begin with it.
In single-process mode, the error is `Disconnected`.
In multiprocess mode, it is `SerializationError("Error in IO: Bogus destination port..")` from the IPC channel.
The probe does not stop the frame's script thread. `Drop` still sends the exit message through the original channel.
That thread exits when its event loop drops. In multiprocess mode, its process then exits, and the lifeline finds no live pipeline.

The `frame-send-failure` case runs in the frames part in both modes.
The parent loads a cross-site child alone in an event loop of its own. The child has no pending navigation.
The parent's script thread waits at a barrier with eight callbacks, as in the frame path audit.
The probe reports that the frame runs in an event loop other than the parent's.
The checks inside the barrier, after release, and for the popups match the other frame path cases.
The error page replaces the child, and the frame element fires its second load event.
Reload loads the child again, and a new URL recovers.
The second negative control in the [local evidence](#local-evidence) restores the previous send-error path. The case then fails.
The [dead event loop](#frame-send-to-a-dead-event-loop) section covers the same path with a really dead script thread and process.

## Frame send to a dead event loop

The [frame send failure](#frame-send-failure) fixture closes the constellation's channel with a probe. No script thread or process dies in it.
The owner's rule covers a send that fails because the frame's event loop really is dead.
Two new cases cover that path. The patch already meets the rule, so this checkpoint changes only probes and fixtures.

A real death also reaches the constellation by another route.
A script-thread unwind sends a panic report, and a content-process exit or kill closes the process lifeline.
Both routes run the same recovery, and they race with any later send to the frame.
If a report or the lifeline is handled first, the failed pipelines are already gone. The send then finds no pipeline and `handle_send_error` ignores it.
Only a send that fails before the constellation reads the report or lifeline can reach `handle_send_error`.

A new probe makes that order deterministic without changing recovery.
The constellation runs it on its own thread as one request, so the report and the lifeline wait in their queues.
The probe ends the event loop of the active top-level document's newest child frame:

- With a script-thread unwind, it sends the existing crash message to the frame's pipeline. The frame's script thread panics.
- With a kill, it asks the process manager for the content process of the frame's event loop and sends `SIGKILL`. It requires multiprocess mode. The process manager now records each process's event loop identifier, and it reports a process id for that identifier.

The probe then calls `send_message_to_pipeline` in a loop, with two milliseconds between sends and a three-second limit, until the frame's pipeline is gone.
Sends made before the death succeed. The first send that fails goes through the constellation's own helper into `handle_send_error`.
Nothing in the probe calls the failure handler. It reports whether the frame runs in another event loop than the parent, and whether a real send failed and closed the frame's pipeline.
It reads the same constellation state as the other probes, and page JavaScript cannot supply it.

The errors come from the real channels.
In single-process mode, the dead script thread's receiver is dropped, and the send returns `Disconnected`.
In multiprocess mode, the send returns `SerializationError("Error in IO: Bogus destination port..")` for both the unwound script thread and the killed process.
In this build, that variant is how the IPC layer reports a dead peer. It does not mean that a message failed to serialize.

The `frame-send-dead-thread` case runs in the frames part in both modes, and `frame-send-dead-process` runs in the processes part.
Both use the loaded child alone in an event loop of its own, as `frame-send-failure` does, with the same barrier, eight callbacks, popups, and checks.
Each case also requires that the probe reports a failed send, so a lifeline or panic report that wins the race fails the case.
The crash details and the notice must begin with `Send failed (`, and the reason must not be `Content process disconnected` or the panic message.
The notice must be the parent's only one after the error page loads, the late data, and 300 milliseconds. No second recovery or notice follows.
The panic report or lifeline then arrives and finds no pipeline of the dead event loop. It does nothing.
In the process case, the error page runs in a new content process. Reload loads the child again, and a new URL recovers.

The result equals the lifeline path's result for the same frame: one notice for the parent, an intact parent and popups, and one error page that replaces the child.
The only difference is the reason text, which names the send. The send and the lifeline path therefore recover a frame once between them.

A serialization error to a live event loop has no fixture, and this checkpoint leaves it open.
The IPC layer reports a dead peer with the `SerializationError` variant, so the variant alone does not identify a serialization failure.
A real one needs a message to a live script thread that fails to serialize.
The constellation's messages to script derive their serialization. The `servo-constellation`, `servo-constellation-traits`, and `servo-script-traits` sources contain no hand-written `Serialize` implementation.
A fixture would have to add a message type with a failing implementation to the engine, which is a contrived change that tests no real path.
The other callers of `handle_send_error` have no fixture either: the two pipeline-creation sends, the two frame navigation and load sends to a parent pipeline, and the three focus sends.
They share the helper's rule, but only `send_message_to_pipeline` has coverage.

## Frame group failure

The [frame failure notice](#frame-failure-notice) review asked what one failure sends for a view with several failed frames, and for a failed frame inside another failed frame.
Both layouts keep the parent's own document in an event loop that the failure does not touch.
The current patch already meets the contract for both. This checkpoint adds fixtures and one read-only probe, and it changes no notice, containment, or recovery behavior.

A new probe lists every child frame of a view.
Each entry holds the frame's browsing context, its parent's browsing context, its current pipeline, whether that pipeline is live, its crash details, whether the frame has a pending pipeline, and the Debug text of its pipeline's event loop identifier.
Page JavaScript cannot supply these values. The list has no defined order, so the fixture finds each frame by its browsing context.

Two layouts each run for a script-thread unwind in both modes, and for content-process exit and kill in multiprocess mode:

- `frame-siblings-failure`, `frame-siblings-process-exit`, and `frame-siblings-process-kill`: the parent's markup has a healthy same-origin frame, then two frames of one cross-site origin.
  Frames of one site share an event loop, so one failure ends both siblings. The healthy frame runs in the parent's own event loop.
- `frame-nested-failure`, `frame-nested-process-exit`, and `frame-nested-process-kill`: the parent has one cross-site frame, and that frame contains a frame of its own origin.
  The outer and inner frames share one event loop, so the inner frame's parent fails in the same failure.

Before the failure, the probe must show every frame live, with no crash details and no pending pipeline.
The failed frames must share the newest frame's event loop identifier, and the siblings' healthy frame must have another.
A popup in the parent's event loop supplies a second document that must keep its scope.
Each case holds the parent's script thread at a barrier and queues eight callbacks there, as the other frame cases do.

Inside the barrier, the parent has no terminal callback, no revocation, and no crash notification.
It has exactly one frame failure notice.
The notice names the parent's identity and the exact reason. It names exactly the outermost failed frames, each with its failed pipeline, in any order.
The siblings notice therefore names both siblings, and the nested notice names only the outer frame.
The failed pipelines are closed, and the healthy frame's record is unchanged.
After release, all eight callbacks succeed in the same document, and the parent-loop popup keeps its retained reply.

Each outermost failed frame then has a new live pipeline with crash details that begin with the reason.
These pipelines run in an event loop other than the failed one. In multiprocess mode, the newest frame's error page runs in a new content process.
The siblings' two error pages are separate pipelines.
The nested inner frame's browsing context is gone, because it closed with its parent. No error page replaces it.
The parent reads `SecurityError` from each error page. For the nested frame, the cross-origin frame count that the parent reads changes from one to zero.
The parent's load event does not repeat. After 300 milliseconds, its frames, readiness, and notices are unchanged, and the engine reports no error.
Reload replaces the parent with a fresh identity, rejects the old scope, and loads every frame without crash details. A new URL recovers.

The patch enforces the nested rule twice.
`contained_failed_frames` skips a frame whose parent pipeline ran in the failed event loop, because the frame closes with that parent.
After the failed pipelines close, the notice loop also drops any frame whose browsing context or parent pipeline no longer exists.
Removing only the first guard passes every case, so either guard alone meets the contract.
The [local evidence](#local-evidence) section records the controls that remove each part of this behavior.

The [nested failure across event loops](#nested-failure-across-event-loops) and [frame inside a healthy frame](#frame-inside-a-healthy-frame) sections cover the two layouts that this section left open.
A group has no failed-send fixture. The content-process id probe (`frame_content_process_id_for_document_scope_probe`) reports only the newest child frame's process, so the nested inner frame's process is never read. Its membership in the failed event loop rests on the event loop identifier that the child frames probe reports before the failure, which equals the outer frame's.

## Frame in an inactive parent

The [frame failure notice](#frame-failure-notice) review left one layout open: a failed frame whose parent document is no longer the view's active document.
The view navigated away, and session history keeps the old document and its live frame.
The failed event loop then holds no frame of the active document.
The checkpoint that added this fixture changed no patch behavior and recorded what the constellation did. The 2026-11-28 owner decision then required the notice's path to start at the inactive document, and the patch now builds that path.

The existing probes that fail a frame read only the active document's frames, so the fixture fails the frame's event loop through a popup.
A popup loads the frame's site, so its top-level document and the frame share one event loop.
The popup's own failure then ends that event loop: a script-thread unwind, or a content-process exit or kill in multiprocess mode.
The child frames probe lists the inactive document's frame, because it lists every frame of the view.
It also shows that the frame is live before the failure, and that the active document has no child frame, because the newest-frame probe returns none.

`frame-inactive-parent-failure` runs in `frame-paths`.
`frame-inactive-parent-process-exit` and `frame-inactive-parent-process-kill` run in `processes`.
Each case loads a parent with one cross-site frame, opens the child-site popup, and then loads a second page at the parent's origin.
The first document keeps its live frame in history.
A popup of the active document's event loop supplies a second document that must keep its scope.
Each case holds the active document's script thread at a barrier and queues eight callbacks there, as the other frame cases do.

Inside the barrier, the active document has no revocation, no crash notification, and no terminal callback.
The inactive document's frame pipeline is closed.
The popup's own document receives revocation before its eight callbacks, as in the other child-site popup cases.
After release, all eight callbacks of the active document succeed in the same document, and its retained reply passes the host allocation check.
The inactive document's frame then has a new live pipeline whose crash details begin with the reason. The pipeline runs in another event loop.
The active document's readiness, scope, and pending table do not change after 300 milliseconds, and the engine reports no error.
Back restores the first document with a fresh identity.
The engine rejects the first document's earlier identity and the second document's identity.
The restored document's frame shows the same error page pipeline, with the same crash details. No dead pipeline returns, and no second failure follows.
Reload loads the child again, and a new URL recovers. The popup recovers with a new URL, and the active document's popup and the independent view keep their scope.

The patch needs no change for these outcomes.
The panic handler already finds the frame through its pipeline, and the crash navigation reaches the inactive parent's script thread.
The frame element of an inactive document accepts the error page as its own navigation.

The owner decided on 2026-11-28 that the engine notifies the host at once, and that the path starts at the inactive document, not at the active one.
The view receives one frame failure notice. Its `document` field still names the active document, as context.
The failed frame's path has the first document as its root, with `active` false and the identity that the engine last issued for that document. Its one step is the frame's browsing context and failed pipeline.
The fixture asserts that exact path. See [identity of an inactive root](#identity-of-an-inactive-root) for the choice.
The notice grants no scope to the inactive document. Right after the notice, the host's admission check rejects the root's identity and the active document stays the second one.
After release, the engine still rejects a scoped evaluation for the root's identity with a stale-document error.
Back then restores the first document with a fresh identity, which differs from the root's identity in the notice.

The first negative control in the [local evidence](#local-evidence) makes the crash navigation skip frames whose parent is not the active document.
The case then fails, so it depends on the patch's handling of the inactive parent's frame.

## Error page of a frame in an inactive parent

The [failure of a frame's error page](#failure-of-a-frames-error-page) marks the
frame's entry for reload in two places, but both serve a frame that next
navigates. When the parent document is inactive, the frame cannot navigate,
and back to the parent does not navigate it either: a top-level traversal
drains only the top browsing context's diff, and the frame's current entry is
in no diff, because the first failure's crash load replaced it. On the
unchanged patch, back therefore reactivates the parent's live pipeline and
leaves the frame's browsing context on the closed error page. The prediction
was written before any edit, build, or run, and both modes confirmed it: after
back, the frame was the closed error page pipeline, not live, with no crash
details and no event loop.

`frame-inactive-parent-error-page-failure` runs in `frame-paths-core` in both
modes, with the script-thread probe only. It reuses the `Past` layout of
`frame-inactive-parent-failure`. The error page's event loop is unregistered:
its load data has every sandboxing flag, so a popup loading the same site
cannot join it, and the frame probe reads only the active document's frames.
A new probe by browsing context crashes the error page instead. The case
requires the first failure and its notice as in the inactive parent case, then
one more notice for the error page, with the inactive first document as the
path root and `active` false, no crash load, and the active document
unchanged. A third page then proves the rebuild waits for the parent: back
to the second document leaves the frame on the closed error page, and only
back to the first document rebuilds an error page: a new live pipeline, in a
new event loop, with crash details starting with the failure's reason and
load data for the frame's own URL with no result or header. The parent's
load count after the rebuild is not asserted. Reload loads the child again,
and a new URL recovers.

The patch now rebuilds such a frame at traversal time. In
`apply_session_history_traversal_request`, after the traversal's browsing
context changes are activated, the constellation scans `failed_frame_pages`
for a context that still has the stored pipeline as current, whose ancestor
chain contains a browsing context this traversal activated, and whose every
ancestor pipeline is still live *and still the current pipeline of its
browsing context*, so a traversal to a different document in the same
top-level context does not rebuild a frame whose parent is still inactive.
It also skips a frame that this traversal already activates or that has a
pending change, and an ancestor that has a pending change: a second
pipeline would compete with the one under way, and a frame rebuilt under a
parent that is itself reloading would name a parent pipeline that is about
to close. Closing that parent closes its child contexts and drops the mark,
so no mark is claimed to survive an ancestor rebuild. It activates the
entry from the stored load data and waits for the new pipeline with the
traversal. The pending change removes the mark when the new pipeline
activates. No exit or kill variant is added; the process probes target the
active document's frames.

The negative control `inactive-error-page-not-rebuilt-on-back` disables the
scan, and `inactive-error-page-rebuilt-while-parent-inactive` removes the
current-pipeline check. The case then fails at "Back to the inactive parent
did not rebuild an error page" and at "Back to the second document rebuilt
the frame while its parent was still inactive" respectively, in both modes.
The [evidence](../experiments/phase3/document-inactive-parent-error-page-evidence-2026-12-22.json)
has the prediction, the unchanged-patch observation, and the runs.

## Navigation that a frame starts

The [frame path audit](#frame-path-audit) starts a frame's navigation from the parent. This audit starts it from the child.
Two cross-site children each listen for a `navigate` message and then assign their own `location`.
The parent posts that message, so the host never evaluates in the frame.
The host withholds the navigation's response, so the child's navigation stays pending when its event loop fails.

- `frame-child-navigation-failure`: the child assigns a URL on a third site. The pending pipeline runs in a third event loop that the failure does not touch.
- `frame-child-same-site-navigation-failure`: the child assigns a URL within its own site. The pending pipeline shares the failed event loop. In multiprocess mode, the probe confirms that it shares the failed content process.
  Since step 39 the load data probe also reads the error page: its load data names the child's current document, not the withheld navigation (see [Load data of an error page when a frame's pipelines fail together](#load-data-of-an-error-page-when-a-frames-pipelines-fail-together)).

Both run in `frame-paths`. The process exit and kill variants run in `processes`.
Those variants are `frame-child-navigation-process-exit`, `frame-child-navigation-process-kill`, `frame-child-same-site-navigation-process-exit`, and `frame-child-same-site-navigation-process-kill`.
Before the failure, the probe shows the child's pipeline as current and a pending pipeline for the frame. The parent's frame view reports one load event and one history entry.
The checks inside the barrier, after release, and for the popup match the other frame path cases.
The failure closes the child's pipeline and the child's own pending pipeline. Inside the barrier, the probe shows no live current pipeline and no pending pipeline.
The error page replaces the child. The frame element fires its second load event, and the joint session history keeps one entry, so the closed navigation adds no entry.
The late navigation response reaches no live document, the engine reports no error, and the parent keeps exactly one notice.
Reload loads the original child again without its navigation. A new URL recovers.

In the same-site case, the failed pipeline and the pending pipeline both belong to the frame, and both fail.
The notice names the frame once, with both pipelines. The path's last step and `pipeline_id` name the current pipeline, and `pending_pipeline_id` names the pending one.
The fixture requires exactly that in every run. The owner decided on 2026-11-30 that the notice names both deterministically. See [Two failed pipelines of one frame](#two-failed-pipelines-of-one-frame).
Before that decision, the panic handler took whichever pipeline it visited first while iterating the constellation's `pipelines`, an `FxHashMap` with unspecified iteration order, and the fixture accepted either one.
The retained runs named the pending pipeline for the script-thread unwind and for the child exit, and the current pipeline for the host SIGKILL. An earlier preparation named the current pipeline in its unwind runs.
The frame's crash load takes the current pipeline's load data. A reload of the error page itself still has no fixture, so the load that it repeats is read from the source and unchecked.
The patch changed for this decision. The [pipelines evidence](../experiments/phase3/document-frame-notice-pipelines-evidence-2026-11-30.json) has a control for the new rule.

The second and third negative controls in the [local evidence](#local-evidence) show the dependence.
The second removes the patch's check that gives each frame one entry, and the same-site case then fails.
The third keeps a failed frame's other pending pipelines open, and the third-site case then fails.

## Pending traversal inside a frame

A history traversal inside a frame can wait for a response only when the target entry must reload.
An entry needs to reload after the pipeline that held it has closed.
The fixture therefore fails twice.
`frame-traversal-failure` runs in `frame-paths`.
`frame-traversal-process-exit` and `frame-traversal-process-kill` run in `processes`.

The parent has one cross-site frame, which loads a first child and then a second child of the same site.
Both children share one event loop. The first failure ends it, and the frame shows an error page in place of the second child.
The first child's entry is marked for reload, as in the [frame history](#frame-history) audit.
Back then starts a traversal. Its new pipeline runs alone in a new event loop, and the host withholds its response.
Before the second failure, the probe shows the first error page as the frame's current pipeline and a pending pipeline, the host has not received the traversal's completion, and the parent has one notice.
In multiprocess mode, the pending pipeline's process differs from the host's, the parent's, and the first error page's.

The second failure ends the pending pipeline's event loop. Inside the parent's barrier, with eight callbacks queued:

- The parent has no revocation, crash notification, or terminal callback, and exactly two notices in total.
- The second notice names the parent's identity, the frame's browsing context, and the pending pipeline, with the exact reason.
- The pending pipeline is gone, and the first error page is still current. The frame has not navigated yet, because the parent waits.
- The host has received the traversal's completion. The constellation finishes a traversal when every pending pipeline of it has closed.

After release, all eight callbacks succeed in the same document.
A second error page then replaces the first. It is a new live pipeline whose crash details begin with the reason.
The parent keeps its readiness, and its frame view reports four load events and two history entries.
The late response for the first child reaches no live document, and the engine reports no error.
The parent has exactly two notices, one for each failure. The popup in the parent's event loop and the independent view have none.
A further back and a forward each complete, and each leaves the frame on its error page.
That is the observed rule. The failed traversal's entry holds the error page, and no earlier entry is left to enter.
Reload loads the first child again, and the frame's history restarts with one entry. A new URL recovers.

The patch needs no change. The panic handler already treats a pending pipeline of an existing frame as the frame's failed navigation, and the constellation already drops closed pipelines from an ongoing traversal.
The fourth negative control in the [local evidence](#local-evidence) removes that drop, and the case fails at the host's completion.

## Nested failure across event loops

The [frame group failure](#frame-group-failure) nested layout puts the inner frame in its failed parent's event loop.
This layout puts the inner frame in another event loop that the failure does not touch.
The parent's markup has one frame of a cross-site origin, and that frame contains a frame of a third site.
The two frames run in separate event loops, and the parent runs in a third.
This checkpoint adds fixtures and changes no patch behavior.

The existing group fixture runs this layout as a third group, `FrameGroup::NestedCross`.
It changes one rule of the group's bookkeeping. A frame that closes with a failed parent is now any frame whose parent is an outermost failed frame, whatever its own event loop.
The fixture still finds the failed frames by the newest frame's event loop, so the outer frame fails and the inner frame does not.
The inner frame's pipeline is healthy and live before the failure, and its event loop differs from the outer frame's.

`frame-nested-cross-failure` runs in `frame-paths`.
`frame-nested-cross-process-exit` and `frame-nested-cross-process-kill` run in `processes`.
Inside the barrier, the parent has no revocation, crash notification, or terminal callback, and exactly one notice.
The notice names only the outer frame. The inner frame is no entry, although its event loop is healthy.
Both frames' pipelines are closed. The inner frame closed with its parent, so no process or event loop failure reached it.
After release, the outer frame has a new live pipeline with crash details that begin with the reason, in an event loop other than the failed one.
The inner frame's browsing context is gone, and no error page replaces it. The parent reads `SecurityError` from the error page with no frames, so the cross-origin frame count it reads changes from one to zero.
The parent's load event does not repeat, the notice count stays one, and the engine reports no error.
Reload replaces the parent, and both frames load again without crash details. A new URL recovers.

The patch needs no change. `contained_failed_frames` never sees the inner frame, because the inner frame's pipeline is not in the failed event loop.
The constellation closes the inner frame when the failed outer pipeline closes, and the notice names only the frames that it collected.
The first negative control in the [local evidence](#local-evidence) makes the patch treat the inner frame as failed too, and the case then fails at the notice.

## Frame inside a healthy frame

This layout fails a frame whose own parent is a healthy frame, not the top-level document.
The parent's markup has one cross-site frame, and that frame contains a frame of a third site. The three documents run in three event loops.
The inner frame's event loop fails. The outer frame and the top-level document are healthy.
The frame probes read only the active document's newest direct child, which is the outer frame, so the fixture fails the inner event loop through a popup of the inner frame's site.
The popup's own top-level document shares that event loop, as in the [inactive parent](#frame-in-an-inactive-parent) fixture.
The fixture finds the inner frame in the child frames probe by its parent's browsing context.

A second popup of the outer frame's site shares the outer frame's event loop. The fixture holds that script thread at a barrier and queues eight callbacks there.
The inner frame's crash navigation goes to its parent frame's script thread, so the outer frame's barrier, and not the top-level document's, holds that navigation.
A third popup in the top-level document's event loop supplies a document that must keep its scope.

`frame-in-healthy-frame-failure` runs in `frame-paths`.
`frame-in-healthy-frame-process-exit` and `frame-in-healthy-frame-process-kill` run in `processes`.
Before the failure, the probe shows both frames live, with no crash details and no pending pipeline, and in different event loops.
In multiprocess mode, the top-level document, the outer frame, and the inner frame run in three content processes that differ from the host's.
Inside the barrier, the top-level document and the outer frame's popup have no revocation, no crash notification, and no terminal callback.
The inner frame's pipeline is closed, and the outer frame's record is unchanged. The inner-site popup's own document receives revocation before its eight callbacks.
The top-level document has exactly one frame failure notice.
After release, the outer frame's eight callbacks succeed in the same document, and the retained replies of both healthy popups pass the host allocation check.
The inner frame then has a new live pipeline with crash details that begin with the reason, in an event loop other than the failed one. It stays a child of the unchanged outer frame.
The top-level document keeps its readiness, and the count of frames that it reads stays one. Nothing changes after 300 milliseconds, and the engine reports no error.
Reload replaces the top-level document, and both frames load again without crash details. The inner-site popup recovers with a new URL.

The owner decided on 2026-11-28 that the notice names a nested frame by a path from the containing document.
The path's root is the top-level document, which is active. It has two steps: the healthy outer frame with its browsing context and pipeline, then the failed inner frame with its browsing context and failed pipeline.
The fixture asserts that exact path. A notice that names only the inner frame fails the case.

The panic handler finds the inner frame through its pipeline, and the crash navigation reaches the outer frame's script thread.
The second negative control in the [local evidence](#local-evidence) restricts contained frames to direct children of the top-level document, and the case then fails with no notice.

### Three-step frame path

`frame-three-step-path-failure` runs last in `frame-paths` in both modes.
It reuses the two-step fixture and adds a middle frame on the outer frame's site.
The frame probe checks that the outer and middle frames share an event loop and that the innermost frame uses a different one.
The host fails the innermost frame's script thread through a popup of its site.
A popup in the two ancestors' event loop holds the crash navigation at the barrier.

The fixture reads the three frame records before the failure and uses them to check the notice at the barrier.
It requires one notice with the active top-level document as the root and `active: true`.
It checks the steps in order from the outer frame through the middle frame to the failed frame.
Each step must match the frame's browsing context and pipeline.
After the barrier, the failed frame must get an error page in a new pipeline under the same middle frame.
Both ancestor frame records must match their records before the failure.
The top-level document and the independent view keep their scopes.

This fixture passed native runs in both modes. Its exit and kill variants are in the [next section](#exit-and-kill-variants-of-the-three-step-path).

### Exit and kill variants of the three-step path

`processes` also runs the three-step layout with a content-process exit and with a host SIGKILL.
The markers are `frame-three-step-path-process-exit` and `frame-three-step-path-process-kill`. They run directly after the two-step variants.
Both cases use the same fixture function, layout, and checks as the script-thread case.
The probe ends the process of the leaf frame's site, through the popup that shares it. That process is a fixture-owned child.
Before the failure, multiprocess mode requires three content processes that differ from the host's and from each other: the top-level document's, the outer frame's, and the leaf frame's.
The middle frame shares the outer frame's event loop, so it runs in the outer frame's process. No probe reads the middle frame's process.
The top-level document's process and the ancestors' process stay alive.
Every shared check holds. There is exactly one notice with the same three ordered steps from the active root, and its reason is `Content process disconnected`.
The leaf frame gets a crash page in a new event loop under the same middle frame. Both ancestor frame records do not change, and the top-level document and the outer frame keep their processes.
The engine patch needed no change.
Both cases passed natively in three repeats. They are in the [three-step process evidence](../experiments/phase3/document-three-step-process-evidence-2026-11-29.json).

## Healthy pending navigation in the parent's event loop

The [healthy pending navigation](#healthy-pending-navigation) case holds a frame's next navigation in a third event loop.
This case holds it in the top-level document's own event loop, which is healthy.
The fixture treats "a healthy pending frame navigation in the top-level document's event loop" as a navigation of the failed frame itself.
The failed frame is the frame whose current document ran in the failing event loop, so its pending change is the one that can replace the crash page.
A pending navigation of another frame would not test that. The crash page of the failed frame and the other frame's pipeline are separate records.
Another frame's pending navigation is a sibling case. It has [its own section](#sibling-frame-with-a-pending-navigation-in-the-parents-event-loop).

`frame-parent-loop-pending-failure` runs last in `frame-paths` in both modes. It adds no engine change.
The top-level document is on the fixture origin and has one cross-site frame, which runs in an event loop of its own.
After the frame loads, a host evaluation sets the frame's `src` to a path on the fixture origin.
The new pipeline for that navigation is the frame's pending change. It joins the top-level document's event loop, because the site is the same.
The host withholds the response, so the pending pipeline has no document.
In multiprocess mode, the fixture also requires the pending pipeline's process to equal the top-level document's process.
Single-process mode has no probe for the pending pipeline's event loop. The site rule and the multiprocess process check are the evidence.

The host then unwinds the script thread of the loaded cross-site child through the existing frame probe, with the parent's script thread held at a barrier.
Inside the barrier, the fixture requires:

- One frame failure notice with the active top-level document as the root, `active: true`, and one step. The step holds the frame's browsing context and its current, failed pipeline.
  The healthy pending pipeline is not a failed pipeline, so it cannot name the frame.
- No revocation, no crash notification, and no terminal callback for the top-level document. The parent-loop popup keeps its scope too.
- The failed pipeline closed and the frame's pending pipeline closed. The patch closes any other pending pipeline of a failed frame, including a healthy one.

After release, the eight held callbacks complete in the same document, and the retained replies of the top-level document and the popup pass the host allocation check.
The frame then has a new live pipeline whose crash details begin with the exact reason, and it has no pending pipeline.
In multiprocess mode, the crash page's process differs from the host's, the parent's, and the failed process.
The parent reads `SecurityError` from the frame, and the frame element fires its second load event. The parent's readiness events do not change.

The host then answers the withheld response with a document that sets a marker and posts to its parent.
After 300 milliseconds, the top-level document keeps its identity, readiness, and scope.
The frame keeps the same crash page pipeline and the same crash details, and the parent's view of the frame does not change, so the late document never ran.
The parent still has one notice, no crash notification reaches it, the popup gets no notice, and the engine reports no error.
Reload replaces the top-level document, and the frame loads its original child again. A new URL recovers.

This case checks the late response only for the same-site pending navigation. A late response for a pending pipeline in a third event loop is the existing healthy pending case.
It does not cover a pending navigation of a frame inside a healthy frame. A sibling's pending navigation is in the [next section](#sibling-frame-with-a-pending-navigation-in-the-parents-event-loop).
This fixture passed native runs in both modes. See [Local evidence](#local-evidence).
The case has a negative control. See [Negative control for the parent-loop case](#negative-control-for-the-parent-loop-case).

### Exit and kill variants

`processes` also runs this layout with a content-process exit and with a host SIGKILL.
The markers are `frame-parent-loop-pending-process-exit` and `frame-parent-loop-pending-process-kill`. They follow the names of the other frame path variants.
Both cases use the same fixture function as the script-thread case, with the same layout and the same checks.
The failed frame's content process is a fixture-owned child that is separate from the parent's process. The probe ends that process only.
The pending pipeline runs in the parent's process, which stays alive. The fixture still requires the pending pipeline's process to equal the parent's before the failure.
Every shared check holds. The parent keeps its document, scope, and retained reply. There is exactly one notice with the exact path, and its reason is `Content process disconnected`.
The pending pipeline closes. The crash page runs in a new process. The held response is ignored after release, and reload and a new URL recover.
The engine patch needed no change.
Both cases passed natively in three repeats. They are in the [parent-loop process evidence](../experiments/phase3/document-parent-loop-process-evidence-2026-11-28.json).

### Negative control for the parent-loop case

The owner decided on 2026-11-30 that a negative control is recorded only where one plausible regression edit exists.
The edit for this case is in the patch's `contained_failed_frames`. The last loop of that function closes every healthy pending pipeline of a failed frame, so a late response cannot replace the crash page.
The loop selects pending changes of the contained views by the failed frame's browsing context, and skips pipelines that failed themselves.
The control adds one filter to that selection that keeps no pipeline. The loop closes nothing. The healthy pending pipeline in the top-level document's event loop stays open.
The control is a separate preparation of the unchanged patch, with the edit made to the copied `servo-constellation/constellation.rs`. Its binary is a private copy. The [evidence](../experiments/phase3/document-parent-loop-control-evidence-2026-11-30.json) has the diff and its hash.

The case catches the edit, but not as the first failure of its part. Inside the barrier the probe waits for the failed frame to have no live current pipeline and no pending pipeline.
Under the edit, the probe still reports the pending pipeline at the fixture deadline, and the case fails with `The frame script-thread unwind was not handled within the barrier: E4 process deadline exceeded`, and the frame state `(pipeline, false, None, true)`. The last field is the pending pipeline.
The edit is not specific to this case. Earlier cases of the same parts hold a failed frame's pending pipeline in a third event loop, and the same edit fails them with the same error:

- `frame-paths` failed in all six direct runs, three in each mode, at `frame-child-navigation-failure`. Five runs exited with status 1, and the second single-process run with status 139 (signal 11) after printing the same error.
- `frames` failed in all six runs at `frame-healthy-pending-navigation-failure`, and `processes` in all three runs at `frame-healthy-pending-process-exit`. All nine exited with status 1.

So the full parts do not reach the parent-loop case under this control. A fixture copy in the control's preparation runs the case first and alone, as the cross-origin history control did.
With the same edit, all nine runs of the copy failed at `frame-parent-loop-pending-failure` (three single-process, three multiprocess) and at `frame-parent-loop-pending-process-exit` (three in `processes`), with exit status 1.
The kill variant was not reached, because the exit variant runs first and the control stops at its first failure.
With the unmodified patch, the copy passed the case and both variants. The checked-in fixture is unchanged.
This audit found no edit that only the parent-loop case detects, short of a contrived one, such as closing pending pipelines only outside the parent's event loop. The control shows that the case depends on the close loop for a pipeline in the parent's own event loop.

### Controls for the cases that follow the parent-loop case

The same owner decision expected the healthy-sibling cases and the frame `javascript:` URL case to need a contrived or multi-part engine change for a control. This audit tested that expectation with one edit for each. Each edit is one plausible regression of one patch mechanism.
All runs are direct runs of private binary copies from separate preparations of the unchanged patch. The [evidence](../experiments/phase3/document-parent-loop-control-evidence-2026-11-30.json) lists the diffs, hashes, and logs.

- `frame-sibling-pending-failure` and `frame-sibling-third-loop-failure` hold a sibling's pending pipeline open through the failure. The mechanism is the same close loop in `contained_failed_frames`, which selects pending changes by the failed frame's browsing context.
  The edit removes that selection, so the loop closes every pending change of the view that did not fail. This over-broad close is a plausible regression of the loop.
  `frame-paths` failed in all six runs and `processes` in all three, with exit status 1, at `frame-sibling-pending-failure` and `frame-sibling-pending-process-exit`, with `The failure changed the sibling frame`. The sibling's pending pipeline had closed.
  The parent-loop case and its exit variant passed first, because the failed frame's own pending pipeline closes either way.
  A fixture copy that runs `frame-sibling-third-loop-failure` and its variants first and alone failed all nine runs the same way. The kill variants were not reached.
- `frame-sibling-failed-loop-failure` depends on a different mechanism. Frame B's pending pipeline fails in the failed event loop, so the close loop skips it. The test that sends a pipeline to the history list or to a frame decides whether Frame B gets an error page and a path.
  The edit drops that test's "not pending" clause. The case failed in all nine runs of a fixture copy that runs it first and alone, at `Unexpected frame failure notices`, because the notice named only Frame A.
  One single-process run exited with status 139 (signal 11) after the same error, and the others with status 1. The full parts were not run under this edit, so the earlier lone pending and same-site cases are not shown to fail first.
- `frame-javascript-url-failure` has no detectable plausible edit. The patch drops the result from a contained frame's crash load data through `without_javascript_result`. The control keeps the result there.
  Frames and processes passed in all nine runs with exit status 0, including the exit and kill variants.
  A frame's crash load takes the fetch path whether or not its load data holds the result, so the retained result is never rendered. No probe reads the error page's load data, and the embedding API cannot reload one frame.
  The case therefore could not detect the edit. A control would need a fixture assertion that reads the error page's load data, such as a probe that reports whether the error page pipeline's load data holds a `javascript:` URL result or a `Content-Type` header, or an embedding API that reloads one frame. No such change was made at that checkpoint.
  The owner decided on 2026-12-01 to add the probe. The checkpoint after `ccf322c` added it, and the same edit now fails all three cases. See [Control for the frame JavaScript URL cases](#control-for-the-frame-javascript-url-cases).

The owner decided on 2026-12-01 to keep the sibling edits as recorded controls. See [Recorded controls for the healthy-sibling cases](#recorded-controls-for-the-healthy-sibling-cases).

### Recorded controls for the healthy-sibling cases

The owner decided on 2026-12-01 that the sibling edits of the audit become the negative controls of the healthy-sibling cases. Each control must run against the full parts and must reach the kill variants.
Two edits cover three cases and their exit and kill variants. Each edit is one line of the patch's `contained_failed_frames`, in its own preparation of the unchanged patch.
The patch, the fixture, and the runner are unchanged. The [evidence](../experiments/phase3/document-sibling-controls-evidence-2026-12-01.json) lists the diffs, hashes, and logs.

- The first edit makes the close loop select every pending change of the contained view, not only the failed frame's. It targets `frame-sibling-pending-failure` and `frame-sibling-third-loop-failure`, with their variants.
- The second edit drops the "not pending" clause of the history test. It targets `frame-sibling-failed-loop-failure`, with its variants.

The full parts do not reach every case. A part stops at its first failure, and the kill loop of `processes` runs after the exit loop. So each control has two kinds of run.
Full parts run the checked-in fixture from a private binary copy, three runs of each part in each mode. Isolated runs use a fixture copy in the control's own preparation.
The copy reads two environment variables, `E4_CONTROL_CASE` and `E4_CONTROL_MODE`. With them set, the part runs one case or one variant first and alone, and returns. With them unset it is the checked-in fixture.
One copy serves every case and variant, so the kill variant runs first and alone in its own process, and nothing before it can fail. Each control ran three single-process and three multiprocess `frame-paths` runs and three exit and three kill `processes` runs for each target case.
The copy is in the control's preparation only. The checked-in fixture is unchanged.

Results, all with exit status 1:

- The first edit failed `frame-paths` at `frame-sibling-pending-failure` in all six full runs, and `processes` at `frame-sibling-pending-process-exit` in all three, with `The failure changed the sibling frame`. The sibling's pending pipeline had closed. `frames` passed in all six runs, because it has no sibling case.
  The isolated runs failed the same way for `frame-sibling-pending-failure`, `frame-sibling-third-loop-failure`, and the exit and kill variants of both. All 24 runs failed, including the six kill runs.
- The second edit failed earlier cases in every full part, so the full parts never reach its target. `frames` failed at `cross-site-frame-pending-navigation-failure`, `frame-paths` at `frame-child-same-site-navigation-failure`, and `processes` at `cross-site-frame-pending-process-exit`, with `Unexpected frame failure notices`. Three runs exited with status 139 (signal 11) after the same error.
  The isolated runs failed `frame-sibling-failed-loop-failure` and its exit and kill variants in all 12 runs, with the same error. The notice named only Frame A.

With the unmodified patch, the fixture copy passed every case and variant (one single-process and one multiprocess `frame-paths` run, and one exit and one kill `processes` run for each of the three cases).
The second edit is broader than its target. It also fails the lone same-site and cross-site pending cases, so it is a control of the history test. In each full part it failed the first frame case that it reached, and in the isolated runs it failed its target case.
The first edit's two cases fail for one reason. The loop closes the sibling's pending pipeline with the failed frame's.
The audit also had a third edit, for the frame `javascript:` URL case, which no case detects. This checkpoint reads the owner's "three one-line edits" as two sibling edits that cover the three sibling cases. The third edit became the control of the `javascript:` URL cases at the next checkpoint.
The frame `javascript:` URL cases had no recorded control at that checkpoint. The owner decided that a test-only probe that reads the error page's load data is needed first. The next checkpoint wrote the probe and recorded the control. See [Control for the frame JavaScript URL cases](#control-for-the-frame-javascript-url-cases).

## Sibling frame with a pending navigation in the parent's event loop

The [previous section](#healthy-pending-navigation-in-the-parents-event-loop) holds the failed frame's own navigation in the top-level document's event loop.
This case holds a navigation of a different frame there. The failed frame has no pending navigation.

The owner decision on containment gives the required result.
A nested frame's failure stays inside that frame. The healthy top-level document and every unrelated frame stay as they are.
A sibling that is not in the failed event loop is unrelated, so neither its current document nor its pending navigation may close.
The failed frame's pending change is the one that a crash page can replace. The sibling has its own browsing context and its own pending change.

`frame-sibling-pending-failure` runs last in `frame-paths` in both modes, after the parent-loop case. It adds no engine change.
The top-level document is on the fixture origin and has two frames.
The first frame is the sibling. It starts at a path on the fixture origin, so its document runs in the top-level document's event loop.
The second frame is the failed frame. It is cross-site and runs in an event loop of its own. It reports its path to the parent when it loads.
The failed frame comes last, because the frame probes read only the newest child frame.
After the top-level load completes, a host evaluation sets the sibling's `src` to a second path on the fixture origin.
The new pipeline for that navigation is the sibling's pending change. It joins the top-level document's event loop, because the site is the same.
The host withholds the response, so the pending pipeline has no document.
Before the failure, the child frames probe must show two frames. The sibling is live, has no crash details, and has a pending change.
Its event loop identifier must differ from the failed frame's.
In multiprocess mode, the fixture also requires the pending pipeline's process to equal the top-level document's process.
The pending-pipeline probe reads the newest pending change of a child frame. Here that change is the sibling's, because the failed frame has none.
Single-process mode has no probe for the pending pipeline's event loop. The site rule is the evidence.

The host then unwinds the script thread of the failed frame through the existing frame probe, with the parent's script thread held at a barrier.
Inside the barrier, the fixture requires:

- One frame failure notice with the active top-level document as the root, `active: true`, and one step. The step holds the failed frame's browsing context and its current pipeline.
  The notice lists no other frame, so the sibling is not in it.
- No revocation, no crash notification, and no terminal callback for the top-level document. The parent-loop popup keeps its scope too.
- The failed frame's pipeline closed.
- The sibling's record from the child frames probe equal to its record before the failure. That record holds its browsing context, parent, current pipeline, live state, crash details, pending flag, and event loop identifier.

After release, the eight held callbacks complete in the same document, and the retained replies of the top-level document and the popup pass the host allocation check.
The failed frame then has a new live pipeline whose crash details begin with the exact reason, and it has no pending pipeline.
In multiprocess mode, the crash page's process differs from the host's, the parent's, and the failed process.
The sibling's record must still equal its record before the failure. In multiprocess mode, the pending-pipeline probe must still report the parent's process.
The sibling's pending pipeline therefore exists after recovery, and it still shares the parent's process.

The host then answers the withheld response with a document that sets a marker and posts `sibling-navigated` to its parent.
The parent's view must show that message, the sibling's new path, and `SecurityError` for the failed frame.
The sibling's record must show a new live pipeline with no crash details and no pending change.
The failed frame's crash page pipeline and crash details must not change.
After 300 milliseconds, the top-level document keeps its identity, readiness, and scope, and the engine reports no error.
The parent still has one notice, no crash notification reaches it, and the popup gets no notice.
Reload replaces the top-level document, and both frames load their original documents again, with no crash page and no pending change. A new URL recovers.

The observed engine behavior matches the required behavior. The patch closes the pending pipelines of the failed frame only, so the sibling's pending pipeline stays open.
No owner question follows from this result.

What the fixture cannot probe without an engine change:

- The sibling's pending pipeline has no identifier in any probe. The child frames probe reports only a pending flag.
  The fixture checks that flag, the multiprocess process check, and the completed navigation after release. It does not compare the pending pipeline before and after the failure.
- The sibling's current pipeline process is not read, because the process probe reads the newest frame. The sibling's current document is on the parent's site, and the fixture checks only that its event loop identifier differs from the failed frame's.
  No probe lists the top-level document's event loop identifier, so the fixture does not check that the two are equal.
- Single-process mode has no probe for the pending pipeline's event loop.

A sibling whose pending navigation runs in the failed event loop has [its own section](#sibling-frame-with-a-pending-navigation-in-the-failed-event-loop).
A sibling whose pending navigation runs in a third event loop has [its own section](#sibling-frame-with-a-pending-navigation-in-a-third-event-loop). The case has a recorded negative control. See [Recorded controls for the healthy-sibling cases](#recorded-controls-for-the-healthy-sibling-cases).
The control that closes the sibling's pending pipeline is an engine edit in a separate preparation, so the fixture does not carry one.

### Exit and kill variants of the sibling case

`processes` also runs this layout with a content-process exit and with a host SIGKILL.
The markers are `frame-sibling-pending-process-exit` and `frame-sibling-pending-process-kill`.
Both cases use the same fixture function and the same checks as the script-thread case. The reason of the one notice is `Content process disconnected`.
The probe ends the failed frame's fixture-owned process only. The sibling's pending pipeline runs in the parent's process, which stays alive.
Both cases passed natively. See [Local evidence](#local-evidence).

## Sibling frame with a pending navigation in the failed event loop

The [sibling case](#sibling-frame-with-a-pending-navigation-in-the-parents-event-loop) holds a sibling's navigation in the top-level document's healthy event loop.
This case holds it in the failed frame's own event loop.
Frame A is the failed frame. Frame B is its sibling. Frame B has a healthy current document, and its pending navigation runs in Frame A's event loop.

The owner chose the existing child-frame recovery rule for this layout:

- Frame A shows an error page for its crashed document.
- Frame B shows an error page for the failed destination. That error page replaces Frame B's current history entry. If an earlier history entry exists, Back can reach it.
- The parent keeps its document, scope, and pending callbacks. It receives one frame failure notice with a structured path for each frame.
- The path for Frame A names its failed current pipeline. The path for Frame B names its failed pending pipeline.

`frame-sibling-failed-loop-failure` runs last in `frame-paths` in both modes, after the sibling case. It adds no engine change.
The top-level document is on the fixture origin and has two frames.
Frame A comes first. It is cross-site and runs in an event loop of its own. It reports its path to the parent when it loads.
Frame B comes last, because the probes read only the newest child frame and its newest pending pipeline.
Frame B starts at a path on the fixture origin, so its document runs in the top-level document's event loop.
After the top-level load completes, a host evaluation sets Frame B's `src` to a second path on the fixture origin.
The second document loads, and Frame B's element fires its second load event. The joint session history then has two entries.
A second host evaluation sets Frame B's `src` to a path on Frame A's site.
The new pipeline is Frame B's pending change. It joins Frame A's event loop, because the site is the same.
The host withholds the response, so the pending pipeline has no document.

Before the failure, the fixture requires:

- Two frames in the child frames probe. Frame A is live, with no crash details and no pending change.
- Frame B's record equal to its record after the second document loaded, except that it has a pending change. Its event loop identifier differs from Frame A's.
- A pending pipeline for Frame B in the frame identifiers probe.
- In multiprocess mode, Frame B's current document in the top-level document's process. Its pending pipeline runs in a process that differs from the host's, the parent's, and the independent view's.

The host then unwinds the script thread of Frame B's pending pipeline, with the parent's script thread held at a barrier. That script thread is also Frame A's.
Inside the barrier, the fixture requires:

- One frame failure notice with two entries, in any order. Each path has the active top-level document as the root, `active: true`, and one step.
  Frame A's step holds its browsing context and its current pipeline. Frame B's step holds its browsing context and its pending pipeline.
- No revocation, no crash notification, and no terminal callback for the top-level document. The parent-loop popup keeps its scope too.
- Frame A's pipeline closed. Frame B's record equal to its record before the failure, except that it has no pending change. Its current document is still live.

The failure reaches Frame A only through Frame B's pending pipeline. Frame A's closed pipeline is the evidence that both shared one event loop.

After release, the eight held callbacks complete in the same document, and the retained replies of the top-level document and the popup pass the host allocation check.
Each frame then has a new live pipeline whose crash details begin with the exact reason. Neither frame has a pending pipeline.
The two crash pages have different pipelines. Their event loops differ from the failed event loop and from Frame B's earlier event loop.
In multiprocess mode, Frame B's crash page process differs from the host's, the parent's, and the failed process.
The parent reads `SecurityError` from both frames, and Frame B's element fires its third load event.
The history length stays two, so Frame B's error page replaced its current entry. The parent's readiness events do not change.

The host then answers the withheld response with a document that posts to its parent.
After 300 milliseconds, the parent keeps its identity, readiness, and view of both frames. Both crash pages are unchanged, and the engine reports no error.
The parent still has one notice, and the popup gets no notice.
Back then reaches Frame B's first document. Frame B's record equals its record before the second navigation, so the same live pipeline returns. In multiprocess mode, it runs in the parent's process.
Frame A keeps its crash page.
Forward restores Frame B's crash page with the same pipeline.
The parent keeps its identity, activation generation, and scope through both traversals.
Reload replaces the top-level document, and both frames load their first documents again, with no crash page and no pending change. A new URL recovers.

The observed engine behavior matches the owner's rule. The patch needed no change.
`contained_failed_frames` selects Frame B's pending pipeline, because it is pending and in the failed event loop, and the frame's parent is healthy.
It builds the crash load from that pipeline's load data and names that pipeline in the path.
The crash navigation uses `NavigateIframe` with `Replace`, so the error page replaces Frame B's current entry.

What the fixture cannot probe without an engine change:

- Frame A's process. The process probes read the newest frame, which is Frame B.
- The pending pipeline's event loop in single-process mode. Frame A's closed pipeline is the evidence.

A sibling whose pending navigation runs in a third event loop has [its own section](#sibling-frame-with-a-pending-navigation-in-a-third-event-loop). The case has a recorded negative control. See [Recorded controls for the healthy-sibling cases](#recorded-controls-for-the-healthy-sibling-cases).

### Exit and kill variants of the failed-loop sibling case

`processes` also runs this layout with a content-process exit and with a host SIGKILL.
The markers are `frame-sibling-failed-loop-process-exit` and `frame-sibling-failed-loop-process-kill`. Each runs after the sibling variant of the same kind.
Both cases use the same fixture function and the same checks as the script-thread case. The reason of the one notice is `Content process disconnected`.
The probe ends the process of Frame B's pending pipeline. That process is Frame A's fixture-owned process. The parent's process stays alive.
Both cases passed natively in three repeats. See [Local evidence](#local-evidence).

### Load data of Frame B's error page

This section was written at step 38. Until then the case did not read the URL of Frame B's error page. The crash load does not reach the host's request hook, and the page has an opaque origin, so this section listed the URL as a value that the fixture could not probe without an engine change. That was true when the case was added (2026-11-30). The next day step 2 added [the load data probe](#the-load-data-probe), which reads the load data of the current pipeline of the active top-level document's newest child frame. Frame B is that frame, so the probe reads its error page with no engine change. The owner's 2026-11-30 rule says that Frame B's error page is for the failed destination. No case checked that before this step.

The source reading, done before the new checks existed, says how the URL gets there. `contained_failed_frames` takes Frame B's pending pipeline into the frame branch, because the pipeline is pending, not an inactive history entry. It builds the crash load from `refresh_load_data` of that pipeline. That load data's URL is the pipeline's URL, which changes only on a final URL or a history state update, and neither happens while the host withholds the response. The crash load keeps that URL and drops only a `javascript:` URL result and its header. `NavigateIframe` reaches the parent's script thread, which sends the load data unchanged to the constellation in `ScriptLoadedURLInIFrame`, and `new_pipeline` stores it with the crash page's pipeline. The prediction was written to the new evidence file before the checks existed and before their first run (sha256 `d0fa8576…`, with only its `prediction` and `recorded_utc` fields). It held on the first native run in each variant and mode, with the unchanged patch (hash `bb0ebd07…`), at its three uncertain points: nothing changes the stored URL before the crash page activates, the probe reads the current document while a pending change exists, and forward reactivates the crash page with the same load data.

The case and its exit and kill variants now read the probe five times. Each read must equal an exact tuple of pipeline, URL, result, and `Content-Type` header:

- Before the failure, with Frame B's navigation pending: Frame B's second document, `https://bulwark.invalid/frame-sibling-failed-loop-second`, with no result and no header ("The load data probe did not read the sibling's current document" otherwise).
- After both crash pages are current and the history length is still two: Frame B's crash page pipeline, `https://frame-site.invalid/held-sibling-failed-loop-navigation`, with no result and no header ("The sibling's error page was not for the failed destination" otherwise).
- After the withheld response is released and 300 milliseconds pass: the same ("The late navigation response changed the sibling's error page load data" otherwise).
- After back: Frame B's first document, `https://bulwark.invalid/frame-sibling-failed-loop-first` ("Back did not reach the load data of the sibling's first document" otherwise).
- After forward: the crash page's tuple again ("Forward did not restore the sibling's error page for the failed destination" otherwise).

The checks add no case and no layout. The runner's case lists and counts did not change. The PASS line of each variant now says that the sibling's crash page "replaced its current history entry and its load data named the failed destination".

Native runs, on one build (binary `0547429c…`, fixture `8d2e3eba…`): `S1_ONLY_CASE=frame-sibling-failed-loop-failure` passed in 10 of 10 direct runs in each mode (2.8 seconds of wall time in single-process mode after a first run of 5.6, and 3.0 in multiprocess mode, including engine start). `frame-sibling-failed-loop-process-exit` and `frame-sibling-failed-loop-process-kill` passed in 10 of 10 direct runs each (1.0 seconds). The runner passed three repeats of each mode (125 and 210 cases). `frame-paths` took 19.7 to 19.8 seconds in single-process mode (was 19.8 to 19.9) and 68.0 to 68.4 in multiprocess mode (was 68.1), and `processes-nested` 39.4 to 39.6 (was 39.5). So the checks add no measurable time, and `frame-paths` keeps about 12 seconds of multiprocess headroom.

One control is recorded, `crash-load-from-current-pipeline`. It changes one argument in `contained_failed_frames`: the crash load takes `refresh_load_data(context.pipeline_id)`, the frame's current pipeline, in place of the failed pipeline. The control mode fails the case (in each mode) and its exit and kill variants (in multiprocess mode) at "The sibling's error page was not for the failed destination", with the URL of Frame B's second document. With that binary, `documents-lifecycle` and `documents-failures` passed in each mode, every other case of `frame-paths` and `processes-nested` passed alone in the modes that run it, and every other case of `frames` passed alone. `frame-initial-navigation-failure` in `frames` and `frame-initial-navigation-process-exit` in `processes-core` also fail with it, but only at the fixture deadline in a wait ("The parent's load did not complete after the frame's crash page: E4 process deadline exceeded"). That frame's current document is its initial `about:blank`, so with the edit its crash load takes the `about:blank` load data (source reading), and the parent's load does not complete. Step 40 diagnosed the missing load event (see [Missing load event with the step 38 control](#missing-load-event-with-the-step-38-control)). `processes-core` has no case gate, so its cases after that failure did not run with the control binary. The control meets the owner's 2026-11-30 rule: it is one plausible one-line regression, and only this case detects it at a check of the observed state. The full control mode passed on the final build with the new manifest: 23 of 23 controls, 90 runs, exit 0, 22:42.

Step 39 covers the error page's load data when a frame's current and pending pipelines fail together (next section). The [evidence](../experiments/phase3/document-sibling-failed-loop-error-url-evidence-2026-12-11.json) has the prediction, the observations, the control, the hashes, and the runs.

### Load data of an error page when a frame's pipelines fail together

This section was written at step 39. The owner's 2026-11-30 rule says that the error page of a frame whose current and pending pipelines fail together uses the current pipeline's load data. `frame-child-same-site-navigation-failure` has that layout: the child's first page, `https://frame-site.invalid/frame-child-nav-same`, assigns a same-site URL that the host withholds, so the pending pipeline shares the failed event loop. No check read that load data before this step. A read of the source confirmed it: the only reads of the probe in `frame_path_failure` were in the `javascript:` URL layouts.

The source reading, done before the new checks existed: `contained_failed_frames` takes both pipelines into the frame branch (the current one, and the pending one because it is pending). Each makes a candidate from `refresh_load_data` of its own pipeline. The merge keeps the current pipeline's candidate in either hash order and records the pending pipeline beside it. So the crash load has the current document's URL, not `/held-child-navigation-same`. The prediction was written to the new evidence file before the checks existed and before their first run (sha256 `83abf4d9…`, with only its `prediction` and `recorded_utc` fields). It held on the first native run, with the unchanged patch (hash `bb0ebd07…`).

`frame_path_failure` now reads the probe three times in this layout. Each read must equal an exact tuple of pipeline, URL, result, and `Content-Type` header. The failure and its exit and kill variants share the function, so the checks apply to all three:

- Before the failure, with the navigation pending: the current page's pipeline and `https://frame-site.invalid/frame-child-nav-same`, with no result and no header ("The load data probe did not read the frame's current document" otherwise).
- After the crash page is current: the crash page's pipeline with the same URL ("The error page was not for the current document" otherwise).
- After the withheld response is released and the case settles: the same tuple ("The late navigation response changed the error page's load data" otherwise).

The checks add no case and no layout. The runner's case lists and counts did not change.

Native runs, on one build (binary `f31a8f16…`, fixture `fa351be5…`): `S1_ONLY_CASE=frame-child-same-site-navigation-failure` passed in 11 of 11 single-process direct runs (the first took 8.2 seconds, the other ten 2 to 3) and 10 of 10 multiprocess direct runs (2 to 3 seconds, including engine start). The exit and kill variants passed in 10 of 10 direct runs each (0 to 1 seconds). The runner passed three repeats of each mode (125 and 210 cases).

One control is recorded, `crash-load-from-pending-pipeline`. It changes one line in `contained_failed_frames`: the crash load takes `refresh_load_data` of the frame's newest pending pipeline, if the frame has one, in place of the failed pipeline's. Both candidates then name the withheld URL, so the edit does not depend on hash order. The control mode fails the case (in each mode) and its exit and kill variants (in multiprocess mode) at "The error page was not for the current document", with `https://frame-site.invalid/held-child-navigation-same`. With that binary, every other case passed: `documents-lifecycle` and `documents-failures` whole, and every case of `frames`, `frame-paths`, and `processes-nested` alone in the modes that run it, and `processes-core` whole, in both modes where they run. So only this check detects the edit. It meets the owner's 2026-11-30 rule. The full control mode passed on the final build with the new manifest: 24 of 24 controls, 94 runs, exit 0, 22:36.

The checks do not cover a frame whose current pipeline alone fails beside a healthy pending pipeline in the same layout (the healthy-pending cases read no load data). The [evidence](../experiments/phase3/document-child-same-site-error-url-evidence-2026-12-16.json) has the prediction, the observations, the control, the hashes, and the runs.

### Missing load event with the step 38 control

This section was written at step 40. With the step 38 control `crash-load-from-current-pipeline`, `frame-initial-navigation-failure` and `frame-initial-navigation-process-exit` fail because the parent's load never completes. Instrumented scratch builds (not kept) showed the cause. The prediction, written before any run (sha256 `f78c212f…`), named the right field and the wrong mechanism.

In that layout the frame's current pipeline is its initial `about:blank`, and only its pending pipeline fails. The control builds the crash load from the current pipeline's load data. That load data has `is_initial_about_blank` set (`htmliframeelement.rs`, `create_nested_browsing_context`), and the candidate keeps it. In the crash page's script thread, `script_thread.rs` skips the parser for such a load, and `ServoParser::process_response` then panics with "Must have a parser for errors" (`servoparser/mod.rs`). The panic fails the crash page's own event loop, so `contained_failed_frames` makes a new crash load with the same flag, and the loop repeats: 4,606 to 4,705 crash loads in the 30-second single-process run and 38 in the 80-second multiprocess run. No crash page completes, so the iframe's load blocker is never released. With the flag cleared in the candidate, the crash load at `about:blank` completes and the case passes (8 of 8 runs), so the URL alone is not the cause.

The trigger is an artifact of the control. A frame's initial `about:blank` always runs in the parent's event loop, so on the unchanged patch it is never a candidate while the parent survives. A trace of the whole suite on the unchanged patch (one repeat per mode) shows 37 frame candidates in single-process mode and 94 in multiprocess mode, and none has the flag or an `about:blank` URL. The trace also exposed a separate gap. The top-level recovery path refuses to recover a crash page (`constellation.rs`, "crash page crashed"), but `contained_failed_frames` has no such guard, so a frame whose error page keeps failing gets crash loads without limit. The control run observed this. By source reading only, a second failure also loses the frame's original sandboxing flags, because the candidate's `crash_reload_sandboxing_flag_set` comes from the crash page's `all()` flags. No existing case failed a frame's error page then, so the gap was untested. Step 41 added the fixture: see [Failure of a frame's error page](#failure-of-a-frames-error-page). A sandboxed frame that is explicitly navigated to `about:blank` runs in its own event loop, and its crash load would have that URL with the flag clear. No fixture produces that layout. It needs a new frame layout in `frame-paths`, and the owner has not decided on a split or a longer deadline. The [evidence](../experiments/phase3/document-initial-frame-crash-load-evidence-2026-12-16.json) has the prediction, the traces' counts, and the reachability counts.

### Failure of a frame's error page

This section was written at step 41 and rewritten at step 43. The top-level recovery path refuses to recover a crash page (`crash page crashed`). Until step 43, `contained_failed_frames` had no such check, so each failure of a frame's error page gave a notice and a new error page, with no limit. The owner decided on 2026-12-17 to stop recovery as the top-level path does (option 2 of three), and step 43 implemented it. The step 41 prediction was written before any run (sha256 `734a98b0…`), and the step 43 prediction before any edit, build, or run (sha256 `27944d3c…`).

**The rule.** When the failed pipeline of a contained frame is itself an error page (its load data has `crash`), the frame gets the notice and no crash load. The notice is as for any failed frame: one frame, the failed error page's pipeline in `pipeline_id` and in the path's one step, no pending pipeline, a complete path, and the failure's reason. The frame's current pipeline stays the closed error page, so the frame is empty until its parent navigates it or the view reloads. The parent keeps its document, scope, and finished load. There is no retry count.

**How the entry is marked for reload.** The patch marks the frame's history entry for reload in two places, because a frame's current entry is in no history diff until the frame next navigates (a diff is created by a navigation, and it starts from the current pipeline):

- `replace_reloader(No(pipeline), Yes(pipeline, load_data))` over the existing diffs, as for any closed inactive entry. It matters when the frame already has history entries that name the error page.
- A new constellation field `failed_frame_pages` (browsing context to the closed error page and its load data). `change_session_history` takes it when the frame next navigates, and the new diff starts from `Yes(error page, load data)` instead of `No(closed pipeline)`. `close_browsing_context` drops it. Without it (the second control), back activates the closed pipeline and the frame shows nothing, as the scratch guard of step 41 did.

Back to the entry then takes the existing `Yes` branch of `activate_history_entry_in_browsing_context`: a new pipeline from the error page's own load data (the crash details, the frame's own URL, no `javascript:` URL result, and every sandboxing flag), so back shows an error page. The load data also keeps `crash_reload_sandboxing_flag_set` of the first failure, because a failed error page no longer overwrites it with `all()`. A healthy pending navigation of the frame is not closed (a crash page would have replaced it), and it goes on.

**The parent's load blocker.** The parent's iframe element holds a load blocker from the start of the error page's navigation until its load event. A new navigation takes the blocker over, which is what the crash load did. A guard that skips the crash load must release it when the error page fails before its load event (the constellation's `completely_loaded` is `false`), or the parent's load waits for ever. `DispatchIFrameLoadEvent` is not usable: the iframe element's `pending_pipeline_id` stays set after the load, so the message would fire a second `load` event for an error page that already loaded. The patch sends `UpdatePipelineId` with the reason `Traversal` and the frame's current pipeline instead. It sets the same pipeline id and terminates the blocker, with no event. It is sent only if the failed pipeline had not finished loading and the frame has no pending change. The case `frame-error-page-load-blocker` (in `frames-core`, after `frame-error-page-failure`) reads this. It uses the `Initial` layout, where the parent's load waits for the frame's held first navigation. After the first failure, the host fails the frame's error page with the script-thread probe as soon as the page is current, before its load event. The case requires one more notice for the error page, the parent's `load-complete` ("The parent's load did not complete after the frame's error page failed before its load event" otherwise), no crash load after 2 seconds (the frame stays the closed error page), the parent's document, generation, readiness, `document.readyState`, and scope unchanged, and the held navigation's late response to change nothing. It has no exit or kill variant.

What the case can and cannot prove. The failure depends on a race: the probe is placed when the host first sees the error page current, and the error page may finish loading first. If it does, the parent's load completes anyway and the case still passes, so the case cannot fail for losing the race. It reads the release only when the failure came first. A scratch run of the same flow, with a print in the guard branch, saw the failure before the load event in 24 of 24 runs (both modes); with the release the parent's load completed in 12 of 12, and with the release disabled it never completed in 12 of 12 (12 seconds of waiting). The control `error-page-failure-keeps-load-blocker` removes only the release and failed the case at the named assertion in 20 of 20 runs (10 single-process, 10 multiprocess), so the race is won in practice. The case is not a proof for every timing, and an exit or kill variant would add time with no new reading.

**The cases.** `FramePath::ErrorPage` has the layout of `frame-send-failure`: a loaded cross-site child under a parent in another event loop. After the first failure and its checks, the frame shows error page 1, the parent has seen its load event (the view reads `|2|1|`), and the error page's event loop fails. `frame-error-page-failure` (in `frames-core`, after `frame-send-dead-thread`) uses the script-thread probe. `frame-error-page-process-exit` and `frame-error-page-process-kill` (in `processes-nested`) end the error page's content process. Each of the first three cases requires:

- Exactly one more notice, for the failed error page ("The failure of error page 1 was not reported" and "Unexpected notice for the failure of error page 1" otherwise).
- No crash load after 2 seconds of settling: the frame's current pipeline is still error page 1, closed, with no pending pipeline ("The failed error page was replaced by a new crash page" otherwise, the assertion of the control `error-page-failure-recovers-again`).
- The parent's view unchanged (`|2|1|`, so no other load event and one history entry), and the parent's document, generation, readiness, `document.readyState` (`complete`), and scope unchanged, with no crash notice and a working scoped evaluation.
- A navigation of the frame by the parent (`iframe.src` set to the frame's own URL) loads a new live page (the view reads `|3|2|`).
- Back over the closed entry rebuilds an error page: a new pipeline, not error page 1 and not the loaded page, live, with crash details that start with the failure's reason, in an event loop that error page 1 did not use (and, for the exit and kill variants, not in the failed process), with load data for the frame's own URL, no result, and no header ("Back over the closed entry did not rebuild an error page" otherwise, the assertion of the control `error-page-entry-not-marked-for-reload`).
- Forward restores the page that the parent loaded, with no engine error during the traversals, no more notices, and the parent unchanged.
- Reload of the view replaces the parent, and the frame loads its page without a crash page.

The load count after back is not asserted. Before step 43, the cases failed the error page two or three times in turn and required a new error page each time (the baseline of step 41: no limit, each failure a notice and a new crash page, in a new event loop, with the frame's own URL in its load data). A step 41 scratch plain guard (no history mark) left the frame closed, and back returned to the closed pipeline with no error page. The step 43 control `error-page-entry-not-marked-for-reload` is that guard.

Not covered: a failure of an error page before its load event in a layout other than `Initial`, or with an exit or kill probe, a nested frame's error page, a sandboxed frame (no layout, and no path reads a frame's `crash_reload_sandboxing_flag_set`), a failure of the rebuilt error page again (by source reading it takes the same guard), a healthy pending navigation at the time of the failure (left running, by source reading), and a frame whose ancestor itself rebuilds on traversal when its error page fails while inactive (the scan skips it while the ancestor has a pending change, and closing the old parent closes the child context and drops the mark; see [Error page of a frame in an inactive parent](#error-page-of-a-frame-in-an-inactive-parent)).

Native runs, on one build (binary `9c88327b…`, fixture `411935dd…`, patch `1645a5aa…`): see the [evidence](../experiments/phase3/document-frame-error-page-guard-evidence-2026-12-17.json) for the direct runs, the runner repeats, the part times, and the controls.

## Sibling frame with a pending navigation in a third event loop

The [sibling case](#sibling-frame-with-a-pending-navigation-in-the-parents-event-loop) holds a sibling's navigation in the top-level document's event loop.
The [failed-loop sibling case](#sibling-frame-with-a-pending-navigation-in-the-failed-event-loop) holds it in the failed frame's event loop.
This case holds it in a third event loop, which is neither the parent's nor the failed frame's.
Frame A is the failed frame. Frame B is its sibling. Frame B has a healthy current document in the parent's event loop, and its pending navigation goes to a third site.

The owner decision on containment gives the required result.
Frame B is not in the failed event loop, so neither its current document nor its pending navigation may close. Only Frame A fails.

`frame-sibling-third-loop-failure` runs last in `frame-paths` in both modes, after the failed-loop sibling case. It adds no engine change.
It uses the fixture function, layout, and checks of the sibling case, with one more variant of the frame path.
The top-level document is on the fixture origin and has two frames.
Frame B comes first. It starts at a path on the fixture origin, so its document runs in the top-level document's event loop.
Frame A comes last, because the frame probes read the newest child frame. It is cross-site and runs in an event loop of its own.
After the top-level load completes, a host evaluation sets Frame B's `src` to a held path on a third site, `sibling-target.invalid`.
The new pipeline is Frame B's pending change. It runs in a new event loop for that site.
The host withholds the response, so the pending pipeline has no document.
The pending-pipeline probe reads the newest pending change of any child frame. Here that change is Frame B's, because Frame A has none.

Before the failure, the fixture requires two frames in the child frames probe. Frame B is live, has no crash details, and has a pending change.
Its event loop identifier differs from Frame A's.
In multiprocess mode, Frame B's pending pipeline runs in a process that differs from the host's, the parent's, Frame A's, and the independent view's.

The host then unwinds Frame A's script thread through the frame probe, with the parent's script thread held at a barrier.
Inside the barrier, the fixture requires:

- One frame failure notice with the active top-level document as the root, `active: true`, and one step. The step holds Frame A's browsing context and its current pipeline.
  The notice lists no other frame, so Frame B is not in it.
- No revocation, no crash notification, and no terminal callback for the top-level document. The parent-loop popup keeps its scope too.
- Frame A's pipeline closed. Frame B's record equal to its record before the failure, with its pending change.

After release, the eight held callbacks complete in the same document, and the retained replies of the top-level document and the popup pass the host allocation check.
Frame A then has a new live pipeline whose crash details begin with the exact reason, and it has no pending pipeline.
The crash page's event loop differs from the failed event loop and from Frame B's.
In multiprocess mode, the crash page's process differs from the host's, the parent's, the failed process, and Frame B's pending process.
Frame B's record still equals its record before the failure. In multiprocess mode, the pending-pipeline probe still reports the same third process.
The history length is still one.

The host then answers the withheld response with a document that sets a marker and posts `sibling-navigated` to its parent.
The parent's view shows that message, and `SecurityError` for both frames, because Frame B's new document is on the third site.
Frame B then has a new live pipeline with no crash details and no pending change.
Its event loop differs from the parent's, the failed event loop, and the crash page's. The history length is two.
Frame A's crash page pipeline and crash details do not change.
After 300 milliseconds, the top-level document keeps its identity, readiness, and scope, and the engine reports no error.
The parent still has one notice, no crash notification reaches it, and the popup gets no notice.
Reload replaces the top-level document, and both frames load their original documents again, with no crash page and no pending change. A new URL recovers.

The observed engine behavior matches the required behavior. The patch needed no change.
`contained_failed_frames` reads only the pipelines of the failed event loop, so Frame B's pending pipeline is not a candidate.
The patch closes the pending pipelines of the failed frame only, so Frame B's pending pipeline stays open.
No owner question follows from this result.

What the fixture cannot probe without an engine change:

- Frame B's pending pipeline has no identifier in any probe. The fixture checks the pending flag, the multiprocess process, and the completed navigation after release.
- The process of Frame B's new document. The frame process probe reads the newest frame, which is Frame A.
  The event loop identifier is the evidence that the new document runs outside the parent's, the failed, and the crash page's event loops.
- The pending pipeline's event loop in single-process mode before the navigation completes. The site rule and the completed document's event loop identifier are the evidence.

The case has a recorded negative control. The edit of the close loop's selection fails it, in isolated runs of a fixture copy. See [Recorded controls for the healthy-sibling cases](#recorded-controls-for-the-healthy-sibling-cases).

### Exit and kill variants of the third-loop sibling case

`processes` also runs this layout with a content-process exit and with a host SIGKILL.
The markers are `frame-sibling-third-loop-process-exit` and `frame-sibling-third-loop-process-kill`. Each runs after the failed-loop sibling variant of the same kind.
Both cases use the same fixture function and the same checks as the script-thread case. The reason of the one notice is `Content process disconnected`.
The probe ends Frame A's fixture-owned process only. The parent's process and the process of Frame B's pending pipeline stay alive.
Both cases passed natively in three repeats. See [Local evidence](#local-evidence).

## JavaScript URL crash page

The owner decided that crash recovery must not render a `javascript:` URL document's result again, per the [recorded decisions](phase-3-plan.md#recorded-decisions-2026-11-26).
The crash document must be an error page, and reload must not render the result again.

Servo evaluates a `javascript:` URL in the source document's script thread.
A string result becomes the body of a new load in a new pipeline. That load data keeps the result in `js_eval_result`.
The evaluation also sets the load's URL to the source document's URL, and it adds a `Content-Type` header for the result.
The script thread loads any load data with a result synchronously, and that path ignores the crash details.
Crash recovery copied the failed pipeline's load data, so the crash load rendered the result again.
The crash page's load data is also the reload record. Reload removed the crash details, so it rendered the result once more.

The experimental patch now drops the result from every crash load, at the top level and in a contained frame.
It also drops the `Content-Type` header that the evaluation added, because the result's response, not a request, set it.
A top-level crash load then fetches Servo's error page with the failure reason, as for other HTTP documents.
The error page has every sandboxing flag, so it has an opaque origin and runs no scripts.
Its URL is the document's URL, which is the source document's URL.

Reload from that error page now fetches the document's URL with the original sandboxing flags.
This is the source page, not the result. Servo's ordinary reload of a live `javascript:` URL document does the same.
`Location::reload_without_origin_check` navigates to the window's URL with new load data and no result.
A reload therefore never renders a result, and it sends no `Content-Type` request header.
The reload keeps the rest of the load data, including the source document's policy container as the request client's container.

A frame's crash load already used the fetch path, so it never rendered the result.
Its load data still kept the result, but no path removed the crash details from a frame's load.
The constellation's crash reload replacement reads only the top-level pipeline, and history keeps the crash details when it rebuilds a page.
The patch now drops the result from a frame's crash load too. The [frame case](#javascript-url-document-in-a-frame) covers a `javascript:` URL document in a frame.
A `javascript:` URL document whose source was at `about:blank` has the URL `about:blank`.
Its crash load now takes the synchronous blank path, and the owner's decision for failed views at `about:blank` applies. [A fixture](#javascript-url-document-at-aboutblank) now covers it.
At this checkpoint, recovery marked inactive history entries for reload with their own load data. An inactive `javascript:` URL entry kept its result.
The [JavaScript URL history entry](#javascript-url-history-entry) section supersedes this behavior.

The `javascript-url-crash-recovery` case now asserts this behavior in both modes.
Revocation before eight terminal callbacks, released captures, and rejection of the retained reply pass as before.
The crash document contains the failure reason. Its URL is the source page's URL, and its origin is `null`.
It has no fixture marker and no result text, and an inserted script does not run.
The crash fetch skips interception, so the host saw only the initial request for the source page.
Reload gives a new identity and rejects the crash document's scope.
The reloaded document is the source page, with the real origin, its own marker, and a running inserted script. It contains no result text and no failure reason.
The host saw a second request for the source page. Neither request carried a `Content-Type` header.
A new URL recovers, and an independent view stays usable.

Three negative controls each use a separate preparation and the converted fixture.
The first control is the previous patch. It passes thirty-seven cases in each mode and fails at `javascript-url-crash-recovery`.
The crash document did not contain the failure reason, so the check returned its URL.
The second control keeps the result in the crash load data, but the script thread ignores the result for a crash load.
This control isolates the reload record. The crash document is the error page, and the case passes those checks.
Reload then renders the result again, with the real origin, the result's marker, and a running inserted script.
The third control drops the result but keeps the `Content-Type` header. Reload then sends that header with its request.
Each control failed in all three runs of each mode, and each stops at its first failure.
Both backend loss cases and both existing Servo controls pass with each control.

## JavaScript URL document in a frame

The owner decided that crash recovery must not render a `javascript:` URL document's result again, per the [recorded decisions](phase-3-plan.md#recorded-decisions-2026-11-26).
The [JavaScript URL crash page](#javascript-url-crash-page) section covers a top-level document.
This case covers a `javascript:` URL document in a cross-site child frame, whose event loop is apart from the top-level document's.
The containment rule and the `javascript:` URL rule both apply. Only the frame fails, and its error page must not render the result again.

`frame-javascript-url-failure` runs last in `frames` in both modes, after `frame-send-dead-thread`. It adds no engine change.
It uses the fixture function and checks of the frame path cases, with a new frame path.
The top-level document is on the fixture origin and has one cross-site frame. The child reports its path to the parent when it loads.
The parent counts its frame's load events and the `js-frame-result` messages that it receives.
After the top-level load completes, a host evaluation posts `navigate` to the child. The child then assigns a `javascript:` URL to its own `location`. The host never evaluates in the frame.
The result is markup with the heading `JS frame result`, an image from the frame's site, and an inline script.
The script sets the marker `js-frame-result` and posts `js-frame-result` to the parent.
A new request for the image would show that the result rendered again. A new message would show that its script ran again.

Before the failure, the fixture requires:

- The parent's view: the last message `js-frame-result`, two frame load events, history length one, `SecurityError` for the frame, and one result message.
  The result replaced the child's history entry.
- One frame in the child frames probe. It is live, with no crash details and no pending change. Its pipeline differs from the child's, and its event loop identifier equals the child's.
- Exactly two requests to the frame's site, the child and then the image. Neither has a `Content-Type` request header.
- In multiprocess mode, the result's process equals the child's process. It differs from the host's, the parent's, and the independent view's.

The host then unwinds the result's script thread through the frame probe, with the parent's script thread held at a barrier.
Inside the barrier, the fixture requires:

- One frame failure notice with the active top-level document as the root, `active: true`, and one step. The step holds the frame's browsing context and the result's pipeline.
- No revocation, no crash notification, and no terminal callback for the top-level document. The parent-loop popup keeps its scope too.
- The result's pipeline closed.

After release, the eight held callbacks complete in the same document, and the retained replies of the top-level document and the popup pass the host allocation check.
The frame then has a new live pipeline whose crash details begin with the exact reason, and it has no pending pipeline. Its event loop differs from the failed one.
In multiprocess mode, its process differs from the host's, the parent's, and the failed process.
The parent's view shows a third frame load event, history length one, and still one result message.
After 300 milliseconds, the parent keeps its identity, readiness, and scope, the frame keeps the same error page pipeline, and the engine reports no error.
The host still has only the two requests. The crash fetch skipped interception, and the error page did not request the image.
The parent still has one notice, no crash notification reaches it, and the popup gets no notice.

A frame's error page cannot be reloaded alone through the embedding API. The case reloads the view instead, as the [whole-view crash history](#whole-view-crash-with-a-frame-in-history) cases do.
Reload replaces the top-level document with a fresh identity and rejects the old scope.
The frame loads its original child again. The parent's view shows the child's path, one frame load event, and no result message.
The frame has a new live pipeline with no crash details and no pending change.
The host has one more request, for the child, without a `Content-Type` header, and no new image request. A new URL recovers.

The observed engine behavior matches the required behavior. The patch needed no change.
The result's pipeline is the frame's current pipeline in the failed event loop, so `contained_failed_frames` selects it.
The crash load uses that pipeline's load data without the result and without the `Content-Type` header. A child frame's crash load always takes the fetch path.
The crash load's URL is the result's URL, which is the child's URL.

What the fixture cannot probe without an engine change:

- The error page's origin, sandboxing flags, and scripts. The host has no evaluation path into a frame, and the parent reads `SecurityError` for the child's site and for an opaque origin alike.
  The crash details, the new event loop, and the absent image request and message are the evidence. The source shows that the crash load carries every sandboxing flag, as in the other frame cases.
- The URL that the error page was fetched from. The crash load does not reach the host's request hook. The [load data probe](#the-load-data-probe) reads the load data's URL, which is not the fetched URL.
- What a reload of the frame alone would request. The embedding API has no such reload. The load data probe shows what the load data holds, not what a reload would do with it.

After the failure, the case also reads the error page's load data with the [load data probe](#the-load-data-probe). Its pipeline is the error page's pipeline, its URL is the frame's own URL (`https://frame-site.invalid/frame-javascript-url-child`), and it holds no `javascript:` URL result and no `Content-Type` header.
The same probe reads the live result's load data before the failure. It must hold the result and a `Content-Type` header, so a passing check afterward is not an artifact of a probe that cannot see them.
The PASS detail of the three cases gained a clause: the error page's load data held neither the result nor its `Content-Type` header. No marker or case name changed.

The cases have a recorded negative control. See [Control for the frame JavaScript URL cases](#control-for-the-frame-javascript-url-cases).
Before the probe, no case could detect the control's edit. A frame's crash load takes the fetch path whether or not its load data keeps the result, so the retained result changed nothing that the fixture could see.

### The load data probe

`WebView::frame_load_data_for_document_scope_probe` is a test-only probe of the experimental patch. It follows the other frame probes: an embedder message to the constellation, a handler beside `FrameIdsForDocumentScopeProbe`, and a five-second reply timeout that panics.
It reads the current pipeline of the active top-level document's newest child frame. It returns `None` without such a frame. Otherwise it returns the pipeline, the load data's URL as a string, the load data's `javascript:` URL result, and its `Content-Type` request header.
It reads the load data that the constellation keeps for the pipeline and changes no state. Page JavaScript cannot supply the values. The probe is in `servo/webview.rs`, `servo-constellation-traits/lib.rs`, `servo-constellation/constellation.rs`, and `servo-constellation/tracing.rs` of the patch. The patch gained 55 lines, and its hash changed to `8e266d89…`.
The frame `javascript:` URL layouts use it. Since step 38 the failed-loop sibling case uses it too, to read the load data of Frame B's error page (see [Load data of Frame B's error page](#load-data-of-frame-bs-error-page)), and since step 39 the child's same-site navigation case uses it (see [Load data of an error page when a frame's pipelines fail together](#load-data-of-an-error-page-when-a-frames-pipelines-fail-together)). Other cases do not read a frame error page's load data.

### Control for the frame JavaScript URL cases

The control is the edit that the [audit](#controls-for-the-cases-that-follow-the-parent-loop-case) found. In `contained_failed_frames`, the contained frame's crash load keeps the failed document's load data as it is, with the result and its `Content-Type` header, instead of dropping them with `without_javascript_result`. It is one line, in its own preparation of the changed patch.
The [evidence](../experiments/phase3/document-frame-javascript-load-data-evidence-2026-12-01.json) has the diff, the hashes, and the logs. The runs are direct runs of private binary copies.
Full parts ran three times in each mode, `processes` only in multiprocess mode. All nine full runs of `frames` and `processes` failed with exit status 1 and `The frame's error page kept the javascript: URL result or its header`. The error shows the probe's values: the result's markup and the header `text/html; charset=utf-8`.

- `frames` failed in all six runs at `frame-javascript-url-failure`, after 10 passing cases.
- `processes` failed in all three runs at `frame-javascript-url-process-exit`, after 44 passing cases. The part stops at its first failure, so it never reached the kill variant.
- `frame-paths` passed 16 cases in all six runs, because it has no such case.

The isolated runs use a fixture copy in the control's preparation. With `E4_CONTROL_MODE` set to `exit` or `kill`, the `processes` part runs that variant first and alone. The exit variant and the kill variant each failed in all three runs, with the same error.
The copy is one file in the control's candidate. The repository's fixture is unchanged. With the edit reverted in the same preparation, the copy passed the exit variant, the kill variant, and the `frames` part in each mode.
The `documents` part has no frame `javascript:` URL case and was not run under the control.
The control edits only the result and the header together. A run with only one of them kept was not made.

### Exit and kill variants of the frame JavaScript URL case

`processes` also runs this layout with a content-process exit and with a host SIGKILL.
The markers are `frame-javascript-url-process-exit` and `frame-javascript-url-process-kill`. Each runs after the third-loop sibling variant of the same kind.
Both cases use the same fixture function and the same checks as the script-thread case. The reason of the one notice is `Content process disconnected`.
The probe ends the result's fixture-owned process, which is also the child's process. The parent's process stays alive.
Both cases passed natively in three repeats. See [Local evidence](#local-evidence).

### Frame history with a JavaScript URL entry

The [JavaScript URL history entry](#javascript-url-history-entry) section says that recovery removes an inactive `javascript:` URL entry of a frame's history, and that no fixture covered it.
The patch has one path for this. Only a contained frame failure reaches it. A whole-view crash drops a frame's history entries with the failed document, as the owner accepted on 2026-11-28, and its top-level loop keeps only the top-level entries.
In `contained_failed_frames`, every pipeline of the failed event loop that is neither the frame's current pipeline nor a healthy pending one goes into a history list.
Each such entry is marked for reload with its load data. If that load data holds a `javascript:` URL result, `drop_javascript_url_entry` runs for it.
`remove_document_entries` removes the entries that show the document. In a frame it removes only the diffs that enter the document and those of frames inside it, so a sibling frame keeps its diffs.
If no diff enters the document, nothing can be removed. The reload data then drops the result and the `Content-Type` header, so a traversal fetches the document's URL.

Two shared cases and four process cases cover the two outcomes. They use the frame path function and checks of the case above, with two new frame paths.
Both cases run in `frames` after `frame-javascript-url-failure`. Their process variants run in `processes` after that case's own variants, and the fixture runs both paths for exit and then for kill.
A cross-site child loads in an event loop of its own. The parent reports its view of the frame as before: the last message, the frame's load events, the joint history length, `SecurityError` for the frame, and the count of result messages.

`frame-javascript-url-entry-failure` checks the entry that a diff enters.
The child's first document pushes a second document when its parent posts `next`, and the second document navigates itself to the `javascript:` URL when the parent posts `navigate`.
The result replaces the second entry, so the history stays two entries long, and a diff enters the result's entry.
The host then sets the frame's `src` to a last document of the same site. The history has three entries, and the result is an inactive middle entry in the child's event loop.
Before the failure, the fixture requires:

- The parent's view of the result: the last message `js-frame-result`, three frame load events, history length two, and one result message.
- The result's pipeline differs from the second document's, and its event loop identifier equals it. The load data probe reads the result and a `Content-Type` header from the result's load data.
- After the last document loads: three entries, four frame load events, and one result message. The probe reads a load data with the last URL, no result, and no header.
- Four requests to the frame's site: the first document, the second, the image, and the last document. None has a `Content-Type` header.

The result and the last document fail together with the frame's event loop (script-thread unwind, content-process exit, or host SIGKILL). The shared checks of the frame path cases apply: one notice with one step, the parent keeps its document, scope, and retained reply, and the error page runs in a new event loop.
After release, the parent's view shows five frame load events and history length two. Recovery removed the result's entry, so the history is one entry shorter than before the failure.
The host still has the same four requests, and the error page's load data names the last document's URL with no result and no header.
Back within the frame then rebuilds the first document, not the result. The parent's view shows the first document's path, history length two, and still one result message.
The host has one more request, for the first document, and no new image request. The rebuilt pipeline's load data holds no result. In multiprocess mode it does not run in the failed process.
Forward restores the same error page. The parent keeps its scope, and no further request follows. A new URL recovers.

`frame-javascript-url-first-failure` checks the first entry, which no diff enters.
The child is the child of the case above. The result replaces the frame's first entry, and the history stays one entry long. The host sets the frame's `src` to the same last document. The history has two entries, and no diff enters the result's entry.
The parent's views are `js-frame-result|2|1|SecurityError|1` before the navigation and the last document's path with three load events and history length two after it. The host has three requests: the child, the image, and the last document.
After the failure, the parent's view shows four load events and history length two. The entry stays.
Back rebuilds the entry from reload data that dropped the result. The frame's own source loads, so the parent's view shows the child's path, four load events, history length two, and one result message. The host has a new request for the child, without a `Content-Type` header, and no new image request.
Forward restores the error page.

The `processes` part runs the four variants as `frame-javascript-url-entry-process-exit`, `-process-kill`, and `frame-javascript-url-first-process-exit` and `-process-kill`.
They use the same function and checks. The reason of the one notice is `Content process disconnected`. In multiprocess mode, the result's process equals the child's and the last document's, and the rebuilt document runs in none of the failed process.

The patch needed no change. Both cases passed on the first run.
The parent's `history.length` is the evidence that the entry was removed in the entry case. The back step is the evidence that no traversal reaches the result. The first case shows that the fallback applies: a rebuilt entry fetches the frame's source.
See [Controls for the frame history cases](#controls-for-the-frame-history-cases).

### Controls for the frame history cases

Each outcome has a one-line control. Each edits one copied `servo-constellation/constellation.rs` in its own preparation of the unchanged patch. The [evidence](../experiments/phase3/document-frame-javascript-history-evidence-2026-12-02.json) has the diffs, the hashes, and the logs.
The runs are direct runs of private binary copies. Repeat 1 ran every part in each mode. Repeats 2 and 3 ran `frames` in each mode and `processes` in multiprocess mode, because the new cases are in no other part.
The full parts stop at the first failure, so isolated runs reached the later variants. The control binaries carry a hook that the checked-in fixture lacks. With `S1_ISOLATED` set to `entry-exit`, `entry-kill`, `first-exit`, or `first-kill`, `process_cases` runs that variant first and alone.
An unmodified preparation with the same hook passed all eight isolated runs it was given.

- The drop control changes `if javascript_url {` in `contained_failed_frames` to `if javascript_url && !frame {`, so recovery never touches a frame's `javascript:` URL entry.
  `frames` failed in all six runs at `frame-javascript-url-entry-failure`, after 11 passing cases. `processes` failed in all three runs at `frame-javascript-url-entry-process-exit`, after 45. All 12 isolated runs failed, entry and first, exit and kill. `documents` and `frame-paths` passed in the first repeat of each mode.
- The fallback control changes `if let Some(load_data) = load_data {` in `drop_javascript_url_entry` to `if let Some(load_data) = load_data.filter(|_| false) {`, so an entry that no diff enters keeps the result in its reload data.
  `frames` failed in all six runs at `frame-javascript-url-first-failure`, after 12 passing cases. The entry case passed. `processes` failed in all three runs at `frame-javascript-url-first-process-exit`, after 46. In isolated runs the entry exit and kill variants passed in all six runs, and the first exit and kill variants failed in all six.

Every failing run ended with `E4 process deadline exceeded`, because a wait for the parent's expected view could not finish. The last passing marker names the failing case.
A diagnostic copy of the fixture in each control's preparation, not checked in, printed each new value that the waits saw and each request to the frame's site. One isolated run of each control showed the intended failure:

- The drop control blocked at the post-recovery wait. The error page loaded, five frame loads, but the view showed history length 3 (`...entry-last|5|3|SecurityError|1`), not 2. The entry was not removed.
- The fallback control passed the post-recovery wait. Back then expected the frame's own source, but a request for the result's image followed, and the view showed `js-frame-result|4|2|SecurityError|2`. The rebuilt entry rendered the result again and posted a second result message. No request for the frame's source occurred.

Neither control failed at an unintended place in those runs. The other runs were not diagnosed.
The controls show that the removal and the reload-data fallback are each detected by their own cases. The diagnostic runs show which wait blocks in each control.

### Evicted JavaScript URL entry

The owner's 2026-11-24 decision on the `javascript:` URL crash rule and the history drop covers crash recovery only.
History eviction is a second way to close an entry's pipeline. Until the 2026-12-06 decision the patch did not change it.
The source reading at the evicted entry checkpoint (patch `8e266d89…`) found where the result survives:

- `trim_history` closes the pipelines of the entries beyond `session_history_max_length`. For each one, `refresh_load_data` copies the pipeline's load data, with its `js_eval_result`, and the entry becomes `NeedsToReload::Yes` with that copy.
- Back to the entry reaches `activate_history_entry_in_browsing_context`. It passes the stored load data to `new_pipeline` as it is. The script thread builds the document from `js_eval_result` and fetches nothing.
- `handle_discard_document` keeps the load data in the same way. It has no fixture.

The patch dropped the result only in `without_javascript_result`, which the crash load, `drop_javascript_url_entry`, and the history list in `contained_failed_frames` use. Eviction and discard did not. They do now (see below).
The fixture was written to observe this first.

`javascript-url-evicted-entry` runs in `frames`, in a fresh view of its own, after the frame history cases. It uses the setup of `inherited-sandbox-evicted-entry`.
The view loads a source page. The host evaluation navigates it to a `javascript:` URL, and the result replaces the first entry.
The result has a marker, an image of the fixture's site, and a script that logs one console message. The history length is 1.
The case then sets `session_history_max_length` to 1 with `Servo::set_preference`, loads a second page and a third page, and restores the limit of 20, also on failure.
The third page's activation closes the result's pipeline, with no failure. Back to the second entry reactivates a live page. Back to the first entry rebuilds the result's entry.

Before the eviction, the result renders once: its marker is set, the host has one request for the image and none for the result's `Content-Type`, and the page logged one message.
The probe of the load data reads a frame's load data only, so it does not apply to this top-level case. The case uses the host's requests, the console message, the marker, and the view's text.

Observed with the unchanged patch (hash `8e266d89…`): back to the evicted entry renders the result again.

- The view's marker is `js-evict-result`, its text holds the result, its URL is the source page's URL, and its history length is 3.
- The host sees a second request for the image, and the page logs a second message. The host sees no new request for the source page, so the rebuild did not fetch the entry's URL.
- No crash notification or frame notice follows, and an independent view stays usable.

This is the defect that the crash rule removed from recovery. A top-level result renders again, with its script and its requests, after back.
At that checkpoint the owner had not decided whether eviction must also drop the result, so the patch was unchanged and the case asserted the observed behavior as a recorded baseline, with the constant `EVICTED_RESULT_RENDERS_AGAIN` `true`.

The proposed patch change is one line in each of two places in `servo-constellation/constellation.rs`. `trim_history` passes the evicted load data through `Self::without_javascript_result`, and `handle_discard_document` does the same.
The rebuilt entry then fetches the entry's own URL without the result and without its `Content-Type` header, as the first-entry fallback does after recovery.
It is not checked in. It ran in a scratch preparation of the unchanged patch (edited file hash `e0f53b12…`, was `fd4f627c…`).
With the constant `false` in that preparation's fixture copy, the case passed in all three runs (two single-process runs and one multiprocess run of `frames`). Back's marker was `/js-evict-source`, the text had no result, the host had a second request for the source page without a `Content-Type` header, and the page logged one message.
`documents`, which holds `inherited-sandbox-evicted-entry`, passed in one single-process run with the change.

That edit is also the control of the checked-in baseline. The checked-in fixture, with the constant `true`, against the same edited engine failed in all six runs (three single-process and three multiprocess runs of `frames`), with exit status 1.
Each run named the assertion: back to the evicted entry did not behave as recorded, and it printed the observed marker `/js-evict-source`, the state `3|https://bulwark.invalid/js-evict-source|/js-evict-source|false`, five requests ending with a second request for the source page, and one console message.
No diagnostic copy was needed, because the case reports its observations.
The [evidence](../experiments/phase3/document-evicted-javascript-url-evidence-2026-12-03.json) has the diffs, the hashes, and the runs.

The owner decided on 2026-12-06 that eviction and document discard must drop the result, as crash recovery does (see the [Phase 3 plan](phase-3-plan.md#recorded-decisions-2026-12-06)). The patch now has the proposed change: `trim_history` and `handle_discard_document` pass the load data through `Self::without_javascript_result`, one line each.
The constant `EVICTED_RESULT_RENDERS_AGAIN` is `false`, so the case now requires that back to the evicted entry does not render the result again. Back must show the marker `/js-evict-source`, the state `3|https://bulwark.invalid/js-evict-source|/js-evict-source|false`, a fifth request that fetches the source page again without a `Content-Type` header, no second image request, and one console message in the whole case. The PASS detail names the decision. The case name, its markers, and its failure text are unchanged.
The changed build observed exactly what the step-6 scratch trial recorded, in every run of both modes. The control is the patch without the `trim_history` line: see [Discarded JavaScript URL entry](#discarded-javascript-url-entry), which also covers the discard.

### Discarded JavaScript URL entry

Document discard is a third way to close an entry's pipeline. `handle_discard_document` replaces the entry's `NeedsToReload::No` with `NeedsToReload::Yes` and the pipeline's load data, as eviction does, and closes the pipeline. Before the 2026-12-06 change that load data kept the result and its `Content-Type` header. The patch now drops both there too.
The trigger is the page action of [Discarded sandboxed frame entry](#discarded-sandboxed-frame-entry): a document with an `unload` listener is not salvageable, so its script thread sends `DiscardDocument` when the frame navigates on.

The prediction was written before the first run. With the change, back fetches the frame's first page again, without the result and its header, in a new pipeline, and the result does not render again. The evicted entry case passes with the step-6 trial's values. Under the patch without the `trim_history` line, the evicted entry case fails at its named assertion with the step-6 baseline values. Under the patch without the `handle_discard_document` line, the new case fails at its named assertion, because back renders the result again. No other case changes. **The prediction held.**

`frame-javascript-url-discarded-entry` runs last in `frame-paths` in both modes, after `frame-sandboxed-discarded-entry`. It is a shared case only, with no exit or kill variant, because no failure takes part. It uses a view of its own. `frame-paths` had the most headroom of the parts (about 27 seconds in multiprocess mode), and a frame layout lets the load data probe read the rebuilt entry.
The parent's markup is `<iframe src=...>` for `/frame-javascript-url-discard-first` of the frame site, with no sandbox attribute. When the parent posts `navigate`, that page navigates itself to a `javascript:` URL, because the host has no evaluation path into the frame. The result has a marker, an image of the frame's site (`/js-discard-result-image`), a script that posts `js-discard-result` to the parent, and an `unload` listener that posts `unload`. The parent counts the result's messages and the `unload` messages apart from the frame's state. The fixture checks that the result's markup and the parent's listener agree.

- Before the navigation, the parent's view reads `/frame-javascript-url-discard-first|1|1|SecurityError|undefined|undefined`.
- After it, the view reads `/frame-javascript-url-discard-first|2|1|SecurityError|1|undefined`: the result replaced the first entry in a new pipeline, posted once, and requested its image once. The load data probe reads the result and a `Content-Type` header in the live result's load data.
- The host sets the frame's `src` to `/frame-javascript-url-discard-second`. The view reads `/frame-javascript-url-discard-second|3|2|SecurityError|1|1`: the result's listener posted once, and the engine discarded the result.
- After back, the frame's pipeline is new (not the result's), live, with no crash and no pending pipeline. The view reads `/frame-javascript-url-discard-first|3|2|SecurityError|1|1`: the rebuilt document is the frame's first page, and the result posted no second message. Back fires no load event at the iframe. The frame site's requests are the first page, the image, the second page, and the first page again, none with a `Content-Type` header. The load data probe reads the first page's URL, with no result and no `Content-Type` header.
- The parent keeps its document and scope, with no notice, crash, or engine error.

Each check after back is one named assertion, "The rebuilt discarded entry rendered the javascript: URL result again", which prints the view, the requests, and the load data.

Two controls, each in a scratch preparation of the changed patch with one line of the copied `constellation.rs` restored (`target/scratch-ctl17a` and `target/scratch-ctl17b`, not checked in), as direct runs of private binaries.
The patch without the `trim_history` line failed `javascript-url-evicted-entry` in all six direct runs of `frames` (three in each mode), after 13 passing cases, at its named assertion, "Back to the evicted entry did not behave as recorded (renders the result again: false)". It printed the step-6 baseline: the marker `js-evict-result`, the state `3|https://bulwark.invalid/js-evict-source|js-evict-result|true`, a second image request, and two console messages. `frame-paths` passed under it once in each mode.
The patch without the `handle_discard_document` line failed `frame-javascript-url-discarded-entry` in all six direct runs of `frame-paths`, after 19 passing cases, at its named assertion. Back made a new pipeline, so the engine discarded the result, and the rebuilt document rendered the result again: the view read `/frame-javascript-url-discard-second|3|2|SecurityError|2|1` (a second result message, and no report from the first page), the requests ended with a second image request and no request for the first page, and the load data held the result and its `Content-Type` header. `frames` passed under it once in each mode.

Every part ran in both modes with the changed patch, three repeats each, and every case passed. Against the previous checkpoint's runner results on the same host, only the evicted entry case's PASS detail, the new case, and the `frame-paths` count changed. No other fixture entry that eviction or discard closes holds a `javascript:` URL result.

The case does not cover a discard inside a nested frame or a same-site frame. A [frame's evicted result](#evicted-javascript-url-entry-in-a-frame) has its own case, and so do a [discarded top-level result that a later failure meets](#discarded-javascript-url-entry-in-a-failure-path) and [this layout with a later failure of the frame](#discarded-javascript-url-entry-in-a-frames-failure-path). The discard wait is the listener's message and a 100-millisecond settle, as in the sandboxed layout, and the case checks that back made a new pipeline. The result's `unload` listener is in the result's own markup, so a result without one is not discarded and stays live in history.
The [evidence](../experiments/phase3/document-frame-javascript-url-discard-evidence-2026-12-06.json) has the prediction, the observations, the controls, the hashes, and the runs.

### Evicted JavaScript URL entry in a frame

The evicted entry case covers a top-level result, and the discarded entry case covers a frame's result that the engine discards. A frame's entry has a third way to close: history eviction. `trim_history` reads the past diffs of the whole `WebView`. A frame's navigation adds a `SessionHistoryDiff::BrowsingContext` diff for the frame's browsing context, so `alive_old_pipeline` names the frame's pipeline, and the same rule evicts it. The pipeline's load data goes through `Self::without_javascript_result` in the same line as for a top-level entry. The rebuild then takes the frame's arm of `activate_history_entry_in_browsing_context`.

The prediction was written to the new evidence file before the case existed and before the first run (sha256 `a0b6a71c…`, with only its `prediction` field). With a session history limit of one, the frame's third page evicts the result's entry. Back to the second page fetches nothing. Back again rebuilds the entry in a new pipeline by fetching the frame's first page, without the result and its `Content-Type` header, and does not render the result again. The view reads `/frame-javascript-url-evict-first|4|3|SecurityError|1`. **The prediction held.** The case passed on its first native run in both modes with the unchanged patch, so no baseline constant, no patch change, and no owner decision follows.

`frame-javascript-url-evicted-entry` runs in `frame-paths` in both modes, before `frame-javascript-url-discarded-failure`, after `frame-javascript-url-nested-third-failure`. It is a shared case only, with no exit or kill variant, because no failure takes part. It uses a view of its own. The layout is the discarded result layout without the `unload` listener, so the engine never discards the result.
The parent's markup is `<iframe src=...>` for `/frame-javascript-url-evict-first` of the frame site, with no sandbox attribute. When the parent posts `navigate`, that page navigates itself to a `javascript:` URL. The result has a marker, an image of the frame's site (`/js-frame-evict-result-image`), and a script that posts `js-frame-evict-result` to the parent. The fixture checks that the markup, the listener, and the missing `unload` listener agree.

- Before the navigation, the parent's view reads `/frame-javascript-url-evict-first|1|1|SecurityError|undefined`.
- After it, the view reads `/frame-javascript-url-evict-first|2|1|SecurityError|1`: the result replaced the first entry in a new pipeline, posted once, and requested its image once. The load data probe reads the result and a `Content-Type` header in the live result's load data.
- The host sets `session_history_max_length` to 1, and restores 20 also on failure. It sets the frame's `src` to `/frame-javascript-url-evict-second` (view `…|3|2|…|1`) and then to `/frame-javascript-url-evict-third` (view `…|4|3|…|1`). Each page runs in a new pipeline. A 100-millisecond settle lets the eviction reach the constellation, because no probe reads a closed pipeline in history.
- Back from the third page reaches the live second page, in its old pipeline, and the host sees no new request.
- Back again makes a new pipeline, not the result's, the second page's, or the third page's. The view reads `/frame-javascript-url-evict-first|4|3|SecurityError|1`: the rebuilt document is the frame's first page, the history length stays 3 (an evicted entry stays in the list), and the result posted no second message. Back fires no load event at the iframe. The frame site's requests are the first page, the image, the second page, the third page, and the first page again, none with a `Content-Type` header. The load data probe reads the first page's URL, with no result and no `Content-Type` header.
- The parent keeps its document and scope, with no notice, crash, or engine error, and the independent survivor stays usable.

Each check after the rebuild is one named assertion, "The rebuilt evicted entry rendered the javascript: URL result again", which prints the view, the requests, and the load data.

The edit of the existing control `eviction-keeps-javascript-result` (the `trim_history` line without `Self::without_javascript_result`) detects this case too. The control now has a second run for it, in both modes, with isolation `case`. The control mode passed that control: 1 of 1, four runs, each failing at its named assertion, exit 0, 1:05.
The case does not cover an eviction inside a nested frame, a same-site frame, or a frame's history in a `javascript:` URL or `about:blank` parent.
The [evidence](../experiments/phase3/document-frame-evicted-javascript-url-evidence-2026-12-09.json) has the prediction, the observations, the control run, the hashes, and the runs.

### Discarded JavaScript URL entry in a failure path

The discarded entry case covers a frame's result that the engine discards, with no failure. No case covered a top-level result that the engine discards, or an entry that discard closed before a failure of the view. Crash recovery and discard both act on a `javascript:` URL entry, in different ways:

- Recovery in `handle_panic_in_webview` first marks the closing pipelines of the top-level browsing context for reload. Then `javascript_url_documents` lists the top-level `NeedsToReload::Yes` entries whose load data still holds a result, and `drop_javascript_url_entry` removes each one from history.
- Discard in `handle_discard_document` stores the entry's load data after `Self::without_javascript_result`, and closes the entry's pipeline.

So when recovery runs, a discarded result's entry holds no result. Recovery does not list it, and the entry stays in history. Back then rebuilds it from the entry's own URL, as the owner's 2026-12-06 decision for discard requires. A live result's entry in the failed event loop still goes, as in `javascript-url-history-crash-recovery`.

The prediction was written to the new evidence file before the case existed and before the first run (sha256 `1e7c7778…`, with only its `prediction` and `recorded_utc` fields). The engine discards the result when the view loads its next page. After the failure, the crash page's history length is 3, not 2. Back rebuilds the discarded entry in a new pipeline by fetching the source page, without the result and its `Content-Type` header, and does not render the result again. Forward restores the crash page, back reaches the rebuilt page with no new request, and back once more rebuilds the start page. **The prediction held.** The fixture reads the rebuild through a fresh document identity and a new fetch of the source page. It does not read the rebuilt document's pipeline id. The case passed on its first native run in both modes with the unchanged patch, so no baseline constant, no patch change, and no owner decision follows.

`javascript-url-discarded-failure` runs last in `frames` in both modes, after `javascript-url-frame-about-history-failure`. It is a shared case only, with no exit or kill variant: a content-process exit or kill reaches the same `handle_panic_in_webview` through `handle_panic`, and the step adds one case. It uses a view of its own. `S1_ONLY_CASE=javascript-url-discarded-failure` runs it alone.
The view loads `/js-top-discard-start` and then `/js-top-discard-source`. A host evaluation sets `location.href` to a `javascript:` URL. The result has a marker, an image (`/js-top-discard-image`), a script that logs `js-top-discard-result-ran`, and an `unload` listener that logs `js-top-discard-unload`. The fixture checks that the result's markup and the case's constants agree. The delegate lists each request under `/js-top-discard-`, with whether it carried a `Content-Type` header.

- The result replaces the source page's entry in a new pipeline. The history length is 2, the URL is the source page's, the image is requested once, and the script logs once.
- An embedder load of `/js-top-discard-next` makes three entries. The result's `unload` listener makes it not salvageable, so the engine discards it. The listener logs once. A 100-millisecond settle lets the discard reach the constellation, because no probe reads a closed pipeline in history.
- The host unwinds the next page's script thread. The start page's pipeline runs in the same event loop. One crash notification names the reason, and no frame notice follows. The crash document is Servo's error page with the reason, and it reads `3|undefined|false` (history length, marker, result text): the discarded entry stays.
- Back reaches a new document, with no earlier identity, and it fetches the source page again without a `Content-Type` header. The page reads `3|https://bulwark.invalid/js-top-discard-source|https://bulwark.invalid|/js-top-discard-source|false` (history length, URL, origin, marker, result text). No second image request and no second result message follow.
- Forward restores the crash page (`3|undefined|false`). Back reaches the rebuilt source page again with no new request. Back once more rebuilds the start page, which recovery closed, with one new request.
- The requests are the start page, the source page, the image, the next page, the source page, and the start page, none with a `Content-Type` header. The console holds only the result's message and the `unload` message. Every earlier identity is stale, a new URL recovers, and the independent survivor stays usable.

Two named assertions carry the main checks. "Crash recovery did not keep the discarded entry" prints the crash page's state. "Back to the discarded entry after crash recovery did not fetch the source page" prints the marker, the state, the requests, and the console.

The edit of the existing control `discard-keeps-javascript-result` (the `handle_discard_document` line without `Self::without_javascript_result`) detects this case too. Under it, the discarded entry keeps the result, recovery lists it and removes it, and the crash page reads `2|undefined|false`. The control now has a second run for this case, in both modes, with isolation `case`. The control mode passed that control: 1 of 1, four runs, each failing at its named assertion, exit 0, 1:10.
The case does not cover an evicted result in a failure path, exit and kill variants, or back to the discarded entry before a failure. A [discarded entry in a frame's failure path](#discarded-javascript-url-entry-in-a-frames-failure-path) has its own case.
The [evidence](../experiments/phase3/document-discarded-javascript-url-failure-evidence-2026-12-09.json) has the prediction, the observations, the control runs, the hashes, and the runs.

### Discarded JavaScript URL entry in a frame's failure path

The [discarded entry case](#discarded-javascript-url-entry) covers a frame's result that the engine discards, with no failure. The [failure path case](#discarded-javascript-url-entry-in-a-failure-path) covers a discarded top-level result before a failure of the whole view. No case covered an entry that discard closed before a contained failure of a frame. Contained frame recovery reaches history in another way than whole-view recovery:

- `handle_event_loop_failure` lists the failed event loop's pipelines from `self.pipelines`. A closed pipeline stays there until script acknowledges its exit (`handle_pipeline_exited`).
- `contained_failed_frames` gives the frame's current pipeline a crash load. For each pipeline in that list that is neither current nor pending, it marks the pipeline's entry for reload with the pipeline's live load data, and `drop_javascript_url_entry` removes the entry if that load data holds a result.
- It does not read the load data that history stores. Whole-view recovery does (`javascript_url_documents`).

So after discard, the result's pipeline has exited, frame recovery does not see the discarded entry, and the entry keeps exactly what `handle_discard_document` stored. Only that line keeps the result out of the rebuilt entry.
The outcome depends on an order: the result's pipeline must leave `self.pipelines` before the failure. Otherwise frame recovery reads the pipeline's live load data, which still holds the result, and removes the entry. No probe or delegate signal shows that a child pipeline has exited (`handle_pipeline_exited` notifies the embedder only for a top-level pipeline, and every frame probe reads a browsing context's current pipeline). So the case orders the failure with two pings through the frame's event loop, as described below.

The prediction was written to the new evidence file before the case existed and before the first run (sha256 `7c01017c…`, with only its `prediction` and `recorded_utc` fields). One frame notice names the second page, and the parent keeps its document and scope. After the failure the history length stays 2. Back rebuilds the discarded entry in a new pipeline by fetching the frame's first page, without the result and its `Content-Type` header, and does not render the result again. Forward restores the same error page. Under the control `discard-keeps-javascript-result`, the history length still stays 2, and back renders the result again. **The prediction held**, for the case and for the control. The case passed on its first native run in both modes with the unchanged patch, so no baseline constant, no patch change, and no owner decision follows.

`frame-javascript-url-discarded-failure` runs last in `frame-paths` in both modes, after `frame-javascript-url-evicted-entry`. It is a shared case only, with no exit or kill variant: a content-process exit or kill reaches the same `contained_failed_frames` through `handle_panic`, and the step adds one case. It uses a view of its own. `S1_ONLY_CASE=frame-javascript-url-discarded-failure` runs it alone.
It reuses the first page and the result of the discarded entry case under a parent of its own, `/frame-javascript-url-discard-failure-parent`. The frame's first page is `/frame-javascript-url-discard-first` of the frame site. When the parent posts `navigate`, that page navigates itself to the same `javascript:` URL, whose result has an image, a message to the parent, and an `unload` listener. The second page is `/frame-javascript-url-discard-failure-second`. It posts its path to the parent when it runs and again for each `ping`, and the parent counts those reports (`window.secondReports`).

- Before the failure, the parent's view goes from `/frame-javascript-url-discard-first|1|1|SecurityError|undefined|undefined` to `…-first|2|1|…|1|undefined` (the result, with its load data probe reading the result and a `Content-Type` header) and to `/frame-javascript-url-discard-failure-second|3|2|SecurityError|1|1` (the second page, and one `unload` message).
- The host then posts `ping` to the frame twice and waits for each answer (reports 2 and 3). This replaced a 100-millisecond settle after review. The ordering: the frame's script thread sends `DiscardDocument` in the task of the `unload` listener, before it can answer the first ping, and the two messages reach the constellation on one channel. So the constellation closes the result's pipeline and sends `ExitPipeline` to the frame's event loop before it routes the first answer. The second ping reaches the frame's event loop after `ExitPipeline`, the script thread handles `ExitPipeline` (and sends `PipelineExited`) before it runs the ping's task, and the second answer follows `PipelineExited` on the same channel. When the host sees the second answer, the result's pipeline has left `self.pipelines`. This is source reading of the constellation's single script channel and of `handle_msgs` in servo-script.
- The host unwinds the second page's script thread with the frame crash probe, which reports a frame in a separate event loop. In multiprocess mode the second page runs in a process of its own.
- The frame gets a crash page in a new pipeline and a new event loop (and a new process in multiprocess mode), with the reason. The view reads `/frame-javascript-url-discard-failure-second|4|2|SecurityError|1|1`: one more load event, the same history length, and no script in the error page. The error page's load data holds the second page's URL with no result and no header, and the frame's site sees no new request. The parent has one notice that names the second page, no crash, and its scope.
- Back makes a new pipeline (not the result's or the second page's) that fetches the frame's first page again without a `Content-Type` header. The view reads `/frame-javascript-url-discard-first|4|2|SecurityError|1|1`, and the load data probe reads the first page's URL with no result and no header. The rebuilt page runs in an event loop that is neither the failed one nor the crash page's, and in multiprocess mode not in the failed process.
- Forward restores the same crash page pipeline, with the same crash details and no request. The frame site's requests are the first page, the image, the second page, and the first page again, none with a `Content-Type` header. No engine error follows the crash page, the parent still has one notice, and the independent survivor stays usable.

Three named assertions carry the main checks. "Frame recovery removed the discarded entry (history length 1)" names the order above: the discarded pipeline was still in the failed event loop at the failure, or frame recovery read the stored load data. So a lost order cannot pass for a regression of `handle_discard_document`. No run reached it. "Frame recovery did not keep the discarded entry" prints any other view after the failure. "Back to the discarded entry after the frame's failure rendered the javascript: URL result again" prints the view, the requests, and the load data.

The edit of the existing control `discard-keeps-javascript-result` (the `handle_discard_document` line without `Self::without_javascript_result`) detects this case too, at the rebuild. Under it, the view after the failure still reads `…|4|2|…`, because frame recovery does not read the entry. Back then renders the result again: the view reads `/frame-javascript-url-discard-failure-second|4|2|SecurityError|2|1`, the requests end with a second image request, and the load data holds the result and its `Content-Type` header. That differs from the top-level failure case, which the same edit fails at the history length. The control now has a third run, for this case, in both modes, with isolation `case`. The control mode passed that control: 1 of 1, six runs, each failing at its named assertion, exit 0, 1:14 (with the ping barrier; 1:18 before it).
Flake measurement, on the final build: 20 isolated runs in each mode passed (20 of 20 single-process, 2.3 to 2.4 seconds after a cold first run of 5.0; 20 of 20 multiprocess, 2.5 to 2.6 seconds), all exit 0. A scratch build without the barrier and without any settle (not checked in) also passed 20 of 20 in each mode, so the exit came before the failure in every run even with no wait. The barrier makes that order follow from the source instead of from timing.
The case does not cover an evicted result in a frame's failure path, a failure before the discarded pipeline's exit (the barrier rules it out, and no fixture forces it, so the history-length assertion was never reached), exit and kill variants, a discard inside a nested frame, or a same-site frame.
The [evidence](../experiments/phase3/document-frame-discarded-javascript-url-failure-evidence-2026-12-09.json) has the prediction, the observations, the control runs, the hashes, and the runs.

### Frame history in a JavaScript URL parent

Every earlier case with a `javascript:` URL result as the top-level document failed the whole view, so its frame closed with it ([JavaScript URL result with a frame of its own](#javascript-url-result-with-a-frame-of-its-own) and [whose frame navigates](#javascript-url-result-whose-frame-navigates)). The contained frame failures had an ordinary top-level parent. No case failed a cross-site frame's event loop under a parent whose own document is a result. The source reading says that nothing changes for the frame. `contained_failed_frames` reads the failed event loop's pipelines, takes the parent only from `context.parent_pipeline_id` to check that the parent's event loop is not the failed one, marks the frame's inactive entries for reload with their own load data, and calls `drop_javascript_url_entry` only for an entry whose own load data holds a result. The `NeedsToReload::Yes` arm of `activate_history_entry_in_browsing_context` builds the rebuilt entry from the stored load data and the frame's `parent_pipeline_id`. Neither reads the parent's load data or its `js_eval_result`. The prediction was the `History` layout's outcome with the parent's result untouched, and the case is evidence for that absence.

The prediction was written to the new evidence file before the case existed and before the first run (sha256 `ab0c7f7a…`, with only its `prediction` and `recorded_utc` fields). It held on the first native run in both modes, with the unchanged patch (hash `bb0ebd07…`), including two points that it named as uncertain: the load events and history lengths match the `History` layout, and the rebuild request carries no `Content-Type` header.

`frame-javascript-url-parent-history-failure` runs last in `frame-paths` in both modes, after `frame-javascript-url-discarded-failure`. It is a shared case only, with no exit or kill variant: a content-process exit or kill reaches the same `contained_failed_frames` through `handle_panic`, and the step adds one case. It is one more layout of `frame_path_failure`, `FramePath::JavaScriptUrlParent`, beside `History`, and the two share the history checks. `S1_ONLY_CASE=frame-javascript-url-parent-history-failure` runs it alone.
The view loads `/frame-javascript-url-parent-source`, a page with no frame. A host evaluation sets `location.href` to a `javascript:` URL whose result has a heading (`JS parent result`), the message listener of the other layouts, the marker `frame-javascript-url-parent-result`, one console message (`frame-javascript-url-parent-result-ran`), and an `<iframe src>` for `/frame-history-first` of the frame site. The result's script uses single quotes, because the URL's string is double-quoted. The result must replace the source page in a new document and pipeline and read `https://bulwark.invalid/frame-javascript-url-parent-source|JS parent result|1`: it keeps the source page's URL, and the history length is 1.

- Before the failure, the frame reports `/frame-history-first|1|1|SecurityError`. The host sets the iframe's `src` to `/frame-history-second`, and the view reads `/frame-history-second|2|2|SecurityError`. The console holds the one message, and the frame site has seen the first and second pages. In multiprocess mode the frame runs in a process of its own.
- The frame's script thread unwinds. The parent (the result document) keeps its document, scope, generation, and retained reply, and its eight held callbacks complete. One notice names the frame. The crash page replaces the second entry, and the view reads `/frame-history-second|3|2|SecurityError`.
- Back rebuilds the first page in a new pipeline (in multiprocess mode not in the failed process), and the view reads `/frame-history-first|3|2|SecurityError`. Forward restores the same crash page.
- A top-level load of `/after-frame-history-failure` and back restore the parent result with a fresh identity, because its pipeline stayed alive in history, with the crash page (`…|3|3|SecurityError`). The restored parent reads `https://bulwark.invalid/frame-javascript-url-parent-source|JS parent result|3`.
- Afterward the console holds only the result's one message, and a delegate counter shows one request for the source page (asserted before the failure and after the restore), so nothing rendered the result again, and the frame site's requests are the first page, the second page, and the first page again, none with a `Content-Type` header. "Recovery rendered the result again or requested an unexpected page" names a failure of that check.

Native runs: the isolated case passed in 6 of 6 direct runs in single-process mode and 5 of 5 in multiprocess mode (3.3 and 3.5 seconds of wall time each, including engine start), and the runner passed three repeats of each mode with the case in `frame-paths` (123 and 208 cases). By runner elapsed time `frame-paths` took 61.3 to 61.5 seconds in multiprocess mode (was 57.8 to 57.9) and 18.0 to 18.1 in single-process mode (was 16.6 to 16.7), so the case adds about 3.5 and 1.4 seconds. After review, the fixture also counts requests for the source page on the delegate (read only by this layout) and requires 1 before the failure and after top-level back; the build was repeated (binary `afc4fb50…`, fixture `31820a8a…`), and the isolated case passed 6 of 6 in each mode and the runner passed one repeat of each mode (`frame-paths` 61.5 and 18.1 seconds). The three runner repeats and the control mode above ran on the build before that change (binary `c371d9d1…`, fixture `e886f2f4…`), whose assertions differ only by this counter. The part keeps about 18.5 seconds of headroom against 80 in multiprocess mode.

No control is recorded. Two edits were tried as temporary manifest entries naming the new case (a control-mode run of both, 3:13, not kept):

- The history loop of `contained_failed_frames` without the reload mark (`NeedsToReload::Yes(pipeline_id, load_data)` replaced by `NeedsToReload::No(pipeline_id)` in its `replace_reloader` call). The case fails in both modes at the fixture deadline ("E4 process deadline exceeded") at the wait after back, with no named assertion. The edit is detected, but only by a wait that runs to the deadline, as for the `History` layout. The [frame path evidence](../experiments/phase3/document-frame-paths-evidence-2026-11-27.json) records the same edit failing `frame-history-failure` at its deadline, and that case runs first.
- The existing control `frame-history-entry-not-dropped` (`if javascript_url && !frame`). The case passes in both modes, which is right: no entry of the frame holds a result, so the edit changes nothing here.

No edit that only this case detects was found, so its own assertions are the check of the combination (a result parent that recovery leaves alone, and a frame rebuild that does not render it again). The full control mode passed on the final build with the unchanged manifest: 22 of 22 controls, 86 runs, exit 0, 22:22.

The case covers a cross-site frame with an earlier document in history, under a top-level parent that is a `javascript:` URL result and the active document, with a script-thread unwind of the frame. It does not cover an `about:blank` parent, a same-site frame (the whole view fails then), a frame whose own page is a result under a result parent, exit and kill variants, a sandboxed frame in a result parent, or an inactive result parent (a top-level load before the failure). The rebuilt first page's referrer and creator origin are not read. The [evidence](../experiments/phase3/document-frame-javascript-url-parent-history-evidence-2026-12-10.json) has the prediction, the observations, the control attempts, the hashes, and the runs.

### Frame history in an about:blank parent

Step 35 covered a top-level parent that is a `javascript:` URL result. This case covers the other half of the item, a parent at `about:blank`. Of the two forms that step 35 named, a popup that script creates and a frame document, this case takes the popup. A popup that `window.open()` creates with no URL has an initial `about:blank` document. That document runs in the opener's event loop and has the opener's origin. Script fills it, so its load data (`about:blank`) cannot rebuild its markup or its frame. No earlier case failed a frame under such a parent. The earlier popups at `about:blank` failed as whole views ([JavaScript URL document at about:blank](#javascript-url-document-at-aboutblank)), and the earlier frame cases had a parent page that the fixture serves.

The source reading says that nothing changes for the frame. `top_level_failed` fails a view only when its top-level pipeline, or a pending top-level pipeline, ran in the failed event loop. The popup's top-level pipeline runs in the opener's event loop, so the failure stays in the frame. `contained_failed_frames` and the `NeedsToReload::Yes` arm of `activate_history_entry_in_browsing_context` do not read the parent's load data (see [Frame history in a JavaScript URL parent](#frame-history-in-a-javascript-url-parent)). `frame_path` takes its root from the identity that `ActivateDocument` registered for the parent pipeline. The patch's `about:blank` rules in `pre_page_load` apply only to crash loads, and no crash load reaches the parent. So the case is evidence for an absence: recovery leaves the parent alive, and no traversal rebuilds it from `about:blank`.

Two upstream rules, from source reading only, shape the layout. A navigation from an initial `about:blank` always replaces its entry (`navigation.rs`, step 13). The rule applies only to the navigable whose active document is the initial `about:blank`, so the frame inside the popup still pushes its second entry. A same-origin navigation from an initial `about:blank` reuses its window (`window_for_replacement` in `script_thread.rs`). An embedder load always pushes an entry, so a same-site load in the popup would keep a history entry whose window another document then uses. The case does not take that path: its top-level load after the failure goes to a third site.

The prediction was written to the new evidence file before the case existed and before the first run (sha256 `19a34a11…`, with only its `prediction` and `recorded_utc` fields). It held on the first native run in both modes, with the unchanged patch (hash `bb0ebd07…`). It held also at the four points that it named as uncertain: the parent's lifecycle readiness is `load-complete` only, before and after the failure (the synchronous initial load reports no DOM readiness); the frame's second navigation pushes an entry, so the `History` layout's load counts and history lengths hold; in multiprocess mode the opener and the popup share one content process, apart from the failed frame's; and back after the third-site load reactivates the live `about:blank` pipeline.

`frame-blank-parent-history-failure` runs last in `frame-paths` in both modes, after `frame-javascript-url-parent-history-failure`. It is a shared case only, with no exit or kill variant, for the reason of step 35. It is one more layout of `frame_path_failure`, `FramePath::BlankParent`, and it shares the `History` checks. `S1_ONLY_CASE=frame-blank-parent-history-failure` runs it alone.
The view loads `/frame-blank-parent-opener`, a page with no frame. A host evaluation runs `window.open()` in it. The popup's view and delegate are the parent's from then on, and the opener stays open beside it. The popup must read `about:blank|https://bulwark.invalid|undefined|undefined|1` (URL, origin, marker, heading, history length). A scoped host evaluation in the popup then adds the message listener of the other layouts, the marker `frame-blank-parent`, a heading (`Blank parent`), and an `<iframe src>` for `/frame-history-first` of the frame site, with `insertAdjacentHTML` and no `document.open()`. So the document stays the initial `about:blank`. The build must keep the popup's identity, and the popup must read `about:blank|https://bulwark.invalid|frame-blank-parent|Blank parent|1`. Its readiness must be `load-complete` only ("Unexpected about:blank parent readiness" otherwise).

- Before the failure, the frame reports `/frame-history-first|1|1|SecurityError`. The host sets the iframe's `src` to `/frame-history-second`, and the view reads `/frame-history-second|2|2|SecurityError`. A delegate counter shows one request for the opener's page, and the frame site has seen the first and second pages. In multiprocess mode the opener shares the popup's process ("The about:blank parent did not share its opener's process" otherwise), and the frame runs in a process of its own.
- The frame's script thread unwinds. The parent keeps its document, scope, generation, and retained reply, and its eight held callbacks complete. One notice names the frame under the active `about:blank` parent. The opener keeps its document, scope, and generation, with no crash, no close, and no notice ("The opener of the about:blank parent changed" otherwise). The crash page replaces the second entry, and the view reads `/frame-history-second|3|2|SecurityError`.
- Back rebuilds the first page in a new pipeline (in multiprocess mode not in the failed process), and the view reads `/frame-history-first|3|2|SecurityError`. Forward restores the same crash page.
- A top-level load of `https://inner-site.invalid/after-frame-blank-parent-failure` and back reactivate the parent with a fresh identity and the crash page (`…|3|3|SecurityError`). The wait after back reads the activation, not the marker, so a parent rebuilt from `about:blank` fails at a named check. The restored parent must read `about:blank|https://bulwark.invalid|frame-blank-parent|Blank parent|3` ("Back to the about:blank parent did not restore its document" otherwise).
- Afterward the opener's page has still one request, and the frame site's requests are the first page, the second page, and the first page again, none with a `Content-Type` header ("Recovery under the about:blank parent requested an unexpected page" otherwise). The opener is unchanged after the traversals and answers a scoped evaluation at the end.

Native runs, on one build (binary `e808be68…`, fixture `48ae6b7d…`): the isolated case passed in 6 of 6 direct runs in each mode (3.9 to 4.0 seconds of wall time in single-process mode and 4.1 to 4.2 in multiprocess mode, including engine start; the first run of each mode took 6.8 and 4.1). The runner passed three repeats of each mode with the case in `frame-paths` (124 and 209 cases). By runner elapsed time `frame-paths` took 68.3 to 70.4 seconds in multiprocess mode (was 61.3 to 61.5) and 20.1 to 20.2 in single-process mode (was 18.0 to 18.1). The host was slower in this session: the unchanged `frames` part took 59.5 to 61.8 seconds (was 56.6), and the first repeat was the slowest in each part. So the case adds about 4 seconds in multiprocess mode and about 2 in single-process mode, near its isolated time. `frame-paths` now keeps about 10 to 12 seconds of headroom against 80 in multiprocess mode.

No control is recorded. Two edits were tried as temporary manifest entries naming the new case (a control-mode run of both, 3:11, not kept):

- The history loop of `contained_failed_frames` without the reload mark, as in step 35. The case fails in both modes at the fixture deadline ("E4 process deadline exceeded"), with no named assertion, and `frame-history-failure` detects the same edit first.
- A new branch in `top_level_failed` that fails a view whose top-level pipeline is at `about:blank` when one of its child frames ran in the failed event loop. The case fails in both modes at its named assertion ("The frame script-thread unwind revoked the healthy parent"). With that binary every other case of `frame-paths` and `frames` passed in each mode, and `documents-lifecycle`, `documents-failures`, `processes-core`, and `processes-nested` passed in multiprocess mode, so only this case detects it. It is not recorded, because it does not meet the owner's rule for a control: it is a four-line policy branch that no existing line regresses into, not a plausible one-line regression. The owner can choose to record it.

So the case's own assertions are the check that recovery leaves an `about:blank` parent alive and that no traversal rebuilds it. The full control mode passed on the final build with the unchanged manifest: 22 of 22 controls, 86 runs, exit 0, 22:16.

A scratch trial (a copy of the fixture with the top-level load on the primary origin, not kept) gives evidence for the third-site choice. A same-site embedder load from the popup's initial `about:blank` works, and the host gets the new document's identity. Back to the `about:blank` entry then fails in both modes: the host's identity request returns `WebViewNotReady`, a scoped evaluation fails, and the delegate's active document keeps the identity from before the load. The same happens with no frame failure (a load and back after the frame's second page), and a third-site load and back in that trial restore the parent normally. By source reading the same-site load reuses the initial document's window (`window_for_replacement`). The cause is not diagnosed, and this step does not change the patch. Step 37 diagnoses it: see [Back to a popup's initial about:blank after a same-site load](#back-to-a-popups-initial-aboutblank-after-a-same-site-load).

The case covers a cross-site frame with an earlier document in history, under a top-level parent that is a popup's initial `about:blank` built by host script, with a script-thread unwind of the frame. It does not cover a frame document at `about:blank` (a parent inside a frame; [step 46](#frame-history-in-an-aboutblank-frame) does), an `about:blank` that `document.open()` or `document.write()` fills (the URL and the initial flag change then), a view that loads `about:blank` itself, a same-site top-level load from the popup (the window reuse above), a same-site frame (the whole view fails then), exit and kill variants, or an inactive `about:blank` parent. The rebuilt first page's referrer and creator origin are not read. The [evidence](../experiments/phase3/document-frame-blank-parent-history-evidence-2026-12-11.json) has the prediction, the observations, the control attempts, the hashes, and the runs.

### Frame history in an about:blank frame

Steps 35 and 36 covered a top-level parent that is a `javascript:` URL result and a popup's initial `about:blank`. In both, the parent of the failed frame is a top-level document. This step covers a parent that is itself a frame, whose document is at `about:blank`: an ordinary top-level page holds an iframe, host script builds that frame's document, and a cross-site frame with an earlier document in its history is inside it. The load data of the middle frame (`about:blank`) cannot rebuild its content.

The source reading found no new engine path. `contained_failed_frames` reads only the failed event loop's pipelines. The inner frame's parent pipeline is the `about:blank` document, which runs in a healthy event loop, so only the inner frame is contained. The `NeedsToReload::Yes` arm of `activate_history_entry_in_browsing_context` rebuilds the inner frame with the `parent_pipeline_id` of its browsing context. No history diff names the middle frame, so no traversal changes its pipeline.

The prediction was written before any edit, build, or run (sha256 `4590d131…` with only `prediction` and `recorded_utc`). It held on the first native run in both modes, with the unchanged patch (hash `4b124243…`). The fixture changed afterwards only to name one wait (see the control below) and in one detail string.

Two shared cases run last in `frame-paths-results` in both modes. Both are one function, `frame_in_blank_frame_history_failure`, with a script-thread unwind of the inner frame only. The host evaluates in top-level documents only, so it reaches the middle frame with `frames[0].eval`.

- `frame-blank-frame-parent-history-failure`: the iframe has no `src`, so the middle document is the frame's initial `about:blank`.
- `frame-sandboxed-blank-frame-parent-history-failure`: the iframe has `sandbox='allow-scripts allow-same-origin'`, and the host sets its `src` to `about:blank` before it builds. The navigation gives the frame a new pipeline, leaves the history length at 1, and fires a second load event. `window.open()` in the built document returns `null` and asks the embedder for nothing, so the sandbox flags apply to it.

Each case checks the following:

- The host adds the message listener, a marker, a heading, and the cross-site iframe to the middle document. The inner frame loads `/frame-history-first`, then `/frame-history-second`, in an event loop apart from the middle frame's. In multiprocess mode, the middle frame runs in the parent's process.
- The inner frame's script thread unwinds. The top-level document keeps its identity, scope, generation, readiness, and retained replies, and its eight held callbacks complete. One notice names two steps, the middle frame and the inner frame. The middle frame keeps its pipeline, content, and load count. The inner frame shows the crash page under the same middle frame.
- Back builds only the inner frame's first page, under the middle frame, with one new request. Forward restores the same crash page.
- A same-site top-level load and back reactivate the parent with a new identity. The middle frame has the same pipeline, content, and load count, the inner frame has the same crash page, and no request follows.
- Reload of the view then gives a middle frame with another pipeline and no marker. So the checks above can tell a built frame from a new one. In a scratch copy (not kept), the case's check of the middle frame, run after that reload, failed both cases in single-process mode.

A sandbox without `allow-same-origin` does not extend this layout. A scratch probe (not kept) set `sandbox='allow-scripts'` in both modes. The iframe's initial `about:blank` and the `about:blank` that the host then navigated it to each ran in a new event loop. From the top-level document, `frames[0].eval`, `frames[0].document`, and `frames[0].location.href` threw `SecurityError`, and `contentDocument` was `null`. A `javascript:` URL set as the iframe's `src` left the frame's pipeline and load count unchanged. The host evaluation API addresses top-level documents only, and `about:blank` runs no script of its own, so the fixture has no way to put a marker or an inner frame into that document. By source reading the origin is opaque (`determine_the_origin`, step 1) and the new event loop comes from `get_event_loop_for_new_pipeline`.

One control records a regression that only these cases detect. `rebuilt-frame-entry-under-top-document` makes the `NeedsToReload::Yes` arm name the view's top-level pipeline as a rebuilt frame's parent. For a frame of the top-level document the two are the same, so `frame-blank-parent-history-failure` and `frame-javascript-url-parent-history-failure` pass with it. With that binary every existing case of every part passed, 128 in single-process mode and 215 in multiprocess mode. The new cases fail at `The about:blank frame did not load the rebuilt first page`: the view still reads the second page. That wait has a bound of 10 seconds, so the failure names it.

The cases cover an `about:blank` frame directly under the top-level document, with a script-thread unwind. They do not cover exit and kill variants, a deeper middle frame, a middle frame that is cross-site from the top-level document, an inactive parent document, a sandboxed middle frame with an opaque origin, or an `about:blank` that `document.open()` or `document.write()` fills. The rebuilt first page's referrer, creator origin, and inherited sandbox flags are not read. The [evidence](../experiments/phase3/document-frame-blank-frame-parent-history-evidence-2026-12-27.json) has the prediction, the observations, the hashes, and the runs.

### JavaScript URL document at about:blank

The earlier checkpoints recorded that a `javascript:` URL document whose source was at `about:blank` has the URL `about:blank`, and that its crash load takes the synchronous blank path. No fixture covered it. The fixture was written to observe it first.
The source reading found the following path:

- A `javascript:` URL result keeps the document's URL. A result at `about:blank` has load data with the URL `about:blank` and a `js_eval_result`.
- The top-level crash load passes the failed document's load data through `without_javascript_result`, so the result and its `Content-Type` header are gone, and the URL stays `about:blank`.
- In the script thread, a load whose URL is `about:blank` takes `start_synchronous_page_load`. The `frame_crash` exception skips that path for a frame's crash load only, so a top-level crash load at `about:blank` is a blank document and never the error page.

`javascript-url-blank-failure` runs in `frames`, in views of its own, after `javascript-url-evicted-entry`. It has exit and kill variants in `processes`, `javascript-url-blank-process-exit` and `-process-kill`.
An opener view loads a fixture page. Its script opens a popup with `window.open()` and no URL, so the popup's initial document is a script-created `about:blank`. A host evaluation in the popup navigates it to a `javascript:` URL.
The result has a marker, an image of the fixture's site, and a script that logs one console message. It replaces the initial document's scope. The popup's history length is 1.
The result renders once: the host has one request for the image, and the page logged one message. The case counts requests with the prefix `/js-blank-` in the popup's delegate.

The popup's document shares the opener's event loop, so the popup's failure also fails the opener. The case queues eight callbacks in each view, and each view receives one crash notification and no frame notice.
The opener's crash document is Servo's error page with the failure reason.
The popup's crash document is blank. Its URL is `about:blank`, and the page has no result text, no marker, and no failure text.
With the patch of that checkpoint, its origin was the one that the popup inherited from its opener, `https://bulwark.invalid`, not `null`, and an inserted script ran.
This was a new result, and it differed from the `about-blank-failure` observation above, where the blank crash document has the origin `null`. A recovery document was script-capable and same-origin with the opener's site. Since the 2026-12-06 change below, the crash document has the origin `null`, and an inserted script still runs.
The source path explains the difference. The constellation builds the crash load data from the failed document's load data (`..old_load_data`), so it keeps the result's `creator_pipeline_id` and its `LoadOrigin::Script` snapshot. The script thread's `pre_page_load` takes the synchronous branch for `about:blank` and passes `preserved_origin().or(origin_from_snapshot())` as the source origin. `preserved_origin` aliases the creator document's origin, and `origin_from_snapshot` reads the script-load snapshot. `determine_the_origin` returns a source origin for a URL of `about:blank` (step 4). The debug trial showed a crash load with `crash` set, a creator pipeline, and a script-load snapshot. A view's own initial `about:blank` has no creator and no snapshot, so its origin is the URL's opaque origin. The two sources were not told apart: both come from the crash load data.
The old scopes of the result and of the initial document are stale.

Reload of the crash page loads `about:blank` again. The new document has the same blank state. An embedder load then adds a second page, so the history length is 2. Back reaches a blank document with the same state, and forward reaches the second page.
Neither the crash document nor any later document renders the result: the host sees no second image request, and the page logs no second message.
The opener loads a new page and recovers, and an independent view stays usable.

Observed with the unchanged patch (hash `8e266d89…`): the case passed on the first run of its checked-in form, in single-process mode and in both multiprocess parts (`frames` and `processes`), with script-thread unwind, exit, and kill. An earlier build failed at the case's own assertion because the next page's path matched the request-counting prefix. That was a fixture error.
At that checkpoint the case asserted the popup's crash origin as a recorded baseline. The constant `BLANK_CRASH_KEEPS_OPENER_ORIGIN` was `true`, the PASS detail said that the crash document's origin was a recorded baseline of the unchanged patch and not a requirement, and the constant `false` expects the origin `null`. The reload and back documents keep the opener's origin in both cases, because they are ordinary `about:blank` loads.
The owner decided on 2026-12-06 that a popup's blank crash document must have an opaque origin, and that it may run scripts (see the [Phase 3 plan](phase-3-plan.md#recorded-decisions-2026-12-06)). The patch now has the `pre_page_load` change, and the case requires the origin `null` (see [Opaque origin of the popup's crash document](#opaque-origin-of-the-popups-crash-document)).

The proposed patch change at that checkpoint was one edit in `servo-script/event_loop/script_thread.rs`, in `pre_page_load`. In the synchronous branch for `about:blank` and `javascript:` URL loads, `source_origin` is `None` when `incomplete.load_data.crash` is set, and `preserved_origin().or(origin_from_snapshot())` otherwise. It was not checked in then.
It ran in a scratch preparation of the unchanged patch (edited file hash `8dee56b0…`, was `983b4a61…`) with the constant `false`. The case passed in three single-process runs and three multiprocess runs of `frames`. A single-process `documents` run and a multiprocess `processes` run passed, so `about-blank-failure` and the other blank cases are unaffected. The crash document then has the origin `null`.
The change does not remove the script capability: an inserted script still runs in the crash document, because the synchronous path applies no sandboxing flags. A change for that was not tried.
The checked-in baseline, with the constant `true`, against the edited engine failed in all six runs of `frames` (three in each mode) at the popup's crash document, which showed the origin `null`.
A first, broader trial made every crash load take the fetch path (`frame_crash` without its `parent_info` clause). A single-process `frames` run failed in its third case with "Must have a parser for errors" and "crash page crashed", so that change is not proposed.
Whether the popup's crash document can reach its opener through `window.opener` after the opener recovers to a page of the same site was unchecked at that checkpoint. Step 18 observed it (see the next section).

The control keeps the result in the top-level crash load: in a scratch preparation of the unchanged patch, `..Self::without_javascript_result(old_load_data.clone())` in `handle_panic_in_webview` becomes `..old_load_data.clone()`.
The script thread then renders the result at `about:blank` again. The case failed in all six runs of `frames` (three in each mode) at the popup's crash document, which showed the marker `js-blank-result` and the result text, and in all three runs of `processes` at the exit variant, after 47 passing cases.
The kill variant is not reached in the full `processes` part under the control. The same edit is the control of the earlier top-level `javascript:` URL crash cases, which detect it first in `documents`, so this case is not the only one that detects it.
The [evidence](../experiments/phase3/document-blank-javascript-url-evidence-2026-12-03.json) has the hashes and the runs.

### Opaque origin of the popup's crash document

The owner decided on 2026-12-06 that a popup's crash document at `about:blank` must have an opaque origin, like the crash document of `about-blank-failure`, and that it may run scripts (see the [Phase 3 plan](phase-3-plan.md#recorded-decisions-2026-12-06)).
The patch now has the edit of the step-7 trial, with a comment. In `pre_page_load` of `servo-script/event_loop/script_thread.rs`, the synchronous branch for `about:blank` and `javascript:` URL loads passes `None` as the source origin when `incomplete.load_data.crash` is set, and `preserved_origin().or(origin_from_snapshot())` otherwise. The branch is not taken for a frame's crash load (`frame_crash`), and no crash load keeps a result, so only a top-level crash load at `about:blank` reaches the edit. No sandboxing change was added, so the crash document still runs scripts.
The constant `BLANK_CRASH_KEEPS_OPENER_ORIGIN` is `false`. `javascript-url-blank-failure` and its exit and kill variants require that the popup's crash document reads `about:blank|null|undefined|false|false|true`: the URL `about:blank`, the origin `null`, no marker, result text, or failure text, and a running inserted script. A different value fails the named assertion "The popup's crash document". The PASS detail names the decision. The case names, markers, and failure text are unchanged.

The prediction was written before the first run. The blank cases pass with the origin `null` and a running script, reload and back keep the opener's origin, `about-blank-failure` and `javascript-url-frame-blank-failure` do not change, and the control fails the popup case at its origin assertion. **The prediction held**, except for one part of the `window.opener` observation below.
Reload and back after the crash were recorded, not changed. Reload gives `about:blank|https://bulwark.invalid|undefined|false|false|true`, and back from a later page gives the same state. They keep the opener's origin, as step 7 recorded, so they are ordinary `about:blank` loads that do not reach the edit with the crash flag set. Their load data was not read. The case still asserts both.

The control is the patch without the edit, in a scratch preparation (`target/scratch-ctl18`, not checked in), with the checked-in fixture. Its copied `script_thread.rs` equals the previous checkpoint's.
It failed `javascript-url-blank-failure` in all six direct runs of `frames` (three in each mode), after 14 passing cases, at "The popup's crash document", which read `about:blank|https://bulwark.invalid|undefined|false|false|true`. It failed `processes` in all three multiprocess runs at the exit variant, after 47 passing cases, at the same assertion. The kill variant is not reached in the full part. `documents` and `frame-paths` passed under it once in each mode, so `about-blank-failure` does not detect the edit.

Every part ran in both modes with the changed patch, three repeats each, and every case passed. Against the previous checkpoint's runner results on the same host, with timing values normalized, only the PASS details of the three blank cases changed (the origin and the decision clause). No other case's observation changed.

The `window.opener` observation is not an assertion. A scratch copy of the fixture (`target/scratch-obs18`, not checked in) let the opener load a page of its own site, `/opener-observe-page`, before the crash document's check. It then read, in the popup's crash document and later in the reloaded and back documents, `window.opener`, and the opener's `location.href`, a window property, and `origin`, each in its own `try`. It ran once in each mode for `frames` and once for multiprocess `processes`, with the edit and without it (the fixture copy without the edit had the constant `true`).

- `window.opener` was not `null` in any of these documents.
- Every read through it threw `SecurityError`, with and without the edit, for every failure kind. The reloaded and back documents, which have the opener's origin, got `SecurityError` too.
- So the crash document cannot read its opener's recovered page in this layout, whatever its own origin. The prediction expected that the crash document without the edit could read it, and it could not.

The cause of the `SecurityError` for a document of the opener's origin was not read. A likely cause is that the opener's new page runs in another event loop than the popup's documents, and Servo's window proxy for a window in another event loop denies such reads, but that is not established. Whether the crash document can post a message to the opener or navigate it was not checked.
The [evidence](../experiments/phase3/document-popup-crash-origin-evidence-2026-12-06.json) has the prediction, the control, the observation, the hashes, and the runs.

### JavaScript URL result with a frame of its own

The earlier checkpoints covered a `javascript:` URL result that is a top-level document or a frame's document. A top-level result whose own markup holds a frame had no fixture. The fixture was written to observe it first.
The source reading found these paths in the patch:

- `descendant_browsing_contexts` and the `inside` selection of diffs apply only to a frame's history in `contained_failed_frames`. A top-level result passes `None`, so every diff between its entries goes with the entry.
- `handle_panic_in_webview` marks the pipelines of the top-level browsing context for reload and drops every inactive `javascript:` URL entry of that context through `drop_javascript_url_entry`. It does not read frame pipelines. A frame of the failed document closes with the document, as for any whole-view crash. The owner accepted that on 2026-11-28.
- The crash load passes the failed document's load data through `without_javascript_result`. The frame's markup is part of the result, so the crash load carries neither.

`javascript-url-nested-frame-failure` and `javascript-url-nested-frame-history-failure` run in `frames`, in views of their own, after `javascript-url-blank-failure`. Their exit and kill variants in `processes` are `javascript-url-nested-frame-process-exit`, `-process-kill`, `javascript-url-nested-frame-history-process-exit`, and `-process-kill`.
A host evaluation navigates a source page to a `javascript:` URL. The result has a heading, a marker, a console message, and `<iframe src>` for a same-site path that the fixture serves. The frame's page logs a console message of its own.
The result replaces the source page's entry. The frame's page loads, and the parent reads its marker and URL. Loading the frame adds no history entry: the history length is 1 for the first variant and 2 for the second, which has a start page before the source page.
The result renders once. The host has one request for the source page and one for the frame's page, and the page logged one message from each script. The case counts requests with the prefix `/js-nested-`. Only the source page and the frame's page start with it. In multiprocess mode the frame and its parent run in one process.
In the first variant the result is the current document at the failure. In the second, a later page makes it an inactive entry first, as `javascript-url-history-crash-recovery` does, and the history length is 3.

The view's own document runs in the failed event loop, so the view fails as a whole. The case queues eight callbacks. The view receives one crash notification and no frame notice, and the frame closes with its parent.
Observed with the unchanged patch (hash `8e266d89…`): both variants passed on the first run of their checked-in form, in both modes, with script-thread unwind, exit, and kill.

- The crash document is Servo's error page with the failure reason. Its URL is the failed document's URL, its origin is `null`, and it has no result text, no marker, no frame, and no running inserted script. The probe lists no child frame. This matches the crash document of `javascript-url-crash-recovery`.
- The crash fetch skips interception, so the host saw no new request.
- First variant: reload fetches the source page. The document has the real origin, its own marker, no result text, no frame, a running inserted script, and a history length of 1. The host saw a second request for the source page without a `Content-Type` header, and none for the frame's page. `javascript-url-crash-recovery` records the same for its reload: the source page, the real origin, its own marker, no result, a running inserted script, a second request for the source page, and no `Content-Type` header. The nested case adds that the source page has no frame. A later page, back, and forward then never render the result or its frame.
- Second variant: recovery dropped the result's entry. The history length is 2, back reaches the start page, forward restores the crash page, and a second back reaches the start page again. This is the `javascript-url-history-crash-recovery` outcome, and the frame added nothing that recovery had to drop.
- In every later document the host sees no second request for the frame's page and the page logs no second message. An independent view stays usable.

No observation differed from the step's expectation, so the checked-in cases assert no baseline constant and the patch is unchanged.
The frame's own history was not exercised. The frame never navigated after it loaded, so no diff of the frame's browsing context lay inside the result's entries. A result whose frame navigates has a fixture now: see [JavaScript URL result whose frame navigates](#javascript-url-result-whose-frame-navigates).

Controls: the plausible one-line edits are the two that the earlier cases already use, and they are not specific to these cases. The first is `..Self::without_javascript_result(old_load_data.clone())` becoming `..old_load_data.clone()` in the crash load, as for the blank result control.
No edit that only the nested cases detect was found. The frame has no history entry and closes with its parent, so a change to how recovery treats nested contexts has nothing to act on, and the entry drop is already detected by `javascript-url-history-crash-recovery`.
Two edits were run, each in its own scratch preparation of the unchanged patch (the edited file's hash was `fd4f627c…`). Each ran the cases first and alone, three runs of each variant in single-process script-thread unwind, multiprocess script-thread unwind, exit, and kill, through an isolation hook in the scratch fixture copy that is not checked in. The full parts were not run under them. An unmodified preparation with the same hook passed all eight combinations once.
The first edit keeps the result in the top-level crash load (hash after `e0e7bf5a…`). `javascript-url-nested-frame-failure` failed in all 12 runs at the crash document check: the page was the result, not the error page. `javascript-url-nested-frame-history-failure` passed in all 12 runs, because its crash document is the later page.
The second edit skips the top-level entry drop in `handle_panic_in_webview` (`if Some(pipeline_id) != active {` becomes `if false && Some(pipeline_id) != active {`, hash after `edae20d5…`). `javascript-url-nested-frame-history-failure` failed in all 12 runs at its own assertion, back after recovery reached the result's marker `js-nested-result` instead of the start page. The first variant passed in all 12 runs.
Each variant detects one edit. Both edits are also the controls of earlier cases (the top-level crash cases and `javascript-url-history-crash-recovery`), which detect them first, so neither control is specific to the frame.
The [evidence](../experiments/phase3/document-nested-frame-javascript-url-evidence-2026-12-03.json) has the hashes and the runs.

### JavaScript URL result whose frame navigates

The nested frame cases never moved the frame after it loaded, so no diff of the frame's browsing context lay between the result's entries. The fixture was extended to observe that first.
The source reading found two paths that remove such a diff in the patch:

- `remove_document_entries` with `inside` `None` removes every diff between the diff that enters the result's document and the diff that leaves it. A top-level result passes `None`, so a `BrowsingContext` diff of the frame goes too. `javascript_url_documents` lists only diffs of the top-level context, and `handle_panic_in_webview` marks only the top-level context's pipelines for reload.
- The failure closes every pipeline of the top-level context, and `close_pipeline` closes the frame's browsing context with them. `ConstellationWebView::close_browsing_context` then calls `remove_entries_for_browsing_context`, which removes every diff of that context. This path does not depend on the first one.

The step expected that a frame diff which survives would name a closed frame pipeline. The observation found no such diff in either variant.

`javascript-url-nested-frame-navigated-failure` and `javascript-url-nested-frame-navigated-history-failure` run in `frames`, in views of their own, after the two nested frame cases. Their exit and kill variants in `processes` are `javascript-url-nested-frame-navigated-process-exit`, `-process-kill`, `javascript-url-nested-frame-navigated-history-process-exit`, and `-process-kill`. They share one function with the nested frame cases, through a parameter that makes the host navigate the frame. The strings of the first two cases are unchanged.
After the result and its frame load, the host evaluates `document.querySelector('iframe').src = …` in the result's document. The frame's second page is a same-site path that logs one message. The host waits for the frame's marker and the message.
The navigation adds one history entry. The parent's `history.length` is 2 for the first variant and 3 for the second, one more than without the navigation, and 4 after the later page of the second variant. The result's own URL and its one frame stay as they were, and the frame's location is the second page.
The host has three requests, for the source page, the frame's page, and the frame's second page, each once and none with a `Content-Type` header, and three console messages. The request prefix `/js-nested-` now matches all three. The other pages of the case do not match it.

The view fails as a whole, as in the nested frame cases: one crash notification, no frame notice, eight callbacks released, and the frame closes with its parent.
Observed with the unchanged patch (hash `8e266d89…`): both variants passed on the first run of their checked-in form, in both modes, with script-thread unwind, exit, and kill. No observation differed from the step's expectation, so no baseline constant exists.

- The crash document is Servo's error page with the reason, the origin `null`, and no result, marker, frame, or running inserted script. This matches the nested frame cases. Its history length is 1 for the first variant and 2 for the second. The frame's entry went with the whole view, as the 2026-11-28 decision accepts and as `frame-view-crash-history` records for a cross-site frame.
- First variant: reload fetches the source page, with the real origin, no frame, a running inserted script, a history length of 1, and a second request for the source page without a `Content-Type` header. A later page (history length 2), back, and forward never render the result or either frame page again.
- Second variant: recovery dropped the result's entry and the frame's entry (history length 2). Back reaches the start page, forward restores the crash page, and a second back reaches the start page again.
- Neither frame page is requested again and neither logs a second message. No traversal activates a closed frame pipeline: the view reports one crash and no frame notice, and the servo delegate reports no engine error from the settled crash document to the end of the case.

Control: one plausible one-line edit exists. In `ConstellationWebView::close_browsing_context`, the call to `remove_entries_for_browsing_context` becomes `let _ = browsing_context_id;`, so closing a frame's browsing context leaves its diffs. It ran in its own scratch preparation of the unchanged patch (the edited file's hash was `0d6de5de…`, after `09377112…`). An isolation hook in the scratch fixture copy, not checked in, ran one navigated case first and alone.
The first variant failed in all 12 isolated runs (three each of single-process, multiprocess script-thread unwind, exit, and kill). The crash document's history length was 2, not 1. The second variant passed in all 12, because the first path removes the frame's diff by itself. An unmodified preparation with the same hook passed all eight combinations once.
The full parts under the edit: `frames` failed in all six runs at the first variant, after 17 passing cases, and `processes` failed in the one run at its exit variant, after 50. `frame-paths` failed in both runs at the deadline, after 8 passing cases, at `frame-traversal-failure`, and `documents` passed in both runs. So the edit is detected first by the new case in `frames` and `processes`, but not only by it: `frame-paths` detects it earlier, as the earlier whole-view history control does for `frame-view-crash-history`. The second variant detects no edit that earlier cases miss.
The other edit that the step suggests, restricting the `inside` selection so that a top-level drop leaves frame diffs, was not run. The second path removes the same diffs, so it is expected to pass.
The [evidence](../experiments/phase3/document-nested-frame-navigated-javascript-url-evidence-2026-12-03.json) has the hashes and the runs.

### JavaScript URL result in a frame, with a frame of its own

No fixture reached the `inside` selection of diffs, which `contained_failed_frames` builds from `descendant_browsing_contexts` only for a frame's `javascript:` URL entry. The step added a case for it, observation first.
The source reading: `remove_document_entries` removes the diff that enters the result, the diffs between its entries that `inside` selects (the document's own diffs, and those of browsing contexts under its pipeline), and the diff that leaves it. A second path also removes a closed frame's diffs: `close_browsing_context` calls `remove_entries_for_browsing_context`. The reading does not show which path acts for a result's own frame, so the case observed it.

`frame-javascript-url-nested-failure` runs last in `frame-paths` in both modes, after `frame-sibling-third-loop-failure`. It is a shared case only, with no exit or kill variant, because `processes` is at about 58 of its 80 seconds. It is one more layout of `frame_path_failure`, `FramePath::JavaScriptUrlNested`, beside `JavaScriptUrlEntry`.
The cross-site child's first document pushes its second when the parent posts `next`. The second navigates itself to a `javascript:` URL when the parent posts `navigate-nested`. The result has a marker, an image of the child's site, one message to the parent, and an `<iframe src>` for a new path of the child's own site (`/frame-javascript-url-grand-first`, with no `/js-` prefix that another case counts). The result frame shares the child's event loop.
After it loads, the host cannot evaluate in the child, so the parent posts `grand`, and the result's script sets the frame's `src` to a second page (`/frame-javascript-url-grand-second`). The frame's navigation adds a diff of its own between the result's entries. The host then navigates the child on, so the result is an inactive entry. The failure is the child's script-thread unwind, with the probe that `frame-javascript-url-entry-failure` uses.
The result's image and the frame's first page load together, so this layout compares the frame site's requests in any order. The fixture's `outer_frames` helper drops the result's frame from the child frames list for the checks that expect one frame.

The parent's history length by step: 1 after the first document, 2 after the second, 2 after the result (it replaced the second entry), 3 after the result frame's second page, and 4 after the last document.
Observed with the unchanged patch (hash `8e266d89…`): the case passed on the first run of its checked-in form, in both modes. No observation differed from the step's expectation, so the case asserts no baseline constant and the patch is unchanged.

- The notice names the child with a one-step complete path. The parent keeps its document, scope, and retained reply, with no crash notification, and the parent-loop popup keeps its scope.
- The result's frame closes with the failure. The child frames probe lists one frame afterwards, the error page, in a new event loop, and its load data names the last document's URL with no result and no `Content-Type` header.
- The parent's history length is 2 afterwards (was 4): the result's entry and the frame's entry are both gone.
- Back rebuilds the child's first document (one more request for it, none for the result's image or either frame page, no second message). Forward restores the error page. The child frames probe lists one frame after both, the servo delegate reports no engine error, and there is still one notice, so no traversal named a closed pipeline. A new URL then recovers.

Controls, in a scratch preparation of the unchanged patch, as direct runs of private binaries:

- One plausible one-line edit exists: `self.descendant_browsing_contexts(pipeline_id)` becomes `Vec::new()`, so `inside` selects no diff of the result's frame. The case was not detected. `frame-paths` passed in all six runs, and `frames`, `processes`, and `documents` passed once each. The second path removes the frame's diff when its browsing context closes, so the nested selection is redundant for this layout, and no case detects the edit.
- The `close_browsing_context` edit (the control of the navigated nested frame cases) alone failed `frame-paths` in all six runs at `frame-traversal-failure`, before the new case, with `E4 process deadline exceeded`. The edit is not specific to the case.
- Both edits together, with an isolation hook in the scratch fixture copy (not checked in) that runs the new case first and alone, failed it in all six runs with `E4 process deadline exceeded`, so no assertion is named. The same hook with neither edit passed all four runs it was given. So the case detects the loss of both paths, and only both.

The [evidence](../experiments/phase3/document-frame-nested-javascript-url-evidence-2026-12-05.json) has the hashes and the runs.

### JavaScript URL result at a frame's initial about:blank

A popup's `about:blank` result has a fixture, and a frame's did not. The fixture was written to observe it first.
The source reading: a frame with no `src` has an initial `about:blank` that runs in its parent's event loop. `contained_failed_frames` skips a frame inside a failed document, so no frame notice is built, and `handle_panic_in_webview` takes the whole view. The parent's own load data holds no result, because the result is the frame's document. So `without_javascript_result` in the crash load has nothing to drop, and the crash load takes the fetch path for the parent's URL. The synchronous `about:blank` branch of the script thread, which aliased the creator's origin in the popup case, applies only to a load whose URL is `about:blank`. It does not apply to this crash load. The frame's result closes with its browsing context.

`javascript-url-frame-blank-failure` runs last in `frames`, in a view of its own, after `javascript-url-nested-frame-navigated-history-failure`. It is a shared case only, with no exit or kill variant, because `processes` is at about 59 of its 80 seconds.
The view's source page (`/js-frame-blank-source`) holds an `<iframe>` with no `src`. A host evaluation in the parent sets `frames[0].location.href` to a `javascript:` URL, which the frame permits because it is same-origin with its parent. The result has a heading, an image of the parent's site, a marker, and one console message.
The case counts requests with the prefix `/js-frame-blank-`, which only the source page and the result's image match, in a list of its own in the delegate.
The frame reads `about:blank`, no marker, and no result text before the evaluation, and `about:blank`, the marker, and the result text after it. The result keeps the URL `about:blank`. The parent's history length stays 1, its document identity and scope do not change, and the same browsing context stays live, not pending, in the same event loop. In multiprocess mode the frame and its parent run in one process.
The result renders once: the host has the source page and one image request, in that order, and one console message.

The failure is the parent's script-thread unwind, with eight queued callbacks.
Observed with the unchanged patch (hash `8e266d89…`): the case passed on the first run of its checked-in form, in both modes. No observation differed from the step's expectation, so the case asserts no baseline constant and the patch is unchanged.

- The view fails as a whole: one crash notification, no frame notice, eight callbacks released, and the retained reply rejected by the host. The parent's old scope is stale.
- The crash document is Servo's error page with the reason. Its URL is the source page's, its origin is `null`, and it has no marker, no result text, no frame, and no running inserted script. Its history length is 1, and the child frames probe lists no frame. The crash fetch skips interception, so the host saw no new request. The origin is not the opener-like origin of the popup's blank crash document, because this crash load is the parent's source URL, not `about:blank`.
- Reload fetches the source page once more. The document has the real origin, its own marker, a frame at `about:blank` with no marker and no result text, and a history length of 1. A later page makes the length 2. Back reaches the reloaded source page with the same blank frame and no result, and forward reaches the later page.
- The host has no second image request and the page logs no second message at any step. The servo delegate reports no engine error from the settled crash document to the end of the case, so no traversal named a closed pipeline. A new URL then recovers, and an independent view stays usable.

Control: none was run. The edit that earlier cases use, `..Self::without_javascript_result(old_load_data.clone())` becoming `..old_load_data.clone()` in the crash load, cannot be detected here, because the failed document holds no result. Earlier cases in `documents` and `frames` detect that edit first and stop their parts before this case. Only an isolation hook would reach this case, and it is expected to pass. That was not run. No other plausible one-line edit was found.
A result at a frame's initial `about:blank` that fails inside a contained frame has no layout: the initial `about:blank` always shares its parent's event loop.
The [evidence](../experiments/phase3/document-frame-blank-javascript-url-evidence-2026-12-05.json) has the hashes and the runs.

### JavaScript URL result in a same-site frame's history

A result in a cross-site frame's history has cases, and a same-site frame's did not. The fixture was written to observe it first.
The source reading: `handle_panic_in_webview` drops only top-level inactive `javascript:` URL entries, because `javascript_url_documents` lists top-level diffs. `contained_failed_frames` skips a frame inside a failed document, so a same-site frame yields no frame notice. The frame's pipelines close with the parent's, and `ConstellationWebView::close_browsing_context` calls `remove_entries_for_browsing_context`, which should remove the frame's diffs. The question was whether a frame's inactive result entry, whose load data keeps the result, survives in the parent's history and renders on back or forward.

`javascript-url-frame-history-failure` runs last in `frames`, in a view of its own, after `javascript-url-frame-blank-failure`. It is a shared case only, with no exit or kill variant, because `processes` is at about 59 of its 80 seconds.
The view's parent page (`/js-frame-history-parent`) holds an `<iframe src>` for `/js-frame-history-first`. Host evaluations in the parent set `frames[0].location.href` to the second page, to a `javascript:` URL, and to the last page. The result has a heading, an image, a marker, and one console message. The frame is same-site, so it runs in its parent's event loop, and the parent may navigate it.
The case counts requests with the prefix `/js-frame-history-`, which matches the parent, the frame's three pages, and the result's image, in a list of its own in the delegate.
The parent's view of the frame is the history length, the frame count, the frame's URL, its marker, and whether it shows the result's text. It reads the document element with optional chaining, because a frame in the middle of a navigation has none.
Each navigation waits until the frame's `readyState` is `complete`. A navigation before that replaces the frame's current entry: in a first version, the last page replaced the result while its document was still `interactive`, and the history length stayed 2.
The frame reads 1 (first page), 2 (second page), 2 (the result, which keeps the second page's URL and replaces its entry), and 3 (last page). The parent's identity and scope do not change, and the frame stays live and in the same event loop. The result renders once: the host has the requests parent, first, second, image, last, in that order, and one console message.

The failure is the parent's script-thread unwind, with eight queued callbacks.
Observed with the unchanged patch (hash `8e266d89…`): the case passed in both modes. No observation differed from the step's prediction, so the case asserts no baseline constant, the patch is unchanged, and no owner decision is added.

- The view fails as a whole: one crash notification, no frame notice, eight callbacks released, and the retained reply rejected by the host. The parent's old scope is stale.
- The crash document is Servo's error page with the reason. Its URL is the parent's, its origin is `null`, and it has no marker, result text, frame, or running inserted script. Its history length is 1, so the frame's three entries went with the whole view, as the 2026-11-28 decision accepts. The child frames probe lists no frame.
- Reload fetches the parent and the frame's first page again, with the real origin and the frame at its first page, with no result, and a history length of 1. A later page makes the length 2. Back reaches the reloaded parent with the frame at its first page, and forward reaches the later page. No request names the second page, the last page, or the image again.
- No document shows the result's marker or text. The image is requested once and the page logs once in the whole case. The servo delegate reports no engine error from the settled crash document to the end, so no traversal named a closed pipeline. A new URL recovers, and an independent view stays usable.

Control, in a scratch preparation of the unchanged patch, as direct runs of private binaries with an isolation hook (not checked in) that runs the case first and alone: `close_browsing_context` no longer calls `remove_entries_for_browsing_context`.
The case failed in all six runs (three in each mode) at the crash document's history length, 3 instead of 1, so the frame's entries survived. The detection is at the history length, not by rendering. A relaxed trial let the case go on, then went back twice and forward three times from the crash page. No traversal changed the document, none rendered the result, and none made a request. `frame-paths` detects the same edit earlier, at `frame-traversal-failure`, so the detection is not specific to this case. A preparation with no edit and the same hook passed all six runs.
A result frame whose own navigation goes cross-site has a fixture in [its own section](#javascript-url-result-in-a-frame-whose-own-frame-navigates-cross-site). A frame that navigated to `about:blank` has one, in the next section.
The [evidence](../experiments/phase3/document-frame-history-javascript-url-evidence-2026-12-05.json) has the hashes and the runs.

### JavaScript URL result at a same-site frame's navigated about:blank

A frame that navigates to `about:blank` after it loaded has a history entry of its own. Its document is built in the parent's script thread, and a `javascript:` URL result there keeps the URL `about:blank`. The question was whether that entry, whose load data keeps the result, survives recovery when it is an inactive entry, or renders on back or forward. The source reading is the one above: `handle_panic_in_webview` drops only top-level inactive entries, `contained_failed_frames` skips a frame inside a failed document, and `close_browsing_context` should remove the frame's diffs.

`javascript-url-frame-about-history-failure` runs last in `frames`, in a view of its own, after `javascript-url-frame-history-failure`. It is a shared case only, with no exit or kill variant, because `processes` is at about 59 of its 80 seconds.
The view's parent page (`/js-frame-about-parent`) holds an `<iframe src>` for `/js-frame-about-first`. Host evaluations in the parent set `frames[0].location.href` to `about:blank`, to a `javascript:` URL, and to the last page (`/js-frame-about-last`). The case counts requests with the prefix `/js-frame-about-` in a list of its own in the delegate, which matches the parent, the frame's first and last pages, and the result's image. The later page, `/frame-about-next-page`, does not match it.
The frame reads 1 (first page), 2 (`about:blank`, with the marker `undefined`), 2 (the result, which keeps the URL `about:blank` and replaces that entry), and 3 (last page). Each navigation waits until the frame's `readyState` is `complete`. The result renders once: the host has the requests parent, first, image, last, in that order, and one console message.

The failure is the parent's script-thread unwind, with eight queued callbacks.
Observed with the unchanged patch (hash `8e266d89…`): the case passed in both modes on its first run. No observation differed from the step's prediction, so the case asserts no baseline constant, the patch is unchanged, and no owner decision is added.

- The view fails as a whole: one crash notification, no frame notice, eight callbacks released, and the retained reply rejected by the host. The parent's old scope is stale.
- The crash document is Servo's error page with the reason. Its URL is the parent's, its origin is `null`, and it has no marker, result text, frame, or running inserted script. Its history length is 1, so the frame's three entries went with the whole view. The child frames probe lists no frame, and the host saw no new request (four in total).
- Reload fetches the parent and the frame's first page again (requests 5 and 6), with the frame at its first page, no result, and a history length of 1. A later page makes the length 2. Back reaches the reloaded parent with the frame at its first page, and forward reaches the later page. No request names the last page or the image again.
- No document shows the result's marker or text. The image is requested once and the page logs once in the whole case. The servo delegate reports no engine error from the settled crash document to the end, so no traversal named a closed pipeline. A new URL recovers, and an independent view stays usable.

Control, in a scratch preparation of the unchanged patch, as direct runs of private binaries with an isolation hook (not checked in) that runs the case first and alone: `close_browsing_context` no longer calls `remove_entries_for_browsing_context`. It was run only to see whether this case differs from the frame history result, and it does not.
The case failed in all six runs (three in each mode) at the crash document's history length, 3 instead of 1, so the frame's entries survived. The detection is at the history length, not by rendering. `javascript-url-frame-history-failure` and `frame-paths` detect the same edit earlier, so the detection is not specific to this case. No relaxed trial was run, so whether a surviving `about:blank` result entry renders on back or forward is not shown. A preparation with no edit and the same hook passed all six runs.
A result frame whose own navigation goes cross-site has a fixture in the [next section](#javascript-url-result-in-a-frame-whose-own-frame-navigates-cross-site).
The [evidence](../experiments/phase3/document-frame-about-history-javascript-url-evidence-2026-12-06.json) has the hashes and the runs.

### JavaScript URL result in a frame whose own frame navigates cross-site

The nested case above has the result's frame navigate within the child's own site, so the frame runs in the failed event loop. A frame whose navigation goes to another site gets a pipeline in another event loop, which `contained_failed_frames` and the nested `inside` selection may treat differently. The question was whether the result's entry and the frame's entry both go, whether the other-site frame closes with the result, whether a notice names it, and whether back or forward names a closed pipeline.

The source reading, before the first run: `handle_panic_in_webview` calls `contained_failed_frames` with the pipelines of the failed event loop. The result's frame has a first page in that loop (an inactive pipeline once the frame navigates) and a current page in another loop. Only the first page is in `crashed_pipelines`, and it is neither the frame's current pipeline nor pending, so it is a history entry, which is skipped for notices. The frame's current pipeline is not in the failed loop, so no notice names the frame. The result is a history entry of the child whose load data holds the result, so `drop_javascript_url_entry` removes it with the diffs that `inside` selects. Closing the result's pipeline closes its frame's browsing context, including the pipeline in the other loop, and `close_browsing_context` removes the frame's diffs. The prediction: the same outcome as the same-site nested case (history length 4 before, 2 after, one notice that names only the child, and no traversal that names a closed pipeline), with the other-site frame closed.

`frame-javascript-url-nested-cross-failure` runs last in `frame-paths` in both modes, after `frame-javascript-url-nested-failure`. It is a shared case only, with no exit or kill variant, because `processes` is at about 59 of its 80 seconds. It is one more layout of `frame_path_failure`, `FramePath::JavaScriptUrlNestedCross`, beside `JavaScriptUrlNested`, and the fixture's `FramePath::nested` selects the checks that both share.
The result is the same as the nested case's, but its script sets the frame's `src` to an absolute URL of the primary origin, `https://bulwark.invalid/js-cross-second`, when the parent posts `grand-cross`, because the result's base URL is the child's site. The primary origin is cross-site from the child's site (`https://frame-site.invalid`) and shares the top-level document's site. The child's second document navigates to the result when the parent posts `navigate-cross`. The fixture checks that the target is `ORIGIN` plus the path.
Requests with the new prefix `/js-cross-` have a list of their own in the delegate, which matches only the frame's second page. The frame site's list holds the child's first and second documents, the result's image, the frame's first page (`/frame-javascript-url-grand-first`), and the last document, and it has no second frame page.
The case reads the frame's event loop before the failure and requires that it differs from the child's. The fixture asserts that and the guard `JS_CROSS_URL.contains(JS_CROSS_TARGET)`, so the result's script and the primary origin path cannot drift apart.

The parent's history length by step is the same as the nested case's: 1, 2, 2 (the result replaced the second entry), 3 (the frame's second page), and 4 (the last document).
Observed with the unchanged patch (hash `8e266d89…`): the case passed on the first run of its checked-in form, in a direct multiprocess run and in both runner modes. The prediction held, so the case asserts no baseline constant, the patch is unchanged, the proposed change is empty, and no owner decision is added. The first runner pass failed only the summary marker's case count, which the fixture states as a constant (`FRAME_PATH_CASES`), and which was one short. That was a fixture error, not an engine observation.

- The frame's second page ran in another event loop than the child's (a debug print of the earlier build, since removed, showed child loop 82 and frame loop 81 in all six runs, and the frame's browsing context, parent, and pipeline were read from the probe). The parent's own loop id was not read, so that loop 81 is the parent's is inferred from the same-site rule. The frame was live, not pending, and had no crash. The page was requested once.
- The notice names the child with a one-step complete path, the current pipeline in `pipeline_id` and in the last step. The notice does not name the result's frame. The parent keeps its document, scope, and retained reply, with no crash notification, and the parent-loop popup keeps its scope.
- The result's frame closes with the failure. The child frames probe lists one frame afterwards, the error page, in a new event loop, and the frame's browsing context is gone. The error page's load data names the last document's URL with no result and no `Content-Type` header.
- The parent's history length is 2 afterwards (was 4): the result's entry and the frame's entry are both gone.
- Back rebuilds the child's first document (one more request for it, none for the result's image or either frame page, and no second request to the primary origin's `/js-cross-` path). Forward restores the error page. The child frames probe lists one frame after both, the servo delegate reports no engine error, and there is still one notice, so no traversal named a closed pipeline. A new URL then recovers.
- In multiprocess mode the child's process is the failed process, and the result runs in it. The other-site frame's own process is not probed: no probe reads the process of a frame inside a frame. Only the event loop is compared.

The observations were the same in single-process mode.

Control, in a scratch preparation of the unchanged patch, as direct runs of a private binary with an isolation hook (not checked in) that runs the case first and alone: `close_browsing_context` no longer calls `remove_entries_for_browsing_context`. It was run only to see whether this case differs from step 12 and 13.
It does: the case passed in all six runs (three in each mode), with history length 4 before and 2 after. The `inside` selection removes the frame's diff without the second path, so each of the two paths alone is enough here, as step 10 found for the other edit, and only the loss of both is detected (step 10's pair, not run again). The same edit fails the same-site frame cases at the history length, because those frames have no `inside` selection. No clean-hook build was run, because the edited build passed.

The [evidence](../experiments/phase3/document-frame-nested-cross-javascript-url-evidence-2026-12-06.json) has the hashes and the runs.
A result frame whose own navigation goes to a third site has a fixture in the [next section](#javascript-url-result-in-a-frame-whose-own-frame-navigates-to-a-third-site).

### JavaScript URL result in a frame whose own frame navigates to a third site

The cross-site case above sends the result's frame to a path of the primary origin, which shares the top-level document's site. That frame's pipeline is in a loop other than the child's, and by the same-site rule it is in the parent's. A frame that goes to a third site (neither the child's nor the primary origin's) has a pipeline in a loop that is neither the failed one nor the parent's. The question was whether that changes the outcome of `contained_failed_frames`, the nested `inside` selection, or the close of the frame.

The source reading, before the first run: `handle_panic_in_webview` calls `contained_failed_frames` with the pipelines of the failed event loop. The result's frame has a first page in that loop (an inactive pipeline once the frame navigates) and a current page in a third loop. Only the first page is in `crashed_pipelines`, and it is neither the frame's current pipeline nor pending, so it is filed as a history entry, and no notice can name the frame. The result is a history entry of the child whose load data holds the result, so `drop_javascript_url_entry` runs `remove_document_entries` with `inside`, built from `descendant_browsing_contexts` of the result's pipeline, which lists the frame through `pipeline.children` whichever loop its pipelines run in. Closing the result's pipeline closes each child browsing context through `close_browsing_context`, which closes the frame's pipelines (the one in the third loop too) and calls `remove_entries_for_browsing_context`. Nothing in these paths reads the loop of the frame's current pipeline. The prediction: the outcome of the two earlier nested cases (history length 4 before and 2 after, one notice that names only the child, the third-site frame closed with the result, back rebuilds the first document, forward restores the error page, no traversal names a closed pipeline), with the frame's page requested once from the third site. The child frames probe lists child frames only, so the prediction did not expect to read the parent's loop.

`frame-javascript-url-nested-third-failure` runs in `frame-paths` in both modes, before `frame-javascript-url-evicted-entry`, after `frame-javascript-url-discarded-entry`. It is a shared case only, with no exit or kill variant, for the same reason as the cross-site case. It is one more layout of `frame_path_failure`, `FramePath::JavaScriptUrlNestedThird`, beside `JavaScriptUrlNested` and `JavaScriptUrlNestedCross`, and it uses `FramePath::nested` for the shared checks. A `case_selected` gate lets it run alone (`S1_ONLY_CASE=frame-javascript-url-nested-third-failure`).
The result is the same as the cross-site case's, but its script sets the frame's `src` to `https://inner-site.invalid/js-third-second` when the parent posts `grand-third`, and the child's second document navigates to the result when the parent posts `navigate-third`. The delegate already served every path of `INNER_ORIGIN` with a marker page. It now also lists each request whose path starts with `/js-third-` (`third_requests`), which matches only the frame's second page. The fixture checks that the script's target equals `INNER_ORIGIN` plus the path, that the script contains the target, and that the path has the prefix.
The case requires that the frame's event loop differs from the child's, with the cross-site case's expression, and that the frame's page was requested once from the third site, and not from the primary origin (the `/js-cross-` list stays empty).

The parent's history length by step is the same as the nested case's: 1, 2, 2, 3 (the frame's second page), and 4 (the last document).
Observed with the unchanged patch (hash `bb0ebd07…`): the case passed on its first run in both modes. The prediction held, so the case asserts no baseline constant, the patch is unchanged, the proposed change is empty, and no owner decision is added.

- The frame's second page ran in another event loop than the child's, and was live, not pending, with no crash. An observation build (a print that was removed afterwards) read child loop 3 and frame loop 4 in the isolated run of each mode, and 97 and 98 in the full part. The probe lists no row for the top-level document, so the parent's loop is not read. That the third-site frame's loop is not the parent's is inferred from the same-site rule. The page was requested once from the third site.
- The notice names the child with a one-step complete path, the current pipeline in `pipeline_id` and in the last step. It does not name the result's frame. The parent keeps its document, scope, and retained reply, with no crash notification, and the parent-loop popup keeps its scope.
- The result's frame closes with the failure. The child frames probe lists one frame afterwards, the error page, in a new event loop. The error page's load data names the last document's URL with no result and no `Content-Type` header.
- The parent's history length is 2 afterwards (was 4).
- Back rebuilds the child's first document (one more request for it, none for the result's image, either frame page, or the third site). Forward restores the error page. The child frames probe lists one frame after both, the servo delegate reports no engine error, and there is still one notice. A new URL then recovers.
- In multiprocess mode the child's process is the failed process, and the result runs in it. The third-site frame's own process is not probed: no probe reads the process of a frame inside a frame.

The observations were the same in single-process mode.

No control is recorded, because no plausible one-line edit exists that this case detects. Scratch trials (direct runs of the case alone, three in each mode, not checked in): the `close_browsing_context` edit of step 14 and the `Vec::new()` edit in place of `descendant_browsing_contexts` of step 10 each passed all six runs, because each of the two paths removes the frame's diff. The pair of both edits failed the case in one run of each mode, at "The parent's view of the frame after the failure did not reach /frame-javascript-url-entry-last|5|2|SecurityError|1", the wait that the pair's control already uses for the two other nested cases. The pair is two edits, and the case is not in the manifest's runs for it (each such run takes the deadline).

The [evidence](../experiments/phase3/document-frame-nested-third-javascript-url-evidence-2026-12-06.json) has the prediction, the observations, the trials, the hashes, and the runs.

## Parser-time open

The `parser-open-guard` case holds an ordinary parser-blocking script in an intercepted document.
The host captures the loading document identity, activation generation, ticket, and reply before it releases the script.
A later parser-inserted script calls `document.open()` and records its return value.
Servo's `Document::Open` returns early when the active parser's script nesting level is greater than zero.
The case requires that script and the original parser tail to run, and that the document reach `complete`.
It also requires the original identity and generation to remain active and the retained reply to pass the host gate.

After parsing, a separate `document.open()`, `document.write()`, and `document.close()` resets the document.
The case requires a fresh incarnation on the same pipeline and rejects the old retained reply.
This case covers the parser script nesting guard. Other parser-time paths remain unchecked.
The case runs in both modes. It passed natively in three repeats of each mode; see the [history, `srcdoc`, and open evidence](../experiments/phase3/document-history-srcdoc-open-evidence-2026-11-29.json).
The [parser-active open](#parser-active-open) case covers an open outside the parser while the network parser waits.

Its negative control moves the patch's fresh incarnation and activation in `Document::Open` to before step 5, the script nesting guard.
The parser-inserted open then replaces the identity, although the guard still returns early.
The `documents` part passes nineteen cases, through `history`, and fails here with `Polled evaluation failed: Err(StaleDocument)`.
The failing poll is the wait for completion under the original identity. See the [case controls evidence](../experiments/phase3/document-case-controls-evidence-2026-11-29.json).

## Parser-active open

The `parser-active-open-reset` case calls `document.open()` while the document's network parser waits for body data.
A loopback listener sends the response headers and the head of the body, then holds the tail. The head is long enough that the parser starts.
The host captures the loading identity, activation generation, ticket, and reply while the document is `loading`.
A scoped host evaluation then calls `document.open()`, `document.write()`, and `document.close()`.
The evaluation runs outside the parser, so the script nesting guard of the [parser-time open](#parser-time-open) case does not apply.

The case requires a fresh incarnation on the same pipeline and a new host activation.
The engine rejects the evaluation's own result and the old scope. The host rejects the retained reply before allocation.
After the host releases the tail, the reset document stays active and contains no late content. The late data raises no engine error.
The listener's socket accepted the tail in every run. This does not show whether Servo read it or cancelled the fetch at the abort.
After the original activation, the host receives exactly `LoadComplete` for the original identity, then `Active`, `DomReady`, and `LoadComplete` for the reset identity. The check skips repeated snapshots of the original activation.
A second `document.open()` on the reset document returns early. The identity, activation generation, and events stay unchanged, and a retained reply passes the host gate.
A new URL then gives a fresh identity, and the reset identity becomes stale.

The case records these Servo 0.7.0 values as observed. It chooses no policy for them:

- `Document::Open` aborts the document whenever the document has a browsing context. Its step 8 has a TODO for the full stop-loading steps (servo#21937).
- The parser abort sets the readiness to `interactive` and then `complete`. The original identity therefore reports `LoadComplete` before the reset activation. It reports no `DomReady`.
- The abort sets the document's active-parser-was-aborted flag, and nothing clears it. The following `document.write()` returns without writing. The reset document is empty except for the elements that `document.close()` creates, and it reaches `complete`.
- The same flag makes the second `document.open()` return early. The window keeps its properties, such as the fixture marker.

The case runs in both modes. It passed natively in three repeats of each mode; see the [parser-active open evidence](../experiments/phase3/document-parser-active-open-evidence-2026-11-29.json).
The [page timer open](#page-timer-open) case covers an open from a page timer while the network parser waits.

Its negative control moves the patch's fresh incarnation and activation in `Document::Open` to after step 7, before step 8 aborts the document.
The `documents` part passes twenty cases, including `parser-open-guard`, and fails here with `Unexpected parser-active reset lifecycle`.
The abort's `LoadComplete` then carries the reset identity, so the host receives `Active`, `LoadComplete`, `DomReady`, and `LoadComplete` for the reset identity only.
The scope, late-body, and observed-value checks before it pass.
In that checkpoint, only `parser-active-open-reset` reaches the reset with an active network parser.
With the [parser-time open](#parser-time-open) control, the two cases fix the position of the reset hook from both sides. See the [case controls evidence](../experiments/phase3/document-case-controls-evidence-2026-11-29.json).

## Page timer open

The `parser-timer-open-reset` case shares a loopback fixture with the host evaluation case. See [Parser-active open](#parser-active-open).
The response head installs a page timer, and the listener holds the body tail.
The host retains a reply from the loading document, then sets a flag that lets the timer run its open.
Before the open, the timer records the `loading` state, the early content, and the absence of the tail element.
The timer records the return value of `document.open()` and its completion after `document.close()`.

The host checks the timer's observations under a fresh incarnation on the same pipeline.
It uses the same scope, retained-reply, lifecycle, and late-body checks as the host-evaluation case.
The case is part of `documents` in both modes. It passed natively in three repeats of each mode in the [failed-loop sibling evidence](../experiments/phase3/document-sibling-failed-loop-evidence-2026-11-30.json).

## Loading child open

The `parser-child-open-reset` case serves a parent and a child document from one loopback listener.
The parent adds the iframe after its load completes. The listener holds the tail of the child response.
The child emits a console marker after the parser reaches the early content.
The host reads the child URL, early content, and `loading` state through the parent scope.
The parent calls `document.open()` on the child. The case checks that the open returns the same document and removes the early content.

The fixture checks the Servo 0.7.0 behavior after an open aborts the parser. Servo ignores the write that follows the open.
After `document.close()`, the child reaches `complete`. The host releases the response tail and checks for the absence of its content and script effects.
The child keeps the same live browsing context and pipeline.
The parent keeps its identity and activation generation. The host accepts the retained parent reply.
The case requires zero top-level lifecycle events, frame failure notices, view crashes, and engine errors during the reset and tail release.

The case is part of `documents` in both modes. It passed natively in three repeats of each mode in the [failed-loop sibling evidence](../experiments/phase3/document-sibling-failed-loop-evidence-2026-11-30.json).

## Parser-blocking open

The `parser-blocking-open-reset` case serves a complete HTML response with one external parser-blocking script.
Servo 0.7.0 issues a speculative prefetch and a request from the parser for that script.
The host waits for both requests and holds their responses.
The host checks that the original document is `loading` and contains the script element.
The original parser tail is still absent from the document.

The host retains a reply, then calls `document.open()`, `document.write()`, and `document.close()` through a scoped evaluation.
The case expects Servo 0.7.0 to ignore the write after the parser abort.
The reset creates a fresh incarnation on the same pipeline, and the host rejects the retained reply before allocation.
The engine rejects the evaluation that initiated the reset and later requests under the old scope.
The case checks the same lifecycle order as the parser-active open case. [Parser-active open](#parser-active-open)

The host supplies the counting script to both held requests after the reset document reaches `complete`.
The same script runs successfully in the parser-time open case. [Parser-time open](#parser-time-open)
The count and parser tail stay absent. The document identity and activation generation stay the same.
The case requires zero engine errors during reset and late response handling. It also requires zero new held requests.
The case is part of `documents` in both modes. It passed natively in three repeats of each mode in the [failed-loop sibling evidence](../experiments/phase3/document-sibling-failed-loop-evidence-2026-11-30.json).

## Srcdoc replacement

The `srcdoc-replacement` case changes the `srcdoc` attribute of a same-origin child frame.
The intercepted parent starts with a child document that contains `first`.
The case waits for `second` in a new child pipeline and checks that the child context remains the same.
The parent keeps its identity and activation generation throughout the replacement.
A retained parent reply passes the host allocation gate after the replacement.
The case runs in both modes. It passed natively in three repeats of each mode; see the [history, `srcdoc`, and open evidence](../experiments/phase3/document-history-srcdoc-open-evidence-2026-11-29.json).

Its negative control removes the top-level check from the lifecycle notification in the constellation's `update_activity`.
An activity change of a frame's pipeline then also sends the view's active document to the host.
The `documents` part passes twenty-one cases and fails here with `Child replacement changed parent activation`. The identity and generation check before it passes.
The extra snapshot repeats the parent's identity, so the host's generation and gate do not change. The case detects the extra notification, not a change of the parent's scope.
No control shows a change of the parent's scope. See the [case controls evidence](../experiments/phase3/document-case-controls-evidence-2026-11-29.json).

## Cross-origin history reactivation

The `cross-origin-history` case navigates between two intercepted fixture origins, then traverses back and forward.
At each destination, it checks the host activation, a fresh incarnation on the retained pipeline, and the page origin and content.
The engine rejects obsolete scopes. The host rejects retained replies from both original activations before allocation.
The case runs in both modes. It passed natively in three repeats of each mode; see the [history, `srcdoc`, and open evidence](../experiments/phase3/document-history-srcdoc-open-evidence-2026-11-29.json).

Its negative control removes the fresh incarnation and activation from `Document::set_activity`, so a reactivated history document keeps its old identity.
The `documents` part passes eighteen cases and fails first at the same-site `history` case with `History reactivation revived the old execution scope`.
A copy of the fixture in the control's preparation runs this case first and alone. It then fails with `Back revived an old scope`. With the unchanged patch, the same copy passes.
Back and forward to a cross-site entry use the same reactivation path as the same-site case. This audit found no engine change that only this case detects, short of a contrived edit.
Its forward traversal, cross-site event loops, and origin checks have no separate control. See the [case controls evidence](../experiments/phase3/document-case-controls-evidence-2026-11-29.json).

### History reactivation integration review

**Retained and rebuilt documents.** If Back or Forward changes the top-level document, the proposed S1 policy gives the destination a fresh scope.
A retained document keeps its pipeline and page state.
The script thread assigns a fresh incarnation before it resumes the document.
If eviction closed the pipeline, traversal builds a new document with a new pipeline and incarnation.
In the eviction fixture, Back to the live second entry keeps its marker.
A second Back rebuilds the evicted first entry without its marker. [Evicted entry](#embedder-load-and-evicted-entry)

The same-site and cross-origin fixtures show that the engine rejects obsolete scopes and the host rejects retained replies. [Lifecycle evidence](../experiments/phase3/document-lifecycle-evidence-2026-11-23.json) [Cross-origin history](#cross-origin-history-reactivation)

**Same-document history.** Fragment changes and `pushState` keep the active identity and host generation in the fixture.
The Servo source also updates the URL or history state on the current pipeline for `replaceState` and for traversal within the active document.
The proposed policy keeps scope and handles for those updates, subject to ordinary node lifetime rules.
The fixtures lack direct evidence for Back and Forward across fragment and state entries, and for `replaceState`. [Lifecycle evidence](../experiments/phase3/document-lifecycle-evidence-2026-11-23.json) [Result and lifetime semantics](phase-3-contracts.md#result-and-lifetime-semantics)

**Activation ordering.** Source inspection shows that traversal completion for a live pipeline can precede the activity change on the script thread.
The constellation can also send the destination's cached `Active` snapshot before it forwards a fresh `Active` from the script thread.
The history fixtures check the final scope and leave that intermediate ordering untested.
The host drains queued notifications and must rely on engine identity checks at execution.
The public API needs to define which activation allows admission. [Engine patch](../experiments/phase3/patches/servo-0.7-document-scope.patch) [Cross-origin history](#cross-origin-history-reactivation)

**Readiness.** `DomReady` and `LoadComplete` describe milestones for their tagged identity.
The retained-page fixture observes no replay of either event.
The eviction fixture observes `LoadComplete` for the rebuilt identity.
The public API needs to define how the host learns the readiness of a restored document. [Retained-page observation](#frame-in-a-future-entry-parent) [Eviction evidence](../experiments/phase3/document-inherited-embedder-load-evidence-2026-11-30.json)

**Host lifetime.** On an observed scope change, the host must advance the generation for that view and revoke its old tickets, handles, and subscriptions.
A snapshot that repeats the current identity preserves the generation.
Before allocation, the host must match a live ticket to the current scope and generation.
The reply must carry the identity in that ticket.
Handle operations require another scope check at execution.
A return to a retained document keeps all earlier handles and tickets revoked. [Lifecycle and host delivery](#lifecycle-and-host-delivery) [Result and lifetime semantics](phase-3-contracts.md#result-and-lifetime-semantics)

**Open work.** Upstream review must settle the incarnation policy and lifecycle ordering before S1 can close.
A fixture still needs to exercise request admission between the cached snapshot and the fresh activation.
The allocation probe supplies evidence for reply rejection.
Product integration still needs registry tests for existing handles and delayed replies during a rapid Back and Forward sequence. [S1 integration contract](phase-3-mechanisms.md#s1-engine-document-identity-and-scoped-evaluation)

### Back to a popup's initial about:blank after a same-site load

**Since step 44 the behavior below changed.** The owner chose option (3) on 2026-12-17, and step 44 implemented it. This section was written at step 37, so the paragraphs up to "The owner chose option (3)" describe the upstream behavior and the baseline that `initial-blank-same-site-back` recorded then. What the patch does now is in [The discard](#the-discard-step-44) at the end of this section.

Step 36 found this behavior in a scratch trial and did not diagnose it. Step 37 diagnoses it by source reading and records it as a baseline. It is not crash recovery, and the engine patch did not change it at step 37. Whether the engine should change was an open owner question (see below).

The source reading gives this path:

- A popup that `window.open()` creates with no URL has an initial `about:blank` document. It runs in the opener's event loop and has the opener's origin.
- The embedder's `LoadUrl` goes straight to the constellation's `load_url` with `NavigationHistoryBehavior::Push`. It does not go through the script thread's navigate. So step 13 of navigate, "the navigation must be a replace" for an initial `about:blank` (`navigation.rs`), does not apply. A script navigation from the same document takes that step and replaces its entry.
- A same-site load runs in the popup's event loop. `pre_page_load` calls `window_for_replacement`, which reuses the active window of an initial `about:blank` whose origin is same origin-domain with the new document. `set_up_a_window_environment_settings_object` then calls `detach_window()` on the old document, and `init_document` makes the new document the window's document.
- The old document stays in the script thread's document collection under the `about:blank` pipeline. But `find_document` skips a document whose window is detached, and `find_window` also requires the window's current pipeline to match.
- The load pushed, so session history keeps the `about:blank` pipeline as a live entry. Back calls `update_activity` for the old and the new pipeline, and each call sends the embedder `Active(Some(…))` with the identity that the constellation cached for the `about:blank` pipeline, which is the identity from before the load. The script thread finds no document for the activity change (it logs "change of activity sent to nonexistent pipeline"), so `Document::set_activity` does not run, and the patch's fresh incarnation is never sent.
- An evaluation for the current pipeline passes the constellation's pipeline check, and the script thread answers `WebViewNotReady` because `find_window` finds nothing. So the host's identity request and a scoped evaluation for the cached identity both fail with `WebViewNotReady`.

So the patch's rule that history reactivation issues a fresh incarnation does not hold here, because the engine cannot find the document. The host sees the old identity again and admits a ticket for it, but no reply can reach allocation, because the engine runs nothing in that document.

The prediction was written to the new evidence file before the case existed and before the first run (sha256 `5b1e53ac…`, with only its `prediction` and `recorded_utc` fields). It held on the first native run in both modes, with the unchanged patch (hash `bb0ebd07…`), at all five points that it named as uncertain: the host's property on the initial document's window survives into the next document; each back sends two snapshots of the old identity and no fresh activation follows; a scoped evaluation for that identity fails with `WebViewNotReady`, not `StaleDocument`; a new load from the stuck entry gets a new window and history length 2; and a script navigation from an initial `about:blank` replaces its entry and reuses the window.

`initial-blank-same-site-back` is a shared case last in `documents-lifecycle`, after `inherited-sandbox-csp-crash-reload`, with no exit or kill variant. It uses views of its own, and the part has no case gates. The state script reads the URL, the origin, `window.marker`, `history.length`, and `window.blankKept`. The case shows the path with these steps:

- A view loads `/initial-blank-back-opener`, and a host evaluation runs `window.open()` in it. The popup's initial `about:blank` (identity A) reads `about:blank|https://bulwark.invalid|undefined|1|undefined`. A scoped evaluation sets `window.marker` to `initial-blank-back` and `window.blankKept` to `kept`, with no `document.open()`. The identity stays A, and the popup reads `about:blank|https://bulwark.invalid|initial-blank-back|1|kept`. The host takes a ticket and a retained reply for A.
- An embedder load of `/initial-blank-back-next` makes document B in a new pipeline. B reads `https://bulwark.invalid/initial-blank-back-next|https://bulwark.invalid|/initial-blank-back-next|2|kept`: the property survived, so the window was reused, and the load pushed an entry. A is stale, and the retained reply fails the allocation check.
- Back: after the traversal, the delegate's active document is A again. Every lifecycle event after the back is `Active(Some(A))`, the generation advanced once, and no other event arrives in a 300 ms settle. The identity request fails with `WebViewNotReady`. The host admits a new ticket for A, and a scoped evaluation for A fails with `WebViewNotReady`, so its reply cannot reach allocation. B is stale. The popup has no crash notification, frame notice, or close. Otherwise the case fails at "Back to the initial about:blank after a same-site load no longer gives the recorded baseline" or at one of the two `WebViewNotReady` checks.
- Forward reactivates B's live pipeline with a fresh identity, and it reads the same state as B. A and B are stale. A second back gives the same stuck state with A.
- A new embedder load of `/initial-blank-back-recovery` from the stuck entry works. The new document is in a new pipeline and reads `https://bulwark.invalid/initial-blank-back-recovery|https://bulwark.invalid|/initial-blank-back-recovery|2|undefined`: it has a new window, and the push pruned the forward entry.
- Contrast: a second popup's initial `about:blank` sets `window.blankKept` to `kept` and navigates itself to `/initial-blank-back-script` with `location.href`. The new document reads `https://bulwark.invalid/initial-blank-back-script|https://bulwark.invalid|/initial-blank-back-script|1|kept`: the window was reused, and the navigation replaced the entry, so no entry keeps the detached document.
- The opener keeps its identity, answers a scoped evaluation, and has no crash notification or close.

Native runs, on one build (binary `fcd32e97…`, fixture `86d4e6c6…`, a fresh preparation): `documents-lifecycle` has no case gates, so the whole part ran as direct runs. 11 of 11 passed in single-process mode (one with script-thread warnings on) and 10 of 10 in multiprocess mode, all exit 0, each with the 55-case summary. The whole part took 14.5 to 14.6 seconds in single-process mode (17.3 for the first run) and 47.1 to 47.3 in multiprocess mode. Each back reported two snapshots of the old identity. The run with warnings on (`RUST_LOG=error,script::event_loop::script_thread=warn`, single-process mode) logged "change of activity sent to nonexistent pipeline" 6 times, "SetThrottled sent to nonexistent pipeline" 6 times, and an unknown pipeline for `FocusDocumentAsPartOfFocusingSteps` twice, once for each back, inside the new case. The runner passed three repeats of each mode with exit 0 (125 and 210 cases). By runner elapsed time `documents-lifecycle` took 14.6 seconds in single-process mode (was 14.2) and 47.1 in multiprocess mode (was 46.3 to 48.5), so the case adds about 0.4 seconds, within the multiprocess variation. The existing `close-release-interruption` case passed in all 21 direct runs and all six runner repeats.

No control is recorded, and the control manifest is unchanged (22 controls, 86 runs). Two edits were tried as temporary manifest entries naming the new case (a control-mode run of both, 3:35, not kept). Each fails the case in both modes at "The same-site load from the initial about:blank", after the 54 earlier cases of the part pass:

- `window_for_replacement` never reuses the window (`false &&` before its condition). The next document reads `…|2|undefined`. With that binary every other part passed in each mode, so only this case detects it. It is not recorded. The edit removes the reuse step as a whole, and the plausible one-line edits of the condition (such as `same_origin` for `same_origin_domain`) do not change this case, because the two origins are equal. So it is not a plausible one-line regression in the sense of the owner's 2026-11-30 rule. The owner can choose to record it.
- An embedder `LoadUrl` replaces when the current pipeline's load data is the initial `about:blank`, a trial of option 2 below. The next document reads `…|1|kept`: the entry was replaced, and the window was still reused. With that binary `documents-failures`, `frames`, `processes-core`, and `processes-nested` passed, but `frame-paths` failed in both modes at the fixture deadline in step 36's `frame-blank-parent-history-failure`. That case loads a third site from the popup's `about:blank` parent and goes back to it, and the edit replaces the parent entry. So option 2 also removes the host-built parent from history for a cross-site load, where back works today. The edit is a candidate fix, not a regression, and it is not recorded.

The full control mode passed on the final build with the unchanged manifest: 22 of 22 controls, 86 runs, exit 0, 22:29.

The owner chose option (3) on 2026-12-17, and step 44 implemented it (see [The discard](#the-discard-step-44)). The question as it was asked: the host cannot read the document that back restores, and nothing tells it so except `WebViewNotReady`. A new load or forward recovers. Three options, not chosen here: (1) keep the upstream behavior as the baseline, and require the host to treat `WebViewNotReady` after a traversal as a document that it cannot use; (2) make an embedder load from an initial `about:blank` replace its entry, as navigate's step 13 does for a script navigation, so no entry keeps the detached document; (3) when the script thread reuses an initial document's window, ask the constellation to discard that entry, so back rebuilds it from its load data (an empty `about:blank`, without the host's changes). Options 2 and 3 change engine behavior, so they need the owner's decision first.

The case covers a popup's initial `about:blank` with the opener's origin and an embedder load on the same site. It does not cover a frame's initial `about:blank`, a view that the embedder creates at `about:blank`, an `about:blank` that `document.open()` fills, a sandboxed popup (by source reading its opaque origin is not same origin-domain with the next document, so the window is not reused), a cross-site load (it runs in another event loop, so no window is reused; step 36's case loads a third site), exit and kill variants, or a failure while the stuck entry is current. The [evidence](../experiments/phase3/document-initial-blank-same-site-back-evidence-2026-12-11.json) has the prediction, the diagnosis, the observations, the control attempts, the hashes, and the runs.

#### The discard (step 44)

The patch (`servo-script/event_loop/script_thread.rs` only) discards the entry when its window is reused. In `ScriptThread::load`, the arm of `window_for_replacement` that reuses a window records `window.pipeline_id()` (the pipeline of the document that the window still serves) when the load's browsing context is top-level. After the `ActivateDocument` message of the new pipeline, the script thread sends `DiscardDocument` for the recorded pipeline on the same channel. The order matters: the activation pushes the entry, so it is in the history diffs when the discard arrives. The constellation did not change: `handle_discard_document` replaces `NeedsToReload::No(pipeline)` by `Yes(pipeline, load data without a javascript: result)` and closes the pipeline, as for any discarded document. The exit path already skips layout and the JavaScript runtime for a document whose window is detached, so the reused window, which now belongs to the next document, is not touched. The decision could be implemented as written. Only a top-level browsing context is covered, as the decision names a popup. A frame's initial `about:blank` is not discarded.

Observed (prediction sha256 `29316b8e…`, written before any edit, held; the [evidence](../experiments/phase3/document-initial-blank-discard-evidence-2026-12-17.json) has the details):

- The load is unchanged: the next document reads `…|2|kept`, the old identity is stale, and the retained reply fails the allocation check.
- Back rebuilds the entry. The delegate's active document is a fresh identity in a new pipeline (neither the old one nor the next document's), the events after back are `Active`, `Active`, and `LoadComplete` of that identity (three, in all 15 direct runs and the runner's runs), and the generation advances once. The identity request succeeds, a scoped evaluation reaches allocation, and the state reads `about:blank|https://bulwark.invalid|undefined|2|undefined`: the opener's origin, history length 2, and neither the marker nor the host's property. The old identity and the next document's are stale. There is no crash notification, frame notice, or close. Otherwise the case fails at "Back to the initial about:blank after a same-site load did not rebuild an empty about:blank".
- Forward reactivates the next document with a fresh identity, and its window still has the host's property (`…|2|kept`), because the window is the initial document's.
- A second back reaches the rebuilt entry's own pipeline under a fresh identity, with the host's mark `window.rebuiltKept` still set, so the entry was not rebuilt again. Its events are the cached identity twice and then the fresh one, as for any live reactivation. A new embedder load from it works as before (`…|2|undefined`).
- Contrasts, none changed. A script navigation from a second popup's initial `about:blank` still replaces its entry (`…|1|kept`). A cross-site embedder load from a third popup (`/initial-blank-back-cross` on the frame site) runs in another event loop and reuses no window, so nothing is discarded: back reactivates the popup's own initial pipeline under a fresh identity, and the host's property is still set. The sandboxed-source popups of `inherited-sandbox-embedder-load` (the frame and CSP sources) have an opaque origin, so the next document does not reuse their window. Two backs after their two embedder loads reach the initial `about:blank` live in its own pipeline, with the inherited state `null|undefined|true` ("Back to a sandboxed popup's initial about:blank discarded its entry" otherwise). The link source's first page is not an initial `about:blank`.
- `frame-blank-parent-history-failure` (step 36) passed unchanged. Its third-site load from the popup's `about:blank` parent runs in another event loop, so it never reuses a window.

The control `blank-reuse-keeps-entry` puts `false &&` before the top-level condition, so the old pipeline is not recorded and no entry is discarded. It fails `initial-blank-same-site-back` at the named assertion in both modes (the identity request fails with `WebViewNotReady`, as in the step 37 baseline): 10 of 10 runs, after `inherited-sandbox-csp-crash-reload` passes. The patch added 18 lines to `script_thread.rs` before the hunk of the control `popup-crash-keeps-opener-origin`, so that diff's hunk header moved (`-4264,13 +4264,7` to `-4282,13 +4282,7`); its text did not change.

Not observed: whether the rebuilt `about:blank` keeps its initial-document flag, so that a later same-site load would reuse its window and discard it again (the case reads the same either way); a frame's initial `about:blank`; an embedder-created view at `about:blank`; and a failure while the discarded entry is current.

## JavaScript URL history entry

The owner decided that crash recovery must drop an inactive `javascript:` URL history entry, per the [recorded decisions](phase-3-plan.md#recorded-decisions-2026-11-27).
Back and forward must not reach that entry after recovery, so its result cannot render again.

A `javascript:` URL navigation always replaces the source page's history entry.
A later navigation makes the result's entry inactive. Its pipeline keeps the result in its load data.
Crash recovery marked that entry for reload with this load data.
Back then rebuilt the document from the result, as the [JavaScript URL crash page](#javascript-url-crash-page) section describes.

The experimental patch adds `JointSessionHistory::remove_document_entries`.
It removes the entries in which one browsing context shows one document, unless the current entry shows it.
The diff that leaves the document then starts from the entry before the document.
The history length, the current index, and the embedder's back-forward list follow from the remaining diffs.
After a view fails, recovery removes every inactive top-level entry whose reload data keeps a result.
At the top level, every diff between those entries belongs to the document, such as its fragments and its frames.
In a surviving view, recovery also removes such an entry of a frame, if its document ran in the failed event loop.
There only the document's own diffs and those of frames inside it go. Sibling frames keep their diffs.
If no diff enters the document, as for a frame's first document, its reload data drops the result instead.
The active document's crash load already drops its result.

The `javascript-url-history-crash-recovery` case runs in the documents part in both modes.
The view loads a start page and a source page. A `javascript:` URL result then replaces the source page's entry.
A next page makes three entries. The next page's script thread then unwinds.
The crash page shows the failure reason, and its history has two entries.
Back reaches the start page with a fresh identity, the real origin, and no result text.
Forward restores the crash page with the failure reason, and back reaches the start page again.
Every earlier identity is stale. A new URL recovers, and an independent view stays usable.
The [frame history cases](#frame-history-with-a-javascript-url-entry) cover a `javascript:` URL entry in a frame's history, both an entry that a diff enters and a first entry that none enters.
A [shared case](#evicted-javascript-url-entry) covers an entry that history eviction closed, [another](#discarded-javascript-url-entry) a frame's entry that document discard closed, and a [third](#evicted-javascript-url-entry-in-a-frame) a frame's entry that eviction closed. Since the owner's 2026-12-06 decision both drop the result, and back fetches the entry's own URL.
A [fourth](#discarded-javascript-url-entry-in-a-failure-path) covers a top-level entry that discard closed before a failure of the view. Recovery keeps that entry, because its load data no longer holds a result, and back fetches the entry's own URL.
A [fifth](#discarded-javascript-url-entry-in-a-frames-failure-path) covers a frame's entry that discard closed before a contained failure of the frame. Frame recovery does not see that entry, so it keeps it, and back fetches the entry's own URL.
The third negative control in the [local evidence](#local-evidence) removes the top-level drop. Back then renders the result again.

## Pending process and recovery audit

The owner requires recovery from an error page through back, reload, or a new URL.
This audit checks those paths and process failure before document construction.

The existing exit and kill barrier now also accepts the child of a view's newest pending top-level pipeline.
The host withholds that pipeline's navigation response, so the child has no document.
Four multiprocess cases cover exit and kill for a new view and for a live view with a pending cross-site navigation.

The lifeline handler counted a pipeline as live only if its browsing context held it.
A pending pipeline joins its browsing context only at activation, so the handler treated its loss as ordinary teardown.
A new view then received the pipeline-exit `Active(None)` but no crash notification. The product could not show its error state.
A live view received no notification and kept a stale pending change. Servo refuses top-level navigation while that change exists.
A load of a new URL did not complete, so the view could not recover.
The experimental patch now also treats a pipeline as live while its view holds it as a pending change.
Lifeline loss then enters the existing panic handler, with the same revocation and recovery as the script-thread cases.
Both views report `Content process disconnected`. The live view releases eight callbacks held at a barrier and navigates again.
The negative control removes only this clause. The first pending-process case then fails without a crash notification.

The script-thread pending-navigation fixture now loads a first page before the source page.
After recovery, it reloads, goes back, goes forward, and loads a new URL.
Back failed before this audit. The view had no active document afterwards, and every later evaluation and load failed with `InternalError`.
Upstream crash recovery closes every pipeline in the top browsing context, including inactive history entries.
It does not mark those entries for reload, as history eviction and document discard do.
Its crash-document change also replaces `NeedsToReload::Yes(active)`, which never matches the stored `NeedsToReload::No(active)`.
Back and forward therefore activated closed pipelines.
The experimental patch now marks every pipeline of the top browsing context for reload before recovery closes it.
Reload, back, forward, and a new URL then recover in both modes, and each restored document receives a fresh identity.
The negative control removes only this marking. The history steps then fail with `InternalError` in both modes.
That control stops at the first failure, so it does not show which later cases also need the fix.
The fix applies to every path that reaches the panic handler. The [frame path audit](#frame-path-audit) checks frame history after a contained failure.
Frame history after whole-view recovery remains unchecked.

Servo also sent the crash load through embedder request interception after it set the crash network error.
An intercepted response replaced that error. The crash error page audit below fixes this and checks reload from the real error page.

## Crash error page audit

The owner approved a `servo-net` change, so the experimental patch now covers seven published packages.
`main_fetch` now skips embedder interception for a request that carries crash details.
Servo's `crash.html` embeds the failure reason. Each fetched crash document in the fixtures must now contain that reason.
That text check orders the fixture only. It grants no host authority.

The real error page exposed a reload defect.
The crash page carries every creation sandboxing flag, so it has an opaque origin and runs no scripts.
An embedder reload asked the crash page's script thread to navigate, and that navigation inherited the crash page's flags.
The reloaded page showed the previous URL's markup with an opaque origin and without running its scripts.
The crash page's load data now also carries the creation sandboxing flags of the load that it replaced.
Reload of a page whose load data has crash details replaces it through the constellation with that load.
The replacement removes the crash details, restores the original flags, and sets the reload-navigation flag.
The reloaded page now runs its scripts and has its real origin. Back, forward, and a new URL still recover.
For a failed pending navigation, reload restores the replaced source page. A new URL retries the failed target.

A crash document for a view at `about:blank` is blank. Servo loads `about:blank` synchronously, so the crash fetch never runs.
The [synchronous construction audit](#synchronous-construction-audit) found that this document has the origin `null` and runs inserted scripts.
The shared-process fixture asserts this for its popup. The product's native error state must cover such views.

One negative control restores interception for crash requests. The first fetched crash document then lacks the failure reason.
The other control disables only the reload replacement. Reload then produces a page whose script never runs.
Each control stops at its first failure, so it does not show which later cases also need its fix.
The reload replacement first used default target snapshot parameters. The [inherited sandboxing audit](#inherited-sandboxing-audit) found that a view with sandboxing from its opener lost it, and fixes that.

The first version of this fix stored the original load under the crash pipeline's id and removed it at pipeline exit.
A crash page can stay in history. A later failure in the same view closes every history pipeline and marks each entry for reload.
Back then rebuilt the crash page in a new pipeline without the record, and reload kept the crash page's sandboxing.
The flags now travel in the load data that history keeps.
A new case loads a page after a first failure, fails again, and goes back to the closed crash entry.
It requires a rebuilt error page with the first failure reason. Reload must then restore the real origin and run the page's scripts.
The previous patch is its negative control. It passes twenty-nine cases in each mode, and then reload from the rebuilt page has the origin `null`.
History eviction and document discard keep load data in the same way, but drop a `javascript:` URL result from it since the 2026-12-06 decision. The [evicted entry case](#evicted-javascript-url-entry) covers eviction for a top-level result, the [discarded entry case](#discarded-javascript-url-entry) covers discard for a frame's result, the [frame eviction case](#evicted-javascript-url-entry-in-a-frame) covers eviction for a frame's result, the [discard and failure case](#discarded-javascript-url-entry-in-a-failure-path) covers discard for a top-level result before a failure of the view, and the [frame discard and failure case](#discarded-javascript-url-entry-in-a-frames-failure-path) covers discard for a frame's result before a failure of the frame.

## Inherited sandboxing audit

The earlier crash page cases use views without sandboxing. This audit checks a view whose sandboxing it inherited.
The fixture's opener has a frame with `sandbox='allow-scripts allow-popups'`, without `allow-popups-to-escape-sandbox`.
The frame opens a popup when its parent asks. The popup's document inherits the frame's flags.
It has the origin `null` and runs both its own script and an inserted script.
Its creation flags include the sandboxed origin flag, so Servo starts a new event loop for each of its sandboxed documents.
The opener, the frame, and the popup therefore run in three event loops. Multiprocess mode checks that they run in three content processes.
Each failure ends only the popup's own document, so the popup fails as a whole view.

Servo builds a fetched document's flags from its target snapshot parameters and the response's CSP. The load data's creation flags do not enter them.
The reload replacement passed default target snapshot parameters, so it dropped the inherited flags.
The first runs of the new case found this. The popup and its crash page were correct.
Reload from the crash page then gave the popup's page the origin `https://bulwark.invalid` with running scripts.
Back to an earlier page whose pipeline recovery closed had the same defect.
Upstream rebuilds a closed history entry with default target snapshot parameters. Its comment notes that the pipeline does not store the original parameters.
Before recovery, back would reactivate the live page with its flags. Recovery closes every pipeline of the view, so back rebuilt the page without them.

The patch now stores the target snapshot sandboxing flags in a new load data field when the constellation creates a pipeline.
A crash load keeps the field of the load that it replaced, and history keeps the load data.
The reload replacement uses those flags as its target snapshot flags. A load without the field uses its restored creation flags.
A rebuilt top-level history entry also uses the stored flags. Since the 2026-12-06 decision, a frame's rebuilt entry uses them too (see [Discarded sandboxed frame entry](#discarded-sandboxed-frame-entry)).
The rebuild change applies to any closed entry, including one that history eviction or document discard closed outside crash recovery.
A [shared case](#embedder-load-and-evicted-entry) covers a top-level entry that history eviction closed. A top-level discarded document has no fixture. A frame's discarded entry has one.
A view without sandboxing stores empty flags, so the earlier cases see no change.

`inherited-sandbox-crash-reload` runs in `documents`. `inherited-sandbox-process-exit` and `inherited-sandbox-process-kill` run in `processes`.
The popup first navigates itself to a second page, which inherits the flags through its target snapshot. History then has two entries.
Each case fails the popup three times. After each failure, eight held callbacks fail as stale, and the popup receives one crash notification and no frame notice.
Each crash page is Servo's error page with the failure reason, the origin `null`, and no running scripts.
Reload from the first crash page restores the second page with the origin `null`, and both scripts run.
Back rebuilds the closed first page in a new pipeline with the same inherited state. Forward reactivates the reloaded page.
The second failure leaves a crash page in history. The embedder then loads a page on another site, and the third failure closes that crash page.
Back rebuilds it with the first failure reason and every sandboxing flag. Reload from it restores the second page with its inherited flags again.
The opener keeps its document, its frame keeps its pipeline, and neither receives a notice. In multiprocess mode both keep their processes.
A new URL recovers, and the independent view keeps its scope.

The embedder's load of the next page keeps the inherited flags. The fixture first recorded the origin of the load's own site as an observed value, because Servo's embedder loads used default target snapshot parameters.
The owner decided on 2026-11-30 that a popup keeps its inherited flags for the life of its browsing context, so the fixture now requires the origin `null` and running scripts. See [embedder load and evicted entry](#embedder-load-and-evicted-entry).
The three cases' detail string changed with it. The next page is on another site, because an unsandboxed page of the opener's site would join the opener's event loop. A sandboxed page gets its own event loop either way.

Two negative controls each edit one function in a separate preparation of the final patch, and use the final fixture.
The first restores default target snapshot parameters in the reload replacement. The second restores them in the history rebuild. Each removes only the stored flags from one `TargetSnapshotParams` value.
Each fails in all three repeats of each mode. The `documents` part passes thirty cases and fails at `inherited-sandbox-crash-reload`.
In multiprocess mode, the `processes` part passes forty-four cases and fails at `inherited-sandbox-process-exit` in the same way.
With the first control, reload from the first crash page has the origin `https://bulwark.invalid`. With the second, back to the first page has that origin.
The `frames` and `frame-paths` parts, both backend loss cases, and both Servo controls pass with each control.
Each control stops at its first failure, so the first control does not show whether the rebuild also needs its fix. The second control shows that.

### Embedder load and evicted entry

The popup sandboxing flag set belongs to the browsing context, not to one document.
The [HTML specification](https://html.spec.whatwg.org/multipage/#popup-sandboxing-flag-set) gives each browsing context that `window.open()` creates a popup sandboxing flag set at creation.
Every later navigation of the top-level traversable snapshots it as the navigation's sandboxing flags, so the popup's flags last for its life.
Servo approximates the set with the active document's flags for script navigations. Its embedder loads, such as `WebView::load` for a URL that the user enters, used default parameters and dropped the flags.
The owner decided on 2026-11-30 to follow the specification.

The patch now keeps the set in the constellation. `ConstellationWebView` has a `popup_sandboxing_flag_set`, empty by default.
When the constellation creates an auxiliary web view, it sets the field from the initial document's creation flags. The opener's script thread has already built those flags by the specification's propagation rule, so a frame with `allow-popups-to-escape-sandbox` gives an empty set.
An embedder load takes the set as its target snapshot sandboxing flags, and unions it into the load's creation flags, as a script navigation of the popup does. The creation flags also select a new event loop for a sandboxed origin.
A view without inherited sandboxing has the empty set, so its target snapshot parameters are the default and its creation flags do not change.
A popup of a sandboxed frame needs no stored target snapshot field on its first pipeline. A popup that `window.open()` creates with no URL has a script-created initial `about:blank` with no such field, and the set covers an embedder load there.

`inherited-sandbox-embedder-load` runs in `documents`. A sandboxed frame (`allow-scripts allow-popups`) opens a popup with `window.open()` and no URL.
The popup's initial `about:blank` has the origin `null` and runs an inserted script. Two embedder loads follow, one cross-site and one on the opener's own site. Each page has the origin `null` and runs its script.
In multiprocess mode the popup's page runs in neither the opener's process nor the host's.
The opener then opens an ordinary popup with its own script. That popup's embedder load keeps the origin of its site, so a view without inherited sandboxing does not change.
No failure occurs, and the opener keeps its document.
The case is a single shared case with no exit or kill variants, because the embedder load is not a failure-recovery path. The three existing inherited sandbox cases already run an embedder load after each failure kind.

`inherited-sandbox-evicted-entry` runs in `documents`. The patch rebuilds any closed top-level history entry with its stored flags, not only during crash recovery.
Servo's `session_history_max_length` preference can change at run time through `Servo::set_preference`, so the case needs no engine change. The preference is global to the engine process, so the case restores the default of 20 after it, also on failure.
With the limit at 1, a popup that inherited a sandboxed frame's flags loads three pages. The third page's activation closes the first entry's pipeline without a failure.
Back to the second entry reactivates a live page, and a marker that the case set on it survives. Back to the first entry rebuilds it in a new pipeline. The rebuilt page has the origin `null`, runs its scripts, and has no marker.
The popup gets no crash notification and no frame notice. Every earlier document's identity is stale.
The case is shared and has no exit or kill variants for the same reason.

Both cases run before `inherited-sandbox-crash-reload` in the part, so a control stops at them first.
Two negative controls each edit one function in a separate preparation of the unchanged patch. Each failed in all six direct runs of the `documents` part, three in each mode, with exit status 1.
The first restores the default parameters for the embedder load. It fails `inherited-sandbox-embedder-load` at the first embedder load, with the origin `https://frame-site.invalid`.
The second restores the default parameters in the history rebuild. The embedder load case passes, and `inherited-sandbox-evicted-entry` fails at the rebuilt first entry, with the origin `https://bulwark.invalid`.

The cases cover three sources of inherited flags, with a set that allows scripts. The [link and CSP sources](#link-and-content-security-policy-sources) have their own cases. No fixture checks an inherited set that blocks scripts, because each opener needs scripts to open the popup.
A rebuilt frame entry has a fixture for a sandboxed frame's discarded entry (see [Discarded sandboxed frame entry](#discarded-sandboxed-frame-entry)). A popup's discarded top-level page has one for the frame source (see [Discarded popup entry](#discarded-popup-entry)).

### Discarded popup entry

The evicted entry case closes a pipeline by history eviction. The engine also discards a document that is not salvageable, and that path reads the load data differently. `Document::unload` fires `unload`. If the page has an `unload` listener, the document becomes unsalvageable, and `unloading_cleanup_steps` sends `DiscardDocument` to the constellation. `handle_discard_document` then stores the load data of the closed pipeline (`refresh_load_data`) in the entry, not the load data of an evicted entry. The target snapshot sandboxing flags that `new_pipeline` stored are in that load data.

The source reading, before the first run: back rebuilds the entry in a new pipeline with the stored flags. The rebuilt page has the origin `null`, runs its scripts, and has no page state. A page without a listener stays live, so its page state survives back and forward. The prediction, in full, is in the [evidence](../experiments/phase3/document-inherited-discarded-entry-evidence-2026-12-09.json). It was written to that file, with only its `prediction` field, before the case existed and before any run.

`inherited-sandbox-discarded-entry` runs in `documents-lifecycle`, after `inherited-sandbox-csp-evicted-entry` and before `inherited-sandbox-crash-reload`. It is a shared case for the frame source only, with no exit or kill variant, because no failure takes part. A sandboxed frame (`allow-scripts allow-popups`) opens a popup at `/inherited-sandbox-popup` with `window.open()`. The host checks the popup's flags (origin `null`, scripts run), sets `window.kept` on the first page, and adds an `unload` listener to it. The popup then navigates itself to `/inherited-sandbox-second`, and the host sets `window.kept` there too. Back must make a new pipeline, and the rebuilt first page must read the origin `null`, run both scripts, and have no `window.kept`. Forward must reach the second page with `window.kept` still set. Every earlier identity is stale, the popup has no crash notification or frame notice, and the opener keeps its document. The case sets no session history limit.

The case passed with the unchanged patch on its first native run. **The prediction held.** No baseline constant, no patch change, and no owner decision follows. A scratch trial in a private copy of the preparation made `handle_discard_document` store load data with the empty creation flags and no target snapshot flags. `documents-lifecycle` then failed at "Back to the discarded first entry", with the origin `https://bulwark.invalid` and scripts running. It failed no earlier case. The control `discarded-popup-entry-drops-sandbox` (`experiments/phase3/controls/`) records that edit: `handle_discard_document` stores the closed pipeline's load data with the empty creation sandboxing flags and no target snapshot flags. The control mode passed it in both modes (a part run of `documents-lifecycle` after `inherited-sandbox-csp-evicted-entry`, failing at "Back to the discarded first entry"). The three other controls that run `documents-lifecycle` as a part (`csp-popup-flags-from-creation`, `link-navigation-drops-creation-flags`, and `interruption-drops-sibling-evaluations`) passed too, so the new case did not move their named assertions. The four controls ran together (4 of 4, 12 runs, exit 0, 3:23).
The case covers the frame source, not the link or CSP sources, a popup that `window.open()` creates with no URL, a discarded page in a failure path, or a discarded top-level `javascript:` URL result.

### Link and Content-Security-Policy sources

The owner's 2026-12-01 decisions add two sources of inherited flags. The first is a popup that the activation of a `target=_blank` link opens, in a frame with `sandbox='allow-scripts allow-popups'`. The second is a popup of a top-level document whose response has `Content-Security-Policy: sandbox allow-scripts allow-popups`.
Neither source uses `allow-popups-to-escape-sandbox`. The engine patch is unchanged. Every new case passed on its first run, so no source dropped the inherited flags.

The fixture takes the source as a parameter of the three functions that the frame source's cases call. The frame source's case names, markers, and PASS details are unchanged. Its failure case now opens its popup through the helper that its evicted-entry case already used.
The link opener is `/inherited-sandbox-link-opener`. Its frame, `/inherited-sandbox-link-frame`, holds a link with `target=_blank` and `href=/inherited-sandbox-popup`. The frame calls `click()` on the link when its parent posts a message. The opener page also holds an unsandboxed link, for the control popup.
The CSP opener is `/inherited-sandbox-csp-opener`. The fixture's intercepted response for that path has the CSP header. The popup's own pages have no header, so the popup's flags can come only from inheritance. The fixture first checks that the opener's own origin is `null`, which shows that the header applied. The host asks the opener to run `window.open`.

What the source reading shows, and what it does not:

- A link with `target=_blank` and `window.open()` both reach `create_auxiliary_browsing_context`, which reads the opener document's active sandboxing flag set. The constellation's popup sandboxing flag set, the stored target snapshot flags, and the history rebuild read the popup, not the opener.
  These steps are the same for every source in the reading. The reading is not a test, so the fixture repeats each case for each source. The cost is small in multiprocess mode: the six shared cases add about 12 seconds to `documents`, and the four process cases add about 3 seconds to `processes`.
- The sources differ before that function. A frame's flags come from its `sandbox` attribute and the creation flags of the frame's document. CSP-derived flags enter the document's active flag set when the response arrives, and the creation flag set does not hold them.
  A link navigation also builds its own load data. It takes the creation flags of the link's document. `window.open` takes those of the target document.
- A link in a document with a CSP sandbox has no fixture. Its load data would carry the link document's creation flags, which lack the CSP-derived flags. The effect is not checked.

Cases for each source, with the names `inherited-sandbox-link-` and `inherited-sandbox-csp-`:

- `embedder-load` in `documents`. The first popup page has the origin `null` and runs scripts, and two embedder loads, one cross-site and one on the opener's site, keep that. The link source starts from the page that the link opens, because a link always has a URL. The CSP source opens a popup with no URL, as the frame source does.
  The link source's control, a popup from the opener's own unsandboxed link, keeps the origin of its site through an embedder load. The CSP source has no such control, because the opener's own document is sandboxed. The frame source's control covers a view without inherited sandboxing.
- `evicted-entry` in `documents`. History eviction closes the first entry, and back rebuilds it with the origin `null`, running scripts, and no page state.
- `crash-reload` in `documents`, and `process-exit` and `process-kill` in `processes`. These are the frame source's three failure cases: reload from the crash page, back to the page that recovery closed, the embedder's next page, and the rebuilt crash page. Each failure kind runs for each source, because the failure kinds differ in what they stop.
  In multiprocess mode the popup, the opener, and, for the link source, the sandboxed frame, run in separate processes, and the failures leave the opener's and the frame's processes in place. The CSP opener has no frame.

Each source adds three shared cases and two process cases. The runner expects 68 cases in `documents` (was 62), 94 in single-process mode (was 88), 67 in `processes` (was 63), and 161 in multiprocess mode (was 151).
The checks read the origin and whether scripts run. They do not read each flag.

The native runs passed in three repeats of each mode. The multiprocess `documents` part now takes 60.1 to 60.5 seconds against an 80-second fixture deadline, 75 percent. It took 47 seconds before. The `processes` part takes 49.3 to 49.4 seconds, against 46.5 before. About 20 seconds of the `documents` deadline remain.

Each source has one negative control. Each edits one copied `servo-script` source in its own preparation of the unchanged patch. Each ran against the full parts, three runs of each in each mode, and in isolated runs of a fixture copy that runs one case first and alone.

- The CSP control reads the popup's sandboxing flag set from the opener's creation flags instead of its active flags, in `create_auxiliary_browsing_context`. CSP-derived flags then do not reach the popup. `documents` failed in all six runs at `inherited-sandbox-csp-embedder-load`, with the origin `https://frame-site.invalid` in the first embedder load. `processes` failed in all three runs at `inherited-sandbox-csp-process-exit`. The frame and link cases passed, because a frame's creation flags hold its attribute.
  The isolated runs failed in all 24: the three `documents` cases in both modes, and the exit and kill variants. The error text varied between runs, `The popup did not load` or `The popup did not inherit the frame's flags`. The cause of the variation is not established.
- The link control gives a link navigation's load data an empty creation flag set in `follow_hyperlink`. `documents` failed in all six runs at `inherited-sandbox-link-evicted-entry`, and `processes` in all three at `inherited-sandbox-link-process-exit`. `inherited-sandbox-link-embedder-load` passes under it. The isolated runs failed in all 18: the evicted-entry and crash-reload cases in both modes, and the exit and kill variants. The embedder load case passed in all six isolated runs.
  The failures were a `SecurityError` from a marker read in the popup, and the check that the popup runs in its own process (the earlier fixture's message). The cause of the `SecurityError` is not established.
- `frames` and `frame-paths` passed in all runs of both controls, because they have no inherited sandbox case.
- An unmodified preparation with the same fixture copy passed all 16 isolated runs.

Each control stops at its first failure. The full `documents` part under the CSP control never reaches `inherited-sandbox-csp-evicted-entry` and `-crash-reload`, and the full `processes` part never reaches a kill variant. The isolated runs reach them.
The controls and the first native runs used a fixture with the hash `10cf570b…`. The final fixture (`4cd51c13…`) differs from it only in a failure message. The frame and link sources keep the original message `The opener, its sandboxed frame, and the popup did not run in three processes`, and the CSP source has its own two-process message. The native runs were repeated with the final fixture. The controls were not. The link control's `processes` logs print the earlier text, `did not run in separate processes`.
A general rename of that message is a proposal for the owner. It is not made.
The [evidence](../experiments/phase3/document-inherited-sources-evidence-2026-12-01.json) has the diffs, hashes, and run logs.

## Backend loss audit

Servo reports `LostConnectionWithBackend` only after an embedder send to the constellation fails.
The source audit found three defects after constellation loss:

- Pending callbacks and host scope stayed live, because no reply or lifecycle event could arrive.
- A request after a failed send entered the pending table without a terminal path.
- `ServoInner::drop` waited for a shutdown completion message that only the constellation sends.
  The destructor could therefore never return.

The experimental patch now detects closure of the constellation-to-embedder channel.
The constellation owns the only sender, so this channel closes when the constellation thread ends.
The embedder first handles every message that the constellation sent before the loss.
A failed send to the constellation is a second signal.
Either signal starts the existing shutdown revocation without a constellation reply.
Every retained view receives `Active(None)` before any terminal callback, and admission closes.
The embedder then finishes shutdown locally and reports `LostConnectionWithBackend` once.
If a delegate or callback panics, local shutdown completes before the panic propagates. No fixture checks this panic path yet.
A request between the loss and its detection stays pending until the next event-loop spin, which revokes it.

An experimental probe message unwinds the actual constellation thread.
Backend loss ends the engine, so these cases run in their own process after each scope run.
The fixture opens two views. A script-thread barrier holds eight scoped and legacy requests for the first view.
The constellation forwards those requests before it reads the crash message.
The host sends no further work until cleanup.

The first case requires cleanup within five seconds and revocation of both views before any callback.
It requires release of all callback captures and an empty pending table.
It rejects a retained reply before host allocation. New scoped and legacy requests fail synchronously.
The second case requires local shutdown completion, exactly one loss report, and destructor return.
A watchdog thread ends the process if the destructor does not return within five seconds.

In these debug builds, cleanup completed 1,543 to 1,627 milliseconds after the crash request.
The panic hook logs immediately, so the delay occurs during the constellation unwind.
The debug linker reports that the unwind tables exceed its compact-unwind limit. The cause of the delay is not established.
The destructor then returned in 13 to 18 milliseconds.

Two negative controls each override one line of the embedder handler in a separate preparation.
The first control keeps detection and the loss report but omits revocation and local completion.
It fails at the five-second cleanup deadline with eight pending callbacks and the document still active.
The loss report then repeats on every event-loop spin, more than 1,100 times in each mode.
The second control revokes views and callbacks but omits local completion.
The first case passes, and then the watchdog reports that the destructor waited for the lost constellation.
The ordinary scope cases and both existing Servo controls pass with each override in both modes.

This audit covers an unwind of the constellation thread only.
A hung constellation, a process abort, and loss of other engine threads remain untested.
The fixture does not check content-process exit after backend loss. The runner stops any remaining process.
The source review also found that the constellation ignores panic reports without an event-loop identity.
Such a report causes no revocation. Failures of threads without that identity remain untested.

## Cancellation and engine loss integration review

**Queued cancellation.** A view can cancel only its own pending evaluation.
The engine removes the callback and closes the permit before it calls the callback synchronously with `Cancelled`.
The script thread requires an open permit before it runs JavaScript.
Cancellation returns false for an unknown, revoked, or foreign evaluation ID, or after the callback runs.
The host must mark the ticket as cancelled before it calls the engine, because the callback can submit more work.
The host must also reject a reply that the callback already placed in a host queue. [Queued execution cancellation](#queued-execution-cancellation)

**Active interruption.** After the permit check, closure requests an asynchronous interrupt of that evaluation during execution or result serialization.
Effects that already occurred remain.
Page timers and promise jobs can still run.
Explicit cancellation preserves the active document and other evaluations.
If lifecycle revocation closes the permit, the host callback receives `StaleDocument`.
The local fixtures cover explicit cancellation in both process modes, revocation by the activation of a cross-site document while an evaluation runs, revocation by the close of a view and by the release of its last handle while a popup's evaluation runs in its opener's script thread (including a getter that runs during result serialization), and the sparing of that evaluation when its opener closes or is released. [Active JavaScript interruption](#active-javascript-interruption) [Interruption of host-bound work](#interruption-of-host-bound-work) [Lifecycle revocation of a running evaluation](#lifecycle-revocation-of-a-running-evaluation) [Close and final release during a running evaluation](#close-and-final-release-during-a-running-evaluation) [Opener close and release while a popup's evaluation runs](#opener-close-and-release-while-a-popups-evaluation-runs) [Close and release during result serialization](#close-and-release-during-result-serialization)

**Host scope.** The host must bind each ticket to the view, document identity, and activation generation at admission.
Before it allocates a node or subscription, the host must check that the ticket is live and that the reply matches the current scope.
The host must revoke old tickets and handles in the lifecycle delegate before it does fallible work.
Every path that delivers a retained reply needs the same allocation check. [Lifecycle and host delivery](#lifecycle-and-host-delivery) [Native result and lifetime semantics](phase-3-contracts.md#result-and-lifetime-semantics)

**Content-process lifeline.** If a pipeline still belongs to a browsing context or a pending change, unexpected lifeline closure triggers recovery outside shutdown.
Ordinary close and shutdown can complete teardown without crash recovery.
For each view that loses its top-level scope, the host receives `Active(None)` before pending callbacks for that view receive `StaleDocument`.
One child can affect several views.
The host must preserve scope for independent views and for any view that receives only a contained frame notice.
Local multiprocess fixtures cover exit and forced termination at a barrier, forced termination during a host evaluation's loop and during a page timer's loop, one ordered close before termination, and a close after a kill. [Content-process failure audit](#content-process-failure-audit) [Shared-process audit](#shared-process-audit) [Kill during JavaScript execution](#kill-during-javascript-execution) [Kill during page script](#kill-during-page-script) [Kill before close](#kill-before-close) [Frame failure containment](#frame-failure-containment)

**Constellation loss.** The host must drive the embedder event loop even without new requests, because loss detection runs during that drain.
The engine drains queued constellation messages before it handles loss.
A failed send can also signal loss.
A request can remain pending between loss and detection.
At detection, the engine closes evaluation admission and removes all pending callbacks, which closes their permits.
It sends `Active(None)` to every retained view before any of those callbacks receive `StaleDocument`.

The engine then finishes shutdown locally.
After detection, new evaluation fails synchronously with `StaleDocument`.
Separate engine cases in both modes observed one `LostConnectionWithBackend` report after a constellation unwind, with no further host sends during cleanup. [Backend loss audit](#backend-loss-audit) [Backend loss evidence](../experiments/phase3/document-backend-evidence-2026-11-24.json)

**Open work.** The host still needs live request tickets, registry revocation, and a policy for recovery after engine loss.
Upstream review must settle permit allocation and watcher startup failures, plus loss reporting during reentrant event-loop drains and callback or delegate panics.
The patch completes shutdown before it propagates a panic during revocation, which can bypass the loss report. [Engine patch](../experiments/phase3/patches/servo-0.7-document-scope.patch) [S1 integration contract](phase-3-mechanisms.md#s1-engine-document-identity-and-scoped-evaluation)

The backend fixture polls the event loop and leaves idle wakeup and the failed-send signal without direct evidence.
Termination during IPC writes, a close of a view during the kill-during-JavaScript layout, a close order that makes the constellation handle the close request before the lifeline error of a dead child, other teardown timing, and backend child cleanup also lack fixtures. [Fixture](../experiments/e4-dom-channel/src/document_scope.rs) [Polling loop](../experiments/e4-dom-channel/src/main.rs) [Remaining requirements](#remaining-requirements)

## Regression scope

Ordinary fixture resources use interception.
The redirect fixture uses a temporary loopback HTTP listener for exactly two requests.
The partial response, cross-site parsing, and parser-active open fixtures use loopback listeners that hold one response open and require their exact request paths.
This exercises Servo's HTTP redirect path. An intercepted 302 response did not follow that path in the preliminary run.
The failed-load fixture uses an unsupported scheme and requires no network request.
No remote website or external service is necessary.
Fixture markers establish test order, without authentication claims.

| Case | Required assertion |
|---|---|
| Initial document and result | Navigation replaces the initial `about:blank` identity. A successful result carries the expected identity. |
| Lifecycle and current delivery | The host receives activation and tagged readiness events. A current reply reaches the allocation counter. |
| Script-created initial document | `window.open()` creates a distinct authenticated top document. A script-driven reset revokes its initial scope without changing the opener. |
| JavaScript URLs | A non-string result preserves scope. A string result replaces the document and revokes both engine requests and retained host replies. |
| Same-document navigation | Fragments and `pushState` preserve both identity and host generation. |
| Held request and negative control | A request for A fails after B activates. The original unscoped API executes the same mutation in B. |
| Queued reset | The first request resets the document. Both queued replies fail, and the second mutation never runs. The pipeline stays equal. |
| Serialization reset | A result getter resets the document. The engine rejects the result. |
| Delayed host delivery | An already successful reply survives in a host queue. A later reset revokes its ticket before allocation. |
| Host cancellation | Cancellation rejects an otherwise successful current reply before allocation. |
| Queued engine cancellation | The queued mutation never runs. One callback receives `Cancelled`. Captures release, reentrant evaluation succeeds, and foreign-view cancellation fails. |
| Completed engine cancellation | Cancellation suppresses the pending reply but preserves the completed mutation. Cancellation after host delivery returns false. |
| Cancellation callback panic | The execution permit closes before the callback panic. The mutation never runs, captures release, and later evaluation succeeds. |
| Active interruption | Cancellation terminates a running loop and skips its `finally` block. One callback receives `Cancelled`, and scope is unchanged. |
| Serialization interruption | Cancellation terminates a result getter during serialization. Later evaluation succeeds. |
| Interrupted scheduled work | A promise reaction and a timer from the interrupted script still run. |
| Interruption revokes host work | One `Cancelled` callback and no allocation for the interrupted evaluation. The page's microtask and timer ran, no second delivery followed, and scope is unchanged. A later reply allocates once. |
| Interruption spares siblings | An evaluation queued behind the interrupted one, and one that its callback submits, keep their callbacks and replies. Each reply passes the allocation check. |
| Uninterrupted long evaluation | A 300-millisecond loop with an open permit completes successfully. |
| Lifecycle revocation interruption | A cross-site embedder load activates the next document while a scoped evaluation spins. The callback receives `StaleDocument` once, after the host sees the activation, and no evaluation stays pending. Back reaches the first document in its own pipeline, where only the increment before the loop ran. |
| Close and release interruption | A popup's scoped evaluation spins in its opener's script thread. The close of the popup's view (handle kept) and then the release of a second popup's last handle each deliver `StaleDocument` once, after the delegate saw `Active(None)`, and the release before `drop` returns. The opener's script thread then answers before the loop's end time, with no `catch`, `finally`, or trailing statement run. |
| Opener close spares popup evaluation | A popup's scoped evaluation spins for 2 seconds in its opener's script thread while the host closes the opener's view (handle kept) and, in a second run, releases the opener's only handle. The opener's delegate sees `Active(None)` or the release, and the popup's callback does not run, with one evaluation still pending. The callback then receives the loop's result once, with the opener still a live window while the loop ran, and the popup reads `1:1:null`. |
| Reload | Reload replaces the identity and rejects the previous scope. |
| History | Reactivation assigns a fresh incarnation. An old request cannot mutate the restored document. The host rejects the old successful reply. |
| Redirect | A real HTTP 302 reaches the final fixture. The host rejects the departed reply, and the engine rejects its old scope. |
| Failed load | An unsupported scheme activates an error document. The host and engine reject the departed scope. |
| Different views | Each view rejects the other view's document identity. |
| Subframe isolation | A nested document reset preserves the top identity and cannot emit a different top lifecycle identity. |
| Loading child open | The parent opens a child document that waits for response data. The child resets on the same pipeline, and the parent keeps its scope. |
| Parser-blocking open | The host opens the top document while the parser waits for a script. The reset replaces the scope and ignores the late script response. |
| Close | The engine revokes the document before the close notification. The host rejects the retained reply, and the evaluator releases a pending callback. |
| Injected crash | The constellation's panic handler revokes the document before the crash notification. The host rejects the retained reply. |
| Script-thread failure | An actual Rust unwind revokes scope and releases eight pending callbacks exactly once. A new document accepts evaluation after recovery. |
| Unconstructed view failure | Requests without a top browsing context fail with `InternalError` and retain nothing. A pending pipeline unwinds with revocation and no crash document. The view can only close. |
| Pending navigation failure | A cross-site pending pipeline unwinds before construction. Its healthy active document is revoked before eight callbacks and replaced by a crash document. The view recovers. |
| Crash recovery history | After a pending navigation failure, reload, back to a closed history entry, forward, and a new URL all recover with fresh identities. The reloaded page keeps its origin and runs scripts. |
| Crash error page | Fetched crash documents show Servo's error page with the failure reason. A crash document at `about:blank` is blank. |
| Crash history reload | After a second failure closes a crash page in history, back rebuilds that error page. Reload from it restores the failed load's origin and scripts. |
| Inherited sandbox crash reload | A popup inherits a sandboxed frame's flags and fails three times. Each crash page has the origin `null` and no running scripts. Reload, back to a page that recovery closed, and reload from a rebuilt crash page restore the origin `null` with running scripts. The opener and its frame keep their documents. |
| Discarded inherited sandbox entry | A popup that inherited a sandboxed frame's flags has a first page with an `unload` listener and navigates on. The engine discards the first page. Back rebuilds it in a new pipeline with the origin `null`, running scripts, and no page state, and forward keeps the live second page's state. No crash notification or frame notice. |
| Inherited sandbox process exit and kill (multiprocess only) | The popup's content process exits or is killed at each of the three failures. The same checks pass, and the opener and its frame keep their processes. |
| Headers before parse failure | An active document without a DOM unwinds with its response open. Late data is ignored, eight callbacks are released, and reload and a new URL recover. |
| Parser-blocked failure | An active document unwinds while its parser waits for a withheld script. The same release, late-data, and recovery checks pass. |
| Initial `about:blank` failure | A complete initial `about:blank` document unwinds. Eight callbacks are released. The blank crash document has the origin `null` and runs inserted scripts. Reload and a new URL recover. |
| `about:blank` write failure | `document.write` resets `about:blank`, and its parser waits for a withheld script. The same release and late-data checks pass. Reload restores a blank document. |
| `srcdoc` parser-blocked failure | A same-thread `srcdoc` child waits for a withheld script. The parent unwinds before its load event. The error page, release, late-data, and recovery checks pass. |
| `document.write` parser-blocked failure | The initial parser waits for a written external script. The same release, error page, late-data, and recovery checks pass. |
| `document.open()` write failure | A reset document's script-created parser waits for a written script. Reload restores the original URL without the written content. |
| `javascript:` URL crash recovery | A `javascript:` URL document unwinds. Eight callbacks are released. The crash document is the error page with the failure reason, the origin `null`, no running scripts, and no JavaScript result. Reload fetches the source page with its origin and scripts, without the result's `Content-Type` header. A new URL recovers. |
| `javascript:` URL history entry | A later page fails while a `javascript:` URL result is in history. Recovery removes the result's entry, so history has two entries. Back reaches the start page, forward restores the crash page, and the result never renders again. A new URL recovers. |
| Cross-site navigation parse failure | A cross-site document parses in its own event loop with no pending top-level pipeline, and unwinds. Eight callbacks are released. A popup in the source event loop keeps scope. Reload, back, and a new URL recover. |
| Cross-site subframe parse failure | A cross-site child unwinds while it parses. The healthy parent keeps its document and scope, eight held callbacks succeed, and its retained reply passes. Only the frame gets an error page, and then the parent's load completes. A popup in the child's event loop releases eight callbacks and gets a crash document. A popup in the parent's event loop keeps scope. Reload and a new URL recover. |
| Sandboxed `srcdoc` parse failure | A sandboxed `srcdoc` child in a new event loop unwinds while it parses. The healthy parent keeps its document and scope, and eight held callbacks succeed. The frame's crash load fetches the error page instead of parsing the `srcdoc` markup again. A popup in the parent's event loop keeps scope. |
| Cross-site parse process exit and kill (multiprocess only) | The process of a parsing cross-site document exits or is killed. The lifeline releases eight callbacks. The source-loop popup keeps scope, and reload, back, and a new URL recover. |
| Cross-site subframe process exit and kill (multiprocess only) | The process of a parsing cross-site child exits or is killed. The parent keeps its document and scope, and only the frame gets an error page in a new process. The child-site popup releases eight callbacks. The parent-loop popup keeps scope. |
| Sandboxed `srcdoc` process exit and kill (multiprocess only) | The process of a parsing sandboxed `srcdoc` child exits or is killed. The healthy parent keeps its document and scope, and only the frame gets an error page. The parent-loop popup keeps scope. |
| Same-site pending frame failure | A frame's same-site navigation waits for its response headers, and the parent's event loop unwinds. The parent's own document fails. The parent and a popup in that loop each release eight callbacks and get crash documents. Late data is ignored. Reload and a new URL recover. |
| Cross-site pending frame failure | A frame's pending pipeline joins a child-site popup's event loop, which unwinds. The healthy parent keeps its document and scope, and eight held callbacks succeed. An error page replaces the old child in the frame. The child-site popup releases eight callbacks and gets a crash page. A popup in the parent's event loop keeps scope. |
| Lone cross-site pending frame failure | A frame's pending pipeline is alone in a new event loop, which unwinds. The healthy parent keeps its document and scope, and eight held callbacks succeed. An error page replaces the old child in the frame. A popup in the parent's event loop keeps scope. |
| Pending frame process exit and kill (multiprocess only) | The process of a frame's pending pipeline exits or is killed in each of the three layouts. The same scope results, callbacks, error pages, late-data, and recovery checks pass. The lone layout depends on the lifeline's pending-change clause for frames. |
| Frame first navigation failure | A frame's first navigation waits alone in a new event loop, which unwinds. The healthy parent keeps its document and scope, and eight held callbacks succeed. An error page replaces the initial `about:blank` document. The frame element fires one load event, and then the parent's load completes. Late data is ignored. Reload and a new URL recover. |
| Frame healthy pending navigation failure | A loaded cross-site child unwinds while the frame's next navigation waits in a third event loop. The parent keeps its document and scope. The healthy pending pipeline closes, and an error page replaces the child. The late navigation response reaches no document. Reload and a new URL recover. |
| Frame history after failure | A frame's second child unwinds with the first child in history. The error page replaces the second child's entry. Back rebuilds the first child in a new pipeline, forward restores the same error page, and the parent keeps its scope. Top-level back restores the parent with a fresh identity and the same error page. |
| Frame path process exit and kill (multiprocess only) | The failed pipeline's process exits or is killed in each of the three frame paths. The same scope results, callbacks, error pages, late-data, history, and recovery checks pass. |
| Frame failure notice | Every contained case delivers exactly one notice to the parent before the frame's crash navigation. It names the parent's identity as context, the failed frame's path, and the exact reason. For a frame of the parent, the path's root is the parent and its one step is the frame's browsing context and pipeline. Popups, the independent view, and a parent whose own document fails receive none. |
| Frame group failure | One failure ends two sibling frames of a view, or a frame and the frame inside it, while the parent runs in another event loop. The parent keeps its document and scope, and eight held callbacks succeed. It receives one notice that names every outermost failed frame, and only those frames get error pages. A healthy sibling keeps its pipeline. |
| Frame group process exit and kill (multiprocess only) | The failed frames' shared process exits or is killed in both layouts. The same notice, scope, callback, error page, and recovery checks pass. |
| Frame send failure | A send to a loaded child's event loop fails in the constellation's send helper. The parent keeps its document and scope, eight held callbacks succeed, and one notice carries `Send failed (`. Only the frame gets an error page. Reload and a new URL recover. |
| Frame in an inactive parent | A popup of the frame's site fails the frame's event loop after the view navigated away from the frame's parent. The active document keeps its scope, and eight held callbacks succeed. The inactive document's frame gets an error page, and back restores that document with a new identity and the same error page. The one notice names the active document as context, and its frame's path starts at the inactive document. |
| Frame in an inactive parent process exit and kill (multiprocess only) | The frame's shared process exits or is killed. The same checks pass. |
| Child-started frame navigation | A cross-site child assigns its own `location`, to a third site or within its site, and its response is withheld. The child's event loop fails. The parent keeps its document, one notice names the frame, the pending navigation closes, history gains no entry, and the error page replaces the child. In the same-site case, the error page's load data names the child's current document. |
| Three-step frame path process exit and kill (multiprocess only) | The leaf frame's process exits or is killed under two healthy ancestor frames. The ancestors' process and the top-level document's process stay alive. The notice has the same three ordered steps, and the same checks pass. |
| Parent-loop pending process exit and kill (multiprocess only) | The failed frame's own process exits or is killed while its pending navigation waits in the parent's process. The parent's process stays alive, and the same checks pass. |
| Sibling pending navigation in the failed event loop | A loaded cross-site frame fails while its sibling's navigation to the same site waits in the failed event loop. The sibling's current document runs in the parent's event loop. The parent keeps its document and scope, and eight held callbacks succeed. One notice names the failed frame's current pipeline and the sibling's pending pipeline. Both frames get error pages. The sibling's error page replaces its current entry, and its load data names the failed destination. Back reaches its first document, and forward restores the error page. Reload and a new URL recover. |
| Failed-loop sibling process exit and kill (multiprocess only) | The failed frame's process, which holds the sibling's pending pipeline, exits or is killed. The parent's process stays alive, and the same checks pass. |
| Sibling pending navigation in a third event loop | A loaded cross-site frame fails while its sibling's navigation to a third site waits in a third event loop. The parent keeps its document and scope, and eight held callbacks succeed. One notice names only the failed frame. The sibling keeps its document and pending navigation. After release, its navigation completes in the third event loop, and the crash page stays. Reload and a new URL recover. |
| Third-loop sibling process exit and kill (multiprocess only) | The failed frame's process exits or is killed. The parent's process and the sibling's pending process stay alive, and the same checks pass. |
| `javascript:` URL document in a frame | A loaded cross-site child navigates itself to a `javascript:` URL, and the result's event loop fails. The parent keeps its document and scope, and eight held callbacks succeed. One notice names the result's pipeline. The frame's error page runs in a new event loop. No new request for the result's image and no new result message arrive. Reload of the view loads the child's original source without the result. A new URL recovers. |
| Frame `javascript:` URL process exit and kill (multiprocess only) | The result's process, which is the child's, exits or is killed. The parent's process stays alive, and the same checks pass. |
| Frame history with a `javascript:` URL entry | A frame's `javascript:` URL result replaces its second history entry, so a diff enters it, and the host navigates the frame on. The frame's event loop fails with the result as an inactive entry. The parent keeps its document and scope, and one notice names the last document's pipeline. The error page replaces the last entry, and recovery removes the result's entry, so the history is one entry shorter. Back rebuilds the first document with no result image request and no new result message. Forward restores the error page. |
| Frame history with a first `javascript:` URL entry | The result replaces the frame's first entry, so no diff enters it, and the host navigates the frame on. After the same failure the entry stays, with its reload data free of the result. Back fetches the frame's own source, with no result image request and no new result message. Forward restores the error page. |
| Frame history `javascript:` URL entry process exit and kill (multiprocess only) | The same two cases end the frame's process. The parent's process stays alive, and the same checks pass. |
| Evicted `javascript:` URL entry | A `javascript:` URL result replaces a view's first entry. With a session history limit of one, a second and a third page load, and the third page's activation closes the result's pipeline without a failure. Back to the live second entry fetches nothing. Back to the evicted entry must not render the result again: it fetches the entry's own URL without the result's `Content-Type` header, with no second image request or console message. Until the owner's 2026-12-06 decision the case recorded that back rendered the result again. |
| Discarded `javascript:` URL entry in a frame | A cross-site frame's `javascript:` URL result has an `unload` listener, so the engine discards it when the host navigates the frame on. Back rebuilds the entry in a new pipeline by fetching the frame's first page again, without the result's `Content-Type` header. The load data probe reads no result and no header, and no second image request or result message follows. |
| Evicted `javascript:` URL entry in a frame | A cross-site frame's `javascript:` URL result has no `unload` listener. With a session history limit of one, the frame's third page evicts the result's entry and closes its pipeline. Back to the second page fetches nothing. Back again rebuilds the entry in a new pipeline by fetching the frame's first page, without the result's `Content-Type` header. The load data probe reads no result and no header, and no second image request or result message follows. |
| Discarded `javascript:` URL entry in a failure path | A top-level `javascript:` URL result has an `unload` listener, so the engine discards it when the view loads its next page. The next page's script thread then unwinds. Recovery keeps the discarded entry, because its load data holds no result, so the crash page's history length is 3. Back rebuilds the entry by fetching the source page again without the result's `Content-Type` header, with no second image request or result message. Forward restores the crash page, and back rebuilds the start page. |
| Discarded `javascript:` URL entry in a frame's failure path | A cross-site frame's `javascript:` URL result has an `unload` listener, so the engine discards it when the host navigates the frame to its second page. The second page's script thread then unwinds. The parent keeps its document and scope with one notice. Frame recovery does not see the discarded entry, so the history length stays 2. Back rebuilds the entry by fetching the frame's first page again without the result's `Content-Type` header, with no second image request or result message. Forward restores the same error page. |
| Child-started frame navigation process exit and kill (multiprocess only) | The same two cases end the child's process. In the same-site case, the probe shows the pending pipeline in the failed process. |
| Pending traversal inside a frame | Back inside a frame starts a traversal whose new pipeline waits alone in a new event loop, after an earlier failure. That event loop fails. The parent keeps its document and receives a second notice, the host receives the traversal's completion, and a second error page replaces the first. |
| Pending traversal process exit and kill (multiprocess only) | Both failures end the frame's process and then the pending pipeline's process. The same checks pass. |
| Unconstructed process exit and kill (multiprocess only) | The child of a new view's pending pipeline exits or is killed. The host receives revocation and a crash notification, and the view closes. |
| Pending navigation process exit and kill (multiprocess only) | The child of a live view's pending navigation exits or is killed. Eight callbacks are released, and the view navigates again. |
| Content-process failure (multiprocess only) | A child exits without an unwind. Its lifeline revokes scope and releases eight callbacks without a later send. Recovery and an independent view accept evaluation. |
| Shared-process close (multiprocess only) | Normal close of one of three views in one child revokes only that view and releases eight callbacks. The other two views stay usable. |
| Shared-process exit and kill (multiprocess only) | The lifeline revokes two views in one child and releases sixteen callbacks. Both views recover, and an independent view stays usable. |
| Shared close-kill race (multiprocess only) | A view closes while its shared child is blocked, and then the child is killed. The closed view stays revoked without crash recovery. |
| Content-process kill (multiprocess only) | The host sends SIGKILL to a blocked child. The same lifeline revocation, callback release, recovery, and survivor assertions apply. |
| Backend disconnection (separate engine) | An actual constellation unwind revokes two views before eight callbacks. The host rejects the retained reply, and admission closes. |
| Drop after backend loss (separate engine) | Shutdown completes locally with one loss report. The engine destructor returns. |
| Final handle release | Release revokes host scope and mixed callbacks synchronously. A callback can submit work to a surviving view. |
| Release before activation | Release cleans eight callbacks before the host receives a document identity. |
| Engine shutdown | Shutdown releases sixteen ordinary callbacks, breaks a retained-view cycle, rejects new evaluation, and completes the engine shutdown. |
| Result callback panic | The embedder catches the panic. The evaluator releases captures and accepts a later request. |
| Lifecycle callback panics | All eight callbacks receive terminal errors after host revocation. The embedder catches the first panic and continues the event loop. |
| Final release callback panics | All eight callbacks receive terminal errors. A surviving view still accepts evaluation. |
| Release during host unwind | All eight callbacks receive terminal errors before the original host panic reaches its handler. |
| Shutdown callback panics | All callbacks receive terminal errors. Admission stays closed, the retained-view cycle breaks, and engine shutdown completes. |
| Lifecycle delegate panic | The delegate panic precedes eight callback panics. All callbacks receive terminal errors, and the close notification follows. |
| Release delegate panic | All eight callbacks receive terminal errors. A surviving view still accepts evaluation. |
| Delegate panic during host unwind | All eight callbacks receive terminal errors before the original host panic reaches its handler. |
| Shutdown delegate panics | Both retained views receive revocation despite delegate panics. Engine shutdown completes. |

Each scope part runs in its own engine process with its own deadline.
Both modes run `documents-lifecycle` (55 cases), `documents-failures` (22), `frames-core` (11), `frames-javascript-url` (13), `frame-paths-core` (11), and `frame-paths-results` (14), in that order.
Multiprocess mode then runs `processes-core` (38) and `processes-nested` (49).
The 2026-12-06 part split divided two parts that had reached about 59 and 62 seconds of their 80-second multiprocess deadline.
`documents-lifecycle` holds the cases through `initial-blank-same-site-back`: lifecycle, host gate, cancellation, interruption, history, parser open, crash recovery history, inherited sandboxing, and back to a popup's initial `about:blank` after a same-site load.
`documents-failures` holds the cases from `headers-before-parse-failure` on: failure after response headers and in documents that Servo constructs, `javascript:` URL crash recovery, release, callback and delegate panics, and explicit shutdown.
`processes-core` holds the process, pending navigation, cross-site parsing, sandboxed srcdoc, and first frame exit and kill cases, through `frame-nested-cross-process-kill`, `content-process-kill-during-javascript`, and `content-process-kill-during-page-script`. Its two kill-before-close cases follow the exit and kill loop.
`processes-nested` holds the exit and kill cases under healthy ancestor frames, inactive and future parents, pending frame navigation, `javascript:` URL results, frame history, and inherited sandboxing, and `frame-send-dead-process`.
The 2026-12-17 part split (next step 42) divided the `frames` part (24 cases, about 69.7 seconds in one timestamped direct run) and the `frame-paths` part (25 cases, about 67.1 seconds), which had reached about 70 and 67 seconds of their 80-second multiprocess deadline. The cuts follow existing case groups and balance the halves by the time of each case.
`frames-core` holds the failures during frame parsing, pending navigation, and sends, and the failures of a frame's error page, through `frame-error-page-load-blocker`. `frames-javascript-url` holds the `javascript:` URL results, from `frame-javascript-url-failure` through `javascript-url-discarded-failure`: results of frames, of popups, and of top-level documents with frames of their own.
`frame-paths-core` holds the frame groups, nested frames, inactive and future parents, child navigation, traversal, and the three-step path, through `frame-three-step-path-failure`. `frame-paths-results` holds the pending navigations of the parent's event loop and of siblings, from `frame-parent-loop-pending-failure`, and the `javascript:` URL, sandboxed, and `about:blank` results in frame history, through `frame-blank-parent-history-failure`, and the two cases of an `about:blank` frame parent.
Earlier sections of this document name the single `documents`, `processes`, `frames`, and `frame-paths` parts that existed when they were written.
The four frame parts, `processes-core`, `processes-nested`, and `documents-failures` each start a fresh view at the fixture origin. Their cases check that view as the independent view.
Each part must print exactly its own markers. Its summary marker must report its own case count.
Each repeat must cover each case once. Single-process mode runs 130 cases. Multiprocess mode runs 217 cases.
Each repeat also runs the two backend loss cases in a separate engine process.
Both modes retain the existing Servo contract and E4 baseline results.
The host-ticket fixture suppresses allocation after delivery. Engine cancellation separately rejects closed permits before and during execution.
The injected crash calls the existing constellation panic handler through an experimental probe method.
The separate script-thread fixture terminates the receiving thread through a Rust unwind. Neither fixture proves process-failure detection.

## Frame in a future-entry parent

The [inactive parent](#frame-in-an-inactive-parent) fixture leaves its parent as an earlier history entry, because the view navigated forward.
This layout makes the parent a later entry: the view loads a plain page, loads the parent with one cross-site frame, and goes back to the plain page.
Session history then keeps the parent as the entry that forward restores, with its live frame.
This checkpoint adds a fixture and changes no patch behavior. It records what the constellation does and leaves the notice policy to the owner.

The fixture is the inactive parent function with a `ParentEntry` argument, so both layouts share their checks. Only the parts that differ are listed here.
The frame probes read only the active document's frames, so the fixture fails the frame's event loop through a popup of the frame's site, as the inactive parent fixture does.
The popup's own top-level document shares the frame's event loop. In multiprocess mode the fixture asserts that the popup and the frame run in one content process that differs from the parent's, the host's, and the independent view's.
In single-process mode no probe reads the popup's event loop, so the closed frame pipeline is the evidence that the failure reached it.
Before the failure, the child frames probe shows the future parent's frame live with no crash details, and the active document has no child frame.
The parent's history length is 2 before the failure, because it counts the plain page, where the past layout reports 1.

`frame-future-parent-failure` runs in `frame-paths`.
`frame-future-parent-process-exit` and `frame-future-parent-process-kill` run in `processes`.
Inside the barrier, the active document, which is the plain page that back reactivated, has no revocation, crash notification, or terminal callback, and exactly one frame notice.
The future document's frame pipeline is closed.
After release, the active document's eight callbacks succeed in the same document, and its retained reply passes the host allocation check.
The frame has a new live pipeline with crash details that begin with the reason, in another event loop.
The active document's readiness, scope, and pending table do not change after 300 milliseconds, and the engine reports no error.
Forward restores the parent with a fresh identity. The engine rejects the parent's and the plain page's earlier identities.
The restored parent's frame shows the same error page pipeline with the same crash details. No dead pipeline returns, and no second failure or notice follows.
Reload loads the child again, and a new URL recovers. The popup recovers with a new URL, and the active document's popup and the independent view keep their scope.

The readiness of the reactivated plain page is an observed value. History reactivation reports neither `dom-ready` nor `load-complete` again, so the fixture records the empty list before the failure and requires it not to change.
The notice's `document` field names the plain page that back reactivated, as context.
The failed frame's path starts at the future parent, with `active` false and the identity that the engine last issued for it, as for a past-entry parent.
The fixture asserts that exact path, and the same checks that the notice grants no scope. The root's identity differs from the one that forward later restores.

The panic handler finds the frame through its pipeline whether its parent entry lies before or after the current entry, and the crash navigation reaches the future parent's script thread.
The negative control in the [local evidence](#local-evidence) makes `contained_failed_frames` skip a frame whose parent appears in the history's future list.
The case then fails with no notice, and the past-entry case still passes.

## Whole-view crash with a frame in history

The earlier frame fixtures fail a frame and keep its parent. This fixture fails the parent's own top-level document, so the view fails as a whole, while a cross-site frame holds two entries of the joint session history.
It also answers the owner's recovery rule for a frame: no dead pipeline returns by back, forward, reload, or a new URL.
A frame's own error page cannot be reloaded alone. The embedding API reloads only a view, and the error page has an opaque origin and no scripts, so no host or page action can reload the frame itself.
Reload from the view's crash page is the recovery path that reloads the frame.
This checkpoint adds a fixture and changes no patch behavior. It records what the constellation does and leaves the history policy to the owner.

`frame-view-crash-history` runs in `frame-paths`.
`frame-view-crash-history-process-exit` and `frame-view-crash-history-process-kill` run in `processes`.
Each case loads a plain page, then a parent with one cross-site frame that starts at the first child, and navigates the frame to a second child of the same site.
Before the failure, the frame is one live pipeline with no crash details and no pending pipeline. The parent's history length is 3, and the frame has fired two load events.
In multiprocess mode, the frame runs in a content process that differs from the host's and the parent's.
Eight callbacks wait at the barrier when the parent's own event loop fails.
The script thread unwinds in `frame-paths`. The content process exits or receives a kill signal in `processes`.
The frame's event loop is a different one, so only the view's top-level document fails.

The view receives exactly one crash notification with the exact reason, and all eight callbacks finish as stale.
The view receives no frame failure notice, because its own document failed.
The crash page is Servo's error page. The fixture records two observed values, and a change in either fails the case:

- The crash page's joint history length is 2. The crash page replaced both the parent's entry and the frame's entry.
- The crash document has no child frame. Recovery closed the frame's pipelines with the failed document.

Back reaches the plain page in a new document with a new identity. The engine rejects the plain page's, the parent's, and the crash page's earlier identities.
Its history length is 2, and it has no child frame. No parent entry with frame history is left to enter.
Forward rebuilds the crash page in another new identity with the exact reason and no child frame.
Reload from the rebuilt crash page loads the parent at the fixture origin, so it does not keep the crash page's sandboxing.
The frame loads the original first child in a new browsing context and a new live pipeline, with no crash details and no pending pipeline.
In multiprocess mode, the reloaded frame runs outside the parent's process.
The parent reports the first child with one load event and a history length of 2, so the frame's history restarted.

The reloaded frame then navigates to the second child, which gives a history length of 3.
Back inside the frame reactivates the first child's live pipeline, and forward reactivates the second child's. The parent keeps its identity through both.
The frame's reported path and load count stay the same through both traversals. That is an observed value: a reactivated page runs no script again, so it posts no new path.
After the traversals, the view has no further crash notification and no frame notice, and the engine reports no error.
A new URL recovers with a new identity, and the independent view keeps its scope.

The patch needs no change. The panic handler already closes the failed document's pipelines and, through them, its frames and their history entries.
The negative control in the [local evidence](#local-evidence) clears each failed document's frame list before that close.
The frame's history entries then survive, the crash page reports a history length of 3, and the new cases fail at that value.
The closed frame pipelines are not read directly after the failure, because the child frames probe lists only live frames.
The empty list and the dropped entries are the evidence that they closed.
The frame has no sandbox attribute in this fixture, so the frame's own sandboxing after reload is not checked there. [Sandboxed frame after crash recovery](#sandboxed-frame-after-crash-recovery) checks a frame with a sandbox attribute through the reload of the view.

## Sandboxed frame after crash recovery

Crash recovery rebuilds a closed history entry from its stored load data. At this checkpoint (patch `8e266d89…`) the patch restored the stored target snapshot sandboxing flags only for a top-level entry, and a frame's entry kept the upstream default (`TargetSnapshotParams::default()`, because `activate_history_entry_in_browsing_context` filtered on `parent_pipeline_id.is_none()`). The question was whether back inside a sandboxed frame, after the frame's event loop failed, rebuilds the frame's first document without the iframe's sandboxing flags. That would give it the frame site's origin, not `null`, and that is security-relevant.

The source reading, before the first run: `ParserContext::process_response` (`servo-script/dom/servoparser/mod.rs`) takes the final sandboxing flags from the CSP flags and `target_snapshot_params.sandboxing_flags`, and `determine_the_origin` (`servo-script/navigation.rs`) gives an opaque origin only when those flags have the sandboxed origin flag. A rebuilt frame entry gets an empty target snapshot, so the prediction was that the rebuilt first document reports the frame site's origin and runs its script. The prediction also said that reload of the view rebuilds the frame from the parent's markup, so the origin is `null` again, and that the case needs a named baseline constant, a proposed change, and a security-relevant owner decision.

**The prediction did not hold, because the rebuild path is not reached.** The source reading missed a second rule. `get_event_loop_for_new_pipeline` and `get_or_create_event_loop_for_new_pipeline` in the constellation never reuse an event loop for a load whose creation flags have the sandboxed origin flag. Each document of a sandboxed frame, even of the same site, therefore runs in an event loop of its own. When the second page's event loop fails, the first page's pipeline is still alive in the frame's history. Back reactivates that pipeline (`NeedsToReload::No`), and the rebuild path (`NeedsToReload::Yes`) is not used. A sandboxed frame's closed history entry cannot arise in this layout, so the dropped target snapshot of a frame's entry is not reached by it.

`frame-sandboxed-history-failure` runs last in `frame-paths` in both modes, after `frame-javascript-url-nested-cross-failure`. It is a shared case only, with no exit or kill variant, because `processes` is at about 59 of its 80 seconds. It is one more layout of `frame_path_failure`, `FramePath::SandboxedHistory`, beside `History`, and the two share the history checks.
The parent's markup is `<iframe sandbox='allow-scripts' src=...>`, and the frame has two cross-site pages (`/frame-sandbox-first` and `/frame-sandbox-second`). Each page reports its path, then in a second message its path, `window.origin`, and the number of pings that it answered. It answers a `ping` message of its parent with a new report. The parent keeps the last path and the last report, because the host cannot evaluate in the frame.
Before the failure, the second page reports the origin `null` and its script runs (`/frame-sandbox-second|null|0`), and the child frames probe shows that the first and second pages run in different event loops. The child's script thread unwinds, which gives one frame notice for the frame, and the error page replaces the second entry.
Back reactivates the first page. The case requires that the frame's pipeline is the first page's original pipeline, that it runs in the first page's own event loop, that no new request followed (the frame site's list is the first and second page only), and, in multiprocess mode, that it does not run in the failed process. A ping then makes the live first page report `null|1`, so its origin is still `null` and its script runs. Forward restores the same error page. A top-level navigation and back restore the parent with the error page.
Reload of the view then rebuilds the frame from the parent's markup. The sandbox attribute applies again: the first page reports the origin `null` and a ping count of 0, with a history length of 2.

Observed with the unchanged patch (hash `8e266d89…`): the case passed in both modes, with the same observations in both. No named baseline constant exists, because the checked-in engine does not drop the sandbox here. The patch is unchanged. The first versions of the fixture waited for the rebuilt document's own report. No report came, and a timed trace of the frame's state and request list showed that the original first pipeline was current again with no new request. That led to the event-loop rule and to the ping that reads the reactivated page.

- Before the failure, the parent's view reads `/frame-sandbox-second|2|2|SecurityError|/frame-sandbox-second|null|0`: the second page ran its script and its origin is `null`.
- After the failure, one notice names the frame, and the view reads the same report with load count 3 (the error page posts nothing).
- After back and a ping, the view reads `/frame-sandbox-second|3|2|SecurityError|/frame-sandbox-first|null|1`: the first page answered with the origin `null` and one ping. The path stays the second page's, because the reactivated page does not post its path again.
- After reload of the view, the view reads `/frame-sandbox-first|1|2|SecurityError|/frame-sandbox-first|null|0`: a new first page, the origin `null`, and a history length of 2.

Control and trial, in a scratch preparation of the unchanged patch (`target/scratch-ctl15`), as direct runs of private binaries with an isolation hook (not checked in) that runs the case first and alone. The edit disables the event-loop rule at both sites in `constellation.rs`, so that a sandboxed load may reuse an event loop of its site.
The case failed in all six runs (three in each mode) at its named assertion, "The sandboxed frame's pages did not run in separate event loops", so the case detects a regression of the rule. No build with the hook and no edit was run for the final fixture.
A relaxed copy of the fixture in the same preparation then went on past that assertion, with the first and second pages in one event loop. The failure closed both pages, and back rebuilt the first page through the `NeedsToReload::Yes` arm. **The rebuilt page reported the origin `https://frame-site.invalid`, not `null`, and its script ran.** The sandbox was dropped, as the prediction said. A second edit, in the same arm, deleted `.filter(|_| parent_pipeline_id.is_none())`, so that a frame's entry takes its stored target snapshot flags. With both edits the rebuilt first page reported the origin `null` and ran its script. Each trial ran once in each mode, with the same values, and only this case was run, so the effect of the second edit on other rebuilt frame entries is unknown. The edits are not checked in, and nothing of the patch changed.

At that checkpoint, the rebuild path for a sandboxed frame's closed entry was not reached by any checked-in fixture. The path can be reached by a discarded document (`handle_discard_document` marks a pipeline as needing a reload, and the 2026-11-30 decision left it without a fixture) or by a later change that lets sandboxed loads share an event loop. The latent drop was a security-relevant owner decision. On 2026-12-06 the owner decided that a rebuilt frame entry must keep its stored flags (see the [Phase 3 plan](phase-3-plan.md#recorded-decisions-2026-12-06)). The next checkpoint applies the change and reaches the path through a discard (see [Discarded sandboxed frame entry](#discarded-sandboxed-frame-entry)). The error page's own origin in the frame is not read, because no host evaluation reaches a frame.
The [evidence](../experiments/phase3/document-frame-sandboxed-history-evidence-2026-12-06.json) has the observations, the hashes, the trial values, and the runs.

### Discarded sandboxed frame entry

The patch now restores the stored target snapshot sandboxing flags for every rebuilt history entry, a frame's too, as the owner decided on 2026-12-06. The change deletes `.filter(|_| parent_pipeline_id.is_none())` in the `NeedsToReload::Yes` arm of `activate_history_entry_in_browsing_context` (`servo-constellation/constellation.rs`) and updates the comment above it. The patch hash is `d96a08f5…` (was `8e266d89…`).

The trigger is a page action, not a probe. A document with an `unload` listener is not salvageable. `Document::unload` fires `unload`, and `unloading_cleanup_steps` (`servo-script/dom/document/document.rs`) then sends `DiscardDocument` to the constellation. `handle_discard_document` replaces the entry's `NeedsToReload::No` with `NeedsToReload::Yes` and the pipeline's load data, and closes the pipeline. That load data keeps the target snapshot flags that `new_pipeline` stored. Back then rebuilds the page through the `NeedsToReload::Yes` arm. The script thread sends `DiscardDocument` after the `unload` listener, on the same channel to the constellation as the listener's message to the parent.

The prediction was written before the first run. With the change, the rebuilt first page has the origin `null` and runs its script, in a new pipeline, with a new request for the page and an event loop apart from the second page's. With the patch without the change, it has the frame site's origin, and the case fails at its named assertion. No other case changes. **The prediction held.**

`frame-sandboxed-discarded-entry` runs last in `frame-paths` in both modes, after `frame-sandboxed-history-failure`. It is a shared case only, with no exit or kill variant, because no failure takes part. It uses a view of its own.
The parent's markup is `<iframe sandbox='allow-scripts' src=...>` for a first page of the frame site, `/frame-sandbox-discard-first`. The page has the report script of the sandboxed layout and an `unload` listener that posts `unload` to the parent. The parent counts those messages apart from the frame's state. The host sets the frame's `src` to `/frame-sandbox-second`.

- Before the navigation, the parent's view reads `/frame-sandbox-discard-first|1|1|SecurityError|/frame-sandbox-discard-first|null|0|undefined`.
- After it, the view reads `/frame-sandbox-second|2|2|SecurityError|/frame-sandbox-second|null|0|1`: the second page runs its script with the origin `null`, and the first page's listener posted once. The child frames probe shows the two pages in different event loops.
- After back, the frame's pipeline is new (not the first page's), live, with no crash and no pending pipeline. The rebuilt page reports `/frame-sandbox-discard-first|null|0`: it kept its stored flags, and its script ran. The view reads `/frame-sandbox-discard-first|2|2|SecurityError|/frame-sandbox-discard-first|null|0|1`. Back fires no load event at the iframe, as in the unsandboxed `History` layout.
- The frame site's requests are the first page, the second page, and the first page again. The rebuilt page runs in an event loop apart from the second page's. The parent keeps its document and scope, with no notice, crash, or engine error.

The control is the patch without the change: the filter restored in a copy of `constellation.rs` in a scratch preparation (`target/scratch-ctl16`, not checked in). The case failed in all six direct runs of `frame-paths` (three in each mode) at its named assertion, "The rebuilt sandboxed frame entry did not keep its sandboxing flags", with the origin `https://frame-site.invalid`. The script of the rebuilt page ran. The other 18 cases of `frame-paths` passed under the control, with the same PASS details as the changed build.

Every part ran in both modes with the changed patch, three repeats each, and every case passed. No case's observation changed. One runner repeat of the control binary in each mode passed every part but `frame-paths`, and the PASS details of all 110 and 191 common cases equal those of the changed build, apart from timing values. Other rebuilt frame entries in the fixture are entries of frames without a sandbox attribute in parents without sandboxing, so their stored flags are empty, the same as the upstream default.

The case does not read the error page in a frame, a discarded entry that crash recovery or eviction closes, a sandboxed frame inside a frame, or a token other than `allow-scripts`. A popup's discarded top-level entry has its own case (see [Discarded popup entry](#discarded-popup-entry)). The discard wait is the listener's message and a 100-millisecond settle, because no probe reads a closed pipeline in history. The case checks that back made a new pipeline, so a missed discard fails at its own named assertion.
The [evidence](../experiments/phase3/document-frame-sandboxed-discard-evidence-2026-12-06.json) has the prediction, the observations, the control, the hashes, and the runs.

## Local evidence

The [about:blank frame parent evidence](../experiments/phase3/document-frame-blank-frame-parent-history-evidence-2026-12-27.json) records this checkpoint, from `01591c5`. It adds two shared cases in `frame-paths-results`, `frame-blank-frame-parent-history-failure` and `frame-sandboxed-blank-frame-parent-history-failure`, for a failed cross-site frame inside a frame at `about:blank`. The engine patch is unchanged (hash `4b124243…`). The fixture, the runner's case sets, the runner tests, and the control manifest changed: one control, `rebuilt-frame-entry-under-top-document` (31 in all, 114 runs). On the host, each new case passed 10 of 10 isolated runs in each mode, and the runner passed three repeats of each mode with 130 and 217 cases. In multiprocess mode, `frame-paths-results` took about 39 seconds of its 80. The full control mode passed 31 of 31 controls, 114 runs, exit 0. The 26 runner tests passed. See [Frame history in an about:blank frame](#frame-history-in-an-aboutblank-frame).

The [inactive-parent error page evidence](../experiments/phase3/document-inactive-parent-error-page-evidence-2026-12-22.json) records this checkpoint, from `f8c80fc`. It closes the gap left by step 43: a frame's error page fails while its parent document is inactive, and back to the parent must rebuild an error page. The prediction was written before any edit, build, or run, and the unchanged patch confirmed it in both modes: back restored the parent but left the frame on the closed error page pipeline (not live, no crash details, no event loop). The engine patch changed (hash `4b124243…`, was `666e2d6a…`): a by-browsing-context crash probe (instrumentation only), and a scan of `failed_frame_pages` in `apply_session_history_traversal_request` that rebuilds a marked frame only when this traversal reactivates an ancestor pipeline that is still the current pipeline of its browsing context, with no pending change for the frame or an ancestor. The fixture changed: one case, `frame-inactive-parent-error-page-failure`, in `frame-paths-core` in both modes, script-thread probe only, including a third page that must not rebuild the frame while its parent is still inactive; existing control diffs had their hunk headers rebased after patch regeneration, with no control edit text changed except the regenerated `inactive-error-page-not-rebuilt-on-back`. Two controls were added, `inactive-error-page-not-rebuilt-on-back` and `inactive-error-page-rebuilt-while-parent-inactive` (30 in all, 110 runs). The runner expects 128 cases in single-process mode and 215 in multiprocess mode. See [Error page of a frame in an inactive parent](#error-page-of-a-frame-in-an-inactive-parent).
The native runs passed on the host in three repeats of each mode, on the final build, and in 10 direct runs of the new case in each mode. The full control mode passed 30 of 30 controls, 110 runs, exit 0. The 26 runner tests passed.

The [initial about:blank discard evidence](../experiments/phase3/document-initial-blank-discard-evidence-2026-12-17.json) records the previous checkpoint, from `5f8dc3f`. It implements the owner's 2026-12-17 decision that a popup's initial `about:blank` entry is discarded when a same-site load reuses its window, so back rebuilds an empty `about:blank`. The engine patch changed (hash `666e2d6a…`, was `1645a5aa…`): the script thread sends `DiscardDocument` for the reused window's old pipeline after the new pipeline's activation, for top-level browsing contexts. The fixture changed: `initial-blank-same-site-back` asserts the rebuild (with a cross-site contrast) and `inherited-sandbox-embedder-load` goes back twice for its blank sources. One control was added, `blank-reuse-keeps-entry` (28 in all, 106 runs). The runner and its tests did not change, and the counts stay 127 and 214. See [The discard](#the-discard-step-44).
The native runs passed on the host in three repeats of each mode, on the final build (binary `0702cc9e…`, fixture `025db1f1…`), and in direct runs. The full control mode passed 28 of 28 controls, 106 runs, exit 0, 25:55.69. The 26 runner tests passed.

The previous checkpoint's [frame error page guard evidence](../experiments/phase3/document-frame-error-page-guard-evidence-2026-12-17.json) records the checkpoint from `1bb68e7`. It implements the owner's 2026-12-17 decision that recovery stops when a frame's error page fails. The engine patch changed (hash `1645a5aa…`, was `bb0ebd07…`): the notice, no crash load, the history entry marked for reload (with a new constellation field for the frame's current entry), and a release of the parent's load blocker. The fixture changed: the three `frame-error-page-failure` cases fail the error page once, and check the parent, a navigation by the parent, back over the closed entry, and forward. A fourth case, `frame-error-page-load-blocker`, fails the error page before its load event and requires the parent's load to complete. Three controls were added (27 in all). The runner expects 127 cases in single-process mode and 214 in multiprocess mode. See [Failure of a frame's error page](#failure-of-a-frames-error-page).
The native runs passed on the host in three repeats of each mode, on the final build (binary `9c88327b…`, fixture `411935dd…`), and in direct runs of each case. The full control mode passed 26 of 26 controls, 102 runs, exit 0, 23:53, before the load blocker case; the three step 43 controls passed 3 of 3, 10 runs, after it, and the new control alone passed 20 of 20 runs. The 26 runner tests passed. Multiprocess `frames-core` takes 38.7 to 38.8 seconds and `processes-nested` 45.0, each against 80. The gap for a frame whose parent document is inactive when its error page fails is by source reading only, and it is listed in the handoff's open items.

The [frame error page evidence](../experiments/phase3/document-frame-error-page-failure-evidence-2026-12-16.json) records an earlier checkpoint, from `cdfb709`. The engine patch and the control manifest are unchanged (patch hash `bb0ebd07…`). The fixture, the runner, and its tests changed. It adds three cases: `frame-error-page-failure` and its exit and kill variants fail a contained frame's error page once or twice in turn. The unchanged patch recovers each time without a limit, and a scratch plain guard leaves the frame closed, so no option was chosen and the decision is open. See [Failure of a frame's error page](#failure-of-a-frames-error-page). The runner expects 126 cases in single-process mode and 213 in multiprocess mode.
The native runs passed on the host in three repeats of each mode, on the final build (binary `cb72d060…`, fixture `5ba00cef…`), and in direct runs of each case. The control mode passed on the unchanged manifest: 24 of 24 controls, 94 runs, exit 0, 22:47. The 26 runner tests passed.

The [initial frame crash load evidence](../experiments/phase3/document-initial-frame-crash-load-evidence-2026-12-16.json) records the previous checkpoint, from `14640e9`. The engine patch, the fixture, the runner, and the control manifest are unchanged (patch hash `bb0ebd07…`). It is a diagnosis with instrumented scratch builds. See [Missing load event with the step 38 control](#missing-load-event-with-the-step-38-control). The trigger is an artifact of the control, and the trace exposed an untested gap (no guard against a repeated failure of a frame's error page), so no case, check, or control was added, and the suites were not run.

The [same-site error page evidence](../experiments/phase3/document-child-same-site-error-url-evidence-2026-12-16.json) records an earlier checkpoint, from `b754279`. The engine patch is unchanged (hash `bb0ebd07…`). The fixture and the control manifest changed. The runner and its tests did not.
It adds no case. The child's same-site navigation case and its exit and kill variants read the load data of the error page, which names the child's current document, and one control, `crash-load-from-pending-pipeline`, fails all three at that check. See [Load data of an error page when a frame's pipelines fail together](#load-data-of-an-error-page-when-a-frames-pipelines-fail-together). The runner still expects 125 cases in single-process mode and 210 in multiprocess mode.
The native runs passed on the host in three repeats of each mode, on the final build (binary `f31a8f16…`, fixture `fa351be5…`), and in direct runs of each variant in each mode. The control mode passed: 24 of 24 controls, 94 runs, exit 0, 22:36. The 26 runner tests passed.
Part times in seconds by runner elapsed time: multiprocess `documents-lifecycle` 45.2 to 45.4, `documents-failures` 25.3 to 25.4, `frames` 56.0 to 56.1, `frame-paths` 64.5 to 64.6 (was 68.0 to 68.4), `processes-core` 22.2 to 22.3, and `processes-nested` 38.5 to 38.6, each against an 80-second fixture deadline. Single-process `documents-lifecycle` 14.4 to 14.6, `documents-failures` 5.4, `frames` 15.2 to 15.6, and `frame-paths` 18.9 to 19.0, each against 30. All parts were faster than at step 38, including the unchanged parts, so the host was faster; the checks add no measurable time.

The [error page load data evidence](../experiments/phase3/document-sibling-failed-loop-error-url-evidence-2026-12-11.json) records an earlier checkpoint, from `895b783`. The engine patch is unchanged (hash `bb0ebd07…`). The fixture and the control manifest changed. The runner and its tests did not.
It adds no case. The failed-loop sibling case and its exit and kill variants read the load data of Frame B's error page, which names the failed destination, and one control, `crash-load-from-current-pipeline`, fails all three at that check. See [Load data of Frame B's error page](#load-data-of-frame-bs-error-page). The runner still expects 125 cases in single-process mode and 210 in multiprocess mode.
The native runs passed on the host in three repeats of each mode, on the final build (binary `0547429c…`, fixture `8d2e3eba…`), and in 10 direct runs of each variant in each mode. The control mode passed: 23 of 23 controls, 90 runs, exit 0, 22:42. The 26 runner tests passed.
Part times in seconds by runner elapsed time: multiprocess `documents-lifecycle` 46.8 to 47.1, `documents-failures` 26.7, `frames` 59.2 to 59.3, `frame-paths` 68.0 to 68.4 (was 68.1), `processes-core` 22.6 to 22.8, and `processes-nested` 39.4 to 39.6 (was 39.5), each against an 80-second fixture deadline. Single-process `documents-lifecycle` 14.6, `documents-failures` 5.6 to 5.7, `frames` 16.3 to 16.4, and `frame-paths` 19.7 to 19.8 (was 19.8 to 19.9), each against 30.

The [same-site back evidence](../experiments/phase3/document-initial-blank-same-site-back-evidence-2026-12-11.json) records an earlier checkpoint, from `c9fbc07`. The engine patch is unchanged (hash `bb0ebd07…`). The fixture, the runner, and its tests changed. The control manifest did not.
It adds one shared baseline case in `documents-lifecycle`, `initial-blank-same-site-back`, for back to a popup's initial `about:blank` after a same-site embedder load, where the host cannot read the restored document, and no control (two edits tried: one is not a plausible one-line regression, and the other is a trial of an owner option). See [Back to a popup's initial about:blank after a same-site load](#back-to-a-popups-initial-aboutblank-after-a-same-site-load). The runner expects 55 cases in `documents-lifecycle` (was 54), 125 in single-process mode (was 124), and 210 in multiprocess mode (was 209).
The native runs passed on the host in three repeats of each mode, on the final build (binary `fcd32e97…`, fixture `86d4e6c6…`), and in 11 single-process and 10 multiprocess direct runs of `documents-lifecycle`. The control mode passed: 22 of 22 controls, 86 runs, exit 0, 22:29. The 26 runner tests passed.
Part times in seconds by runner elapsed time: multiprocess `documents-lifecycle` 47.1 (was 46.3 to 48.5), `documents-failures` 26.7, `frames` 59.4 to 59.5, `frame-paths` 68.1, `processes-core` 22.7, and `processes-nested` 39.5, each against an 80-second fixture deadline. Single-process `documents-lifecycle` 14.6 (was 14.2), `documents-failures` 5.7, `frames` 16.3 to 16.4, and `frame-paths` 19.8 to 19.9, each against 30.

The [about:blank parent evidence](../experiments/phase3/document-frame-blank-parent-history-evidence-2026-12-11.json) records an earlier checkpoint, from `beae09a`. The engine patch is unchanged (hash `bb0ebd07…`). The fixture, the runner, and its tests changed. The control manifest did not.
It adds one shared case in `frame-paths`, `frame-blank-parent-history-failure`, for a cross-site frame with an earlier document in history whose script thread unwinds under a top-level parent that is a popup's initial `about:blank`, which host script filled, and no control (two edits tried: one is detected only at the fixture deadline, and the other is a policy branch that does not meet the owner's rule). See [Frame history in an about:blank parent](#frame-history-in-an-aboutblank-parent). The runner expects 25 cases in `frame-paths` (was 24), 124 in single-process mode (was 123), and 209 in multiprocess mode (was 208).
The native runs passed on the host in three repeats of each mode, on the final build (binary `e808be68…`, fixture `48ae6b7d…`), and in 6 isolated runs of the case in each mode. The control mode passed: 22 of 22 controls, 86 runs, exit 0, 22:16. The 26 runner tests passed.
Part times in seconds by runner elapsed time: multiprocess `documents-lifecycle` 46.3 to 48.5, `documents-failures` 26.8 to 27.9, `frames` 59.5 to 61.8, `frame-paths` 68.3 to 70.4 (was 61.3 to 61.5), `processes-core` 22.6 to 22.8, and `processes-nested` 39.3 to 39.7, each against an 80-second fixture deadline. Single-process `documents-lifecycle` 14.2, `documents-failures` 5.9 to 6.0, `frames` 16.6 to 16.7, and `frame-paths` 20.1 to 20.2 (was 18.0 to 18.1), each against 30. The host was slower than at step 35 in the unchanged parts too.

The [JavaScript URL parent evidence](../experiments/phase3/document-frame-javascript-url-parent-history-evidence-2026-12-10.json) records an earlier checkpoint, from `a3ad204`. The engine patch is unchanged (hash `bb0ebd07…`). The fixture, the runner, and its tests changed. The control manifest did not.
It adds one shared case in `frame-paths`, `frame-javascript-url-parent-history-failure`, for a cross-site frame with an earlier document in history whose script thread unwinds under a top-level parent that is itself a `javascript:` URL result, and no control (two edits tried: one is detected only at the fixture deadline, and the existing `frame-history-entry-not-dropped` does not fail the case). See [Frame history in a JavaScript URL parent](#frame-history-in-a-javascript-url-parent). The runner expects 24 cases in `frame-paths` (was 23), 123 in single-process mode (was 122), and 208 in multiprocess mode (was 207).
The native runs passed on the host in three repeats of each mode, on the final build (binary `afc4fb50…`, fixture `31820a8a…`), and in 6 single-process and 5 multiprocess isolated runs of the case. The control mode passed all 22 controls (22 of 22 controls, 86 runs, exit 0, 22:22). The 26 runner tests passed.
Part times in seconds by runner elapsed time: multiprocess `documents-lifecycle` 44.7 to 44.8, `documents-failures` 25.5, `frames` 56.6, `frame-paths` 61.3 to 61.5 (was 57.8 to 57.9), `processes-core` 22.9 to 23.0, and `processes-nested` 39.9 to 40.0, each against an 80-second fixture deadline. Single-process `documents-lifecycle` 13.8, `documents-failures` 5.5 to 5.6, `frames` 16.2 to 16.3, and `frame-paths` 18.0 to 18.1 (was 16.6 to 16.7), each against 30.

The [popup close evidence](../experiments/phase3/document-lifecycle-popup-close-evidence-2026-12-10.json) records an earlier checkpoint, from `7a1e8d5`. The engine patch is unchanged (hash `bb0ebd07…`). The fixture, the runner, and its tests changed. The control manifest did not.
It adds one shared case in `documents-lifecycle`, `popup-close-spares-opener-evaluation`, for an opener's scoped evaluation that spins in the script thread that it shares with a popup while the host closes the popup's view and releases a second popup's last handle, with an evaluation queued in the popup, and no control (two edits tried, each detected by an earlier case). See [Popup close while the opener's evaluation runs](#popup-close-while-the-openers-evaluation-runs). The runner expects 54 cases in `documents-lifecycle` (was 53), 122 in single-process mode (was 121), and 207 in multiprocess mode (was 206).
The native runs passed on the host in three repeats of each mode, on the final build (binary `e3df6803…`, fixture `622bf96c…`), and in 21 single-process and 31 multiprocess direct runs of `documents-lifecycle`. The control mode passed all 22 controls (22 of 22 controls, 86 runs, exit 0, 22:18). The 26 runner tests passed.
Part times in seconds by runner elapsed time: multiprocess `documents-lifecycle` 44.3 to 44.4 (was 40.5 to 40.6), `documents-failures` 25.3, `frames` 56.4, `frame-paths` 57.8 to 57.9, `processes-core` 22.5 to 22.6, and `processes-nested` 39.2 to 39.5, each against an 80-second fixture deadline. Single-process `documents-lifecycle` 13.8 to 14.0 (was 9.8 to 9.9), `documents-failures` 5.5 to 5.6, `frames` 16.1 to 16.3, and `frame-paths` 16.6 to 16.7, each against 30.

The [serialization revocation evidence](../experiments/phase3/document-lifecycle-serialization-revocation-evidence-2026-12-10.json) records the previous checkpoint, from `5710875`. The engine patch is unchanged (hash `bb0ebd07…`). The fixture, the runner, and its tests changed. The control manifest did not.
It adds one shared case in `documents-lifecycle`, `serialization-close-release-interruption`, for a popup's scoped evaluation whose result getter spins in its opener's script thread during result serialization while the host closes the popup's view and releases a second popup's last handle, with no control (the one edit tried is detected by `serialization-interruption`). See [Close and release during result serialization](#close-and-release-during-result-serialization). The runner expects 53 cases in `documents-lifecycle` (was 52), 121 in single-process mode (was 120), and 206 in multiprocess mode (was 205).
The native runs passed on the host in three repeats of each mode, on the final build (binary `33d11a09…`, fixture `bad94e7d…`), and in 21 single-process and 31 multiprocess direct runs of `documents-lifecycle`. The control mode passed all 22 controls (86 runs, exit 0, 21:52). The 26 runner tests passed.
Part times in seconds by runner elapsed time: multiprocess `documents-lifecycle` 40.5 to 40.6 (was 41.0 to 41.3), `documents-failures` 25.5 to 25.6, `frames` 56.6 to 56.8, `frame-paths` 58.1 to 58.2, `processes-core` 22.8 to 22.9, and `processes-nested` 39.7 to 39.9, each against an 80-second fixture deadline. Single-process `documents-lifecycle` 9.8 to 9.9, `documents-failures` 5.5 to 5.6, `frames` 16.2, and `frame-paths` 16.7, each against 30.

The [close-case flake evidence](../experiments/phase3/document-close-interruption-flake-evidence-2026-12-10.json) records an earlier checkpoint, from `5b71d04`. It diagnoses step 31's intermittent failure of `close-release-interruption` with an instrumented scratch build and a standalone ipc-channel program. The engine patch, the fixture, the runner, and the control manifest did not change. The failure did not reproduce (0 of 220 whole-part multiprocess runs, 0 of 4,800 in-process repeats), so its cause is not established. See [Close-case flake diagnosis](#close-case-flake-diagnosis).

The [opener close evidence](../experiments/phase3/document-lifecycle-opener-close-evidence-2026-12-10.json) records an earlier checkpoint, from `5dbe998`. The engine patch is unchanged (hash `bb0ebd07…`). The fixture, the runner, its tests, and the control manifest changed.
It adds one shared case in `documents-lifecycle`, `opener-close-spares-popup-evaluation`, for a popup's scoped evaluation that spins in its opener's script thread while the host closes the opener's view and releases a second opener's last handle, and records one control, `release-revokes-every-view`. See [Opener close and release while a popup's evaluation runs](#opener-close-and-release-while-a-popups-evaluation-runs). The runner expects 52 cases in `documents-lifecycle` (was 51), 120 in single-process mode (was 119), and 205 in multiprocess mode (was 204).
The native runs passed on the host in three repeats of each mode, on the final build (binary `a2e030db…`, fixture `694f1d58…`). The control mode passed `release-revokes-every-view`, and then all 22 controls (86 runs, exit 0, 21:53) with the changed manifest. One direct multiprocess run of `documents-lifecycle` failed in the existing `close-release-interruption` case, with an unexplained cause (1 of 54 multiprocess runs; see the section above), and step 32 did not reproduce it (see [Close-case flake diagnosis](#close-case-flake-diagnosis)).
Part times in seconds by runner elapsed time: multiprocess `documents-lifecycle` 41.0 to 41.3 (was 37.7 to 37.8), `documents-failures` 26.2, `frames` 58.1 to 58.2, `frame-paths` 59.6 to 59.7, `processes-core` 22.8, and `processes-nested` 39.6 to 39.8, each against an 80-second fixture deadline. Single-process `documents-lifecycle` 9.7 to 10.0 (was 5.8), `documents-failures` 5.6, `frames` 16.3 to 16.5, and `frame-paths` 16.8, each against 30. All 26 runner tests passed.

The [close and release interruption evidence](../experiments/phase3/document-lifecycle-close-interruption-evidence-2026-12-10.json) records the previous checkpoint, from `a993b78`. The engine patch is unchanged (hash `bb0ebd07…`). The fixture, the runner, its tests, and the control manifest changed.
It adds one shared case in `documents-lifecycle`, `close-release-interruption`, for a popup's scoped evaluation that spins in its opener's script thread while the host closes the popup's view and releases a second popup's last handle, and records two controls, `close-keeps-running-evaluation` and `release-keeps-running-evaluation`. See [Close and final release during a running evaluation](#close-and-final-release-during-a-running-evaluation). The runner expects 51 cases in `documents-lifecycle` (was 50), 119 in single-process mode (was 118), and 204 in multiprocess mode (was 203).
The native runs passed on the host in three repeats of each mode, on the final build (binary `fed49b1e…`, fixture `a928c199…`). The control mode passed the two new controls alone (4 runs, exit 0), and then all 21 controls (84 runs, exit 0, 21:08) with the changed manifest.
Part times in seconds by runner elapsed time: multiprocess `documents-lifecycle` 37.7 to 37.8 (was 36.2 to 36.5), `documents-failures` 26.6, `frames` 59.1, `frame-paths` 60.5 to 60.6, `processes-core` 22.8, and `processes-nested` 39.6, each against an 80-second fixture deadline (the parts that the case does not touch also took 0.7 to 1.6 seconds longer than at the previous checkpoint, so the host drifted). Single-process `documents-lifecycle` 5.8 (was 5.6 to 5.7), `documents-failures` 5.6 to 5.7, `frames` 16.3, and `frame-paths` 16.7 to 16.8, each against 30. All 26 runner tests passed.

The [lifecycle revocation interruption evidence](../experiments/phase3/document-lifecycle-revocation-interruption-evidence-2026-12-10.json) records the previous checkpoint, from `9a31b6e`. The engine patch is unchanged (hash `bb0ebd07…`). The fixture, the runner, its tests, and the control manifest changed.
It adds one shared case in `documents-lifecycle`, `lifecycle-revocation-interruption`, for a scoped evaluation that runs while a cross-site document activates, and records one control, `activation-keeps-running-evaluation`. See [Lifecycle revocation of a running evaluation](#lifecycle-revocation-of-a-running-evaluation). The runner expects 50 cases in `documents-lifecycle` (was 49), 118 in single-process mode (was 117), and 203 in multiprocess mode (was 202).
The native runs passed on the host in three repeats of each mode, on the final build (binary `3f9da6a7…`, fixture `a9c4e9ec…`). The control mode passed `activation-keeps-running-evaluation` alone (two runs), and then all 19 controls (80 runs, exit 0, 20:48) with the changed manifest.
Part times in seconds by runner elapsed time: multiprocess `documents-lifecycle` 36.2 to 36.5 (was 36.4 to 36.5), `documents-failures` 25.9, `frames` 57.5 to 57.6, `frame-paths` 59.0 to 59.1, `processes-core` 22.8, and `processes-nested` 39.6 to 39.7, each against an 80-second fixture deadline. Single-process `documents-lifecycle` 5.6 to 5.7 (was 5.7 to 5.9), `documents-failures` 5.6 to 5.7, `frames` 16.3 to 16.4, and `frame-paths` 16.8, each against 30. All 26 runner tests passed.

The [frame discarded result failure evidence](../experiments/phase3/document-frame-discarded-javascript-url-failure-evidence-2026-12-09.json) records the previous checkpoint, from `be17409`. The engine patch is unchanged (hash `bb0ebd07…`). The fixture, the runner, its tests, and the control manifest changed.
It adds one shared case in `frame-paths`, `frame-javascript-url-discarded-failure`, for a cross-site frame's `javascript:` URL result that the engine discards before a failure of the frame's event loop, and records no new control: the existing `discard-keeps-javascript-result` has a third run for it. See [Discarded JavaScript URL entry in a frame's failure path](#discarded-javascript-url-entry-in-a-frames-failure-path). The runner expects 23 cases in `frame-paths` (was 22), 117 in single-process mode (was 116), and 202 in multiprocess mode (was 201).
The native runs passed on the host in three repeats of each mode, on the final build (binary `e3920229…`, fixture `cff11067…`), which orders the failure with two pings. The control mode passed over all 18 controls (78 runs) with the changed manifest on the first build (fixture `de83f1d9…`, with a 100-millisecond settle in place of the pings), and `discard-keeps-javascript-result` alone passed again on the final build.
Part times in seconds by runner elapsed time: multiprocess `documents-lifecycle` 36.4 to 36.5, `documents-failures` 25.9, `frames` 57.6, `frame-paths` 58.9 to 59.1 (was 56.6 to 56.7), `processes-core` 22.8 to 22.9, and `processes-nested` 39.6 to 39.7, each against an 80-second fixture deadline. Single-process `documents-lifecycle` 5.7 to 5.9, `documents-failures` 5.6, `frames` 16.3 to 16.4, and `frame-paths` 16.8 to 16.9 (was 16.4 to 16.5), each against 30. All 26 runner tests passed.

The [discarded result failure evidence](../experiments/phase3/document-discarded-javascript-url-failure-evidence-2026-12-09.json) records an earlier checkpoint, from `3ea68d4`. The engine patch is unchanged (hash `bb0ebd07…`). The fixture, the runner, its tests, and the control manifest changed.
It adds one shared case in `frames`, `javascript-url-discarded-failure`, for a top-level `javascript:` URL result that the engine discards before a failure of the view, and records no new control: the existing `discard-keeps-javascript-result` has a second run for it. See [Discarded JavaScript URL entry in a failure path](#discarded-javascript-url-entry-in-a-failure-path). The runner expects 23 cases in `frames` (was 22), 116 in single-process mode (was 115), and 201 in multiprocess mode (was 200).
The native runs passed on the host in three repeats of each mode, on one build (binary `9ebdd031…`, fixture `5b42c93d…`). The control mode passed over all 18 controls (76 runs) with the changed fixture and manifest.
Part times in seconds by runner elapsed time: multiprocess `documents-lifecycle` 35.6 to 36.2, `documents-failures` 25.7 to 25.9, `frames` 57.4 to 57.6 (was 55.6), `frame-paths` 56.6 to 56.7, `processes-core` 22.8, and `processes-nested` 39.6 to 39.8, each against an 80-second fixture deadline. Single-process `documents-lifecycle` 5.6, `documents-failures` 5.6, `frames` 16.3 (was 16.1 to 16.2), and `frame-paths` 16.4 to 16.5, each against 30. All 26 runner tests passed.

The [frame evicted result evidence](../experiments/phase3/document-frame-evicted-javascript-url-evidence-2026-12-09.json) records an earlier checkpoint, from `c4833d6`. The engine patch is unchanged (hash `bb0ebd07…`). The fixture, the runner, its tests, and the control manifest changed.
It adds one shared case in `frame-paths`, `frame-javascript-url-evicted-entry`, for a cross-site frame's `javascript:` URL result that history eviction closes, and records no new control: the existing `eviction-keeps-javascript-result` has a second run for it. See [Evicted JavaScript URL entry in a frame](#evicted-javascript-url-entry-in-a-frame). The runner expects 22 cases in `frame-paths` (was 21), 115 in single-process mode (was 114), and 200 in multiprocess mode (was 199).
The native runs passed on the host in three repeats of each mode, on one build (binary `29abe623…`, fixture `47eb6074…`). The control mode passed over all 18 controls (74 runs) with the changed fixture and manifest.
Part times in seconds by runner elapsed time: multiprocess `documents-lifecycle` 36.2 to 36.5, `documents-failures` 26.0, `frames` 55.6, `frame-paths` 56.8 to 56.9 (was 56.5 to 57.0), `processes-core` 22.7 to 22.8, and `processes-nested` 39.5 to 39.6, each against an 80-second fixture deadline. Single-process `documents-lifecycle` 5.6 to 5.8, `documents-failures` 5.5 to 5.6, `frames` 16.1 to 16.2, and `frame-paths` 16.4 to 16.5 (was 16.1 to 16.2), each against 30. All 26 runner tests passed.

The [discarded popup entry evidence](../experiments/phase3/document-inherited-discarded-entry-evidence-2026-12-09.json) records an earlier checkpoint, from `0b7cfe1`. The engine patch is unchanged (hash `bb0ebd07…`). The fixture, the runner, and its tests changed.
It adds one shared case in `documents-lifecycle`, `inherited-sandbox-discarded-entry`, for a popup's top-level page that the engine discards, and records one control. See [Discarded popup entry](#discarded-popup-entry). The runner expects 49 cases in `documents-lifecycle` (was 48), 114 in single-process mode (was 113), and 199 in multiprocess mode (was 198).
The native runs passed on the host in three repeats of each mode, on one build (binary `0922b2b5…`, fixture `b84f26a3…`). The control mode ran the new control and the three other `documents-lifecycle` controls (4 of 4 passed, 12 runs). A child frame's navigation of the top-level document could not be produced from a child in another event loop in Servo 0.7.0 by source reading, so it was not chosen (see the evidence).
Part times in seconds by runner elapsed time: multiprocess `documents-lifecycle` 36.4 to 37.0 (was 35.4 to 35.9, so the case added about 1.1), `documents-failures` 25.9 to 26.1, `frames` 55.6 to 56.4, `frame-paths` 56.5 to 57.0, `processes-core` 22.7 to 22.8, and `processes-nested` 39.6 to 39.8, each against an 80-second fixture deadline. Single-process `documents-lifecycle` 5.65 to 5.68, `documents-failures` 5.6, `frames` 16.1 to 16.2, and `frame-paths` 16.1 to 16.2, each against 30. All 26 runner tests passed.

The [kill during page script evidence](../experiments/phase3/document-kill-during-page-script-evidence-2026-12-09.json) records an earlier checkpoint, from `f0f60f8`. The engine patch is unchanged (hash `bb0ebd07…`). The fixture, the runner, and its tests changed.
It adds one multiprocess case in `processes-core`, `content-process-kill-during-page-script`, for a forced kill of a content process while a page timer's loop runs, and records no control. See [Kill during page script](#kill-during-page-script). The runner expects 38 cases in `processes-core` (was 37), 113 in single-process mode (unchanged), and 198 in multiprocess mode (was 197).
The native runs passed on the host in three repeats of each mode, on one build (binary `67edbad4…`, fixture `8775637b…`). The control mode passed over all 17 controls (70 runs) with the changed fixture.
Part times in seconds by runner elapsed time: multiprocess `documents-lifecycle` 35.4 to 35.9, `documents-failures` 25.8 to 26.0, `frames` 55.3 to 55.6, `frame-paths` 56.3 to 56.5, `processes-core` 22.7 (was 21.7 to 21.8, so the case added about 0.9), and `processes-nested` 39.5 to 39.6, each against an 80-second fixture deadline. Single-process `documents-lifecycle` 5.5, `documents-failures` 5.5 to 5.6, `frames` 16.0 to 16.1, and `frame-paths` 16.2, each against 30. All 26 runner tests passed.

The [kill before close evidence](../experiments/phase3/document-kill-close-race-evidence-2026-12-07.json) records an earlier checkpoint, from `7dc3d04`. The engine patch is unchanged (hash `bb0ebd07…`). The fixture, the runner, and its tests changed.
It adds two multiprocess cases in `processes-core`, `shared-process-kill-close-race` and `shared-process-kill-late-close`, for a close of a view after the host killed the shared child, and records no control. See [Kill before close](#kill-before-close). The runner expects 37 cases in `processes-core` (was 35), 113 in single-process mode (unchanged), and 197 in multiprocess mode (was 195).
The native runs passed on the host in three repeats of each mode, on one build (binary `f48ec619…`, fixture `984a7954…`). The control mode ran over all 17 controls with the changed fixture (result in the handoff).
Part times in seconds by runner elapsed time: multiprocess `documents-lifecycle` 35.3 to 35.7, `documents-failures` 25.7 to 25.9, `frames` 55.1 to 55.6, `frame-paths` 56.2 to 56.3, `processes-core` 21.7 to 21.8 (was 20.6, so the two cases added about 1.2), and `processes-nested` 39.3 to 39.4, each against an 80-second fixture deadline. Single-process `documents-lifecycle` 5.5 to 8.3, `documents-failures` 5.5 to 5.6, `frames` 16.1 to 16.2, and `frame-paths` 16.1 to 16.2, each against 30. All 26 runner tests passed.

The [kill during JavaScript evidence](../experiments/phase3/document-kill-during-javascript-evidence-2026-12-07.json) records the previous checkpoint, from `b6ff81f`. The engine patch is unchanged (hash `bb0ebd07…`). The fixture, the runner, and its tests changed.
It adds one multiprocess case in `processes-core`, `content-process-kill-during-javascript`, for a forced kill of a content process while it runs a host evaluation's loop, and records no control. See [Kill during JavaScript execution](#kill-during-javascript-execution). The runner expects 35 cases in `processes-core` (was 34), 113 in single-process mode (unchanged), and 195 in multiprocess mode (was 194).
The native runs passed on the host in three repeats of each mode, on one build (binary `6375fbed…`, fixture `93d4dcb6…`). The control mode passed over all 17 controls (70 runs) with the changed fixture.
Part times in seconds by runner elapsed time: multiprocess `documents-lifecycle` 35.3 to 35.6, `documents-failures` 25.6 to 25.7, `frames` 55.0 to 55.2, `frame-paths` 55.9 to 56.1, `processes-core` 20.6 (was 20.1 to 20.2, so the case added about 0.4 to 0.5), and `processes-nested` 39.3, each against an 80-second fixture deadline. Single-process `documents-lifecycle` 5.4 to 8.3, `documents-failures` 5.6, `frames` 16.0 to 16.1, and `frame-paths` 16.1 to 16.2, each against 30. The runner took 2:20 and 11:45 of wall time, and the control mode 19:40. All 26 runner tests passed.

The [frame third-site result evidence](../experiments/phase3/document-frame-nested-third-javascript-url-evidence-2026-12-06.json) records this checkpoint, from `f978b30`. The engine patch is unchanged (hash `bb0ebd07…`). The fixture, the runner, and its tests changed.
It adds one shared case in `frame-paths`, `frame-javascript-url-nested-third-failure`, for a `javascript:` URL result in a cross-site frame, where the result has a frame of its own whose navigation goes to a third site, and records no control. See [JavaScript URL result in a frame whose own frame navigates to a third site](#javascript-url-result-in-a-frame-whose-own-frame-navigates-to-a-third-site). The runner expects 21 cases in `frame-paths` (was 20), 113 in single-process mode (was 112), and 194 in multiprocess mode (was 193).
The native runs passed on the host in three repeats of each mode, with 113 and 194 cases, on one build (binary `80f048f9…`, fixture `058de7f5…`). The control mode passed over all 17 controls (70 runs) with the changed fixture. The build used the worktree's own target directory.
Part times in seconds by runner elapsed time: single-process `documents-lifecycle` 5.6 to 5.7, `documents-failures` 5.6 to 5.7, `frames` 16.1 to 16.2, `frame-paths` 16.2 to 16.3 (was 15.5). Multiprocess `documents-lifecycle` 36.6 to 36.7, `documents-failures` 26.2 to 26.3, `frames` 56.1 to 56.3, `frame-paths` 57.1 to 57.2 (was 53.7), `processes-core` 20.1 to 20.2, and `processes-nested` 39.8 to 40.0, each against an 80-second fixture deadline (30 in single-process mode). The case added about 3.4 seconds to multiprocess `frame-paths`. The runner took 2:19 and 11:57 of wall time, and the control mode 19:50.
All 26 runner tests passed.

The [popup crash origin evidence](../experiments/phase3/document-popup-crash-origin-evidence-2026-12-06.json) records this checkpoint, from `8bf9dc4`. The engine patch changed (hash `bb0ebd07…`, was `e52b0070…`): a top-level crash load at `about:blank` takes no source origin, so a popup's crash document there has the origin `null`. The fixture changed. The runner and its tests did not.
`javascript-url-blank-failure` and its exit and kill variants now require the origin `null` (`BLANK_CRASH_KEEPS_OPENER_ORIGIN` is `false`). One control is recorded, and a `window.opener` observation. See [Opaque origin of the popup's crash document](#opaque-origin-of-the-popups-crash-document). The case counts are unchanged: 112 in single-process mode and 193 in multiprocess mode.
The native runs passed on the host in three repeats of each mode, with 112 and 193 cases, on one build (binary `9f4adb25…`, fixture `58fc5cbc…`). The build used the worktree's own target directory.
Part times in seconds by runner elapsed time: single-process `documents` 8.9 to 11.6, `frames` 15.4 to 15.6, `frame-paths` 15.1 to 15.2. Multiprocess `documents` 59.2 to 59.4, `frames` 54.1, `frame-paths` 52.2 to 52.4, `processes` 58.5 to 58.6, each against an 80-second fixture deadline (30 in single-process mode). No case was added. The runner took 2:10 and 11:20 of wall time.
All 12 runner tests passed.

The [frame javascript: URL discard evidence](../experiments/phase3/document-frame-javascript-url-discard-evidence-2026-12-06.json) records this checkpoint, from `82c34c6`. The engine patch changed (hash `e52b0070…`, was `d96a08f5…`): history eviction and document discard drop a `javascript:` URL result from the entry's load data. The fixture, the runner, and its tests changed.
`javascript-url-evicted-entry` now requires that back does not render the result again (`EVICTED_RESULT_RENDERS_AGAIN` is `false`), and one shared case in `frame-paths`, `frame-javascript-url-discarded-entry`, covers a discarded result in a cross-site frame. Two controls are recorded. See [Evicted JavaScript URL entry](#evicted-javascript-url-entry) and [Discarded JavaScript URL entry](#discarded-javascript-url-entry). The runner expects 20 cases in `frame-paths` (was 19), 112 in single-process mode (was 111), and 193 in multiprocess mode (was 192).
The native runs passed on the host in three repeats of each mode, with 112 and 193 cases, on one build (binary `908ffdc7…`, fixture `634d371e…`). The build used the worktree's own target directory.
Part times in seconds by runner elapsed time: single-process `documents` 8.9 to 11.5, `frames` 15.5 to 15.6, `frame-paths` 15.0 to 15.1 (was 14.8). Multiprocess `documents` 59.7, `frames` 54.5 to 54.6, `frame-paths` 52.7 to 52.8 (was 52.5 to 52.6), `processes` 58.2 to 58.3, each against an 80-second fixture deadline (30 in single-process mode). The new case added about 0.2 seconds to multiprocess `frame-paths` and about 0.3 to single-process `frame-paths`.
All 12 runner tests passed.

The [frame sandboxed discard evidence](../experiments/phase3/document-frame-sandboxed-discard-evidence-2026-12-06.json) records this checkpoint, from `dd45f40`. The engine patch changed (hash `d96a08f5…`, was `8e266d89…`): a rebuilt frame history entry keeps its stored sandboxing flags. The fixture, the runner, and its tests changed.
It adds one shared case in `frame-paths`, `frame-sandboxed-discarded-entry`, for a sandboxed frame's page that the engine discards because of an `unload` listener, and records one control. See [Discarded sandboxed frame entry](#discarded-sandboxed-frame-entry). The runner expects 19 cases in `frame-paths` (was 18), 111 in single-process mode (was 110), and 192 in multiprocess mode (was 191).
The native runs passed on the host in three repeats of each mode, with 111 and 192 cases, on one build (binary `3dd153ee…`, fixture `a2fc957d…`). The build used the worktree's own target directory.
Part times in seconds by runner elapsed time: single-process `documents` 8.8 to 11.7, `frames` 15.5, `frame-paths` 14.8 (was 15.1). Multiprocess `documents` 58.8 to 60.2, `frames` 54.3 to 55.8, `frame-paths` 52.5 to 52.6 (was 54.2), `processes` 58.0 to 58.7, each against an 80-second fixture deadline (30 in single-process mode). Every part was faster than at the previous checkpoint, so the case's own cost is not separable from host variation. The runner took 2:08 and 11:25 of wall time.
All 12 runner tests passed.

The [frame sandboxed history evidence](../experiments/phase3/document-frame-sandboxed-history-evidence-2026-12-06.json) records this checkpoint, from `2d04c3f`. The engine patch is unchanged (hash `8e266d89…`). The fixture, the runner, and its tests changed.
It adds one shared case in `frame-paths`, `frame-sandboxed-history-failure`, for a cross-site frame with `sandbox='allow-scripts'` after its second page's event loop failed, and records one control and one trial. See [Sandboxed frame after crash recovery](#sandboxed-frame-after-crash-recovery). The runner expects 18 cases in `frame-paths` (was 17), 110 in single-process mode (was 109), and 191 in multiprocess mode (was 190).
The native runs passed on the host in three repeats of each mode, with 110 and 191 cases, on one build (binary `5205fc9c…`, fixture `252979b8…`). The build used the worktree's own target directory.
Part times in seconds by runner elapsed time: single-process `documents` 9.1 to 9.2, `frames` 16.0 to 16.1, `frame-paths` 15.1 (was 14.5). Multiprocess `documents` 61.3 to 62.0, `frames` 56.7 to 56.9, `frame-paths` 54.2 (was 51.5), `processes` 58.8 to 59.0, each against an 80-second fixture deadline (30 in single-process mode). The case added about 2.7 seconds to multiprocess `frame-paths`. The runner took 2:09 and 11:43 of wall time.
All 12 runner tests passed.

The [frame result with a cross-site frame evidence](../experiments/phase3/document-frame-nested-cross-javascript-url-evidence-2026-12-06.json) records this checkpoint, from `361db32`. The engine patch is unchanged (hash `8e266d89…`). The fixture, the runner, and its tests changed.
It adds one shared case in `frame-paths`, `frame-javascript-url-nested-cross-failure`, for a `javascript:` URL result in a cross-site frame, where the result has a frame of its own whose navigation goes cross-site, and records one control. See [JavaScript URL result in a frame whose own frame navigates cross-site](#javascript-url-result-in-a-frame-whose-own-frame-navigates-cross-site). The runner expects 17 cases in `frame-paths` (was 16), 109 in single-process mode (was 108), and 190 in multiprocess mode (was 189).
The native runs passed on the host in three repeats of each mode, with 109 and 190 cases, on the first build (binary `25bdb2b7…`). A review removed a debug print and extended a guard, so the final build (binary `a1ee434d…`, fixture `0115c853…`) ran the direct multiprocess `frame-paths` part and the runner once in each mode, and passed. The timings below are from the first build's three repeats, and the final build's single repeats matched them (single-process `frame-paths` 14.5, multiprocess `frame-paths` 51.5, `frames` 56.9, `documents` 62.1, `processes` 59.1). The build used the worktree's own target directory.
Part times in seconds by runner elapsed time: single-process `documents` 9.2 to 12.0, `frames` 16.2, `frame-paths` 14.5 (was 13.7 to 13.8). Multiprocess `documents` 61.8 to 62.1, `frames` 57.0, `frame-paths` 51.5 (was 48.1 to 48.6), `processes` 59.2 to 59.3, each against an 80-second fixture deadline. The case added about 3 seconds to multiprocess `frame-paths`. The runner took 2:10 and about 11:37 of wall time.
All 12 runner tests passed.

The [frame about:blank history evidence](../experiments/phase3/document-frame-about-history-javascript-url-evidence-2026-12-06.json) records this checkpoint, from `ea9a582`. The engine patch is unchanged (hash `8e266d89…`). The fixture, the runner, and its tests changed.
It adds one shared case in `frames`, `javascript-url-frame-about-history-failure`, for a `javascript:` URL result at a same-site frame's navigated `about:blank` that is an inactive entry of the frame's history, and records one control. See [JavaScript URL result at a same-site frame's navigated about:blank](#javascript-url-result-at-a-same-site-frames-navigated-aboutblank). The runner expects 22 cases in `frames` (was 21), 108 in single-process mode (was 107), and 189 in multiprocess mode (was 188).
The native runs passed on the host in three repeats of each mode, with 108 and 189 cases. The binary hash is `e8bda4ad…`, the baseline build of the unchanged patch and the final fixture, built before the control builds. The build used the worktree's own target directory.
Part times in seconds by runner elapsed time: single-process `documents` 9.1 to 9.2, `frames` 16.0 to 16.1 (was 15.0), `frame-paths` 13.7 to 13.8. Multiprocess `documents` 60.5 to 61.9, `frames` 56.4 to 56.9 (was 52.0), `frame-paths` 48.1 to 48.6, `processes` 59.1 to 59.2, each against an 80-second fixture deadline. The case added about 4.4 seconds to multiprocess `frames`. The runner took 2:04 and 11:24 of wall time.
All 12 runner tests passed.

The [frame history result evidence](../experiments/phase3/document-frame-history-javascript-url-evidence-2026-12-05.json) records this checkpoint, from `92d0939`. The engine patch is unchanged (hash `8e266d89…`). The fixture, the runner, and its tests changed.
It adds one shared case in `frames`, `javascript-url-frame-history-failure`, for a `javascript:` URL result that is an inactive entry of a same-site frame's history, and records one control. See [JavaScript URL result in a same-site frame's history](#javascript-url-result-in-a-same-site-frames-history). The runner expects 21 cases in `frames` (was 20), 107 in single-process mode (was 106), and 188 in multiprocess mode (was 187).
The native runs passed on the host in three repeats of each mode, with 107 and 188 cases. The binary hash is `4118ff59…`, the baseline build of the unchanged patch and the final fixture, built before the control builds. The build used the worktree's own target directory.
Part times in seconds by log span: single-process `documents` 9, `frames` 14 to 15, `frame-paths` 13. Multiprocess `documents` 60, `frames` 50 to 51 (was 48), `frame-paths` 46 to 47, `processes` 59 (was 58 to 59), each against an 80-second fixture deadline. The case added about 3 seconds to `frames`. The runner took 2:04 and 11:06 of wall time.
All 12 runner tests passed.

The [frame blank result evidence](../experiments/phase3/document-frame-blank-javascript-url-evidence-2026-12-05.json) records this checkpoint, from `c48bc60`. The engine patch is unchanged (hash `8e266d89…`). The fixture, the runner, and its tests changed.
It adds one shared case in `frames`, `javascript-url-frame-blank-failure`, for a `javascript:` URL result at a frame's initial `about:blank`, and records no control. See [JavaScript URL result at a frame's initial about:blank](#javascript-url-result-at-a-frames-initial-aboutblank). The runner expects 20 cases in `frames` (was 19), 106 in single-process mode (was 105), and 187 in multiprocess mode (was 186).
The native runs passed on the host in three repeats of each mode, with 106 and 187 cases. The binary hash is `b3e671cf…`, the baseline build of the unchanged patch. The build used the worktree's own target directory.
Part times in seconds by log span: single-process `documents` 9, `frames` 13, `frame-paths` 12 to 13. Multiprocess `documents` 59 to 60, `frames` 48 (was 45), `frame-paths` 46, `processes` 58 to 59 (was 58), each against an 80-second fixture deadline. The case added about 3 seconds to `frames`. The runner took 2:01 and 10:55 of wall time.
All 12 runner tests passed.

The [frame result with a frame of its own evidence](../experiments/phase3/document-frame-nested-javascript-url-evidence-2026-12-05.json) records this checkpoint, from `38b3b61`. The engine patch is unchanged (hash `8e266d89…`). The fixture, the runner, and its tests changed.
It adds one shared case in `frame-paths` for a `javascript:` URL result in a cross-site frame, where the result has a frame of its own that navigates, and records three controls. See [JavaScript URL result in a frame, with a frame of its own](#javascript-url-result-in-a-frame-with-a-frame-of-its-own). The runner expects 16 cases in `frame-paths` (was 15), 105 in single-process mode (was 104), and 186 in multiprocess mode (was 185).
The native runs passed on the host in three repeats of each mode, with 105 and 186 cases. The binary hash is `921dc875…`. The build used the worktree's own target directory.
Part times in seconds by log span: single-process `documents` 9, `frames` 12 to 13, `frame-paths` 12 to 13. Multiprocess `documents` 59 to 60, `frames` 45, `frame-paths` 46 (was 43), `processes` 58 (was 57), each against an 80-second fixture deadline. A direct run of multiprocess `frame-paths` took 47.1 seconds of wall time. The runner took 1:55 and 10:44 of wall time.
All 12 runner tests passed.

The [navigated nested frame evidence](../experiments/phase3/document-nested-frame-navigated-javascript-url-evidence-2026-12-03.json) records this checkpoint, from `ecbfc68`. The engine patch is unchanged (hash `8e266d89…`). The fixture, the runner, and its tests changed.
It adds two shared cases in `frames` and four process cases in `processes` for a top-level `javascript:` URL result whose frame navigates to a second page after it loads, and records one control. See [JavaScript URL result whose frame navigates](#javascript-url-result-whose-frame-navigates). The runner expects 19 cases in `frames` (was 17), 81 in `processes` (was 77), 104 in single-process mode (was 102), and 185 in multiprocess mode (was 179).
The native runs passed on the host in three repeats of each mode, with 104 and 185 cases. The binary hash is `c1813972…`. The build used the worktree's own target directory.
Part times in seconds by log span: single-process `documents` 8 to 9, `frames` 11 to 12 (was 10), `frame-paths` 12. Multiprocess `documents` 60, `frames` 45 (was 40), `frame-paths` 43, `processes` 57 (was 53), each against an 80-second fixture deadline. Direct runs of `processes` took 62.7 seconds of wall time with the first build and 57.8 with the final binary (59 at the previous checkpoint), and of `frames` 50.7 and 45.5 (39.7 before). The runner took 1:52 and 10:32 of wall time.
All 12 runner tests passed.

The [nested frame evidence](../experiments/phase3/document-nested-frame-javascript-url-evidence-2026-12-03.json) records this checkpoint, from `31d5f9c`. The engine patch is unchanged (hash `8e266d89…`). The fixture, the runner, and its tests changed.
It adds two shared cases in `frames` and four process cases in `processes` for a top-level `javascript:` URL result with a frame of its own, and records two controls. See [JavaScript URL result with a frame of its own](#javascript-url-result-with-a-frame-of-its-own). The runner expects 17 cases in `frames` (was 15), 77 in `processes` (was 73), 102 in single-process mode (was 100), and 179 in multiprocess mode (was 173).
The native runs passed on the host in three repeats of each mode, with 102 and 179 cases. The binary hash is `ff70c659…`. The build used the worktree's own target directory.
Part times in seconds by log span: single-process `documents` 8 to 9, `frames` 10, `frame-paths` 12. Multiprocess `documents` 60, `frames` 40 (was 35), `frame-paths` 43, `processes` 53 (was 51 to 52), each against an 80-second fixture deadline. A direct run of `processes` took 59 seconds of wall time. The runner took 1:44 and 10:02 of wall time.
All 12 runner tests passed.

The [blank result evidence](../experiments/phase3/document-blank-javascript-url-evidence-2026-12-03.json) records this checkpoint, from `aea1577`. The engine patch is unchanged (hash `8e266d89…`). The fixture, the runner, and its tests changed.
It adds one shared case in `frames`, `javascript-url-blank-failure`, and exit and kill variants in `processes`, for a `javascript:` URL result at a popup's `about:blank`. See [JavaScript URL document at about:blank](#javascript-url-document-at-aboutblank). The runner expects 15 cases in `frames` (was 14), 73 in `processes` (was 71), 100 in single-process mode (was 99), and 173 in multiprocess mode (was 170).
The native runs passed on the host in three repeats of each mode, with 100 and 173 cases. The binary hash is `1c2188f2…`. The worktree had no cached target directory, so the build was cold. The review round repeated the build and the runs with the final fixture.
Multiprocess part times, from log spans in whole seconds because the runner output has no per-part durations: `documents` 60, `frames` 35, `frame-paths` 43, `processes` 51 to 52, each against an 80-second fixture deadline. The runner took 1:46 and 9:46 of wall time.
All 12 runner tests passed.

The [evicted entry evidence](../experiments/phase3/document-evicted-javascript-url-evidence-2026-12-03.json) records this checkpoint, from `3d38169`. The engine patch is unchanged (hash `8e266d89…`). The fixture, the runner, and its tests changed.
It adds one shared case in `frames`, `javascript-url-evicted-entry`, for a `javascript:` URL result that history eviction closes. Back renders the result again, so the case asserts that current behavior as a recorded baseline. The owner decided on 2026-12-06 that eviction and discard must drop the result (see the [Phase 3 plan](phase-3-plan.md#recorded-decisions-2026-12-06)). See [Evicted JavaScript URL entry](#evicted-javascript-url-entry). The runner expects 14 cases in `frames` (was 13), 99 in single-process mode (was 98), and 170 in multiprocess mode (was 169).
The native runs passed on the host in three repeats of each mode, with 99 and 170 cases. The binary hash is `60602da3…`. The build used the main checkout's cached target directory.
Part times in seconds: single-process `documents` 9.1 to 9.5, `frames` 10.3 to 10.6, `frame-paths` 14.3 to 14.8. Multiprocess `documents` 61.4 to 61.7, `frames` 33.9 to 34.0 (was 33.3 to 33.4), `frame-paths` 45.3 to 45.4, `processes` 52.5 to 52.8, each against an 80-second fixture deadline. The runner took 1:51 and 9:49 of wall time.
`documents` gained no case. Its time is 1.3 seconds above the previous checkpoint's, and `frame-paths`, which also gained nothing, rose by about 0.9 seconds, so the cause is probably the host, not the change. The new case added about 0.6 seconds to multiprocess `frames`.
All 12 runner tests passed.

The [frame history evidence](../experiments/phase3/document-frame-javascript-history-evidence-2026-12-02.json) records this checkpoint, from `82dd7a9`. The engine patch is unchanged (hash `8e266d89…`). The fixture, the runner, and its tests changed.
It adds two shared cases in `frames` and four process cases in `processes` for a `javascript:` URL entry in a frame's history, and records two negative controls. See [Frame history with a JavaScript URL entry](#frame-history-with-a-javascript-url-entry). The runner expects 13 cases in `frames` (was 11), 71 in `processes` (was 67), 98 in single-process mode (was 96), and 169 in multiprocess mode (was 163).
The native runs passed on the host in three repeats of each mode, with 98 and 169 cases. The binary hash is `06ef4fe9…`. The build used the main checkout's cached target directory.
Part times in seconds: single-process `documents` 9.1 to 9.4, `frames` 10.2 to 10.3, `frame-paths` 13.0 to 13.1. Multiprocess `documents` 60.1 to 60.3, `frames` 33.3 to 33.4 (was 27.8 to 28.3), `frame-paths` 44.5, `processes` 52.7 to 52.8 (was 49.1 to 49.6), each against an 80-second fixture deadline. The runner took 1:45 and 9:40 of wall time.
`documents` gained no case and no time. The new cases added about 5 seconds to multiprocess `frames` and about 3 seconds to `processes`.
All 12 runner tests passed.

The [interruption host work evidence](../experiments/phase3/document-interruption-host-work-evidence-2026-12-02.json) records this checkpoint, from `da4b55a`. The engine patch is unchanged (hash `8e266d89…`). The fixture, the runner, and its tests changed.
It adds two shared cases for the owner's 2026-11-30 interruption decision and records one negative control. See [Interruption of host-bound work](#interruption-of-host-bound-work). The runner expects 70 cases in `documents`, 96 in single-process mode, and 163 in multiprocess mode. `processes` stays at 67.
The native runs passed on the host in three repeats of each mode, with 96 and 163 cases. The binary hash is `049be2fb…`. The build used the main checkout's cached target directory.
Part times in seconds: single-process `documents` 9.1 to 11.6, `frames` 8.9 to 10.7, `frame-paths` 13.0. Multiprocess `documents` 60.0 to 60.5, `frames` 27.8 to 28.3, `frame-paths` 44.4 to 44.7, `processes` 49.1 to 49.6, each against an 80-second fixture deadline. The two cases added no measurable time to `documents`. The runner took 1:45 and 9:14 of wall time.
All 12 runner tests passed.

The [inherited sources evidence](../experiments/phase3/document-inherited-sources-evidence-2026-12-01.json) records this checkpoint, from `2b0288a`. The engine patch is unchanged (hash `8e266d89…`). The fixture, the runner, and its tests changed.
It adds fixtures for a popup from a `target=_blank` link in a sandboxed frame and for a popup from a document with a CSP `sandbox` directive, and records one negative control for each. See [link and CSP sources](#link-and-content-security-policy-sources). The runner expects 68 cases in `documents`, 67 in `processes`, 94 in single-process mode, and 161 in multiprocess mode.
The native runs passed on the host in three repeats of each mode, with 94 and 161 cases. The binary hash is `9430a53d…`. The build used the main checkout's cached target directory.
Part times in seconds: single-process `documents` 9.0 to 11.3, `frames` 8.9 to 9.0, `frame-paths` 13.0. Multiprocess `documents` 60.1 to 60.5, `frames` 28.0 to 28.1, `frame-paths` 44.7 to 44.8, `processes` 49.3 to 49.4, each against an 80-second fixture deadline. The runner took 1:43 and 9:15 of wall time.
All 12 runner tests passed.

The [frame load data evidence](../experiments/phase3/document-frame-javascript-load-data-evidence-2026-12-01.json) records this checkpoint, from `ccf322c`. The engine patch changed. Its hash became `8e266d89…`. The fixture changed. The runner, its tests, and the case counts (88 and 151) did not.
It adds the [load data probe](#the-load-data-probe) and its assertions in the three frame `javascript:` URL cases, and records [the control](#control-for-the-frame-javascript-url-cases) that keeps the result in the frame's crash load data. The control fails the three cases. The full `processes` part stops at the exit variant, and isolated runs of a fixture copy reached the kill variant.
The native runs passed on the host in three repeats of each mode, with 88 and 151 cases. The binary hash is `f0e7a897…`. The build used the main checkout's cached target directory.
Part times in seconds: single-process `documents` 8.3 to 10.7, `frames` 9.0, `frame-paths` 13.0 to 13.2. Multiprocess `documents` 47.1 to 47.3, `frames` 28.5 to 28.6, `frame-paths` 45.6 to 45.9, `processes` 46.5, each against an 80-second fixture deadline. The runner took 1:41 and 8:31 of wall time.
All 12 runner tests passed.

The [sibling controls evidence](../experiments/phase3/document-sibling-controls-evidence-2026-12-01.json) records this checkpoint, from `ab6e37d`. It changes no engine patch, fixture, runner, or test, so the case counts stay at 88 and 151.
It records the owner's 2026-12-01 decision: the sibling edits of the audit are now negative controls of the healthy-sibling cases. See [Recorded controls for the healthy-sibling cases](#recorded-controls-for-the-healthy-sibling-cases).
Each control ran against the frame parts in both modes and in isolated runs that reach the kill variants. The native runs of a fresh unmodified build passed on the host in three repeats of each mode, with 88 and 151 cases.
That build's binary hash is `b10239d0…`, not `ac79a7ec…`. The hash differs, the patch and the checked-in sources hash the same as before, and the cause is not established. All 12 runner tests passed.

The [parent-loop control evidence](../experiments/phase3/document-parent-loop-control-evidence-2026-11-30.json) records this checkpoint, from `9cad031`. It changes no engine patch, fixture, runner, or test, so the case counts stay at 88 and 151, and no native runner run was repeated.
It records a negative control for `frame-parent-loop-pending-failure`, with an isolated run of the case and its exit variant. See [Negative control for the parent-loop case](#negative-control-for-the-parent-loop-case).
The same edit fails earlier cases of each part first. It fails `frame-paths` at `frame-child-navigation-failure`, `frames` at `frame-healthy-pending-navigation-failure`, and `processes` at `frame-healthy-pending-process-exit`, in all runs.
It also records three audit controls for the healthy-sibling cases, and a probe of the frame `javascript:` URL case that no edit fails. See [the controls that follow the parent-loop case](#controls-for-the-cases-that-follow-the-parent-loop-case).
After the controls, a rebuild of the unmodified sources gave the binary hash `ac79a7ec…` again, as in the previous native runs. All 12 runner tests passed.

The [inherited embedder load evidence](../experiments/phase3/document-inherited-embedder-load-evidence-2026-11-30.json) records the previous checkpoint, from `3674898`. The engine patch changed. Its hash became `ec2ebebf…`.
It implements the owner's 2026-11-30 decisions on a popup's inherited sandboxing and on a rebuilt sandboxed entry. See [embedder load and evicted entry](#embedder-load-and-evicted-entry).
The runner and its tests changed. They expect 62 cases in `documents`, 88 in single-process mode, and 151 in multiprocess mode.
The three inherited sandbox cases' detail string changed, because the embedder's next page now keeps the inherited flags.
The runs passed on the host in three repeats of each mode. The build used the main checkout's cached target directory.
Part times in seconds: single-process `documents` 8.3 to 10.9, `frames` 8.9, `frame-paths` 13.0 to 13.1. Multiprocess `documents` 45.9 to 46.2, `frames` 27.8 to 28.0, `frame-paths` 44.7 to 44.8, `processes` 46.4 to 46.5, each against an 80-second fixture deadline. The runner took 1:41 and 8:23 of wall time.
The first single-process `documents` repeat was slow again. The runner tests did not run during it.
Two negative controls each fail their own new case in all six direct runs. See [embedder load and evicted entry](#embedder-load-and-evicted-entry).

The [frame notice pipelines evidence](../experiments/phase3/document-frame-notice-pipelines-evidence-2026-11-30.json) records the previous checkpoint, from `a7c73bb`. The engine patch changed. Its hash was then `15f8594e…`.
It implements the owner's 2026-11-30 decisions on [two failed pipelines of one frame](#two-failed-pipelines-of-one-frame) and on the [mark of an unresolved path](#frame-path).
The runner and its tests are unchanged, and the case counts stay at 86 and 149. The same-site child navigation cases now require both pipelines in every run.
The runs passed on the host in three repeats of each mode. The build used the main checkout's cached target directory.
Part times in seconds: single-process `documents` 8.0 to 8.1, `frames` 8.8, `frame-paths` 13.0. Multiprocess `documents` 44.2 to 45.1, `frames` 27.4 to 27.8, `frame-paths` 44.4 to 44.8, `processes` 46.5 to 47.0, each against an 80-second fixture deadline. The runner took 1:37 and 8:19 of wall time.
The first single-process `documents` repeat was not slow this time.
One negative control restores the first-seen choice. It edits one copied engine source in its own preparation of the new patch, so that the first pipeline of a frame names it and no pending pipeline is named.
It failed in all six direct runs of the `frame-paths` part, three in each mode, at `frame-child-same-site-navigation-failure`, with the notice's `pending_pipeline_id` empty. Five runs exited with status 1 and one single-process run with signal 11 after the same error.
No fixture can produce the unresolved-root marks, so they have no negative control.

The [frame `javascript:` URL evidence](../experiments/phase3/document-frame-javascript-url-evidence-2026-11-30.json) records this checkpoint, from `1f84b88` with the unchanged patch hash `9f829d18…`.
It adds the [frame `javascript:` URL case](#javascript-url-document-in-a-frame) to `frames`, and its exit and kill variants to `processes`.
The runs passed on the host in three repeats of each mode: 86 cases in single-process mode and 149 in multiprocess mode. The first development run passed. The only later fixture change was a detail string for multiprocess mode.
Part times in seconds: single-process `documents` 8.1 to 10.9, `frames` 8.9 to 9.0, `frame-paths` 12.9 to 13.0. The first single-process `documents` repeat was again the slow one.
Multiprocess `documents` 45.0 to 45.2, `frames` 27.8 to 28.1, `frame-paths` 44.4 to 44.6, `processes` 46.2 to 46.5, each against an 80-second fixture deadline. The runner took 1:40 and 8:19 of wall time.
The new shared case added about 0.5 seconds to the single-process `frames` part and about 3 seconds to the multiprocess one. The two new process cases added about 1.5 seconds to `processes`.
The evidence records no negative control.

The [third-loop sibling evidence](../experiments/phase3/document-sibling-third-loop-evidence-2026-11-30.json) records the previous runs, from `ea5d8c0` with the unchanged patch hash `9f829d18…`.
It adds the [third-loop sibling case](#sibling-frame-with-a-pending-navigation-in-a-third-event-loop) to `frame-paths`, and its exit and kill variants to `processes`.
The runs passed on the host in three repeats of each mode: 85 cases in single-process mode and 146 in multiprocess mode. No fixture change was needed after the first development run.
Part times in seconds: single-process `documents` 8.1 to 8.3, `frames` 8.2 to 8.6, `frame-paths` 12.9 to 13.3.
Multiprocess `documents` 44.8 to 45.9, `frames` 24.9 to 25.5, `frame-paths` 44.2 to 45.8, `processes` 44.7 to 45.1, each against an 80-second fixture deadline. The runner took 1:37 and 8:09 of wall time.
The new shared case added about 0.7 seconds to the single-process `frame-paths` part and about 2 to 3 seconds to the multiprocess one. The two new process cases added about 1.6 to 1.9 seconds to `processes`.
The evidence records no negative control.

The [failed-loop sibling evidence](../experiments/phase3/document-sibling-failed-loop-evidence-2026-11-30.json) records the previous runs, from `c35b826` with the unchanged patch hash `9f829d18…`.
It adds the [failed-loop sibling case](#sibling-frame-with-a-pending-navigation-in-the-failed-event-loop) to `frame-paths`, and its exit and kill variants to `processes`.
The runs passed on the host in three repeats of each mode: 84 cases in single-process mode and 143 in multiprocess mode. No fixture change was needed after the first development run.
They are also the first native runs of the [page timer open](#page-timer-open), [loading child open](#loading-child-open), and [parser-blocking open](#parser-blocking-open) cases. All three passed in both modes.
Part times in seconds: single-process `documents` 8.2, `frames` 8.2 to 8.3, `frame-paths` 12.3 to 12.4.
Multiprocess `documents` 45.7 to 48.2, `frames` 25.2 to 25.6, `frame-paths` 41.9 to 42.6, `processes` 43.0 to 43.2, each against an 80-second fixture deadline. The runner took 1:34 and 8:00 of wall time.
The new shared case added about 0.7 seconds to the single-process `frame-paths` part and about 2 seconds to the multiprocess one. The two new process cases added about 1.6 seconds to `processes`.
No single-process `documents` repeat was slow this time. The first multiprocess `documents` repeat took 48.2 seconds and the other two took 45.7 to 46.0. Light editing ran on the host during that repeat.
The evidence records no negative control.

The [case controls evidence](../experiments/phase3/document-case-controls-evidence-2026-11-29.json) records the previous runs, at the `a42abb5` checkpoint with the patch hash `9f829d18…`.
It adds negative controls for four shared cases. The fixture, runner, and patch are unchanged from `18b4eac`.
Each control edits one copied engine source in its own preparation, after the preparation script applied the final patch. The repository patch was never modified.
Each ran as direct invocations of the `documents` part from a private binary copy, three in each mode, and failed in all six runs with exit status 1:

- The [parser-time open](#parser-time-open) control issues the reset identity before the script nesting guard. It fails at `parser-open-guard` with `Polled evaluation failed: Err(StaleDocument)`.
- The [parser-active open](#parser-active-open) control issues it before the abort. It fails at `parser-active-open-reset` with `Unexpected parser-active reset lifecycle`.
- The [`srcdoc` replacement](#srcdoc-replacement) control sends a top-level activation for a frame's activity change. It fails at `srcdoc-replacement` with `Child replacement changed parent activation`.
- The [cross-origin history](#cross-origin-history-reactivation) control removes the fresh incarnation on reactivation. It fails first at the same-site `history` case. Run alone, the new case fails with `Back revived an old scope`.

In the first three, every earlier `documents` case passes, so the new case is the first to detect the change.
A fresh unmodified preparation then passed the runner on the host in three repeats of each mode: 80 cases in single-process mode and 137 in multiprocess mode.
Part times in seconds: single-process `documents` 6.9 to 9.7, `frames` 7.9 to 8.1, `frame-paths` 11.1 to 11.7. The first single-process `documents` repeat was again the slow one.
Multiprocess `documents` 45.7 to 45.8, `frames` 25.8 to 25.9, `frame-paths` 40.1 to 40.3, `processes` 41.4 to 41.6, each against an 80-second fixture deadline. The runner took 1:29 and 7:48 of wall time.
All 12 runner tests passed.

The [parser-active open evidence](../experiments/phase3/document-parser-active-open-evidence-2026-11-29.json) records the previous runs, from `3071934` with the unchanged patch hash `9f829d18…`.
It adds the [parser-active open](#parser-active-open) case to `documents`. The runs passed on the host in three repeats of each mode: 80 cases in single-process mode and 137 in multiprocess mode.
Part times in seconds: single-process `documents` 7.0 to 9.9, `frames` 8.2 to 8.3, `frame-paths` 11.6 to 11.7. The first single-process `documents` repeat was again the slow one. A direct development run of `documents` preceded the runner.
Multiprocess `documents` 44.0 to 45.2, `frames` 25.2 to 25.7, `frame-paths` 39.2 to 39.5, `processes` 41.2 to 41.3, each against an 80-second fixture deadline. The runner took 1:31 and 7:40 of wall time.
The new case added about 0.4 seconds to the single-process `documents` part and about 0.3 to 1.5 seconds to the multiprocess one. The multiprocess `documents` margin stays about 35 seconds.
The evidence records no negative control.
The [history, `srcdoc`, and open evidence](../experiments/phase3/document-history-srcdoc-open-evidence-2026-11-29.json) records the previous runs, from `539d5b1` with the same patch hash.
They are the first native runs of the [cross-origin history](#cross-origin-history-reactivation), [`srcdoc` replacement](#srcdoc-replacement), and [parser-time open](#parser-time-open) cases.
The runs passed on the host in three repeats of each mode: 79 cases in single-process mode and 136 in multiprocess mode. No fixture change was needed.
Part times in seconds: single-process `documents` 6.6 to 6.7, `frames` 8.2 to 8.4, `frame-paths` 11.6 to 11.7. No single-process repeat was slow this time. A direct development run of `documents` preceded the runner.
Multiprocess `documents` 43.7 to 44.0, `frames` 25.2 to 25.5, `frame-paths` 39.3 to 40.5, `processes` 41.3 to 41.7, each against an 80-second fixture deadline. The runner took 1:27 and 7:39 of wall time.
The three new cases did not measurably lengthen the multiprocess `documents` part, which took 44.0 to 44.1 seconds at the previous checkpoint.
The evidence records no negative control.
The [inherited sandbox evidence](../experiments/phase3/document-inherited-sandbox-evidence-2026-11-29.json) records the previous runs. The engine patch hash changed from `a7e2e8fe…` to `9f829d18…`.
It adds the [inherited sandboxing audit](#inherited-sandboxing-audit): one shared case and two multiprocess cases. The runs passed on the host in three repeats of each mode: 76 cases in single-process mode and 133 in multiprocess mode.
Part times in seconds: single-process `documents` 6.6 to 9.5, `frames` 8.3, `frame-paths` 11.7. The first single-process `documents` repeat was again the slow one.
Multiprocess `documents` 44.0 to 44.1, `frames` 25.4 to 25.6, `frame-paths` 39.6, `processes` 41.7 to 41.8, each against an 80-second fixture deadline. The runner took 1:31 and 7:40 of wall time.
The new case added about 6.7 seconds to the multiprocess `documents` part, which took 37.3 to 37.4 seconds before. The two new process cases added about 1.4 seconds to `processes`.
The evidence records the two negative controls of the audit.
The [three-step process evidence](../experiments/phase3/document-three-step-process-evidence-2026-11-29.json) records the previous runs. The engine patch was unchanged there, with hash `a7e2e8fe…`.
It adds the exit and kill variants of the three-step frame path. The runs passed on the host in three repeats of each mode: 75 cases in single-process mode and 130 in multiprocess mode.
Part times in seconds: single-process `documents` 6.4 to 9.4, `frames` 8.3 to 8.4, `frame-paths` 11.7 to 11.8.
Multiprocess `documents` 37.3 to 37.4, `frames` 25.4 to 25.5, `frame-paths` 39.5 to 39.6, `processes` 40.3 to 40.5, each against an 80-second fixture deadline. The runner took 1:30 and 7:16 of wall time.
The `processes` part took 38.6 to 38.7 seconds before the two new cases. They added about 1.8 seconds, so the margin is about 39 seconds.
The first single-process `documents` repeat took 9.4 seconds and the other two took 6.4. An earlier checkpoint saw the same kind of slow first repeat. Its cause is not established.
The evidence records no negative control.
The [sibling pending evidence](../experiments/phase3/document-sibling-pending-evidence-2026-11-28.json) records the previous runs, which hold the sibling frame case and its exit and kill variants, with 75 and 128 cases.
The [parent-loop process evidence](../experiments/phase3/document-parent-loop-process-evidence-2026-11-28.json) records the previous runs, which hold the exit and kill variants of the parent-loop pending layout, with 74 and 125 cases.
The [parent-loop pending evidence](../experiments/phase3/document-parent-loop-pending-evidence-2026-11-28.json) records the previous runs, which hold the first native runs of the split harness, the three-step case, and the parent-loop pending case, with 123 cases in multiprocess mode.
The [frame path evidence](../experiments/phase3/document-frame-path-evidence-2026-11-28.json) records the earlier runs, source hashes, binary hashes, the two negative controls, and local checks.
Its baseline is `079e3da`; the runs used the working tree that followed it. The engine patch hash changed from `0fb160a5…` to `a7e2e8fe…`.
The [whole-view crash history evidence](../experiments/phase3/document-view-crash-history-evidence-2026-11-28.json) preserves the previous checkpoint, its negative control, and its local checks. Its baseline is `d848856`, and its patch hash is `0fb160a5…`.
The [future-entry parent evidence](../experiments/phase3/document-future-parent-evidence-2026-11-28.json) preserves the previous checkpoint, its negative control, and its local checks. Its baseline is `ebbfabf`.
The [nested failure evidence](../experiments/phase3/document-nested-failure-evidence-2026-11-28.json) preserves the previous checkpoint, its two negative controls, and its local checks. Its baseline is `548a587`.
The [inactive parent evidence](../experiments/phase3/document-inactive-parent-evidence-2026-11-27.json) preserves the previous checkpoint, its four negative controls, and its local checks.
The [dead event loop evidence](../experiments/phase3/document-dead-send-evidence-2026-11-27.json) preserves the previous checkpoint, its negative controls, and its local checks.
The [frame group evidence](../experiments/phase3/document-frame-groups-evidence-2026-11-27.json) preserves the previous checkpoint and its two negative controls.
The [owner decisions evidence](../experiments/phase3/document-owner-decisions-evidence-2026-11-27.json) preserves the previous checkpoint and its three negative controls.
The [frame path evidence](../experiments/phase3/document-frame-paths-evidence-2026-11-27.json) preserves the frame path checkpoint and its two isolation controls.
The [JavaScript URL crash evidence](../experiments/phase3/document-javascript-crash-evidence-2026-11-26.json) preserves the JavaScript URL crash checkpoint and its three negative controls.
The [frame containment evidence](../experiments/phase3/document-frame-containment-evidence-2026-11-26.json) preserves the frame containment checkpoint and its three negative controls.
The [pending frame evidence](../experiments/phase3/document-pending-frame-evidence-2026-11-26.json) preserves the first seventy-eight-case checkpoint, before frame containment.
The [cross-site parsing evidence](../experiments/phase3/document-cross-site-parse-evidence-2026-11-26.json) preserves the fifty-three-case checkpoint.
The [synchronous construction evidence](../experiments/phase3/document-synchronous-evidence-2026-11-26.json) preserves the fifty-case checkpoint and its fixture race.
The [partial response evidence](../experiments/phase3/document-partial-evidence-2026-11-26.json) preserves the forty-four-case checkpoint.
The [crash history evidence](../experiments/phase3/document-crash-history-evidence-2026-11-26.json) preserves the fifty-two-case checkpoint and its negative control.
That checkpoint's summary marker still reported fifty-one cases. The runner now rejects a stale summary count.
The [crash page evidence](../experiments/phase3/document-crash-page-evidence-2026-11-26.json) preserves the fifty-one-case crash page checkpoint and its two negative controls.
The [recovery evidence](../experiments/phase3/document-recovery-evidence-2026-11-24.json) preserves the first fifty-one-case checkpoint and its two negative controls.
The [construction evidence](../experiments/phase3/document-construction-evidence-2026-11-24.json) preserves the forty-six-case multiprocess checkpoint.
The [shared-process evidence](../experiments/phase3/document-shared-evidence-2026-11-24.json) preserves the forty-four-case multiprocess checkpoint and its negative control.
The [backend evidence](../experiments/phase3/document-backend-evidence-2026-11-24.json) preserves the forty-case multiprocess checkpoint and both backend loss controls.
The [kill evidence](../experiments/phase3/document-kill-evidence-2026-11-24.json) preserves the first forty-case multiprocess checkpoint.
The [process evidence](../experiments/phase3/document-process-evidence-2026-11-24.json) preserves the thirty-nine-case multiprocess checkpoint.
The [interruption evidence](../experiments/phase3/document-interruption-evidence-2026-11-24.json) preserves the first thirty-eight-case checkpoint and its earlier cancellation baseline.
The [cancellation evidence](../experiments/phase3/document-cancellation-evidence-2026-11-24.json) preserves the thirty-four-case checkpoint.
The [delegate evidence](../experiments/phase3/document-delegate-evidence-2026-11-24.json) preserves the thirty-one-case checkpoint.
The [callback evidence](../experiments/phase3/document-callback-evidence-2026-11-24.json) preserves the twenty-seven-case checkpoint.
The [cleanup evidence](../experiments/phase3/document-cleanup-evidence-2026-11-23.json) preserves the twenty-two-case checkpoint.
The [audit evidence](../experiments/phase3/document-audit-evidence-2026-11-23.json) preserves the nineteen-case checkpoint.
The [lifecycle evidence](../experiments/phase3/document-lifecycle-evidence-2026-11-23.json) preserves the sixteen-case checkpoint.
The [earlier evidence](../experiments/phase3/document-scope-evidence-2026-11-22.json) preserves the nine-case checkpoint before lifecycle notifications.
That earlier checkpoint retained identities across history activation. The current prototype deliberately changes that policy.

The frame path evidence predates the harness split. Its `frames` part contains all 20 shared frame cases.

All seventy-two shared cases passed in three single-process runs on macOS arm64 with software rendering.
All one hundred twenty-one cases passed in three multiprocess runs. The case counts did not change.
Each run has three parts in multiprocess mode and two parts in single-process mode. Each part ran in its own engine process.
In multiprocess mode, the documents part took 35.8 to 35.9 seconds, the frames part 54.4 seconds, and the processes part 35.4 to 35.5 seconds.
Their margins to the 80-second fixture deadline are about 44, 26, and 44 seconds. The frames part's margin was about 23 seconds at the previous checkpoint.
In single-process mode, the documents part took 6.2 to 9.1 seconds, and the frames part took 15.8 to 15.9 seconds, within the 30-second fixture deadline.
Both backend loss cases passed in three separate engine runs in each mode. Cleanup completed 1,509 to 1,520 milliseconds after the crash request.
Both existing Servo controls, all 61 portable tests, formatting, and portable and probe Clippy passed locally.
The probe command exits with status 0 and prints 18 warnings, all in copied Servo package sources, as before. The fixture crate has no warnings.
Python syntax checks and twelve runner tests also passed.

Two negative controls changed only copied engine sources in one control preparation, after the preparation script applied the final patch.
The runner accepts them because it checks the patch file's hash, so the repository patch was never modified.
Each control ran through the runner from its own binary hash, built from the final fixture source. Each failed in all three runs of each mode, and its documents part passed.
- The first control roots each path at the view's active document, with `active` true, instead of the document that contains the frame tree.
  The frames part passes fourteen cases, through `frame-in-healthy-frame-failure`, and fails at `frame-inactive-parent-failure`.
  The notice's path root is the active document where the fixture expects the first, inactive document.
  In multiprocess mode, the processes part passes thirty-five cases and fails at `frame-inactive-parent-process-exit` the same way.
  The future-entry case follows in order, so the first failure hides it. Only the cases with an inactive parent detect this control.
- The second control keeps only the failed frame's step and drops the intermediate frames.
  The frames part passes twelve cases, through `frame-nested-cross-failure`, and fails at `frame-in-healthy-frame-failure`, where the path has one step and the fixture expects two.
  In multiprocess mode, the processes part passes thirty-four cases and fails at `frame-in-healthy-frame-process-exit`.
  Every case that has a direct child of the top-level document has a one-step path, so only the frame-inside-a-healthy-frame cases detect this control.
All runs of both controls exited with status 1.
The final runs used a fresh preparation and build in `target/phase3-framepath-v2`, after a review made the `FramePath` documentation precise and added a warning to the broken-chain fallback. Earlier runs of the previous patch (hash `2878dbc9…`) in `target/phase3-framepath-run` passed the same cases. Both negative controls were built from that earlier patch and were not rerun against the final patch. Their edits are elsewhere in `frame_path`, so their failure points are unaffected. An earlier preparation, `target/phase3-framepath-final`, was made before the fixture edits and never ran. Its build failed on the old fixture source, so it is no evidence.
The fixture needed two compile fixes after the first development build, because `FailedFrame` is no longer `Copy`.

The whole-view crash history checkpoint's results follow.

All seventy-two shared cases passed in three single-process runs on macOS arm64 with software rendering.
All one hundred twenty-one cases passed in three multiprocess runs.
Each run has three parts in multiprocess mode and two parts in single-process mode. Each part ran in its own engine process.
In multiprocess mode, the documents part took 37.6 to 37.8 seconds, the frames part 56.7 to 56.9 seconds, and the processes part 35.5 seconds.
Their margins to the 80-second fixture deadline are about 42, 23, and 44 seconds.
In single-process mode, the documents part took 6.4 to 9.2 seconds, and the frames part took 16.0 to 16.1 seconds, within the 30-second fixture deadline.
The runner times each part's whole process. The new cases added about 3 seconds to the multiprocess frames part and about 2.7 seconds to the processes part.
This checkpoint keeps all fixture and runner deadlines.
Both backend loss cases passed in three separate engine runs in each mode. Cleanup completed 1,485 to 1,512 milliseconds after the crash request.
Both existing Servo controls, all 61 portable tests, formatting, and portable and probe Clippy passed locally.
The probe command exits with status 0 and prints the same 18 warnings as the previous checkpoint, all in copied Servo package sources, because the patch is byte-identical.
The fixture crate has no warnings.
Python syntax checks and twelve runner tests also passed. The runner test pins each part's documented case count and the totals.

One negative control changed only a copied engine source in a separate control preparation, after the preparation script applied the unchanged final patch.
The runner accepts it because it checks the patch file's hash, so the repository patch was never modified.
The control ran through the runner from its own binary hash, built from the final fixture source. It failed in all three runs of each mode, and its documents part passed.
- The control clears each failed document's frame list in `handle_panic_in_webview` before the recovery closes the pipelines. The frames of the failed document then stay open, and their history entries stay.
  The frames part passes nineteen cases, including `frame-traversal-failure`, and fails at `frame-view-crash-history`. The crash page's history length is 3, where the final patch gives 2.
  In multiprocess mode, the processes part passes forty cases, including `frame-traversal-process-exit`, and fails at `frame-view-crash-history-process-exit` the same way.
  Every earlier case passes, so only the new cases detect this change.
All runs of the control exited with status 1.
The fixture first passed in development runs of the frames part. Two development defects were fixed before the final runs: a second back at the start of history waited for a traversal that cannot complete, and a check required a page after a new URL to list no child frame, although the view's frame list includes frames of inactive history documents.
The final runs used a fresh preparation and build in `target/phase3-viewcrash-final`.

The future-entry parent checkpoint's results follow.

All seventy-one shared cases passed in three single-process runs on macOS arm64 with software rendering.
All one hundred eighteen cases passed in three multiprocess runs.
Each run has three parts in multiprocess mode and two parts in single-process mode. Each part ran in its own engine process.
In multiprocess mode, the documents part took 37.7 to 37.8 seconds, the frames part 53.6 to 53.7 seconds, and the processes part 32.8 to 32.9 seconds.
Their margins to the 80-second fixture deadline are about 42, 26, and 47 seconds.
In single-process mode, the documents part took 6.3 to 8.7 seconds, and the frames part took 14.9 seconds, within the 30-second fixture deadline.
The runner times each part's whole process. The new cases added about 3 seconds to the multiprocess frames part and about 2 seconds to the processes part.
This checkpoint keeps all fixture and runner deadlines.
Both backend loss cases passed in three separate engine runs in each mode. Cleanup completed 1,485 to 1,511 milliseconds after the crash request.
Both existing Servo controls, all 61 portable tests, formatting, and portable and probe Clippy passed locally.
The probe command exits with status 0 and prints the same 18 warnings as the previous checkpoint, all in copied Servo package sources, because the patch is byte-identical.
The fixture crate has no warnings.
Python syntax checks and twelve runner tests also passed. The runner test pins each part's documented case count and the totals.

One negative control changed only a copied engine source in a separate control preparation, after the preparation script applied the unchanged final patch.
The runner accepts it because it checks the patch file's hash, so the repository patch and fixture were never modified.
The control ran through the runner from its own binary hash. Its binary was built from the fixture source before a final change that makes the future path assert the observed empty readiness. It was not rerun, because its failure precedes that assertion. It failed in all three runs of each mode, and its documents part passed.
- The control makes `contained_failed_frames` skip a frame whose parent pipeline appears in a diff of the view's history future list.
  The frames part passes fifteen cases, including `frame-inactive-parent-failure` and `frame-in-healthy-frame-failure`, and fails at `frame-future-parent-failure` with `Unexpected frame failure notices: []`.
  In multiprocess mode, the processes part passes thirty-six cases, including `frame-inactive-parent-process-exit`, and fails at `frame-future-parent-process-exit` the same way.
  The past-entry case still passes, so only the new case detects this change.
One single-process frames run of the control exited with signal 11 during teardown, after it printed its error. The other runs exited with status 1.
A review required the future path to assert the observed empty readiness instead of accepting any value, and the final runs followed that change. Development ran the frames part directly once in multiprocess mode, and the new case passed at its first run. The final runs used a fresh preparation and build in `target/phase3-future-backend`.

The nested failure checkpoint's results follow.

All seventy shared cases passed in three single-process runs on macOS arm64 with software rendering.
All one hundred fifteen cases passed in three multiprocess runs.
Each run has three parts in multiprocess mode and two parts in single-process mode. Each part ran in its own engine process.
In multiprocess mode, the documents part took 37.4 to 37.9 seconds, the frames part 50.5 to 50.7 seconds, and the processes part 30.8 to 30.9 seconds.
Their margins to the 80-second fixture deadline are about 42, 29, and 49 seconds.
In single-process mode, the documents part took 6.4 to 9.2 seconds, and the frames part took 14.2 to 14.3 seconds, within the 30-second fixture deadline.
The runner times each part's whole process. The new cases added about 5 seconds to the multiprocess frames part and about 4 seconds to the processes part.
This checkpoint keeps all fixture and runner deadlines.
Both backend loss cases passed in three separate engine runs in each mode. Cleanup completed 1,484 to 1,515 milliseconds after the crash request.
Both existing Servo controls, all 61 portable tests, formatting, and portable and probe Clippy passed locally.
The probe command exits with status 0 and prints the same 18 warnings as the previous checkpoint, all in copied Servo package sources, because the patch is byte-identical.
The fixture crate has no warnings.
Python syntax checks and twelve runner tests also passed. The runner test pins each part's documented case count and the totals.

Two negative controls changed only copied engine sources in one control preparation, after the preparation script applied the unchanged final patch.
The runner accepts them because it checks the patch file's hash, so the repository patch and fixture were never modified.
Each control ran through the runner, in turn, from its own binary hash. Each failed in all three runs of each mode, and its documents part passed.
- The first control adds the pipelines of every frame inside a crashed pipeline to the crashed set, so a frame inside a failed frame counts as failed whatever its event loop.
  It limits the same-loop guard in `contained_failed_frames` to frames in the failed event loop, and it keeps a frame in the notice even after its browsing context closes.
  The frames part passes twelve cases, including `frame-nested-failure`, and fails at `frame-nested-cross-failure`. The one notice names both the outer and the inner frame.
  In multiprocess mode, the processes part passes twenty-seven cases, including `frame-nested-process-exit` and `frame-nested-process-kill`, and fails at `frame-nested-cross-process-exit` the same way.
  The same-loop nested case still passes, so only the new case detects this change.
- The second control restricts contained frames to direct children of the top-level document.
  The frames part passes thirteen cases, including `frame-nested-cross-failure`, and fails at `frame-in-healthy-frame-failure` with `Unexpected frame failure notices: []`.
  In multiprocess mode, the processes part passes thirty-four cases and fails at `frame-in-healthy-frame-process-exit` the same way.
  No earlier case fails a frame whose parent is not the top-level document, so every earlier case passes.
One single-process frames run of the second control exited with signal 11 during teardown, after it printed its error. The other runs exited with status 1.
The first final single-process and multiprocess runs failed their frames and processes parts on a stale case count in the fixture: its part constants and summary marker still said 16 and 41 cases.
The counts were corrected, and the final runs used a fresh preparation and build. Development otherwise ran the frames part directly once in multiprocess mode before the final runs.

The inactive parent checkpoint's results follow.

All sixty-eight shared cases passed in three single-process runs on macOS arm64 with software rendering.
All one hundred nine cases passed in three multiprocess runs.
Each run has three parts in multiprocess mode and two parts in single-process mode. Each part ran in its own engine process.
In multiprocess mode, the documents part took 37.8 to 38.3 seconds, the frames part 45.1 to 45.3 seconds, and the processes part 27.1 to 27.2 seconds.
Their margins to the 80-second fixture deadline are about 42, 35, and 53 seconds.
In single-process mode, the documents part took 6.3 to 9.2 seconds, and the frames part took 12.9 to 13.0 seconds, within the 30-second fixture deadline.
The runner times each part's whole process. The new cases added about 14 seconds to the multiprocess frames part and about 8 seconds to the processes part.
This checkpoint keeps all fixture and runner deadlines.
Both backend loss cases passed in three separate engine runs in each mode. Cleanup completed 1,493 to 1,549 milliseconds after the crash request.
Both existing Servo controls, all 61 portable tests, formatting, and portable and probe Clippy passed locally.
The probe command exits with status 0 and prints the same 18 warnings as the previous checkpoint, all in copied Servo package sources and none on a line that the patch adds or changes, because the patch is byte-identical.
The fixture crate has no warnings.
Python syntax checks and twelve runner tests also passed. The runner test pins each part's documented case count and the totals.

Four negative controls changed only copied engine sources in a control preparation, after the preparation script applied the unchanged final patch.
The runner accepts them because it checks the patch file's hash, so the repository patch and fixture were never modified.
Three ran through the runner, in turn, in one control preparation. The fourth ran directly. Each control binary has its own hash in the evidence.
Each runner control failed in all three runs of each mode, and its documents part passed.
- The first control makes `contained_failed_frames` skip a frame whose parent is not the current document of its browsing context.
  The frames part passes twelve cases and fails at `frame-inactive-parent-failure` with `Unexpected frame failure notices: []`.
  In multiprocess mode, the processes part passes thirty-two cases and fails at `frame-inactive-parent-process-exit` the same way.
- The second control removes the check that gives each frame at most one entry. The frames part passes fourteen cases, including `frame-child-navigation-failure`, and fails at `frame-child-same-site-navigation-failure`.
  The one notice lists the frame twice, once with each pipeline. In multiprocess mode, the processes part passes thirty-four cases and fails at `frame-child-same-site-navigation-process-exit` the same way.
  No earlier case has both pipelines of one frame in the failed event loop, so every earlier case passes.
- The third control treats a pending pipeline that reloads a history entry as an inactive history pipeline, not as the frame's failed navigation.
  The frames part passes fifteen cases and fails at `frame-traversal-failure`. The second notice never arrives, and the wait inside the barrier reaches its four-second bound with the first error page still current.
  In multiprocess mode, the processes part passes thirty-five cases and fails at `frame-traversal-process-exit` the same way.
  No earlier case has a reloading pending pipeline in a failed event loop, so every earlier case passes.
- The fourth control keeps a failed frame's other pending pipelines open, as the frame path control did. The runner would stop it at `frame-healthy-pending-navigation-failure`, an earlier case.
  The fourth control therefore used a binary from the same preparation, whose candidate copy of the fixture ran only `frame-child-navigation-failure` in the frames part and its exit and kill variants in the processes part.
  The runner rejects that copy's probe hash, so these were nine direct runs, three each for the single-process frames part, the multiprocess frames part, and the multiprocess processes part.
  A binary built with the unedited constellation passes all nine runs of that same harness.
  With the control, all nine fail with `The frame script-thread unwind was not handled within the barrier` or its child exit form, and the frame still reports a pending pipeline after the four-second bound.
  The child-started navigation to a third site therefore depends on the patch closing the failed frame's pending pipeline. The same-site variant does not.
One single-process frames run of the second and third controls exited with signal 11 during teardown, after it printed its error. The other runs exited with status 1.
An earlier attempt removed the constellation's drop of closed pending pipelines from ongoing traversals, which is also the completion path of every traversal that activates normally.
It reached the fixture deadline in earlier cases, with 27 documents cases, 7 frames cases, and 10 processes cases passing, so it is not a control. Its logs were not retained.
Development passed the new fixtures in direct runs before the final runs, in each failure mode.
The final binary came from a fresh preparation of the formatted fixture source. No final run failed.

The dead event loop checkpoint's results follow.

All sixty-four shared cases passed in three single-process runs, and all ninety-seven cases passed in three multiprocess runs.
In multiprocess mode, its documents part took 37.8 to 38.1 seconds, its frames part 31.3 to 31.6 seconds, and its processes part 18.9 to 19.0 seconds.
In single-process mode, its documents part took 6.4 to 9.4 seconds, and its frames part took 9.5 to 9.7 seconds.

Two negative controls each used a separate preparation and the final fixture. Each edits only that preparation's copied `constellation.rs` after the preparation script applied the final patch.
The runner accepts them because it checks the patch file's hash, so the repository patch was never modified. Each failed in all three runs of each mode, and its documents part passed.
The first control removes the probe's send loop. The handler ends the frame's event loop and replies at once, so the constellation reads the panic report or the lifeline before any send.
The frames part passes nine cases and fails at `frame-send-dead-thread` with `No send to the dead event loop failed within the probe: Some(false)`.
In multiprocess mode, the processes part passes thirty-two cases and fails at `frame-send-dead-process` with the same error.
The control shows that the fixture detects the other order, where recovery runs from the report or the lifeline and the send path never runs.
It does not test a patch fix, because the patch needed none.
The second control restores the previous `handle_send_error` rule: it deletes the check of `top_level_failed` and the single-view recovery, so every failed send fails the whole view again.
In single-process mode, the frames part passes eight cases and fails at `frame-send-failure`, the case before the new ones. The parent had eight terminal callbacks and the crash notification `Send failed (Disconnected)`.
In multiprocess mode, the frames part reaches the 90-second runner deadline in `frame-send-failure`, as the earlier control did.
The processes part passes thirty-two cases and fails at `frame-send-dead-process` with `No send to the dead event loop failed within the probe: Some(false)`. With the old rule, the failed send no longer closes the frame's pipeline, so the probe's loop ends at its limit.
A runner part stops at its first failure, so `frame-send-failure` hides `frame-send-dead-thread`. A second binary of that preparation, built after its candidate copy of the fixture dropped the `frame-send-failure` call, ran the frames part directly in each mode. It is not a runner run.
In single-process mode, `frame-send-dead-thread` fails with `The frame send to a dead script thread revoked the healthy parent`, and the crash notification `Send failed (Disconnected)`.
In multiprocess mode, it fails with the same probe error as the process case. Both new cases therefore depend on the send-error rule.
Both backend loss cases passed in three separate engine runs in each mode. Cleanup completed 1,482 to 1,547 milliseconds after the crash request.
Four of the 18 probe Clippy warnings are in patched files but on upstream code that the patch does not mention: an import in `servo.rs` that only a feature-gated bluetooth line uses, an unused parameter in `queue_document_completion`, and two unused testing methods.
They come from disabled features in published code. The frame group checkpoint's log did not show them because it reused cached crates, and the fresh preparation recompiled `servo-script`.
These builds retained the previous line-table debug configuration.

The frame group checkpoint's results follow.

All sixty-three shared cases passed in three single-process runs, and all ninety-five cases passed in three multiprocess runs.
In multiprocess mode, its documents part took 37.8 to 38.1 seconds, its frames part 28.5 to 28.7 seconds, and its processes part 18.0 to 18.3 seconds.

Two negative controls each used a separate preparation and the final fixture. Each edits only that preparation's copied `constellation.rs` after the preparation script applied the final patch.
The runner accepts them because it checks the patch file's hash, so the repository patch was never modified. Each failed in all three runs of each mode, and its documents part passed.
The first control sends one notice for each failed frame instead of one for each view.
The frames part passes the nine earlier cases and fails at `frame-siblings-failure`. It reports two notices, each naming one sibling.
In multiprocess mode, the processes part passes twenty-five cases and fails at `frame-siblings-process-exit` the same way.
The second control removes both guards that exclude a frame inside a failed frame.
The frames part passes ten cases and fails at `frame-nested-failure`, because the single notice names both the outer and the inner frame.
In multiprocess mode, the processes part passes twenty-six cases and fails at `frame-nested-process-exit`.
One single-process frames run of each control exited with signal 11 during teardown. The other runs exited with status 1.
Removing only the guard in `contained_failed_frames` is not a control. It passed every case in all three runs of each mode, because the notice loop's filter also drops the inner frame.
Cleanup completed 1,486 to 1,533 milliseconds after the crash request in that checkpoint's runs.

The earlier checkpoint's negative controls and notes follow.

Three negative controls each used a separate preparation and the final fixture. Each failed in all three runs of each mode.
The first control is the previous patch with only the new probes and the inert notice API.
That API is the `FrameFailure` types, the delegate method with its empty default, and the identifier exports. The constellation never sends a notice.
The frames part fails at its first case, `cross-site-subframe-parser-blocked-failure`, because the parent has no frame notice.
In multiprocess mode, the processes part passes eleven cases and fails at `cross-site-subframe-process-exit` for the same reason.
The documents part passes thirty-eight cases and fails at `javascript-url-history-crash-recovery`. Back reached the rendered result instead of the start page.
One single-process frames run printed its error and then exited with signal 11 during process teardown. The other runs exited with status 1.
The second control restores the previous `handle_send_error` body in the final patch.
In single-process mode, `frame-send-failure` fails inside the barrier. The parent had eight terminal callbacks and the crash notification `Send failed (Disconnected)`.
In multiprocess mode, the frames part passes eight cases and reaches the 90-second runner deadline in `frame-send-failure`.
A diagnostic stack sample showed that the fixture had returned and the engine destructor waited for shutdown completion. The error message never printed.
The third control removes only the top-level `javascript:` URL entry drop from the final patch.
The documents part passes thirty-eight cases and fails at `javascript-url-history-crash-recovery`, as in the first control.
With each control, the parts that do not depend on the removed change pass. Later cases in a failed part did not run.
The [frame path audit](#frame-path-audit), [JavaScript URL crash page](#javascript-url-crash-page), and [frame failure containment](#frame-failure-containment) sections describe the earlier checkpoints' controls.
That checkpoint's builds retained the line-table debug configuration, and its parts had 52, 9, and 28 cases.

The synchronous construction checkpoint records the following development failures.
Two fixture errors failed development runs before its first final preparation.
An assertion expected sandboxing in the blank crash document, and an evaluation before activation failed with `InternalError`.
Its first final preparation then failed one of three single-process repeats in `document-open-write-failure`.
A fetched reload activates at its response headers. The polled state check ran before the parser created its element and threw a `TypeError`.
The fixture now waits for the original page's marker before that check.

The prior interruption checkpoint records the following preliminary fixture defects and negative controls.

Two preliminary fixture defects failed before the final runs.
A top-level `const` in an interrupted script persisted as a global binding and broke a later evaluation.
A 300-millisecond lower bound failed at 299.3 to 299.8 milliseconds because `Date.now()` has millisecond precision.
The final fixtures use block scopes and a 250-millisecond bound.

The cancellation checkpoint's preliminary validation reused a negative-control binary after source restoration preserved an older timestamp.
Each negative control here uses a separate preparation, so Cargo compiles separate engine packages.
The evidence records distinct binary hashes for the final candidate and both negative controls.

One preliminary repeat timed out at the redirect after two successful repeats.
The final fixture waits for explicit history-traversal completion and exposes HTTP worker errors before the page deadline.
Five diagnostic repeats passed after that change. The exact cause of the earlier timeout remains unproven.
The lifecycle evidence retains that failed repeat and its source hashes.

The prior audit exposed an immediate nonblocking read error on an accepted loopback socket.
The fixture now explicitly selects blocking reads with a timeout.
The audit evidence retains that diagnostic log and a successful diagnostic run before the three final repeats.
The earlier redirect timeout's exact cause remains unproven.

The first graphics run inside the coding agent's execution environment failed during macOS surface initialization, because that environment has no window-server access.
Graphics runs require native macOS graphics and window-server access. Run them on the host.
Do not change or attempt to circumvent the agent's execution environment.
If that access is unavailable, complete static checks and leave the graphical execution commands for the owner.
Servo emits its known GL texture warning and debug linker warning.
The copied engine packages also emit warnings from published code under disabled features.
The panic hook logs the intentional script-thread panic, callback and delegate panics, and host unwinds. Recovery also logs pipeline teardown warnings.
Explicit shutdown logs script termination, profiler disconnection, and timer warnings.
Release of retained handles after shutdown also logs constellation disconnection warnings.
The backend loss fixture logs the intentional constellation panic. Single-process runs also log a hang monitor disconnection.
All assertions and process exit checks passed despite these warnings.
The experiment adds an optional dependency on the already locked `log` crate. No dependency version changes.
No remote CI, physical input, Linux, or release latency result applies to this checkpoint.

## Remaining requirements

This prototype does not close S1 or permit a restricted DOM API.
Unexpected content-process exit, forced termination of a fixture-owned child process, queued cancellation, and active interruption now have multiprocess evidence from the local fixture configuration.
Their contracts still need upstream review.
The kill fixtures cover a child blocked at a barrier, and two cases cover a child that runs a host evaluation's loop and a child that runs a page timer's loop. [Kill during JavaScript execution](#kill-during-javascript-execution) [Kill during page script](#kill-during-page-script)
Two cases kill the child first and close a view of its process afterwards, before and after the host observes recovery. They show the lifeline-first order only. The order in which the constellation handles the close request first has no observation. [Kill before close](#kill-before-close)
Kills during IPC writes remain untested. One case kills a child while a page timer's loop runs. A kill while a page event handler or parser-run script runs, and an exit of a spinning child, remain untested.
Script-thread unwinds, child exit, and child kill before construction now have evidence for a new view and a pending cross-site navigation.
Script-thread unwinds, child exit, and child kill now also cover a parsing cross-site document and a parsing cross-site subframe.
Script-thread unwinds, child exit, and child kill also cover a parsing sandboxed `srcdoc` child in its own event loop.
Servo has no pending top-level document that parses, because it activates the document at the response headers.
Script-thread unwinds, child exit, and child kill now cover a child frame's pending navigation before its response headers.
The pending pipeline shares the parent's event loop, joins a child-site popup's event loop, or runs alone in a new event loop.
The patch now contains a child frame's failure to that frame when the parent's own top-level document runs in another event loop.
The frame shows Servo's error page, and the parent keeps its document and its scope.
A view whose own top-level document ran in the failed event loop still fails. A host must expect crash notifications for several views from one failure.
The contained view now receives one frame failure notice. Its document and scope stay valid.
A negative control shows that process loss of a lone pending frame pipeline depends on the lifeline's pending-change clause.
A failed send to a frame's pipeline now stays inside that frame. One fixture closes the constellation's channel with a probe.
Two more fixtures send to a really dead script thread and to a killed content process before the constellation reads the panic report or the lifeline.
The send path treats every send error to such a pipeline as a failure of its event loop for that view. A serialization error to a live event loop has no fixture, and the other send-error callers have none.
A frame's first navigation, a failed frame with a healthy pending navigation, and frame history after a contained failure now have evidence.
A failed frame in an inactive parent document, a navigation that the child starts, and a pending traversal inside a frame now have evidence.
The notice for a failed frame names the frame by a path from the document that contains it, including an inactive back or forward entry, as the owner decided.
A failed frame in a parent that is a future entry now has evidence too, with the same kind of path. A child frame's navigation of the top-level document has no fixture.
A failed frame inside a frame at `about:blank` now has evidence, with history inside it. An opaque-origin sandboxed frame at `about:blank` cannot take that layout, because the host cannot build content in it.
Error-page recovery through reload, back, forward, and a new URL has evidence for top-level history.
Back and forward inside a frame after a contained failure also have evidence. A frame's error page cannot be reloaded alone through the embedding API.
A whole-view crash with a cross-site frame in history now has evidence too: the crash page replaces the parent's and the frame's entries, and reload loads the parent and a new live frame. The owner accepted that history for now, and a recursive history that keeps frame history is future work.
Embedder interception no longer replaces crash error pages. Crash pages for `about:blank` documents remain blank. They have the origin `null` and run inserted scripts.
Reload from a crash page and back to a closed top-level entry now keep sandboxing that a popup inherited from a sandboxed frame.
An embedder load in such a popup keeps those flags too, and so does back to an entry that history eviction closed.
A rebuilt frame entry now keeps the sandboxing flags stored with its load, and a sandboxed frame's discarded entry has a fixture. Other ways to inherit sandboxing have no fixture.
Script-thread unwinds after response headers now cover a top-level document before its DOM exists and while its parser is blocked.
Script-thread unwinds now also cover `about:blank`, a same-thread `srcdoc` child, `document.write`, `document.open()`, and `javascript:` URL construction.
A crash of a `javascript:` URL document now shows Servo's error page, and reload fetches the document's URL.
A `javascript:` URL document in a cross-site frame now has evidence: the frame's error page does not render the result again, and reload of the view loads the frame's original source.
A `javascript:` URL document at a popup's `about:blank` now has evidence: its crash document is blank and does not render the result again, and reload, back, and forward keep that. A frame's `javascript:` URL result at its initial `about:blank` has a shared case in `frames`, and so does a result at a same-site frame's navigated `about:blank` that is an inactive history entry. The unchanged patch passed both: the whole view fails with its frame, and no traversal renders the result.
Crash recovery now removes an inactive `javascript:` URL history entry, at the top level and in a frame's history. History eviction and document discard now drop the result from the entry's load data, as the owner decided on 2026-12-06, so back fetches the entry's own URL. Shared cases cover an evicted top-level result, a discarded result in a cross-site frame, a frame's evicted result, a discarded top-level result that a later failure of the view meets, and a frame's discarded result that a later failure of the frame meets. Recovery keeps the last two entries, because discard already dropped their result. An evicted result in a failure path has no fixture.
Failed `about:blank` views rely on the product's native error state.
Shared-process views now have exit, kill, close, and one ordered close-kill race. Other teardown orders remain untested.
The owner decided on 2026-11-30 that work which an interrupted script scheduled may still run. Two fixtures cover the decision. A page timer's call to a host callback of the evaluation has no fixture. One case interrupts a running evaluation by lifecycle revocation, when a cross-site document activates, one by the close of a view and the release of its last handle, and one checks that the close or release of an opener spares its popup's running evaluation. [Lifecycle revocation of a running evaluation](#lifecycle-revocation-of-a-running-evaluation) [Close and final release during a running evaluation](#close-and-final-release-during-a-running-evaluation) [Opener close and release while a popup's evaluation runs](#opener-close-and-release-while-a-popups-evaluation-runs) See [Interruption of host-bound work](#interruption-of-host-bound-work).
Constellation loss now has single-process and multiprocess evidence from the local fixture configuration. Its local shutdown contract needs upstream review.
A view that fails before its first document cannot recover. The owner decided that the product shows a native error state until the user recovers or kills the buffer.
The owner accepted the upstream recovery that replaces a healthy active document when its pending navigation fails.
The [recorded decisions](phase-3-plan.md#recorded-decisions-2026-11-24) describe both.
Upstream review must settle delegate and callback panic propagation, precedence, and suppression during an existing unwind.
The host allocation counter does not establish registry revocation, retained-node memory bounds, or production scheduling.
The parser-time open fixture covers the parser's script nesting guard.
The parser-active open and page timer open fixtures cover two ways to open a document while the network parser waits.
The loading child open fixture covers an open from a parent into a same-origin child while the child's network parser waits.
The parser-blocking open fixture covers an open outside the parser while it waits for an external script.
The parser-time open, parser-active open, cross-origin history, and `srcdoc` replacement fixtures passed natively. Each has a negative control. The cross-origin history control is detected first by the same-site history case.
Upstream review must settle the conservative history policy and lifecycle API.

S2 still needs the complete current document identity on protocol messages.
A matching protocol pipeline cannot distinguish two incarnations after a reset or reactivation.
This patch does not authorize a privileged action bridge.
Evaluator authority, redirect/rewrite mechanisms, and owner scope decisions also remain open.

## Reproduction

Prepare copies of the seven published Servo packages and an isolated Bulwark workspace:

```sh
python3 experiments/prepare_document_scope.py --out target/phase3-document-backend
```

Build the candidate:

```sh
CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=line-tables-only CARGO_TARGET_DIR="$PWD/target" cargo build --offline --locked \
  --manifest-path target/phase3-document-backend/candidate/Cargo.toml \
  -p bulwark-experiment-e4 --features document-scope-multiprocess
```

Run the candidate and the separate backend loss cases with independent 35-second process deadlines:

```sh
python3 experiments/run_document_scope.py \
  --binary target/debug/bulwark-experiment-e4 \
  --preparation target/phase3-document-backend \
  --output target/phase3-document-backend-single-evidence
```

Run the multiprocess cases with independent 90-second process deadlines.
Each repeat starts a separate process for `documents-lifecycle`, `documents-failures`, `frames-core`, `frames-javascript-url`, `frame-paths-core`, `frame-paths-results`, `processes-core`, and `processes-nested`, in that order.
Single-process mode runs the first six.

```sh
python3 experiments/run_document_scope.py \
  --binary target/debug/bulwark-experiment-e4 \
  --preparation target/phase3-document-backend \
  --output target/phase3-document-backend-multiprocess-evidence --multiprocess
python3 -m unittest discover -s experiments -p test_document_scope_runner.py -v
```

Run the recorded negative controls. The mode copies the preparation into a new work directory, applies each control's edit there, builds the copy, and runs each named case in each of its modes.
A control passes only when every one of its cases fails at its named assertion.
A pass, a different assertion, a timeout, a build failure, or a diff that does not apply is a control failure, and the mode exits 1.
`--target-seed` names a Cargo target directory whose build products the copy starts from (a clone of `target/debug` under `target/`, for example, made with `cp -cR` on APFS), so that only the edited crates build.
Without it the first build compiles every dependency.
`--control` limits the run to named controls, and `--repeat` repeats each run.

```sh
python3 experiments/run_document_scope.py --controls \
  --preparation target/phase3-document-backend \
  --output target/phase3-document-backend-controls-evidence \
  --work target/phase3-document-backend-controls-work \
  --target-seed target/phase3-controls-seed
```

The controls are checked in under `experiments/phase3/controls/`: one unified diff of the prepared sources for each control, and `manifest.json`.
The manifest names, for each control, the diff, the handoff steps and evidence that recorded it, a one-line description of the edit, and its runs.
A run names the part, the case, the modes (`single`, `multiprocess`), how the case runs, and the text of the fixture's error report that it must fail at.
The manifest also lists the recorded controls that did not move to the mode, with the reason.
The mode applies each diff with no fuzz and no offset: the old lines of every hunk must match the file at the line that the hunk names, so a control that the sources outgrew stops with an error.
Each control starts from the preparation's files. The runner restores the edited files, with a new modification time so that Cargo rebuilds them, and checks their hashes.
A case runs alone (`isolation` `case`) through `S1_ONLY_CASE=<case>` in the part `frames-core`, `frames-javascript-url`, `frame-paths-core`, `frame-paths-results`, or `processes-nested`, whose cases are each one helper call behind a `case_selected` gate.
Every other case of the part is skipped, the part still starts its engine and its survivor view, and the part prints `S1 document-scope <part>: PASS (isolated case <case>; no case count)` in place of its count, which the normal runner rejects.
The fixture fails a run that names no case of the part, and it rejects the variable for the other parts.
The other parts, the two document parts, run whole (`isolation` `part`). The run must fail at the named assertion, the case before it in the manifest (`after`) must have printed its PASS marker, and the named case must not have.
Without the variable every gate is open and a part runs as before.

The preparation refuses an existing output directory.
It records the patch hash, original source hashes, product manifest hashes, and candidate probe hashes in `provenance.json`.
The runner rejects a preparation whose patch, product manifests, or probe files differ from the current sources.
Only candidate manifests reference the copied packages.
The runner records the binary hash, probe hashes, case markers, each part's summary marker, exit statuses, and log hashes.
It also records each repeat's total case count across its parts.
A single part runs directly, for example `target/debug/bulwark-experiment-e4 --document-scope-multiprocess frames-core`.
The fixture rejects a missing part and the two processes parts in single-process mode.
Both document-scope features require the patched candidate and cannot compile against the product engine.
The normal E4 feature and the portable workspace retain their existing build commands.

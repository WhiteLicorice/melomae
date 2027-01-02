// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
//! Event sink, event hub, and recovery gate (ticket 18).

use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use super::types::{
    BridgeEventPayload, CommandError, Envelope, ErrorCode, EventStage, RecoveryView, RunKind,
};

/// Receives bridge events. Production wraps a Tauri Channel. Tests collect.
pub trait EventSink: Send + Sync {
    /// Send one envelope to the page. Returns `true` while the sink
    /// stays open. A closed sink returns `false`, and the hub drops it
    /// so a closed page channel never accumulates in the list.
    fn send(&self, event: Envelope) -> bool;
}

/// A sink that collects events for tests.
#[derive(Debug, Default)]
pub struct CollectSink {
    events: Mutex<Vec<Envelope>>,
}

impl CollectSink {
    /// Every collected envelope in arrival order.
    pub fn events(&self) -> Vec<Envelope> {
        self.events
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }
}

impl EventSink for CollectSink {
    fn send(&self, event: Envelope) -> bool {
        self.events
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(event);
        true
    }
}

/// The event hub of one attempt. It owns the sequence numbers, the rate
/// bound, and the last event of each stage for attach replay.
///
/// Rate bound: progress events go out at most 10 per second per job (100
/// ms). Stage changes and terminal events always go out at once and flush
/// the held progress event first. A progress event with a message (the
/// GPU fallback notice) also goes out at once and is never held or
/// replaced. Flush rule: a held event goes out before the next event that
/// passes the bound, and at the latest before the terminal event. The hub
/// keeps only the last event of each stage per job, so a slow page never
/// builds a queue.
/// One attached sink with its delivery gate. The gate serializes the
/// replay sends of `add_sink` and the live sends of `send_now` to this
/// sink, so a sink never sees a live event before its replay. The
/// watermark is the last sequence number at attach time: live events
/// at or below it already reached the sink through the replay (or a
/// later replay event of the same stage replaced them), so the live
/// send skips them. `delivered_up_to` records the newest sequence the
/// sink actually got, which keeps concurrent emits in order.
struct SinkEntry {
    sink: Arc<dyn EventSink>,
    gate: Mutex<SinkGate>,
}

struct SinkGate {
    watermark: i64,
    delivered_up_to: i64,
}

/// Test-only pause inside `add_sink`, after the watermark is set and
/// before the replay sends. A test arms it to force the attach and
/// live-emit interleaving deterministically.
#[cfg(test)]
pub(crate) static REPLAY_PAUSE: Mutex<
    Option<(std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>)>,
> = Mutex::new(None);

pub struct EventHub {
    attempt_id: i64,
    run_kind: RunKind,
    throttle_window: Duration,
    seq: AtomicI64,
    sinks: Mutex<Vec<Arc<SinkEntry>>>,
    attach_lock: Mutex<()>,
    delivery_lock: Mutex<()>,
    latest: Mutex<HashMap<(Option<i64>, EventStage), Envelope>>,
    latest_restoring_message: Mutex<HashMap<i64, Envelope>>,
    last_progress_at: Mutex<HashMap<i64, Instant>>,
    last_progress_stage: Mutex<HashMap<i64, EventStage>>,
    held: Mutex<HashMap<i64, Envelope>>,
}

impl EventHub {
    /// A hub for one attempt with no sink yet.
    pub fn new(attempt_id: i64, run_kind: RunKind) -> Self {
        Self::new_with_window(attempt_id, run_kind, Duration::from_millis(100))
    }

    /// A hub with a caller throttle window. Tests use a wide window so
    /// no wall clock decides an assertion.
    pub fn new_with_window(attempt_id: i64, run_kind: RunKind, throttle_window: Duration) -> Self {
        Self {
            attempt_id,
            run_kind,
            throttle_window,
            seq: AtomicI64::new(0),
            sinks: Mutex::new(Vec::new()),
            attach_lock: Mutex::new(()),
            delivery_lock: Mutex::new(()),
            latest: Mutex::new(HashMap::new()),
            latest_restoring_message: Mutex::new(HashMap::new()),
            last_progress_at: Mutex::new(HashMap::new()),
            last_progress_stage: Mutex::new(HashMap::new()),
            held: Mutex::new(HashMap::new()),
        }
    }

    /// The attempt ID of this hub.
    pub fn attempt_id(&self) -> i64 {
        self.attempt_id
    }

    /// The last sequence number sent for this attempt.
    pub fn last_seq(&self) -> i64 {
        self.seq.load(Ordering::SeqCst)
    }

    /// Register a sink and replay the latest event of each stage to it.
    ///
    /// The push, the replay collection, and the watermark share one
    /// `attach_lock` hold with the sequence assignment and the sink
    /// snapshot of `send_now`. The new sink gate is taken inside that
    /// hold and kept through the replay sends. A live delivery to the
    /// new sink therefore cannot slip between the watermark and the
    /// replay: it waits on the gate until the replay is out, then
    /// lands after it. A new sink gets each event once and in sequence
    /// order. Events in flight at attach time arrive through the
    /// replay. Every later event arrives live after the replay. A
    /// blocked send to another sink does not hold an attach, because
    /// the delivery phase of `send_now` holds neither lock.
    ///
    /// Lock order: `attach_lock` before the sink gate, always. The
    /// replay sends hold both and take no other hub lock. `send_now`
    /// takes the gate per sink after its `attach_lock` phase, so no
    /// path waits on `attach_lock` while holding a gate.
    pub fn add_sink(&self, sink: Arc<dyn EventSink>) {
        let entry = Arc::new(SinkEntry {
            sink,
            gate: Mutex::new(SinkGate {
                watermark: 0,
                delivered_up_to: 0,
            }),
        });
        let _attach = self.attach_lock.lock().unwrap_or_else(|p| p.into_inner());
        self.sinks
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push(entry.clone());
        let mut replay: Vec<Envelope> = self
            .latest
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .values()
            .cloned()
            .collect();
        // A fallback notice can sit behind later progress of the same
        // stage. Keep the last restoring message of each job in the
        // replay too, so a reload still reads it after later progress
        // or an ending.
        for message in self
            .latest_restoring_message
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .values()
        {
            if !replay.iter().any(|event| event.seq == message.seq) {
                replay.push(message.clone());
            }
        }
        replay.sort_by_key(|event| event.seq);
        let watermark = self.seq.load(Ordering::SeqCst);
        let mut gate = entry.gate.lock().unwrap_or_else(|p| p.into_inner());
        gate.watermark = watermark;
        #[cfg(test)]
        {
            let pause = REPLAY_PAUSE
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .take();
            if let Some((entered, release)) = pause {
                let _ = entered.send(());
                let _ = release.recv();
            }
        }
        let mut open = true;
        for event in replay {
            if event.seq <= gate.delivered_up_to {
                continue;
            }
            if !entry.sink.send(event.clone()) {
                open = false;
                break;
            }
            gate.delivered_up_to = event.seq;
        }
        drop(gate);
        drop(_attach);
        if !open {
            self.drop_entry(&entry);
        }
    }

    /// Remove one sink entry from the list. Identity is the allocation.
    fn drop_entry(&self, entry: &Arc<SinkEntry>) {
        let mut sinks = self.sinks.lock().unwrap_or_else(|p| p.into_inner());
        sinks.retain(|candidate| !Arc::ptr_eq(candidate, entry));
    }

    /// The attached sink count. Tests use it to see pruning.
    #[cfg(test)]
    pub(crate) fn sink_count(&self) -> usize {
        self.sinks.lock().unwrap_or_else(|p| p.into_inner()).len()
    }

    /// Emit one event under the rate bound. Terminal events flush held
    /// progress first.
    pub fn emit(&self, job_id: Option<i64>, stage: EventStage, payload: BridgeEventPayload) {
        let is_progress = matches!(
            payload,
            BridgeEventPayload::BatchProgress { .. }
                | BridgeEventPayload::ScanProgress { .. }
                | BridgeEventPayload::CudaProgress { .. }
        );
        if !is_progress {
            self.flush_all();
            self.send_now(job_id, stage, payload);
            return;
        }
        let key = job_id.unwrap_or(0);
        let has_message = matches!(
            &payload,
            BridgeEventPayload::BatchProgress { event } if event.message.is_some()
        );
        let now = Instant::now();
        let throttled = !has_message && {
            let last_at = self
                .last_progress_at
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            let last_stage = self
                .last_progress_stage
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            last_at
                .get(&key)
                .is_some_and(|t| now.duration_since(*t) < self.throttle_window)
                && last_stage.get(&key) == Some(&stage)
        };
        if throttled {
            let held = Envelope {
                job_id,
                run_kind: self.run_kind,
                attempt_id: self.attempt_id,
                seq: 0,
                stage,
                payload,
            };
            self.held
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .insert(key, held);
            return;
        }
        self.flush_held(key);
        self.send_now(job_id, stage, payload);
        self.last_progress_at
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(key, Instant::now());
        self.last_progress_stage
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(key, stage);
    }

    /// Send every held progress event, oldest stage first. Held events get
    /// fresh sequence numbers at send time, so order never breaks.
    pub fn flush_all(&self) {
        let keys: Vec<i64> = self
            .held
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .keys()
            .copied()
            .collect();
        for key in keys {
            self.flush_held(key);
        }
    }

    fn flush_held(&self, key: i64) {
        let held = self
            .held
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&key);
        if let Some(event) = held {
            self.send_now(event.job_id, event.stage, event.payload);
        }
    }

    fn send_now(&self, job_id: Option<i64>, stage: EventStage, payload: BridgeEventPayload) {
        // One emit at a time delivers. Sequence order stays delivery
        // order even when two threads emit to this hub (the worker and
        // a cancel claim from a command thread), so no sink sees a
        // newer event before an older one and none drops as stale.
        let _delivery = self.delivery_lock.lock().unwrap_or_else(|p| p.into_inner());
        // Sequence assignment, the latest insert, and the sink snapshot
        // share one `attach_lock` hold with the push and replay
        // collection of `add_sink`. No sink can slip between the
        // snapshot and the replay: it either is in the snapshot with a
        // sequence above its watermark, or it attaches after the
        // snapshot and gets this event through the replay.
        let (event, snapshot) = {
            let _attach = self.attach_lock.lock().unwrap_or_else(|p| p.into_inner());
            let seq = self.seq.fetch_add(1, Ordering::SeqCst) + 1;
            let event = Envelope {
                job_id,
                run_kind: self.run_kind,
                attempt_id: self.attempt_id,
                seq,
                stage,
                payload,
            };
            self.latest
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .insert((job_id, stage), event.clone());
            // Only a restoring message earns the per-job slot. An
            // ending carries its reason text too. It must not push
            // the fallback notice out of the replay. The ending
            // stays in `latest` under its own stage.
            let carries_message = stage == EventStage::Restoring
                && matches!(
                    &event.payload,
                    BridgeEventPayload::BatchProgress { event } if event.message.is_some()
                );
            if carries_message {
                if let Some(id) = job_id {
                    self.latest_restoring_message
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .insert(id, event.clone());
                }
            }
            let snapshot = self.sinks.lock().unwrap_or_else(|p| p.into_inner()).clone();
            (event, snapshot)
        };
        let mut dead: Vec<Arc<SinkEntry>> = Vec::new();
        for entry in &snapshot {
            let mut gate = entry.gate.lock().unwrap_or_else(|p| p.into_inner());
            if event.seq <= gate.watermark || event.seq <= gate.delivered_up_to {
                continue;
            }
            if entry.sink.send(event.clone()) {
                gate.delivered_up_to = event.seq;
            } else {
                dead.push(entry.clone());
            }
        }
        // Remove only the dead sinks of this snapshot, by identity. A
        // sink that attached during the sends stays in the held list.
        if !dead.is_empty() {
            let mut held_sinks = self.sinks.lock().unwrap_or_else(|p| p.into_inner());
            held_sinks.retain(|candidate| !dead.iter().any(|d| Arc::ptr_eq(candidate, d)));
        }
    }
}
enum RecoveryGateState {
    Pending,
    Running { stale_after: bool },
    Done(Result<RecoveryView, CommandError>, bool),
}

struct RecoveryGateInner {
    state: Mutex<RecoveryGateState>,
    settled: Condvar,
}

/// Runs startup recovery once. Concurrent callers wait for the same result.
#[derive(Clone)]
pub struct RecoveryGate {
    inner: Arc<RecoveryGateInner>,
}

impl RecoveryGate {
    /// A gate that has not run recovery yet.
    pub fn new() -> Self {
        Self {
            inner: Arc::new(RecoveryGateInner {
                state: Mutex::new(RecoveryGateState::Pending),
                settled: Condvar::new(),
            }),
        }
    }

    /// Another handle to the same gate, for a worker thread.
    pub fn clone_gate(&self) -> Self {
        self.clone()
    }

    /// The finished result, when recovery has run. None while it has not.
    pub fn peek(&self) -> Option<Result<RecoveryView, CommandError>> {
        let state = self.inner.state.lock().unwrap_or_else(|p| p.into_inner());
        match &*state {
            RecoveryGateState::Done(result, _) => Some(result.clone()),
            _ => None,
        }
    }

    /// True when recovery has a finished result.
    pub fn is_done(&self) -> bool {
        self.peek().is_some()
    }

    /// True when a worker panic left active rows after the last recovery.
    /// The flag lives in the gate state, so one lock protects the flag and
    /// the gate. A stale check and the run transition stay atomic.
    pub fn is_stale(&self) -> bool {
        let state = self.inner.state.lock().unwrap_or_else(|p| p.into_inner());
        match &*state {
            RecoveryGateState::Done(_, stale) => *stale,
            RecoveryGateState::Running { stale_after } => *stale_after,
            RecoveryGateState::Pending => true,
        }
    }

    /// Mark recovery stale, as after a worker panic. The next `ensure`
    /// runs recovery again. Marks during a run apply after that run ends.
    pub fn mark_stale(&self) {
        let mut state = self.inner.state.lock().unwrap_or_else(|p| p.into_inner());
        match &mut *state {
            RecoveryGateState::Done(_, stale) => *stale = true,
            RecoveryGateState::Running { stale_after } => *stale_after = true,
            RecoveryGateState::Pending => {}
        }
    }

    /// Run `run` once per stale period and share its result with every
    /// caller. A caller that finds a fresh result does not run again.
    ///
    /// A panic in `run` does not leave the gate running. The runner
    /// returns an `internal` error the page can show, the state goes
    /// back to pending, and every waiter wakes: one of them retries
    /// the run, and a later call retries it too. A run that returns
    /// an error takes the same path. The gate caches no error, so the
    /// next call runs recovery again.
    pub fn ensure(
        &self,
        run: impl FnOnce() -> Result<RecoveryView, CommandError>,
    ) -> Result<RecoveryView, CommandError> {
        let mut run = Some(run);
        loop {
            let mut state = self.inner.state.lock().unwrap_or_else(|p| p.into_inner());
            match &*state {
                RecoveryGateState::Done(result, false) => return result.clone(),
                RecoveryGateState::Done(_, true) | RecoveryGateState::Pending => {
                    *state = RecoveryGateState::Running { stale_after: false };
                    drop(state);
                    let runner = run.take().expect("one caller runs recovery");
                    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(runner));
                    let result = match outcome {
                        Ok(result) => result,
                        Err(payload) => {
                            let error = CommandError::new(
                                ErrorCode::Internal,
                                super::panic_detail(payload),
                            );
                            {
                                let mut pending =
                                    self.inner.state.lock().unwrap_or_else(|p| p.into_inner());
                                *pending = RecoveryGateState::Pending;
                            }
                            self.inner.settled.notify_all();
                            return Err(error);
                        }
                    };
                    {
                        let mut done = self.inner.state.lock().unwrap_or_else(|p| p.into_inner());
                        if result.is_ok() {
                            let stale_after =
                                matches!(&*done, RecoveryGateState::Running { stale_after: true });
                            *done = RecoveryGateState::Done(result.clone(), stale_after);
                        } else {
                            // A failed run caches no error. The gate
                            // goes back to pending, so a waiter retries
                            // at once and a later call retries too.
                            *done = RecoveryGateState::Pending;
                        }
                    }
                    self.inner.settled.notify_all();
                    return result;
                }
                RecoveryGateState::Running { .. } => {
                    state = self
                        .inner
                        .settled
                        .wait(state)
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                }
            }
        }
    }
}
impl Default for RecoveryGate {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_attach_paused_before_its_replay_keeps_every_event_in_order() {
        let hub = Arc::new(EventHub::new_with_window(
            77,
            RunKind::Batch,
            Duration::from_secs(3600),
        ));
        let first_sink = Arc::new(CollectSink::default());
        hub.add_sink(first_sink.clone());
        hub.emit(
            None,
            EventStage::Decoding,
            BridgeEventPayload::Failed {
                error: CommandError::new(ErrorCode::Internal, "first"),
            },
        );
        let (entered_tx, entered_rx) = std::sync::mpsc::channel::<()>();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        *REPLAY_PAUSE.lock().expect("pause slot") = Some((entered_tx, release_rx));

        let late = Arc::new(CollectSink::default());
        let hub_attach = hub.clone();
        let late_in = late.clone();
        let attach_thread = std::thread::spawn(move || hub_attach.add_sink(late_in));
        entered_rx
            .recv_timeout(Duration::from_secs(20))
            .expect("the attach pauses after its watermark");

        let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
        let hub_emit = hub.clone();
        let emit_thread = std::thread::spawn(move || {
            hub_emit.emit(
                None,
                EventStage::Restoring,
                BridgeEventPayload::Failed {
                    error: CommandError::new(ErrorCode::Internal, "second"),
                },
            );
            let _ = done_tx.send(());
        });
        // Give the emitter its chance to run into the attach window.
        // Before the fix it delivers the live event into the gap. After
        // the fix it waits for the replay and this receive times out.
        let _ = done_rx.recv_timeout(Duration::from_millis(300));
        let _ = release_tx.send(());
        attach_thread.join().expect("the attach finishes");
        emit_thread.join().expect("the emit finishes");

        let seqs: Vec<i64> = late.events().iter().map(|event| event.seq).collect();
        assert_eq!(
            seqs,
            vec![1, 2],
            "the late sink gets the replay event, then the live event, once each"
        );
    }

    /// A sink that attaches another sink from inside its own send,
    /// once. The attach runs while the delivery holds the delivery
    /// lock and this sink gate. It must not wait on either.
    struct AttachingSink {
        hub: std::sync::OnceLock<Arc<EventHub>>,
        inner: Arc<CollectSink>,
        attached: std::sync::atomic::AtomicBool,
        received: Mutex<Vec<i64>>,
    }

    impl EventSink for AttachingSink {
        fn send(&self, event: Envelope) -> bool {
            self.received.lock().expect("received lock").push(event.seq);
            if !self.attached.swap(true, Ordering::SeqCst) {
                if let Some(hub) = self.hub.get() {
                    hub.add_sink(self.inner.clone());
                }
            }
            true
        }
    }

    #[test]
    fn an_attach_from_inside_a_send_does_not_deadlock() {
        let hub = Arc::new(EventHub::new_with_window(
            78,
            RunKind::Batch,
            Duration::from_secs(3600),
        ));
        let inner = Arc::new(CollectSink::default());
        let outer = Arc::new(AttachingSink {
            hub: std::sync::OnceLock::new(),
            inner: inner.clone(),
            attached: std::sync::atomic::AtomicBool::new(false),
            received: Mutex::new(Vec::new()),
        });
        let _ = outer.hub.set(hub.clone());
        hub.add_sink(outer.clone());
        hub.emit(
            None,
            EventStage::Decoding,
            BridgeEventPayload::Failed {
                error: CommandError::new(ErrorCode::Internal, "first"),
            },
        );
        hub.emit(
            None,
            EventStage::Restoring,
            BridgeEventPayload::Failed {
                error: CommandError::new(ErrorCode::Internal, "second"),
            },
        );
        assert_eq!(
            *outer.received.lock().expect("received lock"),
            vec![1, 2],
            "the outer sink got both events"
        );
        let inner_seqs: Vec<i64> = inner.events().iter().map(|event| event.seq).collect();
        assert_eq!(
            inner_seqs,
            vec![1, 2],
            "the sink attached from inside the send replays then follows live"
        );
    }
}

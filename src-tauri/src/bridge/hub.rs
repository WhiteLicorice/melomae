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

pub struct EventHub {
    attempt_id: i64,
    run_kind: RunKind,
    throttle_window: Duration,
    seq: AtomicI64,
    sinks: Mutex<Vec<Arc<SinkEntry>>>,
    attach_lock: Mutex<()>,
    delivery_lock: Mutex<()>,
    latest: Mutex<HashMap<(Option<i64>, EventStage), Envelope>>,
    latest_message: Mutex<HashMap<i64, Envelope>>,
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
            latest_message: Mutex::new(HashMap::new()),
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
    /// snapshot of `send_now`. A new sink therefore gets each event
    /// once and in sequence order: events in flight at attach time
    /// arrive through the replay, and every later event arrives live
    /// after the replay. The sends themselves run under the sink gate,
    /// never under `attach_lock`, so a blocked send to another sink
    /// does not hold an attach.
    pub fn add_sink(&self, sink: Arc<dyn EventSink>) {
        let entry = Arc::new(SinkEntry {
            sink,
            gate: Mutex::new(SinkGate {
                watermark: 0,
                delivered_up_to: 0,
            }),
        });
        let replay: Vec<Envelope> = {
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
            // A fallback message can sit behind later progress of the same
            // stage. Keep the last message of each job in the replay too.
            for message in self
                .latest_message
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
            entry
                .gate
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .watermark = watermark;
            replay
        };
        let mut open = true;
        {
            let mut gate = entry.gate.lock().unwrap_or_else(|p| p.into_inner());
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
        }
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
            let carries_message = matches!(
                &event.payload,
                BridgeEventPayload::BatchProgress { event } if event.message.is_some()
            );
            if carries_message {
                if let Some(id) = job_id {
                    self.latest_message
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
    /// the run, and a later call retries it too.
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
                        let stale_after =
                            matches!(&*done, RecoveryGateState::Running { stale_after: true });
                        *done = RecoveryGateState::Done(result.clone(), stale_after);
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

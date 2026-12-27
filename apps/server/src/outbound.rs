//! Queue only one invalidation per viewer. Materialize snapshots at write time,
//! after checking the session again. Other events keep their FIFO order.
use crate::protection::Protection;
use pigeon_protocol::{ServerFrame, encode_control};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc};
use uuid::Uuid;

#[derive(Clone)]
pub(crate) struct Outbound {
    tx: mpsc::Sender<Item>,
    dirty: Arc<AtomicBool>,
    bytes: Arc<Semaphore>,
    guard: Arc<Protection>,
}

pub(crate) enum Item {
    Snapshot(Arc<AtomicBool>),
    Data {
        bytes: Vec<u8>,
        history: bool,
        result: Option<Uuid>,
        _permits: [OwnedSemaphorePermit; 2],
    },
}

pub(crate) fn channel(guard: Arc<Protection>) -> (Outbound, mpsc::Receiver<Item>) {
    let (tx, rx) = mpsc::channel(64);
    (
        Outbound {
            tx,
            guard,
            dirty: Arc::default(),
            bytes: Arc::new(Semaphore::new(2 * 1024 * 1024)),
        },
        rx,
    )
}
impl Outbound {
    pub fn capacity(&self) -> usize {
        self.tx.capacity()
    }
    pub fn invalidate(&self) -> Result<(), ()> {
        if self.dirty.swap(true, Ordering::AcqRel) {
            return Ok(());
        }
        self.tx
            .try_send(Item::Snapshot(self.dirty.clone()))
            .map_err(|_| {
                self.dirty.store(false, Ordering::Release);
                self.guard
                    .counters
                    .queue_full
                    .fetch_add(1, Ordering::Relaxed);
            })
    }
    pub fn try_send(&self, frame: ServerFrame) -> Result<(), ()> {
        let history = matches!(
            frame,
            ServerFrame::History { .. }
                | ServerFrame::HistoryDelta { .. }
                | ServerFrame::SearchResults { .. }
        );
        let result = if let ServerFrame::Result { id, .. } = &frame {
            Some(*id)
        } else {
            None
        };
        let attempt = || {
            let slot = self.tx.try_reserve().ok()?;
            let bytes = encode_control(&frame).ok()?;
            let permits = [self.bytes.clone(), self.guard.queued_bytes.clone()]
                .map(|s| s.try_acquire_many_owned(bytes.len() as u32).ok());
            let [Some(a), Some(b)] = permits else {
                return None;
            };
            slot.send(Item::Data {
                bytes,
                history,
                result,
                _permits: [a, b],
            });
            Some(())
        };
        attempt().ok_or_else(|| {
            self.guard
                .counters
                .queue_full
                .fetch_add(1, Ordering::Relaxed);
        })
    }
}

#[test]
fn snapshot_coalescing_and_byte_permit_release() {
    let guard = Protection::new(Default::default());
    let initial = guard.queued_bytes.available_permits();
    let (tx, mut rx) = channel(guard.clone());
    for _ in 0..100 {
        tx.invalidate().unwrap();
    }
    assert_eq!(rx.len(), 1);
    assert!(matches!(rx.try_recv(), Ok(Item::Snapshot(_))));
    let send = || {
        tx.try_send(ServerFrame::Result {
            id: Uuid::nil(),
            error: Some("x".repeat(750_000)),
        })
    };
    send().unwrap();
    send().unwrap();
    assert!(send().is_err());
    assert!(guard.queued_bytes.available_permits() < initial);
    drop(rx);
    assert_eq!(guard.queued_bytes.available_permits(), initial);
}

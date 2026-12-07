use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender, bounded};

use super::CACHE_DIRECTORY;
use super::pack::{BATCH_ENTRIES, PackWriter};

const QUEUE_FILES: usize = 256;
const QUEUE_BYTES: usize = 16 * 1024 * 1024;

pub(crate) struct DiskWriter {
    queue: Arc<WriteQueue>,
    worker: Option<JoinHandle<()>>,
}

pub(super) struct WriteQueue {
    sender: Mutex<Option<Sender<PendingWrite>>>,
    bytes: Arc<AtomicUsize>,
}

struct PendingWrite {
    key: u128,
    bytes: Vec<u8>,
    reserved: Arc<AtomicUsize>,
}

impl Drop for PendingWrite {
    fn drop(&mut self) {
        self.reserved
            .fetch_sub(self.bytes.capacity(), Ordering::Relaxed);
    }
}

impl DiskWriter {
    pub(crate) fn start(storage: &Path) -> Option<Self> {
        let directory = storage.join(CACHE_DIRECTORY);
        let (sender, receiver) = bounded::<PendingWrite>(QUEUE_FILES);
        let worker = thread::Builder::new()
            .name("php-analyzer-cache-write".into())
            .spawn(move || write_batches(&directory, receiver))
            .ok()?;
        Some(Self {
            queue: Arc::new(WriteQueue {
                sender: Mutex::new(Some(sender)),
                bytes: Arc::default(),
            }),
            worker: Some(worker),
        })
    }

    pub(super) fn queue(&self) -> Arc<WriteQueue> {
        Arc::clone(&self.queue)
    }
}

impl Drop for DiskWriter {
    fn drop(&mut self) {
        // Closing the queue also lets an obsolete scan stop enqueueing,
        // even if one of its workers still holds a DiskCache handle.
        self.queue.sender.lock().expect("cache write queue").take();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

impl WriteQueue {
    pub(super) fn send(&self, key: u128, bytes: Vec<u8>) {
        let capacity = bytes.capacity();
        if self
            .bytes
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |used| {
                used.checked_add(capacity)
                    .filter(|&size| size <= QUEUE_BYTES)
            })
            .is_err()
        {
            return;
        }

        let task = PendingWrite {
            key,
            bytes,
            reserved: Arc::clone(&self.bytes),
        };
        if let Some(sender) = self.sender.lock().expect("cache write queue").as_ref() {
            let _ = sender.try_send(task);
        }
    }
}

fn write_batches(directory: &Path, receiver: Receiver<PendingWrite>) {
    let mut writer = None;
    let mut tasks = Vec::with_capacity(BATCH_ENTRIES);
    while let Ok(first) = receiver.recv() {
        tasks.push(first);
        let deadline = Instant::now() + Duration::from_millis(3);
        while tasks.len() < BATCH_ENTRIES {
            let Ok(task) = receiver.recv_deadline(deadline) else {
                break;
            };
            tasks.push(task);
        }
        let result = append_batch(directory, &mut writer, &tasks);
        if result.is_none() {
            writer = None;
        }
        tasks.clear();
    }
}

fn append_batch(
    directory: &Path,
    writer: &mut Option<PackWriter>,
    tasks: &[PendingWrite],
) -> Option<()> {
    let pack = match writer {
        Some(pack) => pack,
        None => writer.insert(PackWriter::open(directory)?),
    };
    // Creating a batch borrows snapshot bytes until they are written.
    let snapshots: Vec<_> = tasks
        .iter()
        .map(|task| (task.key, task.bytes.as_slice()))
        .collect();
    pack.append(&snapshots).ok()
}

// SPDX-License-Identifier: Apache-2.0

//! The bounded buffer of specification section 12.4.
//!
//! Fixed capacity, drop-oldest eviction, a producer that never waits on the
//! consumer, and a consumer that waits without spinning. Section 12.4 states
//! why the producer must not block: "blocking a capture thread stalls the
//! kernel buffer behind it and converts a fragcap drop into a kernel drop,
//! which is both less visible and less controllable."
//!
//! The property this claims is that the producer never waits for the consumer
//! to make progress, not that the producer never blocks. The second is false of
//! any shared structure and would be a claim the code could not honor. The
//! producer does take a lock, and the critical section it waits for is a push
//! and at most one pop, held by a consumer that is itself never waiting on
//! anything outside this module. Sink slowness is therefore not expressible as
//! producer latency, which is what section 12.4 actually requires.
//!
//! Two details are load-bearing and easy to get wrong.
//!
//! **The eviction count lives here, not in the producer.** A producer that
//! unwinds takes its stack frame with it, and the count of packets that went
//! missing is exactly what an operator needs in that case. Slice S08 research
//! decision R-5.
//!
//! **The terminal item is exempt from the capacity bound.** Evicting an
//! observed packet to make room for fragcap's own bookkeeping would be loss
//! caused by the tool's shutdown rather than by a slow sink, and constitution
//! P-4 would then require counting it under a name that means something else.
//! The queue holds at most capacity plus one, and the extra is never a packet.
//! Research decision R-6.
//!
//! Crate-private. A bounded queue with eviction is not a seam the project
//! promises to anyone; [`super::Pipeline`] is.

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use crate::packet::CapturedPacket;
use crate::stats::CaptureStats;
use crate::InterfaceId;

const AGE_SAMPLE_INTERVAL: u64 = 64;
const MAX_INTERFACE_TALLIES: usize = 64;

/// What crosses the buffer.
#[derive(Debug)]
pub(crate) enum Item {
    /// One observation, parsed and attributed.
    Packet(Box<CapturedPacket>),
    /// The acquisition side finished, carrying its final counters. Sent exactly
    /// once, and exempt from the capacity bound.
    End(Box<CaptureStats>),
}

/// A timed consumer read distinguishes an idle open producer from completion.
pub(crate) enum TimedItem {
    Item(Item),
    Timeout,
    Closed,
}

/// Bounded aggregate measurements. These values describe the queue, not a
/// downstream sink, so a full queue alone never assigns blame to a sink.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct QueueMetrics {
    pub current_packets: usize,
    pub high_water_packets: usize,
    pub current_payload_bytes: usize,
    pub high_water_payload_bytes: usize,
    /// All packets omitted by the buffer, including an oversized arrival.
    pub dropped: u64,
    /// Previously queued packets displaced to admit a newer packet.
    pub evicted: u64,
    /// Arrivals too large for the configured byte budget.
    pub oversized: u64,
    pub dropped_payload_bytes: u64,
    pub first_drop_after: Option<Duration>,
    pub last_drop_after: Option<Duration>,
    pub dequeue_age_samples: u64,
    pub dequeue_age_total_ns: u64,
    pub dequeue_age_max_ns: u64,
    pub dropped_by_interface: BTreeMap<InterfaceId, u64>,
    pub unlocalized_interface_drops: u64,
}

#[derive(Debug)]
struct QueuedItem {
    item: Item,
    sampled_at: Option<Instant>,
}

/// The state both halves share, guarded by one mutex.
#[derive(Debug)]
struct Shared {
    queue: VecDeque<QueuedItem>,
    capacity: usize,
    byte_budget: Option<usize>,
    metrics: QueueMetrics,
    started: Instant,
    packet_pushes: u64,
    /// False once the producer is gone, for any reason including unwinding.
    open: bool,
}

/// A buffer's two halves, created together.
///
/// # Panics
///
/// If `capacity` is zero. [`super::Pipeline::new`] rejects that with a named
/// error and is the only caller today, but this function is reachable from
/// anywhere in the crate and a zero capacity is not merely useless here: every
/// push would find the queue full, pop nothing, and still advance the eviction
/// count, so the buffer would grow without bound while reporting losses that
/// did not happen. A counter that lies is the one failure this module exists to
/// prevent, so the precondition is enforced rather than documented.
#[cfg(test)]
pub(crate) fn channel(capacity: usize) -> (Producer, Consumer) {
    channel_with_budget(capacity, None)
}

/// Create the same bounded queue with an optional aggregate payload-byte cap.
/// The count cap remains active even when packet bodies are very small.
pub(crate) fn channel_with_budget(
    capacity: usize,
    byte_budget: Option<usize>,
) -> (Producer, Consumer) {
    assert!(capacity > 0, "a bounded buffer needs a non-zero capacity");
    let shared = Arc::new((
        Mutex::new(Shared {
            queue: VecDeque::new(),
            capacity,
            byte_budget,
            metrics: QueueMetrics::default(),
            started: Instant::now(),
            packet_pushes: 0,
            open: true,
        }),
        Condvar::new(),
    ));
    (
        Producer {
            shared: Arc::clone(&shared),
        },
        Consumer { shared },
    )
}

type Channel = Arc<(Mutex<Shared>, Condvar)>;

/// The acquisition side's handle. Not `Clone`: there is one producer, so
/// closing the buffer when it drops is unambiguous.
#[derive(Debug)]
pub(crate) struct Producer {
    shared: Channel,
}

impl Producer {
    /// Admit an item, evicting as many old packets as its byte and slot cost
    /// requires. An arrival larger than the whole byte budget is counted and
    /// refused without sacrificing eligible packets already queued.
    ///
    /// Never waits for the consumer to remove anything.
    pub(crate) fn push(&self, item: Item) -> u64 {
        let (lock, cvar) = &*self.shared;
        let mut shared = lock.lock().expect("the buffer mutex is never poisoned");
        let Item::Packet(ref incoming) = item else {
            // The terminal item is outside both bounds and evicts nothing.
            shared.queue.push_back(QueuedItem {
                item,
                sampled_at: None,
            });
            drop(shared);
            cvar.notify_one();
            return 0;
        };
        let length = incoming.captured_len();
        if shared.byte_budget.is_some_and(|budget| length > budget) {
            record_drop(&mut shared, incoming, true);
            drop(shared);
            return 1;
        }

        let mut displaced = Vec::new();
        while shared.metrics.current_packets >= shared.capacity
            || shared.byte_budget.is_some_and(|budget| {
                shared.metrics.current_payload_bytes.saturating_add(length) > budget
            })
        {
            let old = shared.queue.pop_front().expect("a full queue has a packet");
            let Item::Packet(packet) = old.item else {
                unreachable!("terminal items never occupy a packet slot");
            };
            shared.metrics.current_packets -= 1;
            shared.metrics.current_payload_bytes -= packet.captured_len();
            record_drop(&mut shared, &packet, false);
            displaced.push(packet);
        }

        let sampled_at = (shared.packet_pushes % AGE_SAMPLE_INTERVAL == 0).then(Instant::now);
        shared.packet_pushes = shared.packet_pushes.saturating_add(1);
        shared.queue.push_back(QueuedItem { item, sampled_at });
        shared.metrics.current_packets += 1;
        shared.metrics.current_payload_bytes += length;
        shared.metrics.high_water_packets = shared
            .metrics
            .high_water_packets
            .max(shared.metrics.current_packets);
        shared.metrics.high_water_payload_bytes = shared
            .metrics
            .high_water_payload_bytes
            .max(shared.metrics.current_payload_bytes);
        let dropped = displaced.len() as u64;
        drop(shared);
        // Free displaced payload outside the shared queue lock.
        drop(displaced);
        cvar.notify_one();
        dropped
    }
}

fn record_drop(shared: &mut Shared, packet: &CapturedPacket, oversized: bool) {
    let metrics = &mut shared.metrics;
    metrics.dropped = metrics.dropped.saturating_add(1);
    if oversized {
        metrics.oversized = metrics.oversized.saturating_add(1);
    } else {
        metrics.evicted = metrics.evicted.saturating_add(1);
    }
    metrics.dropped_payload_bytes = metrics
        .dropped_payload_bytes
        .saturating_add(packet.captured_len() as u64);
    let elapsed = shared.started.elapsed();
    metrics.first_drop_after.get_or_insert(elapsed);
    metrics.last_drop_after = Some(elapsed);
    if let Some(count) = metrics.dropped_by_interface.get_mut(&packet.interface) {
        *count = count.saturating_add(1);
    } else if metrics.dropped_by_interface.len() < MAX_INTERFACE_TALLIES {
        metrics.dropped_by_interface.insert(packet.interface, 1);
    } else {
        metrics.unlocalized_interface_drops = metrics.unlocalized_interface_drops.saturating_add(1);
    }
}

impl Drop for Producer {
    /// Close the buffer and wake the consumer.
    ///
    /// This runs during an unwinding panic as well as on an ordinary return,
    /// which is the whole point: the consumer observes an ending however the
    /// producer terminated, and cannot wait forever for a terminal item that
    /// will never arrive.
    fn drop(&mut self) {
        let (lock, cvar) = &*self.shared;
        if let Ok(mut shared) = lock.lock() {
            shared.open = false;
        }
        cvar.notify_all();
    }
}

/// The output side's handle.
#[derive(Debug)]
pub(crate) struct Consumer {
    shared: Channel,
}

impl Consumer {
    /// The next item, waiting while the buffer is empty and still open.
    ///
    /// `None` means the queue is empty and the producer is gone, which is the
    /// only ending.
    ///
    /// Test-only since slice S069: the sole production caller (the output
    /// loop) switched to [`Consumer::next_and_evicted`] so it can mirror the
    /// eviction count into a live-readable handle without a second lock
    /// acquisition. Kept, rather than deleted, so the buffer's own tests read
    /// as they did before, over the plain item-at-a-time shape.
    #[cfg(test)]
    pub(crate) fn next(&self) -> Option<Item> {
        self.next_and_evicted().0
    }

    /// How many packets the buffer evicted to admit newer ones.
    ///
    /// Readable after the producer is gone, which is why it lives in the shared
    /// state rather than in the producer's stack frame.
    #[cfg(test)]
    pub(crate) fn evicted(&self) -> u64 {
        let (lock, _) = &*self.shared;
        lock.lock()
            .expect("the buffer mutex is never poisoned")
            .metrics
            .evicted
    }

    /// Every buffer omission, including an arrival larger than the byte cap.
    #[cfg(test)]
    pub(crate) fn dropped(&self) -> u64 {
        self.metrics().dropped
    }

    /// One bounded snapshot, without a per-packet diagnostic log.
    pub(crate) fn metrics(&self) -> QueueMetrics {
        let (lock, _) = &*self.shared;
        lock.lock()
            .expect("the buffer mutex is never poisoned")
            .metrics
            .clone()
    }

    /// [`Consumer::next`], additionally returning the eviction count observed
    /// in the same lock hold.
    ///
    /// A caller that wants to mirror `evicted` into a live-readable counter on
    /// every pop (slice S069, the live capture status display) must not do so
    /// by calling `next()` then `evicted()` separately: that takes the shared
    /// mutex a second time per packet, doubling the lock traffic the
    /// acquisition thread's `Producer::push` also contends for, for the whole
    /// run's lifetime. This method reads `shared.evicted` inside the same
    /// critical section `next()` already opens, at no extra lock acquisition.
    pub(crate) fn next_and_evicted(&self) -> (Option<Item>, u64) {
        let (lock, cvar) = &*self.shared;
        let mut shared = lock.lock().expect("the buffer mutex is never poisoned");
        loop {
            if let Some(item) = take_next(&mut shared) {
                return (Some(item), shared.metrics.dropped);
            }
            if !shared.open {
                return (None, shared.metrics.dropped);
            }
            shared = cvar
                .wait(shared)
                .expect("the buffer mutex is never poisoned");
        }
    }

    /// Wait at most `timeout` for another item while the output thread has
    /// deferred causal decisions to reconsider. The producer's push still
    /// holds the mutex only for a queue operation and wakes this wait.
    pub(crate) fn next_and_evicted_timeout(&self, timeout: Duration) -> (TimedItem, u64) {
        let deadline = Instant::now() + timeout;
        let (lock, cvar) = &*self.shared;
        let mut shared = lock.lock().expect("the buffer mutex is never poisoned");
        loop {
            if let Some(item) = take_next(&mut shared) {
                return (TimedItem::Item(item), shared.metrics.dropped);
            }
            if !shared.open {
                return (TimedItem::Closed, shared.metrics.dropped);
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return (TimedItem::Timeout, shared.metrics.dropped);
            }
            shared = cvar
                .wait_timeout(shared, remaining)
                .expect("the buffer mutex is never poisoned")
                .0;
        }
    }
}

fn take_next(shared: &mut Shared) -> Option<Item> {
    let queued = shared.queue.pop_front()?;
    if let Item::Packet(packet) = &queued.item {
        shared.metrics.current_packets -= 1;
        shared.metrics.current_payload_bytes -= packet.captured_len();
        if let Some(sampled_at) = queued.sampled_at {
            let age = sampled_at.elapsed().as_nanos().min(u128::from(u64::MAX)) as u64;
            shared.metrics.dequeue_age_samples =
                shared.metrics.dequeue_age_samples.saturating_add(1);
            shared.metrics.dequeue_age_total_ns =
                shared.metrics.dequeue_age_total_ns.saturating_add(age);
            shared.metrics.dequeue_age_max_ns = shared.metrics.dequeue_age_max_ns.max(age);
        }
    }
    Some(queued.item)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::interface::InterfaceId;
    use crate::packet::{Payload, RawPacket, Timestamp};

    fn packet(n: u8) -> Item {
        Item::Packet(Box::new(CapturedPacket::from_raw(
            RawPacket::new(
                Timestamp::from_nanos(n as i64),
                Payload::copy_from_slice(&[n]),
                1,
            ),
            InterfaceId::default(),
        )))
    }

    fn packet_with_len(n: u8, len: usize) -> Item {
        Item::Packet(Box::new(CapturedPacket::from_raw(
            RawPacket::new(
                Timestamp::from_nanos(n as i64),
                Payload::copy_from_slice(&vec![n; len]),
                len as u32,
            ),
            InterfaceId::default(),
        )))
    }

    /// The marker byte a test packet was built with, so a sequence is
    /// identifiable after crossing the buffer.
    fn marker(item: &Item) -> u8 {
        match item {
            Item::Packet(p) => p.data[0],
            Item::End(_) => panic!("expected a packet, found the terminal item"),
        }
    }

    fn drain(c: &Consumer) -> Vec<u8> {
        let mut out = Vec::new();
        while let Some(item) = c.next() {
            match item {
                Item::Packet(p) => out.push(p.data[0]),
                Item::End(_) => break,
            }
        }
        out
    }

    // A zero capacity would make every push find the queue full, pop nothing,
    // and still advance the eviction count. `Pipeline::new` rejects it with a
    // named error; this is the crate-internal backstop for a caller that
    // bypassed it.
    #[test]
    #[should_panic(expected = "non-zero capacity")]
    fn a_zero_capacity_buffer_cannot_be_created() {
        let _ = channel(0);
    }

    // T009. FR-014.
    #[test]
    fn a_buffer_under_capacity_delivers_everything_in_push_order() {
        let (tx, rx) = channel(8);
        for n in 0..5 {
            tx.push(packet(n));
        }
        drop(tx);
        assert_eq!(drain(&rx), vec![0, 1, 2, 3, 4]);
        assert_eq!(rx.evicted(), 0, "nothing was full, so nothing was evicted");
    }

    #[test]
    fn buffer_budget_evicts_as_many_old_packets_as_one_large_packet_needs() {
        let (tx, rx) = channel_with_budget(10, Some(6));
        for n in 1..=3 {
            assert_eq!(tx.push(packet_with_len(n, 2)), 0);
        }
        assert_eq!(tx.push(packet_with_len(4, 3)), 2);
        assert_eq!(rx.metrics().high_water_packets, 3);
        assert_eq!(rx.metrics().high_water_payload_bytes, 6);
        assert_eq!(rx.metrics().current_payload_bytes, 5);
        assert_eq!(rx.metrics().evicted, 2);
        assert_eq!(rx.dropped(), 2);
        drop(tx);
        assert_eq!(drain(&rx), vec![3, 4]);
    }

    #[test]
    fn oversized_packet_is_counted_without_displacing_eligible_queued_packets() {
        let (tx, rx) = channel_with_budget(10, Some(6));
        tx.push(packet_with_len(1, 2));
        assert_eq!(tx.push(packet_with_len(2, 7)), 1);
        let metrics = rx.metrics();
        assert_eq!(metrics.oversized, 1);
        assert_eq!(metrics.evicted, 0);
        assert_eq!(metrics.dropped, 1);
        assert_eq!(metrics.current_payload_bytes, 2);
        drop(tx);
        assert_eq!(drain(&rx), vec![1]);
    }

    #[test]
    fn byte_budget_retains_small_packet_burst_under_hard_slot_limit() {
        let (tx, rx) = channel_with_budget(1_000, Some(1_024));
        for n in 0..1_000u16 {
            assert_eq!(tx.push(packet(n as u8)), 0);
        }
        assert_eq!(rx.metrics().high_water_packets, 1_000);
        assert_eq!(rx.metrics().high_water_payload_bytes, 1_000);
        assert_eq!(rx.dropped(), 0);
        drop(tx);
        assert_eq!(drain(&rx).len(), 1_000);
    }

    // T010. FR-012, FR-014, FR-016. The three properties together: the oldest
    // goes, the survivors keep their order, and the count matches.
    #[test]
    fn pushing_beyond_capacity_evicts_the_oldest_and_counts_each_one() {
        let (tx, rx) = channel(3);
        for n in 0..10 {
            tx.push(packet(n));
        }
        drop(tx);
        assert_eq!(
            drain(&rx),
            vec![7, 8, 9],
            "the three newest survive, in order"
        );
        assert_eq!(rx.evicted(), 7);
    }

    // T011. The degenerate but legitimate setting.
    #[test]
    fn a_capacity_of_one_evicts_on_every_push_after_the_first() {
        let (tx, rx) = channel(1);
        tx.push(packet(1));
        tx.push(packet(2));
        tx.push(packet(3));
        drop(tx);
        assert_eq!(drain(&rx), vec![3]);
        assert_eq!(rx.evicted(), 2);
    }

    // S069 T002. `next_and_evicted` must agree with `next()` plus a separate
    // `evicted()` call, across a push-evict-pop sequence, so a caller can
    // trust it as a drop-in replacement.
    #[test]
    fn next_and_evicted_agrees_with_next_and_evicted_called_separately() {
        let (tx, rx) = channel(1);
        tx.push(packet(1));
        tx.push(packet(2));
        tx.push(packet(3));
        tx.push(Item::End(Box::default()));
        drop(tx);

        let (item, evicted) = rx.next_and_evicted();
        assert_eq!(marker(&item.expect("the surviving packet")), 3);
        assert_eq!(evicted, 2, "two pushes evicted before this one arrived");
        assert_eq!(
            evicted,
            rx.evicted(),
            "must agree with a separate evicted() read"
        );

        let (item, evicted) = rx.next_and_evicted();
        assert!(matches!(item, Some(Item::End(_))));
        assert_eq!(evicted, 2, "the terminal item evicts nothing");

        let (item, evicted) = rx.next_and_evicted();
        assert!(
            item.is_none(),
            "the buffer is drained and the producer is gone"
        );
        assert_eq!(evicted, 2);
    }

    // T012. FR-030 and research R-6. The terminal item never costs a packet.
    #[test]
    fn the_terminal_item_is_admitted_without_evicting_a_packet() {
        let (tx, rx) = channel(2);
        tx.push(packet(1));
        tx.push(packet(2));
        assert_eq!(rx.evicted(), 0);

        tx.push(Item::End(Box::default()));
        assert_eq!(
            rx.evicted(),
            0,
            "admitting the terminal item must not discard an observation"
        );

        // Both packets are still here, followed by the terminal item.
        assert_eq!(marker(&rx.next().expect("first packet")), 1);
        assert_eq!(marker(&rx.next().expect("second packet")), 2);
        assert!(matches!(rx.next(), Some(Item::End(_))));
    }

    // T013. FR-030. A drained tail survives the producer going away.
    #[test]
    fn items_already_queued_survive_the_producer_being_dropped() {
        let (tx, rx) = channel(8);
        for n in 0..4 {
            tx.push(packet(n));
        }
        drop(tx);
        assert_eq!(drain(&rx), vec![0, 1, 2, 3]);
        assert!(rx.next().is_none(), "and only then does the buffer end");
    }

    // T014. Research R-5. The count an operator needs is exactly the one a
    // producer-side counter would have lost.
    #[test]
    fn the_eviction_count_outlives_the_producer() {
        let (tx, rx) = channel(2);
        for n in 0..6 {
            tx.push(packet(n));
        }
        drop(tx);
        assert_eq!(rx.evicted(), 4, "readable with no producer left to ask");
        assert_eq!(drain(&rx), vec![4, 5]);
        assert_eq!(rx.evicted(), 4, "and draining does not change it");
    }

    // FR-013, observably. A full buffer accepts a push and returns; if the
    // producer waited for the consumer, this would never finish, because there
    // is no consumer running.
    #[test]
    fn a_push_into_a_full_buffer_returns_with_no_consumer_present() {
        let (tx, rx) = channel(1);
        tx.push(packet(1));
        tx.push(packet(2));
        tx.push(packet(3));
        drop(tx);
        assert_eq!(drain(&rx), vec![3]);
    }

    // The ending the consumer sees when the producer never sent a terminal
    // item, which is what an unwinding acquisition side leaves behind.
    #[test]
    fn a_producer_that_sent_no_terminal_item_still_ends_the_buffer() {
        let (tx, rx) = channel(4);
        tx.push(packet(1));
        drop(tx);
        assert!(matches!(rx.next(), Some(Item::Packet(_))));
        assert!(
            rx.next().is_none(),
            "the consumer must not wait for a terminal item that is not coming"
        );
    }

    // The consumer blocks rather than spinning, and is woken by a push from
    // another thread. FR-015.
    #[test]
    fn the_consumer_waits_for_a_push_from_another_thread() {
        let (tx, rx) = channel(4);
        let writer = std::thread::spawn(move || {
            tx.push(packet(42));
            tx.push(Item::End(Box::default()));
        });
        // Blocks here until the spawned thread pushes.
        assert_eq!(marker(&rx.next().expect("the pushed packet arrives")), 42);
        assert!(matches!(rx.next(), Some(Item::End(_))));
        writer.join().expect("the writer thread finishes");
    }
}

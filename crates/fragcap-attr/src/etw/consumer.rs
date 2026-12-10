// SPDX-License-Identifier: Apache-2.0

//! Consuming the session, and fanning its events out to subscribers.
//!
//! `ProcessTrace` blocks until the trace is closed, so it runs on a thread of
//! its own and the callback publishes from there.
//!
//! The channel to subscribers is unbounded, and that is a decision rather than
//! an oversight. Specification section 12.4's bounded drop-oldest buffer is the
//! right shape for packets, which arrive faster than they can be written and
//! whose individual loss costs one packet. Process events arrive in the
//! thousands over a session and the loss of one start event costs a subtree.
//! There is therefore no discard path here to count, which is how P-4 is
//! satisfied for this stream; a bound with a counter would be counting the loss
//! the bound introduced.

use std::ffi::c_void;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{channel, sync_channel, Receiver, Sender, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use windows_sys::core::GUID;
use windows_sys::Win32::Foundation::{
    ERROR_CTX_CLOSE_PENDING, ERROR_SUCCESS, ERROR_WMI_INSTANCE_NOT_FOUND,
};
use windows_sys::Win32::System::Diagnostics::Etw::{
    CloseTrace, OpenTraceW, ProcessTrace, EVENT_HEADER_FLAG_32_BIT_HEADER, EVENT_RECORD,
    EVENT_TRACE_LOGFILEW, PROCESS_TRACE_MODE_EVENT_RECORD, PROCESS_TRACE_MODE_REAL_TIME,
};

use fragcap_core::flow::{FlowKey, Proto};
use fragcap_core::packet::Timestamp;
use fragcap_core::process::{CommandLine, ProcessEvent};

use super::network_owner::{EventKind, NetworkEvent};
use super::record::{filetime_to_unix_nanos, parse_end, parse_start, PointerWidth};

/// The Process MOF class, which is what the events themselves are tagged with.
///
/// Distinct from the provider GUID passed to `EnableTraceEx2` in
/// [`super::session`]. One turns the events on; this one identifies them.
/// `{3d6fa8d0-fe05-11d0-9dda-00c04fd7ba7c}`, written out field by field because
/// this binding line has no `GUID::from_u128`.
const PROCESS_MOF_CLASS: GUID = GUID {
    data1: 0x3d6f_a8d0,
    data2: 0xfe05,
    data3: 0x11d0,
    data4: [0x9d, 0xda, 0x00, 0xc0, 0x4f, 0xd7, 0xba, 0x7c],
};

/// Microsoft-Windows-Kernel-Network manifest records carry this provider GUID.
/// The session enables the same GUID at level 5 with keyword 0x30, matching
/// the independent S217 witness that delivered TCP connect/disconnect IDs 12/13.
const NETWORK_MOF_CLASS: GUID = GUID {
    data1: 0x7dd4_2a49,
    data2: 0x5329,
    data3: 0x4832,
    data4: [0x8d, 0xfd, 0x43, 0xd9, 0x79, 0x15, 0x3a, 0x88],
};

/// The callback cannot block on attribution. It admits only TCP connect and
/// disconnect records; send/receive volume is irrelevant to close-tail epoch
/// proof. A full queue is explicit loss, never a reason to assign an owner.
const NETWORK_QUEUE_CAPACITY: usize = 65_536;

const OPCODE_START: u8 = 1;
const OPCODE_END: u8 = 2;
const OPCODE_DC_START: u8 = 3;
const OPCODE_DC_END: u8 = 4;

/// The subscriber set and the startup backlog, under one lock so that a publish
/// and a subscribe cannot interleave to drop an event between them.
struct Fan {
    subscribers: Vec<Sender<ProcessEvent>>,
    /// Events published before the first subscriber attached.
    ///
    /// The consumer begins delivering the moment `OpenTraceW` returns, which is
    /// inside `EtwWatcher::start`, before the caller can subscribe: a caller
    /// subscribes only after `start` returns. Without this backlog, every event
    /// in that window, including the whole startup burst the snapshot is meant
    /// to overlap with, would be published to nobody and lost, recreating the
    /// gap the subscribe-before-snapshot ordering exists to prevent. The
    /// backlog holds those events until the first subscriber claims them.
    ///
    /// Unbounded, like the live channel and for the same reason (module docs):
    /// losing a start event costs a subtree, so there is no discard path here
    /// to count under P-4.
    backlog: Vec<ProcessEvent>,
    /// Set once the first subscriber has drained the backlog. After that the
    /// backlog is neither filled nor delivered again: later subscribers see
    /// live events only, which is the trait's documented per-subscriber
    /// contract. The bridge is for the first consumer, which is the tree.
    backlog_claimed: bool,
}

/// Shared between the consumer thread's callback and the watcher.
pub(super) struct Fanout {
    fan: Mutex<Fan>,
    network: Option<SyncSender<NetworkEvent>>,
    pub(super) network_unparsed: AtomicU64,
    pub(super) network_queue_omitted: AtomicU64,
    /// Records that arrived tagged as process events and did not parse. Counted
    /// because a record fragcap could not read is an observation it failed to
    /// make, and P-4 does not let one go unmentioned merely because it was the
    /// parser rather than the kernel that lost it.
    pub(super) unparsed: AtomicU64,
    /// Rundown events, which the kernel emits at session start to describe
    /// processes that were already running.
    ///
    /// Ignored here because the startup snapshot already covers those
    /// processes, and because a rundown record carries the same stale parent
    /// identifier a running process does, so treating one as a creation event
    /// would claim creation-time ancestry it does not have. Counted rather than
    /// silently dropped.
    pub(super) rundown_ignored: AtomicU64,
}

impl Fanout {
    pub(super) fn new() -> Self {
        Self::build(None)
    }

    pub(super) fn with_network() -> (Self, Receiver<NetworkEvent>) {
        Self::with_network_capacity(NETWORK_QUEUE_CAPACITY)
    }

    fn with_network_capacity(capacity: usize) -> (Self, Receiver<NetworkEvent>) {
        let (tx, rx) = sync_channel(capacity);
        (Self::build(Some(tx)), rx)
    }

    fn build(network: Option<SyncSender<NetworkEvent>>) -> Self {
        Fanout {
            fan: Mutex::new(Fan {
                subscribers: Vec::new(),
                backlog: Vec::new(),
                backlog_claimed: false,
            }),
            network,
            network_unparsed: AtomicU64::new(0),
            network_queue_omitted: AtomicU64::new(0),
            unparsed: AtomicU64::new(0),
            rundown_ignored: AtomicU64::new(0),
        }
    }

    pub(super) fn subscribe(&self) -> Receiver<ProcessEvent> {
        let (tx, rx) = channel();
        if let Ok(mut fan) = self.fan.lock() {
            // The first subscriber inherits every event published since the
            // consumer opened. Draining under the same lock that publish holds
            // means an event published concurrently is either in the backlog
            // (drained here) or sent to the now-registered subscriber, never
            // lost between the two.
            if !fan.backlog_claimed {
                for event in std::mem::take(&mut fan.backlog) {
                    let _ = tx.send(event);
                }
                fan.backlog_claimed = true;
            }
            fan.subscribers.push(tx);
        }
        rx
    }

    fn publish(&self, event: ProcessEvent) {
        if let Ok(mut fan) = self.fan.lock() {
            if !fan.backlog_claimed {
                fan.backlog.push(event.clone());
            }
            // A subscriber whose receiver has been dropped is removed. Nothing
            // is discarded by that: an event nobody is listening for was never
            // received, which is not the same as one received and thrown away.
            fan.subscribers.retain(|s| s.send(event.clone()).is_ok());
        }
    }

    fn publish_network(&self, event: NetworkEvent) {
        if let Some(sender) = &self.network {
            if matches!(
                sender.try_send(event),
                Err(TrySendError::Full(_) | TrySendError::Disconnected(_))
            ) {
                self.network_queue_omitted.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
}

/// A live consumer. Dropping it closes the trace, which unblocks
/// `ProcessTrace` on the consumer thread.
pub(super) struct Consumer {
    handle: Option<OwnedTrace>,
    thread: Option<std::thread::JoinHandle<u32>>,
}

/// Owns the trace immediately after OpenTraceW, including the interval before
/// worker creation succeeds. A failed spawn must not strand an open trace.
struct OwnedTrace {
    raw: u64,
    close: fn(u64) -> u32,
}

fn close_trace(raw: u64) -> u32 {
    // SAFETY: only an owned, successful OpenTraceW handle reaches this call.
    unsafe { CloseTrace(raw) }
}

impl OwnedTrace {
    fn close(mut self) -> u32 {
        let raw = std::mem::replace(&mut self.raw, u64::MAX);
        (self.close)(raw)
    }
}

impl Drop for OwnedTrace {
    fn drop(&mut self) {
        if self.raw != u64::MAX {
            (self.close)(self.raw);
        }
    }
}

pub(super) struct ConsumerStopTiming {
    pub close_us: u64,
    pub join_us: u64,
    pub complete: bool,
}

impl Consumer {
    /// Open the named session and start consuming it on a new thread.
    pub(super) fn open(name: &[u16], fanout: Arc<Fanout>) -> Option<Self> {
        let mut logfile: EVENT_TRACE_LOGFILEW = unsafe { std::mem::zeroed() };
        logfile.LoggerName = name.as_ptr() as *mut u16;
        logfile.Anonymous1.ProcessTraceMode =
            PROCESS_TRACE_MODE_REAL_TIME | PROCESS_TRACE_MODE_EVENT_RECORD;
        logfile.Anonymous2.EventRecordCallback = Some(on_event);
        // The callback receives this back as `UserContext`. The `Arc` clone
        // below keeps it alive for exactly as long as the consumer thread runs.
        logfile.Context = Arc::as_ptr(&fanout) as *mut c_void;

        // SAFETY: `logfile` is fully initialized above and lives across the
        // call, and `name` is a null-terminated wide string owned by the
        // session, which outlives this consumer.
        let handle = unsafe { OpenTraceW(&mut logfile) };
        if handle == u64::MAX {
            return None;
        }

        let held = Arc::clone(&fanout);
        Self::start_after_open(handle, close_trace, move |raw| {
            std::thread::Builder::new()
                .name("fragcap-etw".into())
                .spawn(move || {
                    // Keeps the context pointer valid for the whole blocking call.
                    let _held = held;
                    let h = raw;
                    // SAFETY: the handle came from a successful OpenTraceW and is
                    // closed by Consumer after the worker has started. ProcessTrace
                    // blocks until that close, after which Consumer joins it.
                    unsafe { ProcessTrace(&h, 1, std::ptr::null(), std::ptr::null()) }
                })
        })
    }

    fn start_after_open(
        raw: u64,
        close: fn(u64) -> u32,
        spawn: impl FnOnce(u64) -> io::Result<std::thread::JoinHandle<u32>>,
    ) -> Option<Self> {
        let handle = OwnedTrace { raw, close };
        let thread = spawn(handle.raw).ok()?;
        Some(Self {
            handle: Some(handle),
            thread: Some(thread),
        })
    }

    pub(super) fn close_and_join(&mut self) -> ConsumerStopTiming {
        self.close_and_join_with_phases(&mut |_| {})
    }

    /// Expose the two potentially blocking ETW boundaries to the caller while
    /// they are in progress. A completed timing alone cannot identify a join
    /// that never returned.
    pub(super) fn close_and_join_with_phases(
        &mut self,
        phase: &mut impl FnMut(&'static str),
    ) -> ConsumerStopTiming {
        let mut complete = true;
        phase("etw_consumer_close_start");
        let close_started = Instant::now();
        if let Some(handle) = self.handle.take() {
            let code = handle.close();
            complete &= code == ERROR_SUCCESS || code == ERROR_CTX_CLOSE_PENDING;
        }
        let close_us = u64::try_from(close_started.elapsed().as_micros()).unwrap_or(u64::MAX);
        phase("etw_consumer_close_complete");
        phase("etw_consumer_join_start");
        let join_started = Instant::now();
        if let Some(thread) = self.thread.take() {
            // A real-time ProcessTrace may report that its source is gone
            // after the owned controller has deliberately stopped it.
            complete &= matches!(
                thread.join(),
                Ok(ERROR_SUCCESS | ERROR_WMI_INSTANCE_NOT_FOUND)
            );
        }
        phase("etw_consumer_join_complete");
        ConsumerStopTiming {
            close_us,
            join_us: u64::try_from(join_started.elapsed().as_micros()).unwrap_or(u64::MAX),
            complete,
        }
    }
}

impl Drop for Consumer {
    fn drop(&mut self) {
        let _ = self.close_and_join();
    }
}

fn same_guid(a: &GUID, b: &GUID) -> bool {
    a.data1 == b.data1 && a.data2 == b.data2 && a.data3 == b.data3 && a.data4 == b.data4
}

/// The trace callback. Runs on the consumer thread, once per event.
///
/// # Safety
///
/// Called by the platform with a valid `EVENT_RECORD` whose `UserContext` is
/// the pointer installed in `Consumer::open`, which points at an `Arc<Fanout>`
/// held alive by the consumer thread for the duration of `ProcessTrace`.
unsafe extern "system" fn on_event(record: *mut EVENT_RECORD) {
    if record.is_null() {
        return;
    }
    let r = &*record;

    if same_guid(&r.EventHeader.ProviderId, &NETWORK_MOF_CLASS) {
        let ctx = r.UserContext as *const Fanout;
        if !ctx.is_null() {
            let fanout = &*ctx;
            if fanout.network.is_some() {
                let descriptor = r.EventHeader.EventDescriptor;
                if network_kind(descriptor.Id).is_some() {
                    let decoded = if r.UserData.is_null() {
                        None
                    } else {
                        let data = std::slice::from_raw_parts(
                            r.UserData as *const u8,
                            r.UserDataLength as usize,
                        );
                        parse_network(
                            descriptor.Id,
                            descriptor.Opcode,
                            descriptor.Version,
                            data,
                            Timestamp::from_nanos(filetime_to_unix_nanos(r.EventHeader.TimeStamp)),
                        )
                    };
                    match decoded {
                        Some(event) => fanout.publish_network(event),
                        None => {
                            fanout.network_unparsed.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                }
            }
        }
        return;
    }

    // `GUID` has no `PartialEq` in `windows-sys`, which is a raw-bindings
    // crate. Compared field by field rather than by transmuting to bytes.
    if !same_guid(&r.EventHeader.ProviderId, &PROCESS_MOF_CLASS) {
        return;
    }
    let ctx = r.UserContext as *const Fanout;
    if ctx.is_null() {
        return;
    }
    let fanout = &*ctx;

    let opcode = r.EventHeader.EventDescriptor.Opcode;
    if opcode == OPCODE_DC_START || opcode == OPCODE_DC_END {
        fanout.rundown_ignored.fetch_add(1, Ordering::Relaxed);
        return;
    }
    if opcode != OPCODE_START && opcode != OPCODE_END {
        return;
    }

    let width = if r.EventHeader.Flags & (EVENT_HEADER_FLAG_32_BIT_HEADER as u16) != 0 {
        PointerWidth::Four
    } else {
        PointerWidth::Eight
    };

    if r.UserData.is_null() || r.UserDataLength == 0 {
        fanout.unparsed.fetch_add(1, Ordering::Relaxed);
        return;
    }
    let data = std::slice::from_raw_parts(r.UserData as *const u8, r.UserDataLength as usize);

    // The session sets its client context to system time, so this is a
    // FILETIME rather than a performance counter. See `session.rs`.
    let at = Timestamp::from_nanos(filetime_to_unix_nanos(r.EventHeader.TimeStamp));

    let version = r.EventHeader.EventDescriptor.Version;

    if opcode == OPCODE_START {
        match parse_start(data, version, width) {
            Some(f) => fanout.publish(ProcessEvent::Started {
                pid: f.pid,
                parent: f.parent,
                image: f.image.into(),
                command_line: match f.command_line {
                    Some(c) => CommandLine::observed(c),
                    None => CommandLine::Unavailable,
                },
                at,
            }),
            None => {
                fanout.unparsed.fetch_add(1, Ordering::Relaxed);
            }
        }
    } else {
        match parse_end(data, width) {
            Some(pid) => fanout.publish(ProcessEvent::Exited { pid, at }),
            None => {
                fanout.unparsed.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
}

fn network_kind(id: u16) -> Option<EventKind> {
    match id {
        12 | 28 => Some(EventKind::Connect),
        13 | 29 => Some(EventKind::Disconnect),
        _ => None,
    }
}

/// Decode the version-zero TCP/IP event layout measured in the saved native
/// trace. Address order is destination then source; ports are network order.
/// The connection identifier is absent when its recorded value is zero.
fn parse_network(
    id: u16,
    opcode: u8,
    version: u8,
    data: &[u8],
    at: Timestamp,
) -> Option<NetworkEvent> {
    let kind = network_kind(id)?;
    let ipv6 = id >= 26;
    let expected_opcode = if ipv6 { id - 16 } else { id };
    if version != 0 || u16::from(opcode) != expected_opcode {
        return None;
    }
    let expected_len = match (kind, ipv6) {
        (EventKind::Connect, false) => 44,
        (EventKind::Connect, true) => 68,
        (EventKind::Disconnect, false) => 28,
        (EventKind::Disconnect, true) => 52,
        (EventKind::Send | EventKind::Receive, _) => return None,
    };
    if data.len() != expected_len {
        return None;
    }
    let pid = u32::from_le_bytes(data[0..4].try_into().ok()?);
    let (remote_ip, local_ip, port_offset) = if ipv6 {
        let remote = Ipv6Addr::from(<[u8; 16]>::try_from(&data[8..24]).ok()?);
        let local = Ipv6Addr::from(<[u8; 16]>::try_from(&data[24..40]).ok()?);
        (IpAddr::V6(remote), IpAddr::V6(local), 40)
    } else {
        let remote = Ipv4Addr::from(<[u8; 4]>::try_from(&data[8..12]).ok()?);
        let local = Ipv4Addr::from(<[u8; 4]>::try_from(&data[12..16]).ok()?);
        (IpAddr::V4(remote), IpAddr::V4(local), 16)
    };
    let remote_port = u16::from_be_bytes(data[port_offset..port_offset + 2].try_into().ok()?);
    let local_port = u16::from_be_bytes(data[port_offset + 2..port_offset + 4].try_into().ok()?);
    let raw_connection_id = u32::from_le_bytes(data[data.len() - 4..].try_into().ok()?);
    Some(NetworkEvent {
        kind,
        flow: FlowKey {
            proto: Proto::Tcp,
            local: SocketAddr::new(local_ip, local_port),
            remote: SocketAddr::new(remote_ip, remote_port),
        },
        pid,
        connection_id: (raw_connection_id != 0).then_some(u64::from(raw_connection_id)),
        at,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    use std::net::SocketAddr;

    static FAKE_CLOSES: AtomicUsize = AtomicUsize::new(0);
    static CLOSE_TEST: Mutex<()> = Mutex::new(());

    fn fake_close(_raw: u64) -> u32 {
        FAKE_CLOSES.fetch_add(1, Ordering::SeqCst);
        ERROR_SUCCESS
    }

    #[test]
    fn trace_open_is_closed_once_when_worker_creation_fails() {
        let _lock = CLOSE_TEST.lock().unwrap();
        FAKE_CLOSES.store(0, Ordering::SeqCst);
        let consumer = Consumer::start_after_open(42, fake_close, |_| {
            Err(io::Error::other("synthetic thread failure"))
        });
        assert!(consumer.is_none());
        assert_eq!(FAKE_CLOSES.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn trace_open_is_closed_once_on_normal_stop_and_drop() {
        let _lock = CLOSE_TEST.lock().unwrap();
        FAKE_CLOSES.store(0, Ordering::SeqCst);
        let mut consumer = Consumer::start_after_open(42, fake_close, |_| {
            std::thread::Builder::new().spawn(|| ERROR_SUCCESS)
        })
        .expect("synthetic worker");
        assert!(consumer.close_and_join().complete);
        drop(consumer);
        assert_eq!(FAKE_CLOSES.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn shutdown_reports_the_last_reached_close_and_join_boundary() {
        let _lock = CLOSE_TEST.lock().unwrap();
        FAKE_CLOSES.store(0, Ordering::SeqCst);
        let mut consumer = Consumer::start_after_open(42, fake_close, |_| {
            std::thread::Builder::new().spawn(|| ERROR_SUCCESS)
        })
        .expect("synthetic worker");
        let mut phases = Vec::new();
        let result = consumer.close_and_join_with_phases(&mut |phase| phases.push(phase));
        assert!(result.complete);
        assert_eq!(FAKE_CLOSES.load(Ordering::SeqCst), 1);
        assert_eq!(
            phases,
            [
                "etw_consumer_close_start",
                "etw_consumer_close_complete",
                "etw_consumer_join_start",
                "etw_consumer_join_complete",
            ]
        );
        drop(consumer);
        assert_eq!(FAKE_CLOSES.load(Ordering::SeqCst), 1);
    }

    fn started(pid: u32) -> ProcessEvent {
        ProcessEvent::started(
            pid,
            1,
            "C:\\a.exe",
            "a.exe",
            Timestamp::from_nanos(pid as i64),
        )
    }

    #[test]
    fn the_first_subscriber_inherits_events_published_before_it_attached() {
        // This is the startup gap: the consumer begins publishing the moment
        // the trace opens, inside `EtwWatcher::start`, before any caller can
        // subscribe. Those events must reach the first subscriber rather than
        // being lost.
        let fanout = Fanout::new();
        fanout.publish(started(10));
        fanout.publish(started(20));

        let rx = fanout.subscribe();
        let got: Vec<_> = rx.try_iter().map(|e| e.pid()).collect();
        assert_eq!(
            got,
            vec![10, 20],
            "the backlog reaches the first subscriber"
        );
    }

    #[test]
    fn a_late_second_subscriber_gets_live_events_only() {
        // The backlog bridges the gap for the first consumer, which is the
        // tree. A second subscriber sees only what is published after it, which
        // is the trait's per-subscriber contract, so that two subscribers
        // feeding one tree cannot double-apply the startup burst.
        let fanout = Fanout::new();
        fanout.publish(started(10));
        let first = fanout.subscribe();
        let second = fanout.subscribe();

        fanout.publish(started(20));

        let a: Vec<_> = first.try_iter().map(|e| e.pid()).collect();
        let b: Vec<_> = second.try_iter().map(|e| e.pid()).collect();
        assert_eq!(
            a,
            vec![10, 20],
            "the first sees the backlog and the live event"
        );
        assert_eq!(b, vec![20], "the second sees the live event only");
    }

    #[test]
    fn with_no_subscriber_the_backlog_retains_rather_than_discards() {
        // Unbounded, like the live channel: losing a start event costs a
        // subtree, so nothing here is dropped while waiting for a subscriber.
        let fanout = Fanout::new();
        for pid in 0..1000 {
            fanout.publish(started(pid));
        }
        let rx = fanout.subscribe();
        assert_eq!(rx.try_iter().count(), 1000);
    }

    fn from_hex(hex: &str) -> Vec<u8> {
        hex.as_bytes()
            .chunks_exact(2)
            .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
            .collect()
    }

    #[test]
    fn native_ipv4_connect_and_disconnect_map_zero_connid_to_none() {
        let connect = from_hex("a86f0100000000007f0000017f000001ffffe3a9b405010000000100ffff0000080008000000000000000000");
        let disconnect = from_hex("a86f0100000000007f0000017f000001ffffe3a90000000000000000");
        let at = Timestamp::from_nanos(1_796_768_122_966_090_400);
        let opened = parse_network(12, 12, 0, &connect, at).unwrap();
        assert_eq!(opened.kind, EventKind::Connect);
        assert_eq!(opened.pid, 94_120);
        assert_eq!(
            opened.flow.local,
            "127.0.0.1:58281".parse::<SocketAddr>().unwrap()
        );
        assert_eq!(
            opened.flow.remote,
            "127.0.0.1:65535".parse::<SocketAddr>().unwrap()
        );
        assert_eq!(opened.connection_id, None);
        let closed = parse_network(13, 13, 0, &disconnect, at).unwrap();
        assert_eq!(closed.kind, EventKind::Disconnect);
        assert_eq!(closed.flow, opened.flow);
        assert_eq!(closed.at, at);
        assert_eq!(parse_network(12, 12, 1, &connect, at), None);
        assert_eq!(parse_network(12, 13, 0, &connect, at), None);
        assert_eq!(parse_network(12, 12, 0, &connect[..43], at), None);
        for id in [10, 11, 26, 27] {
            assert_eq!(
                network_kind(id),
                None,
                "send/receive are outside the close-tail reader"
            );
        }
    }

    #[test]
    fn native_ipv6_connect_and_disconnect_preserve_address_family() {
        let connect = from_hex("a8340000000000000000000000000000000000000000000100000000000000000000000000000001fffffaa8a005010000000100ffff0000080008000000000000000000");
        let disconnect = from_hex("a8340000000000000000000000000000000000000000000100000000000000000000000000000001fffffaa80000000000000000");
        let at = Timestamp::from_nanos(1_796_768_169_970_978_200);
        let opened = parse_network(28, 12, 0, &connect, at).unwrap();
        assert_eq!(opened.kind, EventKind::Connect);
        assert_eq!(opened.pid, 13_480);
        assert_eq!(
            opened.flow.local,
            "[::1]:64168".parse::<SocketAddr>().unwrap()
        );
        assert_eq!(
            opened.flow.remote,
            "[::1]:65535".parse::<SocketAddr>().unwrap()
        );
        assert_eq!(opened.connection_id, None);
        let closed = parse_network(29, 13, 0, &disconnect, at).unwrap();
        assert_eq!(closed.kind, EventKind::Disconnect);
        assert_eq!(closed.flow, opened.flow);
    }

    #[test]
    fn network_queue_omission_is_counted_without_blocking_callback() {
        let (fanout, rx) = Fanout::with_network_capacity(1);
        let event = NetworkEvent {
            kind: EventKind::Connect,
            flow: FlowKey {
                proto: Proto::Tcp,
                local: "127.0.0.1:1".parse().unwrap(),
                remote: "127.0.0.1:2".parse().unwrap(),
            },
            pid: 1,
            connection_id: None,
            at: Timestamp::from_nanos(1),
        };
        fanout.publish_network(event);
        fanout.publish_network(event);
        assert_eq!(fanout.network_queue_omitted.load(Ordering::Relaxed), 1);
        assert_eq!(rx.try_recv().unwrap(), event);
    }
}

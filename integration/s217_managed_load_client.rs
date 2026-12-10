// SPDX-License-Identifier: Apache-2.0

//! Disposable no-game packet source for the S217 native load witness.
//! Fragcap launches this executable as the exact managed target. All settings
//! are supplied through the runner's private child environment.

use std::env;
use std::fs;
use std::io;
use std::net::{SocketAddr, UdpSocket};
use std::path::PathBuf;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const PREFIX: &[u8; 8] = b"S217LOAD";

fn required(name: &str) -> io::Result<String> {
    env::var(name)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, format!("missing {name}")))
}

fn now_us() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_micros()
}

fn run() -> io::Result<()> {
    let peer: SocketAddr = required("S217_LOAD_PEER")?
        .parse()
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "bad S217_LOAD_PEER"))?;
    let role = required("S217_LOAD_ROLE")?;
    let role_byte = match role.as_str() {
        "target" => b'T',
        "unrelated" => b'U',
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "bad S217_LOAD_ROLE",
            ))
        }
    };
    let count: u32 = required("S217_LOAD_COUNT")?
        .parse()
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "bad S217_LOAD_COUNT"))?;
    if !(1..=100_000).contains(&count) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "count outside fixture bound",
        ));
    }
    let spacing_us: u64 = required("S217_LOAD_SPACING_US")?
        .parse()
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "bad S217_LOAD_SPACING_US"))?;
    if spacing_us > 100_000 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "spacing outside fixture bound",
        ));
    }
    let slow_count: u32 = required("S217_LOAD_SLOW_COUNT")?
        .parse()
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "bad S217_LOAD_SLOW_COUNT"))?;
    if slow_count > count {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "slow count exceeds fixture count",
        ));
    }
    let hold_ms: u64 = required("S217_LOAD_HOLD_MS")?
        .parse()
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "bad S217_LOAD_HOLD_MS"))?;
    if hold_ms > 15_000 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "hold time outside fixture bound",
        ));
    }
    let go = PathBuf::from(required("S217_LOAD_GO")?);
    let ready = PathBuf::from(required("S217_LOAD_READY")?);
    let ledger = PathBuf::from(required("S217_LOAD_LEDGER")?);
    if !go.is_absolute()
        || !ready.is_absolute()
        || !ledger.is_absolute()
        || go.parent() != ledger.parent()
        || go.parent() != ready.parent()
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "fixture paths must share an exact parent",
        ));
    }
    let bind = if peer.is_ipv4() {
        "127.0.0.1:0"
    } else {
        "[::1]:0"
    };
    // For two loopback endpoints, Fragcap's canonical flow key places the
    // lower port in its local slot. UDP socket attribution consults that slot.
    // Make the sender the lower endpoint so this fixture measures the intended
    // process-scoped load, rather than attributing both roles to the peer.
    let socket = (0..128)
        .find_map(|_| {
            let candidate = UdpSocket::bind(bind).ok()?;
            (candidate.local_addr().ok()?.port() < peer.port()).then_some(candidate)
        })
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::AddrNotAvailable,
                "could not bind a source port below the loopback peer",
            )
        })?;
    let local = socket.local_addr()?;
    // Publish the bound tuple atomically before GO. The runner proves the
    // canonical loopback ordering for both roles before releasing any packet.
    let receipt = format!(
        "{{\"pid\":{},\"local\":\"{local}\",\"peer\":\"{peer}\"}}\n",
        std::process::id()
    );
    let staged_ready = ready.with_extension("part");
    fs::write(&staged_ready, receipt)?;
    fs::rename(&staged_ready, &ready)?;
    let deadline = Instant::now() + Duration::from_secs(12);
    while !go.is_file() {
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "GO release not observed",
            ));
        }
        thread::sleep(Duration::from_millis(10));
    }
    let started_us = now_us();
    let mut marker = [0u8; 64];
    marker[..8].copy_from_slice(PREFIX);
    marker[8] = role_byte;
    for sequence in 0..count {
        marker[9..13].copy_from_slice(&sequence.to_be_bytes());
        socket.send_to(&marker, peer)?;
        if sequence < slow_count && spacing_us > 0 {
            thread::sleep(Duration::from_micros(spacing_us));
        }
    }
    let ended_us = now_us();
    let body = format!(
        "{{\"schema\":\"fragcap-s217-load-v1\",\"role\":\"{role}\",\"count\":{count},\"spacing_us\":{spacing_us},\"slow_count\":{slow_count},\"pid\":{},\"local\":\"{local}\",\"peer\":\"{peer}\",\"started_us\":{started_us},\"ended_us\":{ended_us}}}\n",
        std::process::id()
    );
    fs::write(&ledger, body)?;
    thread::sleep(Duration::from_millis(hold_ms));
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("S217 fixture: {error}");
        std::process::exit(1);
    }
}

// SPDX-License-Identifier: Apache-2.0

//! Standalone, dependency-free S217 socket sender. Compile with rustc into an
//! exact approved scratch path; never ship or install this test executable.

use std::env;
use std::io::{BufRead, Write};
use std::net::{SocketAddr, TcpStream, UdpSocket};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

enum PreparedFlow {
    Tcp(TcpStream, SocketAddr, u128, Instant),
    Udp(UdpSocket, SocketAddr, u128, Instant),
}

impl PreparedFlow {
    fn local(&self) -> SocketAddr {
        match self {
            Self::Tcp(_, local, _, _) | Self::Udp(_, local, _, _) => *local,
        }
    }

    fn opened(&self) -> (u128, Instant) {
        match self {
            Self::Tcp(_, _, wall, elapsed) | Self::Udp(_, _, wall, elapsed) => (*wall, *elapsed),
        }
    }

    fn send(&mut self, marker: &[u8]) -> Result<(), String> {
        match self {
            Self::Tcp(socket, _, _, _) => socket.write_all(marker).map_err(|e| e.to_string()),
            Self::Udp(socket, _, _, _) => {
                socket.send(marker).map_err(|e| e.to_string())?;
                Ok(())
            }
        }
    }
}

fn prepare_flow(peer: SocketAddr, protocol: &str) -> Result<PreparedFlow, String> {
    // The loopback parser sorts same-address endpoints. If the sender uses a
    // larger port, the receiver can appear to be the local endpoint. Do not
    // send a marker from a socket whose owner cannot be tested unambiguously.
    for _ in 0..16 {
        let opened_wall = now_us();
        let opened_elapsed = Instant::now();
        let prepared = if protocol == "tcp" {
            let socket = TcpStream::connect(peer).map_err(|e| e.to_string())?;
            socket.set_nodelay(true).map_err(|e| e.to_string())?;
            let local = socket.local_addr().map_err(|e| e.to_string())?;
            PreparedFlow::Tcp(socket, local, opened_wall, opened_elapsed)
        } else if protocol == "udp" {
            let bind = if peer.is_ipv4() {
                "0.0.0.0:0"
            } else {
                "[::]:0"
            };
            let socket = UdpSocket::bind(bind).map_err(|e| e.to_string())?;
            socket.connect(peer).map_err(|e| e.to_string())?;
            let local = socket.local_addr().map_err(|e| e.to_string())?;
            PreparedFlow::Udp(socket, local, opened_wall, opened_elapsed)
        } else {
            return Err("protocol must be tcp or udp".into());
        };
        if prepared.local().ip() == peer.ip() && prepared.local().port() < peer.port() {
            return Ok(prepared);
        }
        if protocol == "tcp" {
            // Retrying a TCP connect emits another SYN. That unmarked flow
            // could claim the cooldown and invalidate a passing timing case.
            return Err("TCP sender port did not precede the loopback peer".into());
        }
    }
    Err("could not prepare a sender port below the loopback peer".into())
}

fn now_us() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("fixture clock before Unix epoch")
        .as_micros()
}

fn send_flow(
    peer: SocketAddr,
    protocol: &str,
    marker: u64,
    role: &str,
    flow_role: &str,
    hold_ms: u64,
    ready: Option<mpsc::Sender<()>>,
) -> Result<(), String> {
    send_prepared_flow(
        prepare_flow(peer, protocol)?,
        peer,
        protocol,
        marker,
        role,
        flow_role,
        hold_ms,
        ready,
    )
}

fn send_prepared_flow(
    mut prepared: PreparedFlow,
    peer: SocketAddr,
    protocol: &str,
    marker: u64,
    role: &str,
    flow_role: &str,
    hold_ms: u64,
    ready: Option<mpsc::Sender<()>>,
) -> Result<(), String> {
    let marker = format!("S217-{marker:016x}");
    let local = prepared.local();
    let (started, opened_elapsed) = prepared.opened();
    prepared.send(marker.as_bytes())?;
    if let Some(tx) = ready {
        let _ = tx.send(());
    }
    thread::sleep(Duration::from_millis(hold_ms).saturating_sub(opened_elapsed.elapsed()));
    drop(prepared);
    let ended = now_us();
    let family = if peer.is_ipv4() { "ipv4" } else { "ipv6" };
    println!(
        "{{\"event\":\"fixture.flow_sent\",\"marker\":\"{marker}\",\"family\":\"{family}\",\"protocol\":\"{protocol}\",\
         \"src\":\"{}\",\"sport\":{},\"dst\":\"{}\",\"dport\":{},\
         \"role\":\"{role}\",\"flow_role\":\"{flow_role}\",\
         \"start_us\":{started},\"end_us\":{ended}}}",
        local.ip(),
        local.port(),
        peer.ip(),
        peer.port()
    );
    Ok(())
}

fn run() -> Result<(), String> {
    let args: Vec<String> = env::args().collect();
    if args.len() != 5 {
        return Err("usage: s217-native-client <target|unrelated> <tcp|udp> \
                    <idle|saturated> <peer-socket-address>"
            .into());
    }
    let role = args[1].as_str();
    let protocol = args[2].as_str();
    let variant = args[3].as_str();
    let peer: SocketAddr = args[4].parse().map_err(|e| format!("{e}"))?;
    if !matches!(protocol, "tcp" | "udp") || !matches!(variant, "idle" | "saturated") {
        return Err("invalid protocol or variant".into());
    }
    if role == "unrelated" {
        println!("{{\"event\":\"fixture.waiting\"}}");
        std::io::stdout().flush().map_err(|e| e.to_string())?;
        let mut instruction = String::new();
        if variant == "saturated" {
            std::io::stdin()
                .lock()
                .read_line(&mut instruction)
                .map_err(|e| e.to_string())?;
            if instruction.trim() != "COOLDOWN" {
                return Err("runner did not authorize unrelated cooldown".into());
            }
            send_flow(peer, protocol, 4, role, "cooldown", 10, None)?;
            std::io::stdout().flush().map_err(|e| e.to_string())?;
            instruction.clear();
        }
        std::io::stdin()
            .lock()
            .read_line(&mut instruction)
            .map_err(|e| e.to_string())?;
        if instruction.trim() != "SENTINEL" {
            return Err("runner did not authorize unrelated sentinel".into());
        }
        return send_flow(peer, protocol, 3, role, "sentinel", 10, None);
    }
    if role != "target" {
        return Err("role must be target or unrelated".into());
    }
    // The runner waits for Fragcap's exact stage.matched event before sending
    // this line. A closed stdin is a failed fixture, never permission to send.
    println!("S217_WAITING");
    let mut instruction = String::new();
    std::io::stdin()
        .lock()
        .read_line(&mut instruction)
        .map_err(|e| e.to_string())?;
    if instruction.trim() != "GO" {
        return Err("runner did not acknowledge target acquisition".into());
    }
    let (ready_tx, ready_rx) = mpsc::channel();
    let control_protocol = protocol.to_owned();
    let control = thread::spawn(move || {
        send_flow(
            peer,
            &control_protocol,
            1,
            "target",
            "control",
            2_000,
            Some(ready_tx),
        )
    });
    // The control socket must be open before the short-flow sequence. A failed
    // connect is reported by the control thread and stops this fixture.
    if ready_rx.recv_timeout(Duration::from_millis(800)).is_err() {
        return Err("control flow did not open".into());
    }
    // Let the initial control-flow unknown-endpoint request age beyond its
    // 200 ms trigger floor before testing the next fresh port.
    thread::sleep(Duration::from_millis(300));
    println!("{{\"event\":\"fixture.short_ready\"}}");
    std::io::stdout().flush().map_err(|e| e.to_string())?;
    instruction.clear();
    std::io::stdin()
        .lock()
        .read_line(&mut instruction)
        .map_err(|e| e.to_string())?;
    if instruction.trim() != "PREPARE_SHORT" {
        return Err("runner did not authorize short-flow preparation".into());
    }
    let prepared = prepare_flow(peer, protocol)?;
    println!(
        "{{\"event\":\"fixture.short_prepared\",\"src\":\"{}\",\"sport\":{},\
         \"dst\":\"{}\",\"dport\":{},\"protocol\":\"{}\"}}",
        prepared.local().ip(),
        prepared.local().port(),
        peer.ip(),
        peer.port(),
        protocol
    );
    std::io::stdout().flush().map_err(|e| e.to_string())?;
    instruction.clear();
    std::io::stdin()
        .lock()
        .read_line(&mut instruction)
        .map_err(|e| e.to_string())?;
    if instruction.trim() != "SHORT" {
        return Err("runner did not authorize target short flow".into());
    }
    send_prepared_flow(prepared, peer, protocol, 2, "target", "short", 250, None)?;
    control.join().map_err(|_| "control thread panicked")??;
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("S217 fixture error: {error}");
        std::process::exit(1);
    }
}

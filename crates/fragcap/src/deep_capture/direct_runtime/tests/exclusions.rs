// SPDX-License-Identifier: Apache-2.0

//! Controlled, same-client checks for explicit destination exclusions.

use super::*;

const TIMEOUT: Duration = Duration::from_secs(5);

/// The peer echoes the source address it actually saw for each excluded exchange.
pub(super) fn exchange_client(excluded: SocketAddr, control: SocketAddr) {
    assert!(excluded.ip().is_loopback());
    assert_eq!(control.ip(), excluded.ip());
    assert_ne!(excluded.port(), control.port());
    for peer in [excluded, control] {
        let mut tcp = TcpStream::connect_timeout(&peer, TIMEOUT).unwrap();
        let local = tcp.local_addr().unwrap();
        tcp.set_read_timeout(Some(TIMEOUT)).unwrap();
        tcp.set_write_timeout(Some(TIMEOUT)).unwrap();
        tcp.write_all(b"runtime-client-request").unwrap();
        tcp.shutdown(std::net::Shutdown::Write).unwrap();
        let mut reply = Vec::new();
        (&mut tcp).take(128).read_to_end(&mut reply).unwrap();
        if peer == excluded {
            assert_eq!(reply, local.to_string().as_bytes());
        } else {
            assert_eq!(reply, b"runtime-origin-reply");
        }

        // Keep all three sockets open so a new positive case cannot reuse
        // the first endpoint. Exercise two more sends on that first socket.
        let mut sockets = Vec::new();
        let exchanges = if peer == excluded { 5 } else { 1 };
        for ordinal in 0..exchanges {
            if ordinal == 0 || ordinal >= 3 {
                let udp = UdpSocket::bind(SocketAddr::new(peer.ip(), 0)).unwrap();
                udp.connect(peer).unwrap();
                udp.set_read_timeout(Some(TIMEOUT)).unwrap();
                udp.set_write_timeout(Some(TIMEOUT)).unwrap();
                sockets.push(udp);
            }
            let udp = sockets.last().unwrap();
            let request = format!("udp-request-{ordinal}");
            assert_eq!(udp.send(request.as_bytes()).unwrap(), request.len());
            let mut reply = [0u8; 128];
            let count = udp.recv(&mut reply).unwrap();
            let expected = if peer == excluded {
                format!("{}-{ordinal}", udp.local_addr().unwrap())
            } else {
                format!("udp-reply-{ordinal}")
            };
            assert_eq!(&reply[..count], expected.as_bytes());
        }
    }
}

/// Keep a TCP listener and UDP socket on the same port so a single rule covers both.
struct Peer {
    address: SocketAddr,
    tcp: TcpListener,
    udp: UdpSocket,
}

impl Peer {
    fn bind(ip: IpAddr) -> Self {
        for _ in 0..8 {
            let tcp = TcpListener::bind(SocketAddr::new(ip, 0)).unwrap();
            let address = tcp.local_addr().unwrap();
            let udp = match UdpSocket::bind(address) {
                Ok(socket) => socket,
                Err(error) if error.kind() == io::ErrorKind::AddrInUse => continue,
                Err(error) => panic!("cannot bind controlled UDP peer: {error}"),
            };
            tcp.set_nonblocking(true).unwrap();
            udp.set_read_timeout(Some(TIMEOUT)).unwrap();
            udp.set_write_timeout(Some(TIMEOUT)).unwrap();
            return Self { address, tcp, udp };
        }
        panic!("could not reserve a shared TCP and UDP port");
    }

    fn tcp(&self, request: &[u8], reply: impl FnOnce(SocketAddr) -> String) -> SocketAddr {
        let deadline = Instant::now() + TIMEOUT;
        let (mut stream, source) = loop {
            match self.tcp.accept() {
                Ok(pair) => break pair,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    assert!(
                        Instant::now() < deadline,
                        "no connection to {}",
                        self.address
                    );
                    thread::sleep(Duration::from_millis(1));
                }
                Err(error) => panic!("controlled TCP accept failed: {error}"),
            }
        };
        stream.set_nonblocking(false).unwrap();
        stream.set_read_timeout(Some(TIMEOUT)).unwrap();
        stream.set_write_timeout(Some(TIMEOUT)).unwrap();
        let mut body = Vec::new();
        (&mut stream).take(128).read_to_end(&mut body).unwrap();
        assert_eq!(body, request);
        stream.write_all(reply(source).as_bytes()).unwrap();
        source
    }

    fn udp(&self, request: &[u8], reply: impl FnOnce(SocketAddr) -> String) -> SocketAddr {
        let mut body = [0u8; 128];
        let (length, source) = self.udp.recv_from(&mut body).unwrap();
        assert_eq!(&body[..length], request);
        let response = reply(source);
        let sent = self.udp.send_to(response.as_bytes(), source).unwrap();
        assert_eq!(sent, response.len());
        source
    }

    fn unrelated_sentinels(&self) {
        let mut tcp = Probe::spawn("sentinel-tcp", self.address);
        release_client(tcp.child());
        self.tcp(b"sentinel-request", |_| "sentinel-reply".into());
        tcp.finish();
        let mut udp = Probe::spawn("sentinel-udp", self.address);
        release_client(udp.child());
        self.udp(b"sentinel-udp-request", |_| "sentinel-udp-reply".into());
        udp.finish();
    }
}

/// Reap a gated client even if peer verification or setup fails.
struct Probe(Option<Child>);

impl Probe {
    fn spawn(protocol: &str, peer: SocketAddr) -> Self {
        Self(Some(spawn_client(protocol, peer)))
    }

    fn child(&mut self) -> &mut Child {
        self.0.as_mut().unwrap()
    }

    fn finish(mut self) {
        finish_client(self.0.take().unwrap());
    }
}

impl Drop for Probe {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

#[test]
#[ignore = "requires the verified WinDivert component on a disposable Windows runner"]
fn disposable_destination_exclusions_keep_original_client() {
    for ip in [
        IpAddr::V4(Ipv4Addr::LOCALHOST),
        IpAddr::V6(Ipv6Addr::LOCALHOST),
    ] {
        check_exclusion(ip);
    }
}

/// Every new socket must produce a positive exclusion. Windows can report
/// overlapping opens for the same loopback tuple after the first delivery.
/// Credit a repeat as unproven only with live ambiguity and a competing event.
fn check_udp_exchanges(peer: &Peer, runtime: &DirectPacketRuntime) -> BTreeMap<SocketAddr, u64> {
    let mut expected = BTreeMap::new();
    let mut competing = 0;
    let mut explicit = 1; // The TCP exclusion already reached its peer.
    for ordinal in 0..5 {
        let request = format!("udp-request-{ordinal}");
        peer.udp(request.as_bytes(), |source| {
            let repeat = matches!(ordinal, 1 | 2);
            assert_eq!(expected.contains_key(&source), repeat, "wrong UDP endpoint");
            let tuple = DirectTuple {
                transport: Proto::Udp,
                local: source,
                remote: peer.address,
            };
            let owner = runtime.observer.lock().unwrap().current_owner_state(tuple);
            let reasons = runtime.stats.bypass_reasons.lock().unwrap();
            let observed = reasons
                .get("explicit-proxy-bypass-rule")
                .copied()
                .unwrap_or(0);
            let overlaps = reasons.get("competing-socket-events").copied().unwrap_or(0);
            if repeat && observed == explicit {
                assert_eq!(
                    owner,
                    CurrentOwner::Ambiguous,
                    "exchange {ordinal}: {reasons:?}"
                );
                assert!(overlaps > competing, "exchange {ordinal}: {reasons:?}");
            } else {
                assert_eq!(observed, explicit + 1, "exchange {ordinal}: {reasons:?}");
                *expected.entry(source).or_default() += 1;
            }
            competing = overlaps;
            explicit = observed;
            format!("{source}-{ordinal}")
        });
    }
    assert_eq!(expected.len(), 3);
    expected
}

fn check_exclusion(ip: IpAddr) {
    const SESSION: &str = "s220-destination-exclusions";
    let root =
        std::env::var_os("WINDIVERT_VERIFIED_ROOT").expect("WINDIVERT_VERIFIED_ROOT is required");
    let scratch = tempfile::tempdir().unwrap();
    let path = scratch.path().join("route.jsonl");
    let excluded = Peer::bind(ip);
    let control = Peer::bind(ip);
    excluded.unrelated_sentinels();
    let mut client = Probe::spawn(&format!("s220:{}", control.address), excluded.address);
    let pid = client.child().id();
    let context = client_context(pid);
    let config = NativeProxyConfig::new(SocketAddr::new(ip, 0), 4, 1024, TIMEOUT)
        .unwrap()
        .with_session_id(SESSION)
        .unwrap();
    // Both peers would succeed through the proxy. A refusal cannot stand in for a bypass.
    let mut policy = DestinationPolicy::new(config.listen());
    policy.grant_for_test(excluded.address);
    policy.grant_for_test(control.address);
    let mut proxy = NativeProxyBackend::new(config)
        .with_destination_policy(policy)
        .with_inspection_decider(Arc::new(ExactGameDecider::new(
            context.clone(),
            vec!["client".into()],
        )));
    let mut lease = proxy.start(TIMEOUT).unwrap();
    let rule = excluded.address.to_string();
    let bypass =
        crate::deep_capture::BypassPolicy::parse(lease.endpoint(), std::slice::from_ref(&rule))
            .unwrap();
    let mut runtime = DirectPacketRuntime::start_with_policy(
        Path::new(&root),
        context.clone(),
        SESSION.into(),
        lease.endpoint(),
        lease.capability_proof().proxy_password(),
        4,
        Some(&path),
        &bypass,
    )
    .unwrap();
    excluded.unrelated_sentinels();
    release_client(client.child());
    let tcp_source = excluded.tcp(b"runtime-client-request", |source| source.to_string());
    let expected_udp = check_udp_exchanges(&excluded, &runtime);
    control.tcp(b"runtime-client-request", |_| "runtime-origin-reply".into());
    control.udp(b"udp-request-0", |_| "udp-reply-0".into());
    client.finish();
    let helpers = context.direct_helper_flows_for_test();
    let stats = runtime.stop().unwrap();
    let report = lease.cleanup(TIMEOUT);
    excluded.unrelated_sentinels();

    stats.packets.release().expect("packet conservation");
    assert!(stats.packets.consumed > 0);
    assert!(stats.packets.reinjected >= 6);
    assert_bounded_post_close_control_loss(&stats, 1);
    assert_eq!(stats.synthetic_reply_lost, 0);
    assert_eq!(stats.proxy_refused, 0);
    assert!(report.is_clean(), "proxy cleanup incomplete: {report:?}");
    assert_eq!(report.observation.accepted_connections, 2);
    assert_eq!(report.observation.saturated_connections, 0);
    let protocol = report.observation.protocol;
    assert_eq!(protocol.socks_connect_succeeded, 1);
    assert_eq!(protocol.socks_udp_associate_succeeded, 1);
    assert_eq!(protocol.socks_udp_client_forwarded, 1);
    // The TCP control owns one helper. The UDP control owns a channel and relay.
    assert_eq!(helpers.len(), 3, "unexpected helper owners: {helpers:?}");
    for transport in [Proto::Tcp, Proto::Udp] {
        assert!(helpers.iter().any(|flow| flow.tuple.transport == transport));
    }
    assert!(helpers
        .iter()
        .all(|flow| flow.pid == pid && flow.tuple.remote == control.address));

    let prefix = crate::deep_capture::read_route_prefix(&path).unwrap();
    assert_eq!(prefix.session_id, SESSION);
    assert!(prefix.complete(), "incomplete route evidence: {prefix:?}");
    let counts = prefix.operator_exclusions();
    let proven: u64 = expected_udp.values().sum();
    assert_eq!(
        (counts.tcp, counts.udp),
        (1, proven),
        "family={ip}, stats={stats:?}"
    );
    assert_eq!(
        (counts.observed, counts.reinjected, counts.lost),
        (1 + proven, 1 + proven, 0)
    );
    let selected: Vec<_> = prefix
        .events
        .iter()
        .filter(|event| event.kind == "selected")
        .collect();
    assert_eq!(selected.len(), 2);
    let selected_ids: BTreeSet<_> = selected.iter().map(|event| event.flow_id).collect();
    assert_eq!(selected_ids.len(), 2);
    for kind in ["proxy-attempt", "receipt-consumed"] {
        let ids: Vec<_> = prefix
            .events
            .iter()
            .filter(|event| event.kind == kind)
            .map(|event| event.flow_id)
            .collect();
        assert_eq!(ids.len(), 2, "unexpected {kind} count");
        assert_eq!(ids.into_iter().collect::<BTreeSet<_>>(), selected_ids);
    }
    let generation = &selected[0].fields["process_instance_id"];
    assert!(generation.as_str().is_some_and(|id| !id.is_empty()));
    for event in &selected {
        assert_eq!(event.fields["pid"], pid);
        assert_eq!(&event.fields["process_instance_id"], generation);
        assert_eq!(event.fields["remote"], control.address.to_string());
    }
    let mut udp_epochs = BTreeSet::new();
    let mut recorded_udp = BTreeMap::<SocketAddr, u64>::new();
    let mut excluded_ids = BTreeSet::new();
    for event in prefix
        .events
        .iter()
        .filter(|event| event.kind == "operator-excluded")
    {
        assert!(excluded_ids.insert(event.flow_id));
        assert!(!selected_ids.contains(&event.flow_id));
        let body = &event.fields;
        assert_eq!(body["pid"], pid);
        assert_eq!(&body["process_instance_id"], generation);
        assert_eq!(body["rule"], rule);
        assert_eq!(body["remote"], excluded.address.to_string());
        assert_eq!(body["authority"], "operator-policy");
        assert_eq!(body["reason"], "explicit-proxy-bypass-rule");
        assert_eq!(body["disposition"], "reinjected");
        let endpoint = body["endpoint_id"].as_u64().unwrap();
        let opened = body["open_qpc"].as_i64().unwrap();
        assert!(endpoint > 0 && opened > 0);
        match body["protocol"].as_str().unwrap() {
            "tcp" => assert_eq!(body["local"], tcp_source.to_string()),
            "udp" => {
                let source = body["local"].as_str().unwrap().parse().unwrap();
                *recorded_udp.entry(source).or_default() += 1;
                udp_epochs.insert((endpoint, opened));
            }
            other => panic!("unexpected exclusion protocol: {other}"),
        }
    }
    assert_eq!(excluded_ids.len() as u64, 1 + proven);
    assert_eq!(recorded_udp, expected_udp);
    assert_eq!(udp_epochs.len(), 3);
    eprintln!("S220 {ip}: original TCP and 5 UDP exchanges verified, {proven} proven UDP exclusions, {} ambiguous repeats, 2 selected controls, 0 exclusion losses", 5 - proven);
    scratch.close().unwrap();
}

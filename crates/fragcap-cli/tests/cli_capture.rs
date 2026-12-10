// SPDX-License-Identifier: Apache-2.0

//! `capture` end to end over the offline substrate: a replay source, a scripted
//! attributor, and a scripted process timeline. No capture driver, no elevation, no
//! game. The identity is a `--process` image name synthesizing a single
//! `target`-role stage, the path the retired `run`, `tap`, and `watch` all fed.

mod common;

use std::fs;

use common::{data, fixture};
use fragcap::profile::FidelityTier;
use fragcap::targets::{
    capture_readiness, launch_is_unresolved, resolve_positional, CaptureReadiness, Selection,
    Store, TargetEntry,
};

/// Run with the standard offline substrate, appending `extra`.
fn run_offline(extra: &[String]) -> (u8, String, String) {
    let mut args: Vec<String> = vec![
        "capture".into(),
        "--process".into(),
        "game.exe".into(),
        "--replay-source".into(),
        fixture("udp-gameplay.pcap"),
        "--attr-script".into(),
        fixture("udp-gameplay.script"),
        "--process-script".into(),
        data("game.procscript"),
        "--local-addr".into(),
        "192.0.2.10".into(),
    ];
    args.extend(extra.iter().cloned());
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    common::run(&refs)
}

#[test]
fn a_run_produces_the_capture_goldens_with_stamped_role_and_stage() {
    let dir = tempfile::tempdir().unwrap();
    let fcapng = dir.path().join("out.fcapng");
    let jsonl = dir.path().join("out.jsonl");

    let (code, _out, err) = run_offline(&[
        "--out".into(),
        fcapng.to_string_lossy().into_owned(),
        "--sink".into(),
        format!("jsonl:{}", jsonl.to_string_lossy()),
    ]);
    assert_eq!(code, 0, "the run succeeds: {err}");

    let fcapng_bytes = fs::read(&fcapng).expect("the pcapng file was written");
    let jsonl_bytes = fs::read(&jsonl).expect("the jsonl file was written");
    common::assert_golden("capture.fcapng", &fcapng_bytes);
    common::assert_golden("capture.jsonl", &jsonl_bytes);

    let jsonl_text = String::from_utf8(jsonl_bytes).unwrap();
    assert!(
        jsonl_text.contains("\"role\":\"target\""),
        "every attributed packet carries the role"
    );
    assert!(
        jsonl_text.contains("\"stage\":\"target\""),
        "every attributed packet carries the stage"
    );
}

// Regression: `--roles target` once panicked at access time because the roles flag
// used a `value_parser` returning `Vec<String>` against a `Vec<String>` field (clap
// could not downcast the element). The flag now uses `value_delimiter`, so the
// capture parses, succeeds, and scopes to the named role.
#[test]
fn run_with_roles_succeeds_and_scopes_to_the_named_role() {
    let (code, _out, err) = run_offline(&["--roles".into(), "target".into()]);
    assert_eq!(code, 0, "capture --roles target parses and captures: {err}");
    assert!(
        err.contains("roles target"),
        "the capture is scoped to the named role: {err}"
    );
    // Since slice S064 the roles claim is true of what the file contains, not
    // only of which stages trigger acquisition: the write gate consults the same
    // set under the default target scope. The fixture's traffic is all
    // `role=target`, so scoping to that role retains all of it and discards
    // nothing, which is what distinguishes an enforced scope from a claimed one.
    assert!(
        err.contains("scope: writing target traffic"),
        "the run states what it writes: {err}"
    );
    let out_of_scope = err
        .lines()
        .find_map(|l| l.trim().strip_prefix("out of scope"))
        .map(|v| v.trim().to_string());
    assert_eq!(
        out_of_scope.as_deref(),
        Some("0"),
        "nothing was out of scope, because every packet is the named role: {err}"
    );
}

#[test]
fn bad_role_lists_fail_before_creating_output() {
    let dir = tempfile::tempdir().unwrap();
    for (index, raw) in ["", " ", ",", "target,,target", "TARGET"]
        .into_iter()
        .enumerate()
    {
        let path = dir.path().join(format!("invalid-{index}.fcapng"));
        let (code, _out, err) = run_offline(&[
            "--roles".into(),
            raw.into(),
            "--out".into(),
            path.to_string_lossy().into_owned(),
        ]);
        assert_eq!(code, 2, "{raw:?}: {err}");
        assert!(err.contains("role"), "{raw:?}: {err}");
        assert!(!path.exists(), "invalid role created output: {raw:?}");
    }
}

// Comma splitting is still supported, but every member must exist in the
// resolved profile. The synthetic raw-process profile declares only `target`.
#[test]
fn comma_separated_roles_reject_an_undeclared_member() {
    let (code, _out, err) = run_offline(&["--roles".into(), "target,launcher".into()]);
    assert_eq!(code, 2, "an undeclared role is a usage error: {err}");
    assert!(
        err.contains("launcher"),
        "the offending role is named: {err}"
    );
}

#[test]
fn the_completion_summary_counts_satisfy_the_conservation_identity() {
    let dir = tempfile::tempdir().unwrap();
    let jsonl = dir.path().join("out.jsonl");
    let (code, _out, err) = run_offline(&[
        "--sink".into(),
        format!("jsonl:{}", jsonl.to_string_lossy()),
    ]);
    assert_eq!(code, 0);
    assert!(
        err.contains("packets captured"),
        "the summary is printed: {err}"
    );

    // The jsonl trailer carries the run's own counters. Conservation: everything
    // captured is attributed or unattributed, and fragcap dropped nothing.
    let text = fs::read_to_string(&jsonl).unwrap();
    let trailer: serde_json::Value =
        serde_json::from_str(text.lines().last().unwrap()).expect("the trailer parses");
    let packets = trailer["packets"].as_u64().unwrap();
    let attributed = trailer["attributed"].as_u64().unwrap();
    let unattributed = trailer["unattributed"].as_u64().unwrap();
    assert_eq!(packets, 24);
    assert_eq!(
        attributed + unattributed,
        packets,
        "every captured packet is in exactly one attribution state"
    );
    assert_eq!(trailer["buffer_dropped"].as_u64().unwrap(), 0);
    assert_eq!(trailer["sink_dropped"].as_u64().unwrap(), 0);
}

#[test]
fn the_json_event_sequence_matches_the_golden() {
    let (code, _out, err) = run_offline(&["--json".into()]);
    assert_eq!(code, 0);
    let normalized = common::normalize_timestamps(&err);
    common::assert_golden("capture-events.ndjson", normalized.as_bytes());

    let (code, out, err) = run_offline(&["--json".into(), "--silent".into()]);
    assert_eq!(code, 0);
    assert!(out.is_empty(), "capture results stay on stderr");
    assert_eq!(common::normalize_timestamps(&err), normalized);
}

#[test]
fn a_fired_interrupt_stops_cleanly_and_exits_zero() {
    // A process script whose target never exits, so the interrupt is the stop.
    let args: Vec<String> = vec![
        "capture".into(),
        "--process".into(),
        "game.exe".into(),
        "--replay-source".into(),
        fixture("udp-gameplay.pcap"),
        "--attr-script".into(),
        fixture("udp-gameplay.script"),
        "--process-script".into(),
        data("game-running.procscript"),
        "--local-addr".into(),
        "192.0.2.10".into(),
        "--fire-interrupt".into(),
    ];
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let (code, _out, err) = common::run(&refs);
    assert_eq!(code, 0, "an interrupt during capture is a success");
    assert!(
        err.contains("interrupt"),
        "the stop reason is the interrupt: {err}"
    );
}

/// Run the offline substrate to real output files, returning the exit code, the
/// stderr, the produced pcapng bytes, and the produced JSON Lines text.
fn run_offline_to_files(extra: &[String]) -> (u8, String, Vec<u8>, String) {
    let dir = tempfile::tempdir().unwrap();
    let fcapng = dir.path().join("out.fcapng");
    let jsonl = dir.path().join("out.jsonl");
    let mut args: Vec<String> = vec![
        "--out".into(),
        fcapng.to_string_lossy().into_owned(),
        "--sink".into(),
        format!("jsonl:{}", jsonl.to_string_lossy()),
    ];
    args.extend(extra.iter().cloned());
    let (code, _out, err) = run_offline(&args);
    let fcapng_bytes = fs::read(&fcapng).expect("the pcapng file was written");
    let jsonl_text = fs::read_to_string(&jsonl).expect("the jsonl file was written");
    (code, err, fcapng_bytes, jsonl_text)
}

/// The number of packet records in a JSON Lines capture: every line carries a
/// `"ts":` field except the `header` and `trailer` lines, which do not.
fn jsonl_packet_count(text: &str) -> usize {
    text.lines().filter(|l| l.contains("\"ts\":")).count()
}

#[test]
fn direction_filters_every_sink_and_reports_declared_omissions() {
    for (requested, unwanted) in [("out", "\"dir\":\"in\""), ("in", "\"dir\":\"out\"")] {
        let (code, err, fcapng, jsonl) =
            run_offline_to_files(&["--direction".into(), requested.into(), "--silent".into()]);
        assert_eq!(code, 0, "{requested}: {err}");
        assert_eq!(jsonl_packet_count(&jsonl), 12, "{requested}");
        assert_eq!(pcapng_epb_count(&fcapng), 12, "{requested}");
        assert!(!jsonl.contains(unwanted), "{requested}: {jsonl}");
        let (code, _out, events) =
            run_offline(&["--direction".into(), requested.into(), "--json".into()]);
        assert_eq!(code, 0, "{requested}: {events}");
        let complete = events
            .lines()
            .find(|line| line.contains("\"event\":\"session.complete\""))
            .unwrap();
        assert!(
            complete.contains("\"direction_discarded\":12"),
            "{requested}: {complete}"
        );
        assert!(
            complete.contains("\"direction_unknown_discarded\":0"),
            "{requested}: {complete}"
        );
    }
}

/// The number of Enhanced Packet Blocks in a pcapng stream, by walking the
/// length-prefixed block structure and counting the EPB block type (0x00000006).
/// Robust against block contents, so it counts exactly the packet records on disk.
fn pcapng_epb_count(bytes: &[u8]) -> usize {
    let mut i = 0usize;
    let mut epbs = 0usize;
    while i + 8 <= bytes.len() {
        let block_type = u32::from_le_bytes(bytes[i..i + 4].try_into().unwrap());
        let total_len = u32::from_le_bytes(bytes[i + 4..i + 8].try_into().unwrap()) as usize;
        if total_len < 12 || i + total_len > bytes.len() {
            break;
        }
        if block_type == 0x0000_0006 {
            epbs += 1;
        }
        i += total_len;
    }
    epbs
}

fn pcapng_lengths(bytes: &[u8]) -> Vec<(u32, u32)> {
    let mut i = 0usize;
    let mut lengths = Vec::new();
    while i + 12 <= bytes.len() {
        let kind = u32::from_le_bytes(bytes[i..i + 4].try_into().unwrap());
        let block_len = u32::from_le_bytes(bytes[i + 4..i + 8].try_into().unwrap()) as usize;
        assert!(block_len >= 12 && i + block_len <= bytes.len());
        if kind == 6 {
            lengths.push((
                u32::from_le_bytes(bytes[i + 20..i + 24].try_into().unwrap()),
                u32::from_le_bytes(bytes[i + 24..i + 28].try_into().unwrap()),
            ));
        }
        i += block_len;
    }
    assert_eq!(i, bytes.len());
    lengths
}

#[test]
fn metadata_only_applies_to_primary_explicit_and_ring_pcapng() {
    let marker = [0xa5u8; 8];
    let (code, err, baseline, _) = run_offline_to_files(&[]);
    assert_eq!(code, 0, "{err}");
    assert!(baseline.windows(marker.len()).any(|part| part == marker));
    let dir = tempfile::tempdir().unwrap();
    let primary = dir.path().join("primary.fcapng");
    let explicit = dir.path().join("explicit.fcapng");
    let (code, _, err) = run_offline(&[
        "--no-payload".into(),
        "--out".into(),
        primary.to_string_lossy().into_owned(),
        "--sink".into(),
        format!("file:{},payload=false", explicit.to_string_lossy()),
    ]);
    assert_eq!(code, 0, "{err}");
    let primary = fs::read(primary).unwrap();
    let explicit = fs::read(explicit).unwrap();
    assert!(is_valid_pcapng(&primary));
    assert!(!primary.windows(marker.len()).any(|part| part == marker));
    assert!(!explicit.windows(marker.len()).any(|part| part == marker));
    assert_eq!(pcapng_lengths(&primary), pcapng_lengths(&explicit));
    assert_eq!(pcapng_lengths(&primary).len(), 24);
    assert!(pcapng_lengths(&primary)
        .iter()
        .all(|(captured, original)| captured < original));

    let override_path = dir.path().join("override.fcapng");
    let (code, _, err) = run_offline(&[
        "--no-payload".into(),
        "--sink".into(),
        format!("file:{},payload=true", override_path.to_string_lossy()),
    ]);
    assert_eq!(code, 0, "{err}");
    assert!(pcapng_lengths(&fs::read(override_path).unwrap())
        .iter()
        .all(|(captured, original)| captured == original));

    let ring = dir.path().join("ring.fcapng");
    let (code, _, err) = run_offline(&[
        "--no-payload".into(),
        "--mode".into(),
        "ring".into(),
        "--ring".into(),
        "1mb".into(),
        "--out".into(),
        ring.to_string_lossy().into_owned(),
    ]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(
        pcapng_lengths(&fs::read(ring).unwrap()),
        pcapng_lengths(&primary)
    );
    let ring = fs::read(dir.path().join("ring.fcapng")).unwrap();
    assert!(!ring.windows(marker.len()).any(|part| part == marker));
}

#[test]
fn comma_in_sink_destination_creates_the_named_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("round,one.fcapng");
    let spec = format!(
        "file:{},payload=false",
        path.to_string_lossy().replace(',', ",,")
    );
    let (code, _, err) = run_offline(&["--sink".into(), spec]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(pcapng_lengths(&fs::read(path).unwrap()).len(), 24);
    let path = dir.path().join("Capture, QA.jsonl");
    let spec = format!("jsonl:{}", path.to_string_lossy().replace(',', ",,"));
    let (code, _, err) = run_offline(&["--sink".into(), spec]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(jsonl_packet_count(&fs::read_to_string(path).unwrap()), 24);
}

#[test]
fn a_long_duration_does_not_turn_epoch_packet_time_into_elapsed_time() {
    // The replayed packets use epoch timestamps. The process script exits after
    // them, so a 45-second bound cannot be the first stop condition.
    let (code, _out, err) = run_offline(&["--duration".into(), "45s".into()]);
    assert_eq!(code, 0);
    assert!(err.contains("terminal-stage-exited"), "{err}");
    assert!(!err.contains("duration-reached"), "{err}");
}

#[test]
fn a_short_replay_duration_bounds_the_written_packet_prefix() {
    let (code, err, fcapng, jsonl) = run_offline_to_files(&["--duration".into(), "100ms".into()]);
    assert_eq!(code, 0, "{err}");
    assert!(err.contains("duration-reached"), "{err}");
    assert_eq!(pcapng_epb_count(&fcapng), jsonl_packet_count(&jsonl));
    assert_eq!(pcapng_epb_count(&fcapng), 7);
}

// SC-001, SC-002, FR-006, FR-007. A packet bound produces a file with exactly N
// packet records in both writers, and the summary's retained count equals what is
// on disk. The fixture has 24 packets; the bound of 5 is well below it, so the
// soft-bound behavior this replaces would have written more than 5.
#[test]
fn a_packet_bound_produces_an_exactly_bounded_file() {
    let (code, err, fcapng, jsonl) = run_offline_to_files(&["--max-packets".into(), "5".into()]);
    assert_eq!(code, 0, "{err}");
    assert!(
        err.contains("volume-reached"),
        "the bound stops the run: {err}"
    );

    assert_eq!(
        jsonl_packet_count(&jsonl),
        5,
        "the JSON Lines file holds exactly the bound"
    );
    assert_eq!(
        pcapng_epb_count(&fcapng),
        5,
        "the pcapng file holds exactly the bound"
    );
    // The summary's retained count equals the packets on disk, and no packet is
    // both written and counted as discarded (the retained line reports exactly 5).
    assert!(
        err.contains("retained"),
        "the summary reports retained: {err}"
    );
    assert!(
        err.lines()
            .any(|l| l.contains("retained") && l.contains('5')),
        "the summary reports 5 retained, matching the file: {err}"
    );
    // The volume stop races the source thread. It may observe more packets
    // than the retained bound before stopping, but need not exhaust the file.
    let captured = err
        .lines()
        .find(|line| line.contains("packets captured"))
        .and_then(|line| line.split_whitespace().last())
        .and_then(|value| value.parse::<usize>().ok())
        .expect("the summary reports a numeric captured count");
    assert!(
        (5..=24).contains(&captured),
        "captured packets must cover retained output and not exceed the 24-packet source: {err}"
    );
}

#[test]
fn stream_mode_delivers_the_fixture_to_a_configured_file_sink() {
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("stream.jsonl");
    let (code, _, err) = run_offline(&[
        "--mode".into(),
        "stream".into(),
        "--sink".into(),
        format!("jsonl:{}", output.to_string_lossy()),
    ]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(jsonl_packet_count(&fs::read_to_string(output).unwrap()), 24);
}

// Review of PR #26 (Codex P2). A zero packet bound produces an empty but
// well-formed capture and stops for volume-reached, not a later source-exhausted
// reason. The run still acquired a target, so it exits zero.
#[test]
fn a_zero_packet_bound_produces_an_empty_capture_and_stops_for_volume() {
    let (code, err, fcapng, jsonl) = run_offline_to_files(&["--max-packets".into(), "0".into()]);
    assert_eq!(code, 0, "{err}");
    assert!(
        err.contains("volume-reached"),
        "a zero bound stops for volume-reached: {err}"
    );
    assert_eq!(jsonl_packet_count(&jsonl), 0, "no packet is written");
    assert_eq!(
        pcapng_epb_count(&fcapng),
        0,
        "the pcapng holds no packet block"
    );
    assert!(
        err.lines()
            .any(|l| l.contains("retained") && l.contains('0')),
        "the summary reports zero retained: {err}"
    );
}

// FR-006, D-4. A byte bound produces the first prefix of packets whose cumulative
// captured length reaches or crosses the bound, identically in both writers.
#[test]
fn a_byte_bound_produces_an_exactly_bounded_file() {
    let (code, err, fcapng, jsonl) = run_offline_to_files(&["--max-bytes".into(), "100b".into()]);
    assert_eq!(code, 0, "{err}");
    assert!(err.contains("volume-reached"), "{err}");

    let jsonl_packets = jsonl_packet_count(&jsonl);
    assert!(jsonl_packets >= 1, "at least one packet is retained");
    assert_eq!(
        jsonl_packets,
        pcapng_epb_count(&fcapng),
        "both writers hold the same packet count under a byte bound"
    );
    // The bound is small (100 bytes), so the file is a small prefix of the 24
    // fixture packets rather than all of them.
    assert!(
        jsonl_packets < 24,
        "a byte bound below the fixture size caps the file"
    );
}

#[test]
fn an_acquisition_timeout_with_no_target_captures_nothing_and_exits_one() {
    // No process script, so no target is ever acquired.
    let args = [
        "capture",
        "--process",
        "game.exe",
        "--replay-source",
        &fixture("udp-gameplay.pcap"),
        "--attr-script",
        &fixture("udp-gameplay.script"),
        "--local-addr",
        "192.0.2.10",
        "--wait",
        "30s",
    ];
    let (code, _out, err) = common::run(&args);
    assert_eq!(code, 1, "target never acquired is an expected failure");
    assert!(err.contains("never acquired"), "{err}");
    assert!(err.contains("acquisition-timeout"), "{err}");
}

#[test]
fn acquisition_timeout_reconciles_machine_counters_and_never_promotes_header_only_output() {
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("unacquired.fcapng");
    let args: Vec<String> = vec![
        "capture".into(),
        "--process".into(),
        "game.exe".into(),
        "--replay-source".into(),
        fixture("udp-gameplay.pcap"),
        "--attr-script".into(),
        fixture("udp-gameplay.script"),
        "--local-addr".into(),
        "192.0.2.10".into(),
        "--wait".into(),
        "30s".into(),
        "--json".into(),
        "--out".into(),
        output.to_string_lossy().into_owned(),
    ];
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let (code, _out, events) = common::run(&refs);
    assert_eq!(code, 1, "an unacquired target must fail: {events}");

    let complete: serde_json::Value = events
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .find(|event| event["event"] == "session.complete")
        .expect("failed acquisition still emits a machine-readable summary");
    assert_eq!(complete["acquired"], false, "{complete}");
    assert_eq!(complete["stop_reason"], "acquisition-timeout", "{complete}");
    for field in [
        "packets",
        "attributed",
        "dropped",
        "watching_discarded",
        "discarded_out_of_window",
        "scope_discarded",
        "scope_unresolved_discarded",
        "scope_unresolved_admitted",
        "direction_discarded",
        "direction_unknown_discarded",
    ] {
        assert_eq!(complete[field], 0, "{field} must reconcile: {complete}");
    }
    if output.exists() {
        let bytes = fs::read(&output).expect("the requested output is readable");
        assert_eq!(pcapng_epb_count(&bytes), 0, "no packet may be retained");
    }
}

/// Run only on an elevated Windows host with the Npcap runtime and loopback
/// adapter installed. This exercises the ordinary native Npcap + ETW path,
/// which the offline timeout fixture above cannot establish.
#[cfg(all(windows, feature = "live", feature = "etw"))]
#[test]
#[ignore = "requires an elevated Windows host with installed Npcap loopback capture"]
fn native_acquisition_timeout_discards_observed_loopback_packets() {
    use std::io::{BufRead, BufReader};
    use std::net::UdpSocket;
    use std::os::windows::process::CommandExt;
    use std::path::PathBuf;
    use std::process::{Child, Command, Stdio};
    use std::sync::mpsc;
    use std::thread;
    use std::time::{Duration, Instant};

    struct OwnedChild(Child);
    impl Drop for OwnedChild {
        fn drop(&mut self) {
            if self.0.try_wait().ok().flatten().is_none() {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("unacquired-native.fcapng");
    let binary = std::env::var_os("FRAGCAP_WINDOWS_BINARY")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_fragcap")));
    let mut child = OwnedChild(
        Command::new(binary)
            .args([
                "capture",
                "--process",
                "fragcap-s216-absent-target.exe",
                "--wait",
                "6s",
                "--duration",
                "8s",
                "--loopback",
                "--json",
                "--out",
            ])
            .arg(&output)
            .env("FRAGCAP_STORAGE_ROOT", dir.path().join("storage"))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
            .spawn()
            .expect("start hidden native capture child"),
    );
    let stderr = child.0.stderr.take().expect("redirected machine events");
    let (tx, rx) = mpsc::channel();
    let reader = thread::spawn(move || {
        for line in BufReader::new(stderr).lines() {
            tx.send(line.expect("read capture event line"))
                .expect("fixture receives capture event lines");
        }
    });
    let mut lines = Vec::new();
    let arm_deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let remaining = arm_deadline.saturating_duration_since(Instant::now());
        let line = rx.recv_timeout(remaining).unwrap_or_else(|err| {
            panic!(
                "native source did not arm ({err:?}); stderr: {}",
                lines.join("\n")
            )
        });
        let armed = serde_json::from_str::<serde_json::Value>(&line)
            .is_ok_and(|event| event["event"] == "session.armed");
        lines.push(line);
        if armed {
            break;
        }
    }

    // Send only after the native source and ETW watcher report that they are
    // armed. This removes process-start timing as a reason for an empty trace.
    let socket = UdpSocket::bind("127.0.0.1:0").expect("bind fixture loopback socket");
    socket.set_nonblocking(true).unwrap();
    let address = socket.local_addr().unwrap();
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(2) {
        socket
            .send_to(b"fragcap-s216-native-timeout", address)
            .expect("send finite loopback fixture");
        let mut received = [0u8; 64];
        let _ = socket.recv_from(&mut received);
        thread::sleep(Duration::from_millis(20));
    }

    let stop_deadline = Instant::now() + Duration::from_secs(15);
    let exit = loop {
        if let Some(status) = child.0.try_wait().expect("query native capture child") {
            break status;
        }
        assert!(
            Instant::now() < stop_deadline,
            "native capture exceeded bound"
        );
        thread::sleep(Duration::from_millis(50));
    };
    reader.join().expect("collect machine events");
    lines.extend(rx.try_iter());
    let events = lines.join("\n");
    assert_eq!(
        exit.code(),
        Some(1),
        "native missing target must fail: {events}"
    );
    let records = lines
        .iter()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .collect::<Vec<_>>();
    assert_eq!(
        records
            .iter()
            .filter(|event| event["event"] == "session.armed")
            .count(),
        1,
        "native source and watcher must arm: {events}"
    );
    let complete = records
        .iter()
        .find(|event| event["event"] == "session.complete")
        .expect("native timeout reports final counters");
    assert_eq!(complete["acquired"], false, "{complete}");
    assert_eq!(complete["stop_reason"], "acquisition-timeout", "{complete}");
    let count = |name: &str| complete[name].as_u64().expect("numeric terminal counter");
    let captured = count("packets");
    assert!(
        captured > 0,
        "native Npcap must observe fixture traffic: {complete}"
    );
    assert!(
        count("watching_discarded") > 0,
        "unacquired traffic must be counted as watching discards: {complete}"
    );
    let omitted = [
        "dropped",
        "watching_discarded",
        "discarded_out_of_window",
        "scope_discarded",
        "scope_unresolved_discarded",
        "scope_unresolved_admitted",
        "direction_discarded",
        "direction_unknown_discarded",
    ]
    .iter()
    .map(|name| count(name))
    .sum::<u64>();
    assert_eq!(captured, omitted, "every native packet is accounted for");
    let bytes = fs::read(&output).expect("native output is readable");
    assert!(is_valid_pcapng(&bytes), "native output has a pcapng header");
    assert_eq!(pcapng_epb_count(&bytes), 0, "no packet was retained");
    println!(
        "native acquisition timeout: acquired=false, stop_reason=acquisition-timeout, packets={captured}, watching_discarded={}, retained_epbs=0",
        count("watching_discarded")
    );
}

// Slice S16, US1. The first four bytes of a pcapng stream are the Section Header
// Block magic in little-endian, so a dump that starts with them is a real file.
fn is_valid_pcapng(bytes: &[u8]) -> bool {
    bytes.len() >= 4 && bytes[0..4] == 0x0A0D_0D0Au32.to_le_bytes()
}

// Slice S16, US1, SC-001. Ring mode dumped on interrupt: a rolling window smaller
// than the fixture, the target never exits, and the operator interrupt is the
// trigger. The dump is a valid pcapng holding only the recent tail.
#[test]
fn a_ring_capture_dumps_the_recent_tail_on_interrupt() {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("ring.fcapng");
    let args: Vec<String> = vec![
        "capture".into(),
        "--process".into(),
        "game.exe".into(),
        "--replay-source".into(),
        fixture("udp-gameplay.pcap"),
        "--attr-script".into(),
        fixture("udp-gameplay.script"),
        "--process-script".into(),
        data("game-running.procscript"),
        "--local-addr".into(),
        "192.0.2.10".into(),
        "--fire-interrupt".into(),
        "--mode".into(),
        "ring".into(),
        "--ring".into(),
        "200b".into(),
        "--out".into(),
        out.to_string_lossy().into_owned(),
    ];
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let (code, _out, err) = common::run(&refs);
    assert_eq!(code, 0, "an interrupt is a clean stop: {err}");
    assert!(
        err.contains("interrupt"),
        "the stop reason is the interrupt: {err}"
    );

    let bytes = fs::read(&out).expect("the ring window was dumped");
    assert!(is_valid_pcapng(&bytes), "the dump is a valid pcapng");
    let epbs = pcapng_epb_count(&bytes);
    assert!(epbs >= 1, "a seen capture dumps at least one packet");
    assert!(
        epbs < 24,
        "a small window holds only the tail, not all 24 packets"
    );
    // The evictions the small window forced are surfaced in the summary, not
    // silently dropped (Codex review of PR #30, P1; constitution P-4).
    assert!(
        err.contains("evicted from the rolling window"),
        "the ring eviction count is surfaced: {err}"
    );
    let evicted_line = err
        .lines()
        .find(|l| l.contains("evicted from the rolling window"))
        .expect("the eviction line is present");
    assert!(
        !evicted_line.contains("0 packet(s)"),
        "a window smaller than the capture evicts at least one packet: {evicted_line}"
    );
}

#[test]
fn ring_evictions_are_separate_from_session_retention() {
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("single.fcapng");
    let (code, _, err) = run_offline(&[
        "--mode".into(),
        "ring".into(),
        "--ring".into(),
        "1b".into(),
        "--out".into(),
        output.to_string_lossy().into_owned(),
    ]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(pcapng_epb_count(&fs::read(output).unwrap()), 1);
    assert!(
        err.lines()
            .any(|line| line.contains("retained") && line.trim_end().ends_with("24")),
        "{err}"
    );
    assert!(
        err.lines()
            .any(|line| line.contains("evicted from the rolling window") && line.contains("23")),
        "{err}"
    );
}

// Slice S16, US1, SC-002, SC-003, FR-012. A non-interrupt trigger (the terminal
// stage exits) also dumps the window, and a window larger than the whole capture
// dumps every retained packet, equal in count to a plain file capture of the same
// input.
#[test]
fn a_large_ring_window_dumps_the_whole_capture_on_a_non_interrupt_stop() {
    // Reference: the same run as a plain file capture.
    let (code, _err, file_bytes, _jsonl) = run_offline_to_files(&[]);
    assert_eq!(code, 0);
    let reference = pcapng_epb_count(&file_bytes);
    assert!(reference > 0, "the reference capture has packets");

    // The same run in ring mode with a window larger than the whole capture.
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("ring.fcapng");
    let (code, _o, err) = run_offline(&[
        "--mode".into(),
        "ring".into(),
        "--ring".into(),
        "100mb".into(),
        "--out".into(),
        out.to_string_lossy().into_owned(),
    ]);
    assert_eq!(
        code, 0,
        "a terminal-stage-exit stop dumps the window: {err}"
    );
    assert!(
        !err.contains("interrupt"),
        "this run stops on a non-interrupt condition: {err}"
    );

    let bytes = fs::read(&out).expect("the ring window was dumped");
    assert!(is_valid_pcapng(&bytes), "the dump is a valid pcapng");
    assert_eq!(
        pcapng_epb_count(&bytes),
        reference,
        "a whole-input ring dump holds the same packets as a plain file capture"
    );
}

#[test]
fn capture_by_process_name_produces_a_target_role_stage() {
    let dir = tempfile::tempdir().unwrap();
    let jsonl = dir.path().join("tap.jsonl");
    let args = [
        "capture",
        "--process",
        "game.exe",
        "--sink",
        &format!("jsonl:{}", jsonl.to_string_lossy()),
        "--replay-source",
        &fixture("udp-gameplay.pcap"),
        "--attr-script",
        &fixture("udp-gameplay.script"),
        "--process-script",
        &data("game.procscript"),
        "--local-addr",
        "192.0.2.10",
    ];
    let (code, _out, err) = common::run(&args);
    assert_eq!(code, 0, "capture --process succeeds: {err}");
    assert!(err.contains("capture complete"), "{err}");

    let text = fs::read_to_string(&jsonl).unwrap();
    assert!(
        text.contains("\"role\":\"target\""),
        "the synthesized single stage is the target role: {text}"
    );
}

#[test]
fn capture_without_a_target_input_is_a_usage_error() {
    // Neither --target nor --process: the clap group requires exactly one.
    let (code, _out, _err) = common::run(&["capture"]);
    assert_eq!(code, 2);
}

#[test]
fn the_three_target_inputs_are_mutually_exclusive() {
    // --target, --id, and --process form one required, exactly-one group.
    for argv in [
        vec!["capture", "--target", "eso", "--process", "eso64.exe"],
        vec!["capture", "--target", "eso", "--id", "1"],
        vec!["capture", "--id", "1", "--process", "eso64.exe"],
    ] {
        let (code, _out, _err) = common::run(&argv);
        assert_eq!(code, 2, "mutually exclusive target inputs: {argv:?}");
    }
}

#[test]
fn capture_process_with_launch_is_a_usage_error() {
    // A raw process image carries no launchable platform anchor, so --launch is a
    // usage error rather than a silent no-op (FR-005).
    let (code, _out, err) = common::run(&["capture", "--process", "game.exe", "--launch"]);
    assert_eq!(code, 2, "a process capture cannot launch: {err}");
}

/// Register a target with a stored exe as the resolved client and return
/// `(db_path, handle, stable_id)`. `--socket-holder yes` records the executable as
/// the client the capture will address; without an answer the chain would be left
/// unresolved (the tool never assumes the holder, P-9).
fn register_exe_target(dir: &tempfile::TempDir, name: &str, exe: &str) -> (String, String, String) {
    let db = dir.path().join("local.db").to_string_lossy().into_owned();
    let (code, out, err) = common::run(&[
        "targets",
        "add",
        name,
        "--db",
        &db,
        "--exe",
        exe,
        "--socket-holder",
        "yes",
    ]);
    assert_eq!(code, 0, "targets add: {err}");
    // "registered <handle> (id <id>)"
    let rest = out
        .lines()
        .find_map(|l| l.strip_prefix("registered "))
        .expect("a registered line");
    let handle = rest.split_whitespace().next().unwrap().to_string();
    let id = rest
        .rsplit_once("(id ")
        .unwrap()
        .1
        .trim_end_matches(')')
        .to_string();
    (db, handle, id)
}

/// Capture a stored target through the offline substrate. The catalog store points
/// at a fresh nonexistent path so no per-user store is bootstrapped as a side effect.
fn capture_target_offline(db: &str, selector: &[&str]) -> (u8, String, String) {
    let dir = tempfile::tempdir().unwrap();
    let jsonl = dir.path().join("t.jsonl");
    let catalog = dir.path().join("catalog.db");
    let mut args: Vec<String> = vec!["capture".into()];
    args.extend(selector.iter().map(|s| s.to_string()));
    args.extend([
        "--local-db".into(),
        db.into(),
        "--catalog-db".into(),
        catalog.to_string_lossy().into_owned(),
        "--sink".into(),
        format!("jsonl:{}", jsonl.to_string_lossy()),
        "--replay-source".into(),
        fixture("udp-gameplay.pcap"),
        "--attr-script".into(),
        fixture("udp-gameplay.script"),
        "--process-script".into(),
        data("game.procscript"),
        "--local-addr".into(),
        "192.0.2.10".into(),
    ]);
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let (code, _o, err) = common::run(&refs);
    let text = fs::read_to_string(&jsonl).unwrap_or_default();
    (code, err, text)
}

#[test]
fn capture_by_stored_target_selector_and_id() {
    // A target registered with a launch executable captures that client, addressed
    // by its handle selector and by its durable id.
    let dir = tempfile::tempdir().unwrap();
    let (db, handle, id) = register_exe_target(&dir, "Test Game", "game.exe");

    let (code, err, text) = capture_target_offline(&db, &["--target", &handle]);
    assert_eq!(code, 0, "capture --target <handle>: {err}");
    assert!(
        text.contains("\"role\":\"target\""),
        "captured the stored client: {text}"
    );

    let (code, err, text) = capture_target_offline(&db, &["--id", &id]);
    assert_eq!(code, 0, "capture --id <stable_id>: {err}");
    assert!(
        text.contains("\"role\":\"target\""),
        "the durable id selects the same client: {text}"
    );
}

#[test]
fn capture_target_with_no_client_executable_is_refused() {
    // A name-only target names no launch executable, so it is refused rather than
    // captured empty (P-4).
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("local.db").to_string_lossy().into_owned();
    let (code, _o, err) = common::run(&["targets", "add", "Nameless", "--db", &db]);
    assert_eq!(code, 0, "add: {err}");
    let (code, err, _t) = capture_target_offline(&db, &["--target", "nameless"]);
    assert_eq!(code, 2, "a target with no client is refused: {err}");
    assert!(err.contains("no Windows client"), "{err}");
}

#[test]
fn capture_steam_anchored_target_rejects_a_path_anchor() {
    // A path anchor cannot attach to a Steam-anchored target (the cascade determines
    // the client), so it is refused rather than silently discarded (P-9). No Steam
    // install is needed: the anchor check precedes the install lookup.
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("local.db").to_string_lossy().into_owned();
    let (code, _o, err) = common::run(&[
        "targets",
        "add",
        "Anchored",
        "--db",
        &db,
        "--anchor",
        "steam:620",
    ]);
    assert_eq!(code, 0, "add: {err}");
    let (code, err, _t) = capture_target_offline(&db, &["--target", "anchored", "--path", "Games"]);
    assert_eq!(code, 2, "a path anchor on a steam target is refused: {err}");
    assert!(
        err.contains("do not apply to a Steam-anchored target"),
        "{err}"
    );
}

// Slice S059: launch-and-observe capture and capture-time promotion.

/// Register an unresolved target: `--socket-holder no` records the executable as a
/// launcher stage with the holder unresolved, so the stored launch chain names no
/// client and CAPTURE reads "needs a target" until a run observes one. Returns
/// `(db_path, handle)`.
fn register_unresolved_target(dir: &tempfile::TempDir, name: &str, exe: &str) -> (String, String) {
    let db = dir.path().join("local.db").to_string_lossy().into_owned();
    let (code, out, err) = common::run(&[
        "targets",
        "add",
        name,
        "--db",
        &db,
        "--exe",
        exe,
        "--socket-holder",
        "no",
    ]);
    assert_eq!(code, 0, "targets add --socket-holder no: {err}");
    let rest = out
        .lines()
        .find_map(|l| l.strip_prefix("registered "))
        .expect("a registered line");
    let handle = rest.split_whitespace().next().unwrap().to_string();
    (db, handle)
}

/// Read a stored target back by its handle, so a test can assert what a capture
/// wrote to the store.
fn read_target(db: &str, handle: &str) -> TargetEntry {
    let store = Store::open(db).expect("open the local store");
    match resolve_positional(&store, handle).expect("resolve the handle") {
        Selection::Resolved(entry) => *entry,
        other => panic!("expected exactly one target for {handle}, got {other:?}"),
    }
}

/// Capture an unresolved target through the observe-mode substrate: a launcher
/// spawns the child that holds the sockets. `attributed` chooses whether the attr
/// script attributes the child's flow (a dominant holder is observed) or not
/// (nothing is observed). The catalog store points at a fresh path so no per-user
/// store is bootstrapped as a side effect.
fn capture_observe_offline(db: &str, selector: &str, attributed: bool) -> (u8, String) {
    let dir = tempfile::tempdir().unwrap();
    let jsonl = dir.path().join("o.jsonl");
    let catalog = dir.path().join("catalog.db");
    let mut args: Vec<String> = vec![
        "capture".into(),
        selector.into(),
        "--local-db".into(),
        db.into(),
        "--catalog-db".into(),
        catalog.to_string_lossy().into_owned(),
        "--sink".into(),
        format!("jsonl:{}", jsonl.to_string_lossy()),
        "--replay-source".into(),
        fixture("udp-gameplay.pcap"),
        "--process-script".into(),
        data("observe.procscript"),
        "--local-addr".into(),
        "192.0.2.10".into(),
    ];
    // With the attr script the child (game.exe) holds the flow and is attributed;
    // without it the empty scripted attributor attributes nothing, so the target is
    // acquired (the launcher binds) but no socket holder is observed.
    if attributed {
        args.push("--attr-script".into());
        args.push(fixture("udp-gameplay.script"));
    }
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let (code, _o, err) = common::run(&refs);
    (code, err)
}

#[test]
fn an_unresolved_target_is_captured_and_promoted_to_its_observed_holder() {
    // US1 scenario 1: a `no`-authored target names launcher.exe as the observed
    // executable but no client. A capture observes the child game.exe holding the
    // sockets and promotes the target to that resolved client at verified fidelity.
    let dir = tempfile::tempdir().unwrap();
    let (db, handle) = register_unresolved_target(&dir, "Observe Game", "launcher.exe");

    // Before capture: unresolved, needs a target.
    let before = read_target(&db, &handle);
    assert!(launch_is_unresolved(&before), "registered unresolved");
    assert_eq!(capture_readiness(&before), CaptureReadiness::NeedsTarget);

    let (code, err) = capture_observe_offline(&db, &handle, true);
    assert_eq!(code, 0, "the observe-mode capture succeeds: {err}");
    assert!(
        err.contains("promoted the target to its observed socket holder game.exe"),
        "the promotion is surfaced: {err}"
    );

    // After capture: resolved to the observed child, verified, and now ready.
    let after = read_target(&db, &handle);
    assert!(
        !launch_is_unresolved(&after),
        "the promoted target is no longer unresolved"
    );
    assert_eq!(after.fidelity, FidelityTier::Verified, "raised to verified");
    assert_eq!(capture_readiness(&after), CaptureReadiness::Ready);
    let launch = after.launch_entries.expect("a resolved launch chain");
    let clients = launch.as_array().expect("a resolved client array");
    assert_eq!(clients.len(), 1, "one resolved client");
    assert_eq!(
        clients[0].get("executable").and_then(|v| v.as_str()),
        Some("game.exe"),
        "the observed child is the resolved client"
    );
    assert_eq!(
        clients[0].get("role").and_then(|v| v.as_str()),
        Some("client")
    );
}

#[test]
fn an_unresolved_target_that_observes_nothing_is_left_unchanged() {
    // US1 scenario 2 (the P-9 branch): the target is acquired (the launcher binds)
    // but nothing is attributed, so no socket holder is observed and the stored
    // target is left exactly as registered. Promoting on no observation would
    // fabricate a holder the run never saw.
    let dir = tempfile::tempdir().unwrap();
    let (db, handle) = register_unresolved_target(&dir, "Observe Game", "launcher.exe");
    let before = read_target(&db, &handle);

    let (code, err) = capture_observe_offline(&db, &handle, false);
    assert_eq!(code, 0, "the capture completes without error: {err}");
    assert!(
        err.contains("observed no socket-holding process"),
        "the no-observation outcome is surfaced: {err}"
    );

    let after = read_target(&db, &handle);
    assert!(
        launch_is_unresolved(&after),
        "the target is still unresolved"
    );
    assert_eq!(
        after.launch_entries, before.launch_entries,
        "the launch chain is byte-identical to what was registered"
    );
    assert_eq!(after.fidelity, before.fidelity, "the fidelity is unchanged");
}

#[test]
fn the_retired_verbs_and_profile_command_do_not_parse() {
    // No aliases, no shims: run/tap/watch and the profile command are gone.
    for argv in [
        vec!["run", "--profile", "game"],
        vec!["tap", "--process", "game.exe"],
        vec!["watch", "--exe", "game.exe"],
        vec!["profile", "validate", "game"],
    ] {
        let (code, _out, _err) = common::run(&argv);
        assert_eq!(code, 2, "retired command still parses: {argv:?}");
    }
    // schema validate remains the general artifact validator.
    let (code, _out, _err) = common::run(&["schema", "--help"]);
    assert_eq!(code, 0, "schema stays available");
}
/// The machine-readable stream accounts for scope exclusions too.
///
/// Raised in review of PR #191. `--json` suppresses the human completion
/// summary entirely and emits `session.complete` in its place, so carrying the
/// two scope counters only in the human renderer meant a machine consumer saw a
/// capture that observed packets, wrote none of them, and accounted for none of
/// the difference. Every discard path has a named counter on every surface, not
/// only the one a person reads (P-4).
#[test]
fn the_json_completion_event_accounts_for_scope_exclusions() {
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("noise.script");
    // The same flow, owned by a process no profile stage binds: the issue #184
    // case, background traffic while the target has opened nothing.
    std::fs::write(
        &script,
        "flow udp 192.0.2.10:30000 * always owner 9999 docker.exe\nendpoint udp 192.0.2.10:30000\n",
    )
    .unwrap();
    let out_file = dir.path().join("out.pcapng");

    let (code, _out, err) = common::run(&[
        "capture",
        "--process",
        "game.exe",
        "--json",
        "--replay-source",
        &fixture("udp-gameplay.pcap"),
        "--attr-script",
        &script.to_string_lossy(),
        "--process-script",
        &data("game.procscript"),
        "--local-addr",
        "192.0.2.10",
        "--out",
        &out_file.to_string_lossy(),
    ]);
    assert_eq!(code, 0, "the run succeeds: {err}");

    let complete = err
        .lines()
        .find(|l| l.contains("\"event\":\"session.complete\""))
        .expect("a session.complete event is emitted");

    assert!(
        complete.contains("\"scope_discarded\":24"),
        "every excluded packet is accounted for in the machine stream: {complete}"
    );
    assert!(
        complete.contains("\"scope_unresolved_discarded\":0"),
        "the two exclusion reasons are reported apart: {complete}"
    );
    assert!(
        complete.contains("\"scope_unresolved_admitted\":0"),
        "unknown-owner admission is reported separately: {complete}"
    );
}

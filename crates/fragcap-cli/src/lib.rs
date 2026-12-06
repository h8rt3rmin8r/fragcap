// SPDX-License-Identifier: Apache-2.0

//! The fragcap command surface as a library.
//!
//! The library is the product here as much as anywhere else in the workspace:
//! [`run`] is the testable entry, so the whole seven-command surface is driven
//! without spawning a process. The binary in `main.rs` is a shim that exits with
//! [`run`]'s code.
//!
//! Specification section 17. The surface groups under four help headings: Capture
//! (`capture`, `replay`), Targets (`targets`, `technologies`, `steam`), Environment
//! (`doctor`, `extcap`), and Data (`catalog`, `schema`). Every command returns an
//! exit code it chose or a [`CliError`] the library maps to the 0/1/2 contract at
//! one site. A bare invocation with no subcommand runs the `targets` listing plus a
//! footer pointing at `--help`.
//!
//! Output routing follows specification FR-019: command results (`doctor`) go to
//! standard output, while a capture's progress, completion summary, and structured
//! events go to standard error, so a sink that writes capture data to standard
//! output is never contaminated by what the tool says.

pub mod doctor;

mod args;
mod assemble;
mod attach;
mod ca;
mod cli;
mod color;
mod commands;

/// Reserved binary entrypoint for the Windows plugin host's Job-owned relay.
#[cfg(windows)]
#[doc(hidden)]
pub const INTERNAL_HOST_GATE_ARG: &str = "--fragcap-internal-host-gate-v1";

/// Called only by the binary before ordinary command parsing. The relay does
/// not launch its interpreter until its parent assigns the relay to a Job.
#[cfg(windows)]
#[doc(hidden)]
pub fn run_internal_host_gate(args: impl IntoIterator<Item = OsString>) -> i32 {
    commands::plugin_runtime::run_internal_host_gate(args)
}
mod display;
mod emit;
mod events;
mod exit;
// The live capture status display (slice S069) is reachable only from
// `capture_live`/`drive_live`, which are themselves `etw`+`windows`-gated
// (an ETW event stream has no non-Windows meaning). Gating this module the
// same way, rather than leaving it reachable-but-uncalled on other targets,
// matches this crate's existing pattern for Windows-only capture code
// (`capture_live`, `elapsed_ts`) and is what keeps `cargo clippy
// --all-targets --all-features` clean on `ubuntu-latest`: a `pub` item with
// zero non-test callers is dead code once `fragcap-core`/`fragcap-cli`
// compile as a plain (non-test) library target, regardless of how much test
// coverage exists (`#[cfg(test)]` code does not count as a caller there).
// The `windows-latest` leg of the same CI job uses the identical
// `--all-features` flag and, with `windows` true there, exercises this
// module and its tests in full.
#[cfg(all(feature = "etw", windows))]
mod live_status;
mod orchestrator;
mod output;
mod paths;
mod session_gc;
mod session_ux;
mod storage_transition;
#[cfg(windows)]
mod windows_cert;
mod workflow_help;

use std::ffi::OsString;
use std::io::{self, BufRead, IsTerminal, Write};

use clap::Parser;

use cli::{Cli, Command};
use commands::result::ResultMode;
use commands::stub::Stub;
use emit::{Emitter, Format, Verbosity};

pub use exit::{CliError, Exit};

/// Injectable input boundary for ordered, separately authorized plans.
///
/// This is public only so tier-1 tests and embedders can exercise the command
/// without spawning a terminal. Production uses one standard-input line for
/// each registration, setup, restart, or Deep Capture plan encountered.
#[doc(hidden)]
pub trait DeepCaptureAuthorizationInput {
    fn is_terminal(&self) -> bool;

    fn read_response(&mut self, plan_id: &str, exact: bool) -> io::Result<Vec<u8>>;
}

struct StdinAuthorizationInput {
    input: io::Stdin,
    terminal: bool,
}

impl StdinAuthorizationInput {
    fn new(input: io::Stdin) -> Self {
        let terminal = input.is_terminal();
        Self { input, terminal }
    }
}

impl DeepCaptureAuthorizationInput for StdinAuthorizationInput {
    fn is_terminal(&self) -> bool {
        self.terminal
    }

    fn read_response(&mut self, plan_id: &str, _exact: bool) -> io::Result<Vec<u8>> {
        // Other CLI commands ask their own interactive questions. Keep the
        // shared stdin mutex only for this one authorization response.
        let mut input = self.input.lock();
        let limit = plan_id.len().saturating_add(2);
        let mut response = Vec::with_capacity(limit);
        loop {
            let (chunk, consumed, complete, extra) = {
                let available = input.fill_buf()?;
                if available.is_empty() {
                    break;
                }
                let newline = available.iter().position(|byte| *byte == b'\n');
                let available_to_line = newline.map_or(available.len(), |index| index + 1);
                let remaining = limit.saturating_sub(response.len());
                let copied = available_to_line.min(remaining);
                (
                    available[..copied].to_vec(),
                    available_to_line,
                    newline.is_some(),
                    newline.is_some_and(|index| index + 1 < available.len()),
                )
            };
            response.extend_from_slice(&chunk);
            input.consume(consumed);
            if complete {
                if extra {
                    response.push(0);
                }
                break;
            }
            if response.len() >= limit {
                response.push(0);
                break;
            }
        }
        Ok(response)
    }
}

/// The clap command tree.
///
/// Public so the help guard can enumerate every `--help` page from clap itself
/// rather than from a hand-written list. That distinction is the whole defect
/// recorded in issue #178: the previous guard checked three pages out of
/// twenty-nine, so six leaking pages were never looked at and a regression the
/// guard existed to prevent landed anyway. A page set derived from this
/// function cannot fall behind the command surface, because it is the command
/// surface.
///
/// One function rather than a public `cli` module: the module is 757 lines of
/// argument structs and none of it is API.
pub fn command() -> clap::Command {
    <Cli as clap::CommandFactory>::command()
}

/// Run the command surface against `args`, returning the process exit.
///
/// The production entry: command results go to standard output and a capture's
/// diagnostics to standard error. Tests reach [`run_with`] to capture both.
pub fn run<I>(args: I) -> Exit
where
    I: IntoIterator<Item = OsString>,
{
    let args = args.into_iter().collect::<Vec<_>>();
    let stdout = io::stdout();
    let stderr = io::stderr();
    let mut authorization = StdinAuthorizationInput::new(io::stdin());
    let mut out = stdout.lock();
    let mut err = stderr.lock();
    let status = ca::health();
    if !status.ready() {
        if args.iter().any(|arg| arg == "--json") {
            let _ = writeln!(
                err,
                "{}",
                serde_json::json!({"event":"fragcap.installation_ca_warning","type":"installation_ca_warning","state":status.state,"detail":status.detail,"store":"LocalMachine/Root","repair":"fragcap ca repair"})
            );
        } else {
            let _ = writeln!(err, "fragcap: warning: {}", status.guidance());
        }
    }
    run_with_authorization(args, &mut authorization, &mut out, &mut err)
}

/// Run the command surface with explicit output and error streams.
///
/// `out` carries command results (the `doctor` report, `profile` output); `err`
/// carries a capture's progress, completion summary, structured events, and all
/// warnings and errors. Separating them is what makes the whole surface, the
/// event stream and the summary included, assertable from a tier-1 test.
pub fn run_with<I>(args: I, out: &mut dyn Write, err: &mut dyn Write) -> Exit
where
    I: IntoIterator<Item = OsString>,
{
    let mut authorization = StdinAuthorizationInput::new(io::stdin());
    run_with_authorization(args, &mut authorization, out, err)
}

/// Run the command surface with an explicit Deep Capture authorization input.
#[doc(hidden)]
pub fn run_with_authorization<I>(
    args: I,
    authorization: &mut dyn DeepCaptureAuthorizationInput,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Exit
where
    I: IntoIterator<Item = OsString>,
{
    let args = route_extcap(args.into_iter().collect());
    let cli = match Cli::try_parse_from(args) {
        Ok(cli) => cli,
        Err(e) => {
            // clap prints help and version as a success on standard output, and
            // a genuine parse error as a usage failure on standard error.
            let rendered = e.to_string();
            if e.use_stderr() {
                let _ = write!(err, "{rendered}");
                return Exit::USAGE;
            }
            let _ = write!(out, "{rendered}");
            return Exit::SUCCESS;
        }
    };

    let format = if cli.json {
        Format::Json
    } else {
        Format::Human
    };
    let verbosity = Verbosity::from_flags(cli.quiet, cli.silent);
    let json = cli.json;
    let mode = ResultMode {
        json,
        silent: cli.silent,
    };

    let mut emitter = Emitter::new(err, format, verbosity);
    let result = match cli.command {
        Some(command) => dispatch(command, mode, authorization, out, &mut emitter),
        // A bare invocation lists registered targets and points at `--help`
        // (section 17.4). The footer distinguishes it from an explicit `targets`.
        None => commands::targets::list_default_mode(out, true, &mut emitter, mode),
    };

    match result {
        Ok(exit) => exit,
        Err(error) => {
            emitter.error(error.message());
            error.exit()
        }
    }
}

/// Route a direct extcap protocol invocation to the `extcap` subcommand.
///
/// When an analyzer discovers the copied binary it invokes it directly, with no
/// subcommand: `fragcap --extcap-interfaces`, `fragcap --capture --fifo <path>
/// ...`, and so on (the Wireshark extcap protocol). The command surface is
/// otherwise subcommand-first, so those invocations would be rejected by the
/// parser before the `extcap` command ran, and no interface would ever be
/// discovered. When the invocation leads with an extcap protocol flag rather than
/// a subcommand, insert the `extcap` subcommand so a real analyzer reaches the
/// implementation. An operator's explicit `fragcap extcap ...` is unaffected.
fn route_extcap(mut args: Vec<OsString>) -> Vec<OsString> {
    // args[0] is the program name; the first real token decides.
    let first = args
        .iter()
        .skip(1)
        .map(|s| s.to_string_lossy())
        .find(|s| !matches!(s.as_ref(), "--json" | "--quiet" | "--silent"));
    let is_subcommand = matches!(
        first.as_deref(),
        Some(
            "capture"
                | "deep-capture"
                | "calibrate"
                | "__controlled-target"
                | "__build-identity"
                | "replay"
                | "targets"
                | "plugins"
                | "technologies"
                | "steam"
                | "doctor"
                | "ca"
                | "extcap"
                | "catalog"
                | "fresh-start"
                | "schema"
                | "help"
                | "-h"
                | "--help"
                | "-V"
                | "--version"
        )
    );
    if is_subcommand {
        return args;
    }
    let leads_with_extcap_flag = args.iter().skip(1).any(|a| {
        let s = a.to_string_lossy();
        s.starts_with("--extcap") || s == "--capture" || s == "--fifo"
    });
    if leads_with_extcap_flag {
        args.insert(1, OsString::from("extcap"));
    }
    args
}

/// Dispatch a parsed command to its implementation.
fn dispatch(
    command: Command,
    mode: ResultMode,
    authorization: &mut dyn DeepCaptureAuthorizationInput,
    out: &mut dyn Write,
    emitter: &mut Emitter,
) -> Result<Exit, CliError> {
    match command {
        Command::Capture(args) => commands::capture::run(&args, emitter),
        Command::DeepCapture(args) => commands::deep_capture::run(&args, authorization, emitter),
        Command::Bundle(args) => commands::bundle::run_mode(&args, out, mode),
        Command::ControlledTarget(args) => commands::deep_capture::run_controlled_target(&args),
        Command::BuildIdentity => commands::build_identity::run(out),
        Command::Doctor(args) => commands::doctor::run(&args, mode.json, out, emitter),
        Command::Ca(args) => ca::run_command(args.command, mode.json, out),
        Command::FreshStart(args) => commands::fresh_start::run(&args, mode.json, out),
        Command::Replay(_) => commands::stub::run(Stub::Replay),
        Command::Steam(args) => commands::steam::run(&args, mode.json, out, emitter),
        Command::Schema(args) => commands::schema::run_mode(&args, out, mode),
        Command::Technologies(args) => commands::technologies::run_mode(&args, out, mode),
        Command::Targets(args) => commands::targets::run_mode(&args, out, emitter, mode),
        Command::Plugins(args) => commands::plugins::run_mode(&args, out, mode),
        Command::Catalog(args) => commands::catalog::run_mode(&args, out, mode),
        Command::Extcap(args) => commands::extcap::run_mode(&args, out, emitter, mode),
    }
}

#[cfg(test)]
mod stdin_ownership_tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Duration;

    #[test]
    fn authorization_owner_does_not_hold_stdin_lock_between_reads() {
        let (sender, receiver) = mpsc::channel();
        let (acquired, reader) = {
            let owner = StdinAuthorizationInput::new(io::stdin());
            let reader = std::thread::spawn(move || {
                let _guard = io::stdin().lock();
                let _ = sender.send(());
            });
            let acquired = receiver.recv_timeout(Duration::from_secs(3)).is_ok();
            std::hint::black_box(&owner);
            (acquired, reader)
        };
        reader.join().expect("reader thread");
        assert!(
            acquired,
            "dispatch must not retain the process-global stdin lock"
        );
    }
}

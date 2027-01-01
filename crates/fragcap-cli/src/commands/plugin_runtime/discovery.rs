// SPDX-License-Identifier: Apache-2.0

//! Per-run discovery, independent of the privileged stop channel.

use super::{
    bounded_file, control_entry_is_plain, control_nonce, create_private_control_dir,
    open_control_lock, parse_ready, verify_private_control_dir, HostReady, RuntimeError,
    MAX_STOP_LINE,
};
use serde_json::{json, Value};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// The enclosing control claim serializes publishers. A distinct witness per
/// generation prevents a new supervisor from reviving an abandoned listing.
pub(super) struct Listing {
    dir: PathBuf,
    active: Option<Publication>,
}

struct Publication {
    path: PathBuf,
    witness: File,
    bytes: Vec<u8>,
}

fn failure(error: io::Error) -> RuntimeError {
    RuntimeError::new("plugin_discovery_io", error.to_string())
}

fn unproven() -> RuntimeError {
    RuntimeError::new(
        "plugin_discovery_unproven",
        "unrecognized or changed discovery record",
    )
}

fn descriptor(ready: &HostReady, generation: &str) -> Result<Vec<u8>, RuntimeError> {
    let bytes = serde_json::to_vec(&json!({
        "version": 1, "stream_version": 2, "generation": generation,
        "plugin_id": ready.plugin_id, "host_session_id": ready.host_session_id,
        "run_id": ready.run_id, "consumer_url": ready.url, "token_file": "runs/access.token",
    }))
    .map_err(|_| unproven())?;
    if bytes.len() > MAX_STOP_LINE {
        return Err(RuntimeError::new(
            "plugin_discovery_oversized",
            "descriptor exceeds 4096 bytes",
        ));
    }
    Ok(bytes)
}

fn verify_dir(dir: &Path) -> Result<(), RuntimeError> {
    control_entry_is_plain(dir, true)?;
    verify_private_control_dir(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let metadata = fs::symlink_metadata(dir).map_err(failure)?;
        let parent = fs::symlink_metadata(dir.parent().ok_or_else(unproven)?).map_err(failure)?;
        if metadata.mode() & 0o077 != 0 || metadata.uid() != parent.uid() {
            return Err(unproven());
        }
    }
    Ok(())
}

// Only recover an exact descriptor our serializer could have produced for this
// installation. Re-encoding also rejects duplicate JSON keys and extra fields.
fn verify_abandoned(path: &Path, plugin_id: &str, generation: &str) -> Result<(), RuntimeError> {
    let bytes = bounded_file(path, MAX_STOP_LINE)?;
    let record: Value = serde_json::from_slice(&bytes).map_err(|_| unproven())?;
    let ready_bytes = serde_json::to_vec(&json!({
        "version": record["stream_version"], "state":"ready",
        "plugin_id": record["plugin_id"], "host_session_id": record["host_session_id"],
        "run_id": record["run_id"], "url": record["consumer_url"],
    }))
    .map_err(|_| unproven())?;
    let ready = parse_ready(&ready_bytes, plugin_id).map_err(|_| unproven())?;
    if bytes != descriptor(&ready, generation)? {
        return Err(unproven());
    }
    Ok(())
}

#[derive(Default)]
struct Residue {
    lock: Option<PathBuf>,
    entry: Option<PathBuf>,
}

// Recovery already runs under the plugin control claim. Taking another
// exclusive witness here would briefly make a dead owner look live to readers.
fn probe_expired(path: &Path) -> io::Result<File> {
    let file = File::open(path)?;
    #[cfg(not(windows))]
    file.try_lock_shared()?;
    Ok(file)
}

fn recover(dir: &Path, plugin_id: &str) -> Result<(), RuntimeError> {
    // Group by the full generation, never by plugin, port or process ID.
    // A failed recovery must not turn an unbounded directory into a work queue.
    let mut groups = std::collections::BTreeMap::<String, Residue>::new();
    for item in fs::read_dir(dir).map_err(failure)? {
        let path = item.map_err(failure)?.path();
        control_entry_is_plain(&path, false)?;
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .ok_or_else(unproven)?;
        if stem.len() != 32
            || !stem
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(unproven());
        }
        let group = groups.entry(stem.to_owned()).or_default();
        match path.extension().and_then(|s| s.to_str()) {
            Some("lock") if group.lock.is_none() => group.lock = Some(path),
            Some("json" | "tmp") if group.entry.is_none() => group.entry = Some(path),
            _ => return Err(unproven()),
        }
        if groups.len() > 32 {
            return Err(unproven());
        }
    }
    let mut expired = Vec::new();
    for (generation, group) in groups {
        let lock = group.lock.ok_or_else(unproven)?;
        let witness = probe_expired(&lock).map_err(failure)?;
        if witness.metadata().map_err(failure)?.len() != 0 {
            return Err(unproven());
        }
        if let Some(path) = &group.entry {
            if path.extension().is_some_and(|s| s == "json") {
                verify_abandoned(path, plugin_id, &generation)?;
            } else if fs::metadata(path).map_err(failure)?.len() > MAX_STOP_LINE as u64 {
                return Err(unproven());
            }
        }
        expired.push((witness, lock, group.entry));
    }
    for (witness, lock, entry) in expired {
        if let Some(path) = entry {
            fs::remove_file(path).map_err(failure)?;
        }
        drop(witness);
        fs::remove_file(lock).map_err(failure)?;
    }
    Ok(())
}

impl Listing {
    pub(super) fn prepare(local: &Path, plugin_id: &str) -> Result<Self, RuntimeError> {
        control_entry_is_plain(local, true)?;
        let dir = local.join("discovery");
        match fs::symlink_metadata(&dir) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                create_private_control_dir(&dir)?
            }
            Err(error) => return Err(failure(error)),
            Ok(_) => {}
        }
        verify_dir(&dir)?;
        recover(&dir, plugin_id)?;
        Ok(Self { dir, active: None })
    }

    pub(super) fn publish(&mut self, ready: &HostReady) -> Result<(), RuntimeError> {
        verify_dir(&self.dir)?;
        if self.active.is_some() {
            return Err(unproven());
        }
        let generation = control_nonce()?;
        let bytes = descriptor(ready, &generation)?;
        let path = self.dir.join(format!("{generation}.json"));
        let temp = path.with_extension("tmp");
        let lock = path.with_extension("lock");
        let witness = open_control_lock(&lock, true).map_err(failure)?;
        let mut created = false;
        let result = (|| -> io::Result<()> {
            let mut file = OpenOptions::new()
                .create_new(true)
                .write(true)
                .open(&temp)?;
            created = true;
            file.write_all(&bytes)?;
            file.sync_all()?;
            drop(file);
            if path.try_exists()? {
                return Err(io::ErrorKind::AlreadyExists.into());
            }
            fs::rename(&temp, &path)
        })();
        if let Err(error) = result {
            if created {
                fs::remove_file(temp).map_err(failure)?;
            }
            drop(witness);
            fs::remove_file(lock).map_err(failure)?;
            return Err(failure(error));
        }
        self.active = Some(Publication {
            path,
            witness,
            bytes,
        });
        Ok(())
    }

    pub(super) fn retire(&mut self) -> Result<(), RuntimeError> {
        let Some(Publication {
            path,
            witness,
            bytes,
        }) = self.active.take()
        else {
            return Ok(());
        };
        verify_dir(&self.dir)?;
        control_entry_is_plain(&path, false)?;
        if bounded_file(&path, MAX_STOP_LINE)? != bytes {
            return Err(unproven());
        }
        fs::remove_file(&path).map_err(failure)?;
        drop(witness);
        fs::remove_file(path.with_extension("lock")).map_err(failure)
    }
}

#[cfg(test)]
mod tests {
    use super::super::lock_is_busy;
    use super::*;

    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            let root =
                std::env::temp_dir().join(format!("fragcap-s218-{}", control_nonce().unwrap()));
            fs::create_dir(&root).unwrap();
            Self(root)
        }

        fn prepare(&self) -> Result<Listing, RuntimeError> {
            Listing::prepare(&self.0, "sample")
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).unwrap();
        }
    }

    fn ready(run: &str) -> HostReady {
        HostReady {
            plugin_id: "sample".to_owned(),
            host_session_id: "host-1".to_owned(),
            run_id: run.to_owned(),
            url: "ws://127.0.0.1:14567".to_owned(),
        }
    }

    #[test]
    fn exact_publication_has_a_live_witness_and_no_control_fields() {
        let root = Scratch::new();
        let mut listing = root.prepare().unwrap();
        assert_eq!(fs::read_dir(root.0.join("discovery")).unwrap().count(), 0);
        listing.publish(&ready("one")).unwrap();
        let dir = root.0.join("discovery");
        let path = fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .find(|p| p.extension().unwrap() == "json")
            .unwrap();
        let generation = path.file_stem().unwrap().to_str().unwrap();
        assert_eq!(generation.len(), 32);
        assert_eq!(
            serde_json::from_slice::<Value>(&fs::read(&path).unwrap()).unwrap(),
            json!({
                "version":1,"stream_version":2,"plugin_id":"sample","run_id":"one",
                "host_session_id":"host-1","generation":generation,
                "consumer_url":"ws://127.0.0.1:14567","token_file":"runs/access.token"
            })
        );
        assert!(lock_is_busy(
            &open_control_lock(&path.with_extension("lock"), false).unwrap_err()
        ));
        assert!(root.prepare().is_err());
        assert!(path.exists());
        listing.retire().unwrap();
        assert_eq!(fs::read_dir(dir).unwrap().count(), 0);
    }

    #[test]
    fn recover_abandoned_and_interrupted_publications_only() {
        let root = Scratch::new();
        let mut listing = root.prepare().unwrap();
        listing.publish(&ready("old")).unwrap();
        drop(listing); // model process death with no explicit retirement
        let dir = root.0.join("discovery");
        let tmp = dir.join(format!("{}.tmp", control_nonce().unwrap()));
        fs::write(tmp.with_extension("lock"), b"").unwrap();
        fs::write(&tmp, b"{").unwrap();
        let mut next = root.prepare().unwrap();
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
        next.publish(&ready("replacement")).unwrap();
        fs::write(dir.join("other.txt"), b"unrelated").unwrap();
        next.retire().unwrap();
        assert_eq!(fs::read(dir.join("other.txt")).unwrap(), b"unrelated");
    }

    #[test]
    fn recovering_a_dead_owner_does_not_make_its_witness_appear_busy() {
        let root = Scratch::new();
        let path = root.0.join("probe.lock");
        let owner = open_control_lock(&path, true).unwrap();
        assert!(lock_is_busy(&probe_expired(&path).unwrap_err()));
        drop(owner);
        let _recovery = probe_expired(&path).unwrap();
        let _subscriber = probe_expired(&path).unwrap();
    }

    #[test]
    fn abandoned_record_cannot_authorize_cleanup_of_active_replacement() {
        let root = Scratch::new();
        let mut first = root.prepare().unwrap();
        let mut replacement = root.prepare().unwrap();
        first.publish(&ready("one")).unwrap();
        replacement.publish(&ready("two")).unwrap();
        drop(first);
        assert!(root.prepare().is_err());
        let dir = root.0.join("discovery");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 4);
        replacement.retire().unwrap();
        root.prepare().unwrap();
        assert_eq!(fs::read_dir(dir).unwrap().count(), 0);
    }

    #[test]
    fn changed_record_is_never_removed_as_our_own() {
        let root = Scratch::new();
        let mut listing = root.prepare().unwrap();
        listing.publish(&ready("one")).unwrap();
        let dir = root.0.join("discovery");
        let path = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .find(|p| p.extension().unwrap() == "json")
            .unwrap();
        fs::write(&path, b"foreign").unwrap();
        assert!(listing.retire().is_err());
        assert_eq!(fs::read(path).unwrap(), b"foreign");
        assert!(root.prepare().is_err());
    }

    #[test]
    fn oversized_ready_never_advertises_or_leaves_a_lock() {
        let root = Scratch::new();
        let mut listing = root.prepare().unwrap();
        assert!(listing.publish(&ready(&"x".repeat(4096))).is_err());
        listing.retire().unwrap();
        assert_eq!(fs::read_dir(root.0.join("discovery")).unwrap().count(), 0);
    }
}

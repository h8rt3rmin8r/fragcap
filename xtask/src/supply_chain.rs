// SPDX-License-Identifier: Apache-2.0

//! Closed dependency-policy and release-evidence validation for S130.

use ring::digest::{digest, SHA256};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

const POLICY_REL: &str = "supply-chain/policy-v1.json";
const HEAPLESS_ADVISORY_IDS: [&str; 9] = [
    "RUSTSEC-2026-0574",
    "RUSTSEC-2026-0575",
    "RUSTSEC-2026-0576",
    "RUSTSEC-2026-0577",
    "RUSTSEC-2026-0578",
    "RUSTSEC-2026-0579",
    "RUSTSEC-2026-0580",
    "RUSTSEC-2026-0581",
    "RUSTSEC-2026-0582",
];
const WINDOWS_TARGET: &str = "x86_64-pc-windows-msvc";
const WINDOWS_ALL: &str = "windows-all";
const LINUX_TARGET: &str = "x86_64-unknown-linux-gnu";
const RELEASE_FEATURES: &str =
    "fragcap-cli/direct-route,fragcap-cli/etw,fragcap-cli/live,fragcap-cli/socket-table";
const MAX_FINDINGS: usize = 256;
const WINDIVERT_REF: &str = "pkg:generic/WinDivert@2.2.2-A";
const WINDIVERT_ID: &str = "WinDivert 2.2.2-A";
const WINDIVERT_SOURCE: &str = "https://github.com/basil00/WinDivert/tree/v2.2.2";
const WINDIVERT_ARCHIVE_SHA256: &str =
    "63cb41763bb4b20f600b6de04e991a9c2be73279e317d4d82f237b150c5f3f15";

#[derive(Clone, Debug)]
struct Package {
    id: String,
    key: String,
    name: String,
    version: String,
    source: Option<String>,
    checksum: Option<String>,
    license: Option<String>,
    rust_version: Option<String>,
    features: Vec<String>,
}

#[derive(Clone, Debug)]
struct Graph {
    name: String,
    packages: BTreeMap<String, Package>,
    edges: BTreeSet<String>,
    digest: String,
}

#[derive(Default)]
struct NoticeCoverage {
    licenses: BTreeSet<String>,
    sources: BTreeSet<String>,
    missing_legal_text: bool,
}

pub fn run(root: &Path, args: &[String]) -> Result<usize, String> {
    match args.first().map(String::as_str) {
        None => validate_repository(root),
        Some("snapshot") => {
            for graph in collect_graphs(root)? {
                println!(
                    "{} digest={} packages={} edges={}",
                    graph.name,
                    graph.digest,
                    graph.packages.len(),
                    graph.edges.len()
                );
            }
            Ok(0)
        }
        Some("stamp-evidence") if args.len() == 3 => {
            stamp_evidence(root, Path::new(&args[1]), Path::new(&args[2]))?;
            validate_evidence(root, Path::new(&args[1]), Path::new(&args[2]))
        }
        Some("validate-evidence") if args.len() == 3 => {
            validate_evidence(root, Path::new(&args[1]), Path::new(&args[2]))
        }
        _ => Err("use supply-chain [snapshot | stamp-evidence <sbom> <notices> | validate-evidence <sbom> <notices>]".to_string()),
    }
}

fn validate_repository(root: &Path) -> Result<usize, String> {
    let policy_bytes = fs::read(root.join(POLICY_REL)).map_err(|e| e.to_string())?;
    let policy: Value = serde_json::from_slice(&policy_bytes).map_err(|e| e.to_string())?;
    let graphs = collect_graphs(root)?;
    let today = today_ymd();
    let mut findings = validate_policy(&policy, &graphs, today.clone());
    findings.extend(validate_site_workspace(root)?);
    findings.extend(validate_site_package_manifest(root)?);
    findings.extend(validate_site_npmrc_absence(root)?);
    findings.extend(validate_repository_wiring(root, &policy)?);
    normalize_findings(&mut findings);
    for finding in &findings {
        eprintln!("supply-chain: {finding}");
    }
    Ok(findings.len())
}

fn validate_site_workspace(root: &Path) -> Result<Vec<String>, String> {
    let workspace = fs::read_to_string(root.join("site/pnpm-workspace.yaml"))
        .map_err(|error| error.to_string())?;
    Ok(validate_site_workspace_audit_config(&workspace))
}

fn validate_site_package_manifest_value(manifest: &Value) -> Vec<String> {
    if manifest
        .get("pnpm")
        .and_then(Value::as_object)
        .is_some_and(|settings| settings.contains_key("auditConfig"))
    {
        vec!["site-audit-bypass: site/package.json pnpm.auditConfig is prohibited".into()]
    } else {
        Vec::new()
    }
}

fn validate_site_package_manifest(root: &Path) -> Result<Vec<String>, String> {
    let bytes = fs::read(root.join("site/package.json"))
        .map_err(|error| format!("site/package.json: {error}"))?;
    let manifest: Value =
        serde_json::from_slice(&bytes).map_err(|error| format!("site/package.json: {error}"))?;
    Ok(validate_site_package_manifest_value(&manifest))
}

fn validate_site_npmrc_absence(root: &Path) -> Result<Vec<String>, String> {
    let mut findings = Vec::new();
    for relative in [".npmrc", "site/.npmrc"] {
        if root
            .join(relative)
            .try_exists()
            .map_err(|error| format!("{relative}: {error}"))?
        {
            findings.push(format!(
                "site-audit-bypass: {relative} can alter the site audit and is prohibited"
            ));
        }
    }
    Ok(findings)
}

fn validate_site_workspace_audit_config(workspace: &str) -> Vec<String> {
    let bytes = workspace.as_bytes();
    if bytes
        .iter()
        .enumerate()
        .any(|(index, byte)| *byte == b'\r' && bytes.get(index + 1) != Some(&b'\n'))
    {
        return vec!["site-audit-bypass: bare CR line ending is prohibited".into()];
    }
    let root_indent = workspace
        .lines()
        .filter_map(|line| {
            let trimmed = line.trim_start();
            (!trimmed.is_empty() && !trimmed.starts_with('#')).then_some(line.len() - trimmed.len())
        })
        .min()
        .unwrap_or(0);
    let mut findings = Vec::new();
    let mut seen_root_key = false;
    for line in workspace.lines() {
        let trimmed = line.trim_start();
        if trimmed.is_empty()
            || trimmed.starts_with('#')
            || line.len() - trimmed.len() != root_indent
        {
            continue;
        }
        if trimmed.starts_with("- ") && seen_root_key {
            continue;
        }
        let Some((raw_key, _)) = trimmed.split_once(':') else {
            findings.push("site-audit-bypass: noncanonical root mapping syntax".into());
            continue;
        };
        let key = raw_key.trim_end();
        let mut chars = key.chars();
        if !matches!(chars.next(), Some(first) if first.is_ascii_alphabetic())
            || !chars.all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-'))
        {
            findings.push("site-audit-bypass: noncanonical root mapping syntax".into());
            continue;
        }
        seen_root_key = true;
        if matches!(key, "auditConfig" | "audit") {
            findings.push(format!(
                "site-audit-bypass: top-level {key} is prohibited in site/pnpm-workspace.yaml"
            ));
        }
    }
    findings
}

fn collect_graphs(root: &Path) -> Result<Vec<Graph>, String> {
    Ok(vec![
        metadata_graph(root, "linux-all", LINUX_TARGET, true, false)?,
        metadata_graph(root, WINDOWS_ALL, WINDOWS_TARGET, true, false)?,
        metadata_graph(root, "windows-release", WINDOWS_TARGET, false, true)?,
    ])
}

fn metadata_graph(
    root: &Path,
    name: &str,
    target: &str,
    all_features: bool,
    release_only: bool,
) -> Result<Graph, String> {
    let mut command = crate::hidden_command(env!("CARGO"));
    command.current_dir(root).args([
        "metadata",
        "--locked",
        "--offline",
        "--format-version",
        "1",
        "--filter-platform",
        target,
    ]);
    if all_features {
        command.arg("--all-features");
    } else {
        command.args(["--no-default-features", "--features", RELEASE_FEATURES]);
    }
    let output = command
        .output()
        .map_err(|e| format!("cargo metadata: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "cargo metadata for {name} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    let metadata: Value = serde_json::from_slice(&output.stdout).map_err(|e| e.to_string())?;
    let lock =
        lock_checksums(&fs::read_to_string(root.join("Cargo.lock")).map_err(|e| e.to_string())?)?;
    let graph = normalize_metadata(name, &metadata, release_only, &lock)?;
    if release_only {
        restrict_release_graph(root, graph)
    } else {
        Ok(graph)
    }
}

fn restrict_release_graph(root: &Path, mut graph: Graph) -> Result<Graph, String> {
    let output = crate::hidden_command(env!("CARGO"))
        .current_dir(root)
        .args([
            "tree",
            "--locked",
            "--offline",
            "-p",
            "fragcap-cli",
            "--target",
            WINDOWS_TARGET,
            "--no-default-features",
            "--features",
            "live,socket-table,etw,direct-route",
            "--edges",
            "normal",
            "--prefix",
            "none",
            "--format",
            "{p}|{f}",
        ])
        .output()
        .map_err(|e| format!("cargo tree: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "cargo tree for windows-release failed: {}",
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    let mut exact = BTreeMap::<(String, String), Vec<String>>::new();
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        let line = line.strip_suffix(" (*)").unwrap_or(line);
        let Some((package, feature_text)) = line.split_once('|') else {
            return Err(format!("cargo tree row has no feature separator: {line}"));
        };
        let Some((name, version_and_path)) = package.split_once(" v") else {
            return Err(format!("cargo tree row has no version: {line}"));
        };
        let version = version_and_path.split_whitespace().next().unwrap_or("");
        let mut features: Vec<String> = feature_text
            .split(',')
            .filter(|feature| !feature.is_empty())
            .map(str::to_string)
            .collect();
        features.sort();
        exact.insert((name.to_string(), version.to_string()), features);
    }
    graph.packages.retain(|_, package| {
        exact
            .get(&(package.name.clone(), package.version.clone()))
            .map(|features| {
                package.features.clone_from(features);
                true
            })
            .unwrap_or(false)
    });
    graph.edges.retain(|edge| {
        graph.packages.keys().any(|from| {
            graph
                .packages
                .keys()
                .any(|to| edge.starts_with(&format!("{from}->{to}|")))
        })
    });
    graph.digest = graph_digest(&graph.packages, &graph.edges);
    Ok(graph)
}

fn normalize_metadata(
    name: &str,
    metadata: &Value,
    release_only: bool,
    lock: &BTreeMap<(String, String, String), String>,
) -> Result<Graph, String> {
    let package_values = array(metadata, "packages")?;
    let node_values = metadata
        .get("resolve")
        .and_then(|v| v.get("nodes"))
        .and_then(Value::as_array)
        .ok_or("metadata.resolve.nodes is missing")?;
    let workspace: BTreeSet<String> = array(metadata, "workspace_members")?
        .iter()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect();
    let mut raw = BTreeMap::new();
    for value in package_values {
        let object = value
            .as_object()
            .ok_or("metadata package is not an object")?;
        let id = string(object, "id")?;
        let package_name = string(object, "name")?;
        let version = string(object, "version")?;
        let source = normalize_package_source(&id, optional_string(object, "source"), &workspace);
        let source_key = source.clone().unwrap_or_else(|| "workspace".to_string());
        let key = format!("{package_name}@{version}|{source_key}");
        let checksum = optional_string(object, "checksum").or_else(|| {
            source.as_ref().and_then(|package_source| {
                lock.get(&(
                    package_name.clone(),
                    version.clone(),
                    package_source.clone(),
                ))
                .cloned()
            })
        });
        raw.insert(
            id.clone(),
            Package {
                id,
                key,
                name: package_name,
                version,
                source,
                checksum,
                license: optional_string(object, "license"),
                rust_version: optional_string(object, "rust_version"),
                features: Vec::new(),
            },
        );
    }
    let mut node_map = BTreeMap::new();
    for node in node_values {
        let object = node.as_object().ok_or("metadata node is not an object")?;
        node_map.insert(string(object, "id")?, object.clone());
    }
    let included: BTreeSet<String> = if release_only {
        let root_id = raw
            .values()
            .find(|p| p.name == "fragcap-cli" && workspace.contains(&p.id))
            .map(|p| p.id.clone())
            .ok_or("release root fragcap-cli is missing")?;
        runtime_closure(&root_id, &node_map)?
    } else {
        node_map.keys().cloned().collect()
    };
    let mut packages = BTreeMap::new();
    for id in &included {
        let mut package = raw
            .get(id)
            .cloned()
            .ok_or_else(|| format!("node package {id} is missing"))?;
        let node = node_map
            .get(id)
            .ok_or_else(|| format!("node {id} is missing"))?;
        package.features = node
            .get("features")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect();
        package.features.sort();
        packages.insert(package.key.clone(), package);
    }
    let mut edges = BTreeSet::new();
    for id in &included {
        let from = raw.get(id).ok_or("edge source is missing")?.key.clone();
        let node = node_map.get(id).ok_or("edge node is missing")?;
        for dep in node
            .get("deps")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let dep_obj = dep.as_object().ok_or("dependency is not an object")?;
            let target_id = string(dep_obj, "pkg")?;
            if !included.contains(&target_id) {
                continue;
            }
            let to = raw
                .get(&target_id)
                .ok_or("edge target is missing")?
                .key
                .clone();
            let declared = string(dep_obj, "name")?;
            for kind in dep_obj
                .get("dep_kinds")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let kind_obj = kind.as_object().ok_or("dependency kind is not an object")?;
                let dependency_kind =
                    optional_string(kind_obj, "kind").unwrap_or_else(|| "normal".to_string());
                if release_only && dependency_kind != "normal" {
                    continue;
                }
                let target =
                    optional_string(kind_obj, "target").unwrap_or_else(|| "all".to_string());
                edges.insert(format!(
                    "{from}->{to}|{declared}|{dependency_kind}|{target}"
                ));
            }
        }
    }
    let digest = graph_digest(&packages, &edges);
    Ok(Graph {
        name: name.to_string(),
        packages,
        edges,
        digest,
    })
}

fn normalize_package_source(
    id: &str,
    declared: Option<String>,
    workspace: &BTreeSet<String>,
) -> Option<String> {
    match declared {
        Some(source) => Some(source),
        None if workspace.contains(id) => None,
        None => Some("path+unapproved".to_string()),
    }
}

fn graph_digest(packages: &BTreeMap<String, Package>, edges: &BTreeSet<String>) -> String {
    let mut canonical = String::new();
    for package in packages.values() {
        canonical.push_str(&format!(
            "P|{}|{}|{}|{}|{}\n",
            package.key,
            package.checksum.as_deref().unwrap_or("none"),
            package.license.as_deref().unwrap_or("none"),
            package.rust_version.as_deref().unwrap_or("none"),
            package.features.join(",")
        ));
    }
    for edge in edges {
        canonical.push_str("E|");
        canonical.push_str(edge);
        canonical.push('\n');
    }
    sha256_hex(canonical.as_bytes())
}

fn lock_checksums(text: &str) -> Result<BTreeMap<(String, String, String), String>, String> {
    let mut result = BTreeMap::new();
    let mut fields = BTreeMap::<String, String>::new();
    let mut in_package = false;
    let flush = |fields: &mut BTreeMap<String, String>,
                 result: &mut BTreeMap<(String, String, String), String>| {
        if let (Some(name), Some(version), Some(source), Some(checksum)) = (
            fields.get("name"),
            fields.get("version"),
            fields.get("source"),
            fields.get("checksum"),
        ) {
            result.insert(
                (name.clone(), version.clone(), source.clone()),
                checksum.clone(),
            );
        }
        fields.clear();
    };
    for line in text.lines() {
        let line = line.trim();
        if line == "[[package]]" {
            flush(&mut fields, &mut result);
            in_package = true;
            continue;
        }
        if !in_package {
            continue;
        }
        if let Some((key, value)) = line.split_once('=') {
            let key = key.trim();
            if matches!(key, "name" | "version" | "source" | "checksum") {
                let value = value.trim();
                if value.len() < 2 || !value.starts_with('"') || !value.ends_with('"') {
                    return Err(format!("Cargo.lock {key} is not a quoted string"));
                }
                fields.insert(key.to_string(), value[1..value.len() - 1].to_string());
            }
        }
    }
    flush(&mut fields, &mut result);
    Ok(result)
}

fn runtime_closure(
    root_id: &str,
    nodes: &BTreeMap<String, Map<String, Value>>,
) -> Result<BTreeSet<String>, String> {
    let mut included = BTreeSet::new();
    let mut pending = VecDeque::from([root_id.to_string()]);
    while let Some(id) = pending.pop_front() {
        if !included.insert(id.clone()) {
            continue;
        }
        let node = nodes
            .get(&id)
            .ok_or_else(|| format!("node {id} is missing"))?;
        for dep in node
            .get("deps")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let dep_obj = dep.as_object().ok_or("dependency is not an object")?;
            let normal = dep_obj
                .get("dep_kinds")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .any(|kind| kind.get("kind").is_some_and(Value::is_null));
            if normal {
                pending.push_back(string(dep_obj, "pkg")?);
            }
        }
    }
    Ok(included)
}

fn validate_policy(policy: &Value, graphs: &[Graph], today: String) -> Vec<String> {
    let mut findings = Vec::new();
    let Some(object) = policy.as_object() else {
        return vec!["exception-schema: policy root is not an object".to_string()];
    };
    check_keys(
        object,
        &[
            "allowed_sources",
            "critical_dependencies",
            "duplicate_compatibility_exceptions",
            "exceptions",
            "graph_views",
            "release_features",
            "release_root",
            "release_target",
            "schema_version",
            "tools",
            "unsafe_review",
            "workspace_msrv",
        ],
        "policy",
        &mut findings,
    );
    if object.get("schema_version").and_then(Value::as_u64) != Some(1) {
        findings.push("exception-schema: schema_version must be 1".to_string());
    }
    if object.get("release_root").and_then(Value::as_str) != Some("fragcap-cli") {
        findings.push("graph-drift: release_root must be fragcap-cli".to_string());
    }
    if object.get("release_target").and_then(Value::as_str) != Some(WINDOWS_TARGET) {
        findings.push(format!(
            "graph-drift: release_target must be {WINDOWS_TARGET}"
        ));
    }
    let expected_features = ["direct-route", "etw", "live", "socket-table"];
    let actual_features = strings(object.get("release_features"));
    if actual_features != expected_features {
        findings.push(
            "critical-feature: release features must be direct-route, etw, live, socket-table"
                .to_string(),
        );
    }
    let msrv = object
        .get("workspace_msrv")
        .and_then(Value::as_str)
        .unwrap_or("");
    if msrv != "1.91" {
        findings.push("declared-msrv: workspace policy must equal 1.91".to_string());
    }
    validate_graph_views(object, graphs, &mut findings);
    validate_packages(object, graphs, msrv, &mut findings);
    validate_duplicates(object, graphs, &today, &mut findings);
    validate_critical(object, graphs, &today, &mut findings);
    validate_unsafe_review(object, graphs, &today, &mut findings);
    validate_exceptions(object, &today, &mut findings);
    findings
}

fn validate_graph_views(object: &Map<String, Value>, graphs: &[Graph], findings: &mut Vec<String>) {
    let mut declared = BTreeMap::new();
    for view in object
        .get("graph_views")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(item) = view.as_object() else {
            findings.push("exception-schema: graph view is not an object".to_string());
            continue;
        };
        check_keys(
            item,
            &["digest", "edges", "name", "packages"],
            "graph view",
            findings,
        );
        if let Some(name) = item.get("name").and_then(Value::as_str) {
            if declared.insert(name, item).is_some() {
                findings.push(format!("exception-schema: duplicate graph view {name}"));
            }
        }
    }
    for graph in graphs {
        let Some(expected) = declared.remove(graph.name.as_str()) else {
            findings.push(format!("graph-drift: missing graph view {}", graph.name));
            continue;
        };
        if expected.get("digest").and_then(Value::as_str) != Some(graph.digest.as_str()) {
            findings.push(format!(
                "graph-drift: {} expected digest {}, observed {}",
                graph.name,
                expected
                    .get("digest")
                    .and_then(Value::as_str)
                    .unwrap_or("missing"),
                graph.digest
            ));
        }
        if expected.get("packages").and_then(Value::as_u64) != Some(graph.packages.len() as u64) {
            findings.push(format!(
                "package-count: {} observed {}",
                graph.name,
                graph.packages.len()
            ));
        }
        if expected.get("edges").and_then(Value::as_u64) != Some(graph.edges.len() as u64) {
            findings.push(format!(
                "edge-count: {} observed {}",
                graph.name,
                graph.edges.len()
            ));
        }
    }
    for extra in declared.keys() {
        findings.push(format!("graph-drift: unexpected graph view {extra}"));
    }
}

fn validate_packages(
    object: &Map<String, Value>,
    graphs: &[Graph],
    msrv: &str,
    findings: &mut Vec<String>,
) {
    let allowed: BTreeSet<String> = strings(object.get("allowed_sources")).into_iter().collect();
    let ordinary_licenses: BTreeSet<String> = [
        "MIT",
        "Apache-2.0",
        "BSD-2-Clause",
        "BSD-3-Clause",
        "ISC",
        "Unicode-3.0",
        "Unicode-DFS-2016",
        "Zlib",
    ]
    .into_iter()
    .map(str::to_string)
    .collect();
    for graph in graphs {
        for package in graph.packages.values() {
            if package.name == "heapless" && version_gt("0.9.4", &package.version) {
                findings.push(format!(
                    "advisory-version: {} predates patched heapless 0.9.4",
                    package.key
                ));
            }
            if let Some(source) = &package.source {
                if !allowed.contains(source) {
                    findings.push(format!(
                        "source: {} has unapproved source {source}",
                        package.key
                    ));
                }
                if source.starts_with("registry+") && package.checksum.is_none() {
                    findings.push(format!(
                        "checksum: {} has no registry checksum",
                        package.key
                    ));
                }
                if package.license.is_none() {
                    findings.push(format!(
                        "license-metadata: {} has no declared license",
                        package.key
                    ));
                }
                if package.license.as_deref().is_some_and(|license| {
                    license.contains("0BSD")
                        && !license_expression_satisfied(license, &ordinary_licenses)
                }) && !matches!(
                    (package.name.as_str(), package.version.as_str()),
                    ("smoltcp", "0.14.0") | ("managed", "0.8.0")
                ) {
                    findings.push(format!(
                        "license-exception: {} is outside the reviewed 0BSD pair",
                        package.key
                    ));
                }
            }
            if let Some(required) = &package.rust_version {
                if version_gt(required, msrv) {
                    findings.push(format!(
                        "declared-msrv: {} declares Rust {required} above {msrv}",
                        package.key
                    ));
                }
            }
        }
    }
}

fn validate_duplicates(
    object: &Map<String, Value>,
    graphs: &[Graph],
    today: &str,
    findings: &mut Vec<String>,
) {
    let mut approved = BTreeMap::<String, BTreeSet<String>>::new();
    for value in object
        .get("duplicate_compatibility_exceptions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(item) = value.as_object() else {
            findings.push(
                "exception-schema: duplicate compatibility record is not an object".to_string(),
            );
            continue;
        };
        check_keys(
            item,
            &[
                "created",
                "expires",
                "lines",
                "name",
                "owner",
                "rationale",
                "removal_condition",
            ],
            "duplicate compatibility record",
            findings,
        );
        let name = item.get("name").and_then(Value::as_str).unwrap_or("");
        validate_governance(
            item,
            today,
            &format!("duplicate-compatibility {name}"),
            findings,
        );
        let lines: BTreeSet<String> = strings(item.get("lines")).into_iter().collect();
        if name.is_empty() || approved.insert(name.to_string(), lines).is_some() {
            findings.push(format!(
                "exception-schema: duplicate compatibility identity {name}"
            ));
        }
    }
    let mut used = BTreeSet::new();
    for graph in graphs {
        let mut by_name: BTreeMap<&str, BTreeSet<String>> = BTreeMap::new();
        for package in graph.packages.values() {
            by_name
                .entry(&package.name)
                .or_default()
                .insert(compatibility_line(&package.version));
        }
        for (name, lines) in by_name.into_iter().filter(|(_, lines)| lines.len() > 1) {
            if approved.get(name) != Some(&lines) {
                findings.push(format!(
                    "duplicate-compatibility: {} has lines {} in {}",
                    name,
                    lines.into_iter().collect::<Vec<_>>().join(","),
                    graph.name
                ));
            } else {
                used.insert(name.to_string());
            }
        }
    }
    for name in approved.keys() {
        if !used.contains(name) {
            findings.push(format!(
                "exception-unused: duplicate compatibility record {name}"
            ));
        }
    }
}

fn validate_critical(
    object: &Map<String, Value>,
    graphs: &[Graph],
    today: &str,
    findings: &mut Vec<String>,
) {
    let Some(release) = graphs.iter().find(|g| g.name == "windows-release") else {
        findings.push("graph-drift: windows-release graph missing".to_string());
        return;
    };
    let mut names = BTreeSet::new();
    for value in object
        .get("critical_dependencies")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(item) = value.as_object() else {
            findings.push("exception-schema: critical dependency is not an object".to_string());
            continue;
        };
        check_keys(
            item,
            &[
                "cadence_days",
                "compatibility_boundary",
                "default_features",
                "emergency_expectation",
                "features",
                "last_reviewed",
                "name",
                "owner",
                "version",
            ],
            "critical dependency",
            findings,
        );
        let name = item.get("name").and_then(Value::as_str).unwrap_or("");
        let version = item.get("version").and_then(Value::as_str).unwrap_or("");
        validate_maintenance(
            item,
            today,
            &format!("critical dependency {name}"),
            findings,
        );
        if item.get("default_features").and_then(Value::as_bool) != Some(false) {
            findings.push(format!(
                "critical-default-features: {name} must disable defaults"
            ));
        }
        for field in ["compatibility_boundary", "emergency_expectation"] {
            if item
                .get(field)
                .and_then(Value::as_str)
                .is_none_or(str::is_empty)
            {
                findings.push(format!(
                    "exception-schema: critical dependency {name} lacks {field}"
                ));
            }
        }
        if !names.insert(name.to_string()) {
            findings.push(format!(
                "exception-schema: duplicate critical dependency {name}"
            ));
        }
        let matches: Vec<&Package> = release
            .packages
            .values()
            .filter(|p| p.name == name)
            .collect();
        if matches.len() != 1 || matches[0].version != version {
            findings.push(format!("critical-pin: {name} expected {version}"));
            continue;
        }
        if strings(item.get("features")) != matches[0].features {
            findings.push(format!("critical-feature: {name} resolved feature drift"));
        }
    }
    for value in object
        .get("tools")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(item) = value.as_object() else {
            findings.push("exception-schema: tool record is not an object".to_string());
            continue;
        };
        check_keys(
            item,
            &["cadence_days", "last_reviewed", "name", "owner", "version"],
            "tool record",
            findings,
        );
        let label = format!(
            "tool {}",
            item.get("name")
                .and_then(Value::as_str)
                .unwrap_or("missing")
        );
        validate_maintenance(item, today, &label, findings);
    }
}

fn validate_unsafe_review(
    object: &Map<String, Value>,
    graphs: &[Graph],
    today: &str,
    findings: &mut Vec<String>,
) {
    let Some(review) = object.get("unsafe_review").and_then(Value::as_object) else {
        findings.push("unsafe-review-drift: unsafe review is missing".to_string());
        return;
    };
    check_keys(
        review,
        &[
            "expires",
            "graph_digest",
            "graph_view",
            "owner",
            "rationale",
            "reviewed",
        ],
        "unsafe review",
        findings,
    );
    validate_governance_dates(review, "reviewed", today, "unsafe review", findings);
    let view = review
        .get("graph_view")
        .and_then(Value::as_str)
        .unwrap_or("");
    let expected = review
        .get("graph_digest")
        .and_then(Value::as_str)
        .unwrap_or("");
    if view != WINDOWS_ALL {
        findings.push("unsafe-review-drift: expected the windows-all graph".to_string());
    } else if !graphs
        .iter()
        .any(|g| g.name == WINDOWS_ALL && g.digest == expected)
    {
        findings.push("unsafe-review-drift: reviewed graph digest no longer matches".to_string());
    }
}

fn validate_exceptions(object: &Map<String, Value>, today: &str, findings: &mut Vec<String>) {
    let mut ids = BTreeSet::new();
    for value in object
        .get("exceptions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(item) = value.as_object() else {
            findings.push("exception-schema: exception is not an object".to_string());
            continue;
        };
        check_keys_with_optional(
            item,
            &[
                "created",
                "expires",
                "id",
                "owner",
                "package",
                "rationale",
                "removal_condition",
                "rule",
            ],
            &["parent", "tool", "tool_version"],
            "exception",
            findings,
        );
        let id = item.get("id").and_then(Value::as_str).unwrap_or("");
        if id.is_empty() || !ids.insert(id.to_string()) {
            findings.push(format!(
                "exception-schema: duplicate or empty exception id {id}"
            ));
        }
        let package = item.get("package").and_then(Value::as_str).unwrap_or("");
        if package.is_empty() || package.contains('*') {
            findings.push(format!(
                "exception-schema: {id} package scope must be exact"
            ));
        }
        validate_governance(item, today, &format!("exception {id}"), findings);
        let rule = item.get("rule").and_then(Value::as_str).unwrap_or("");
        let tool = item.get("tool").and_then(Value::as_str).unwrap_or("");
        let tool_version = item
            .get("tool_version")
            .and_then(Value::as_str)
            .unwrap_or("");
        if rule.starts_with("tool-") && (tool.is_empty() || tool_version.is_empty()) {
            findings.push(format!("exception-schema: {id} tool scope must be exact"));
        } else if !rule.starts_with("tool-") && (!tool.is_empty() || !tool_version.is_empty()) {
            findings.push(format!(
                "exception-schema: {id} has tool scope for a non-tool rule"
            ));
        }
        if rule != "rustsec-unsound" && item.contains_key("parent") {
            findings.push(format!(
                "exception-schema: {id} has parent scope for a non-RustSec rule"
            ));
        }
        let governed_version = object
            .get("tools")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .find(|record| record.get("name").and_then(Value::as_str) == Some(tool))
            .and_then(|record| record.get("version"))
            .and_then(Value::as_str);
        let used_tool = matches!(
            (rule, package, tool, tool_version, governed_version),
            (
                "tool-yanked",
                "xml-rs@0.8.19",
                "cargo-cyclonedx",
                "0.5.9",
                Some("0.5.9")
            )
        );
        if !used_tool {
            findings.push(format!("exception-unused: {id}"));
        }
    }
}

fn validate_heapless_advisory_removal(policy: &Value, deny: &str, findings: &mut Vec<String>) {
    let Some(section) = deny.split_once("[advisories]").map(|(_, rest)| rest) else {
        findings.push("advisory-mirror: deny.toml lacks [advisories]".to_string());
        return;
    };
    let section = section
        .split_once("\n[graph]")
        .map_or(section, |(before, _)| before);
    if !section.lines().any(|line| {
        line.split_once('=')
            .is_some_and(|(key, value)| key.trim() == "unsound" && value.trim() == "\"all\"")
    }) {
        findings.push("advisory-mirror: unsound must remain all".to_string());
    }
    let records = policy
        .get("exceptions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten();
    if records.into_iter().any(|record| {
        record
            .get("id")
            .and_then(Value::as_str)
            .is_some_and(|id| HEAPLESS_ADVISORY_IDS.contains(&id))
    }) {
        findings.push("advisory-mirror: retired heapless policy exception remains".to_string());
    }
    if section
        .lines()
        .filter(|line| line.trim_start().starts_with("ignore"))
        .map(str::trim)
        .collect::<Vec<_>>()
        != ["ignore = []"]
    {
        findings.push("advisory-mirror: cargo-deny ignores must be empty".to_string());
    }
}

fn workflow_step<'a>(workflow: &'a str, name: &str) -> Option<&'a str> {
    let marker = format!("      - name: {name}\n");
    let (_, body) = workflow.split_once(&marker)?;
    Some(body.split("\n      - ").next().unwrap_or(body))
}

fn validate_dependency_workflows(audit: &str, docs: &str) -> Vec<String> {
    let mut findings = Vec::new();
    for (workflow, name, commands) in [
        (docs, "Fetch locked Rust dependencies", vec!["run: cargo fetch --locked"]),
        (docs, "Validate root content contracts", vec![
            "cargo run --locked --package xtask -- lint",
            "cargo run --locked --package xtask -- license",
            "cargo run --locked --package xtask -- spec",
            "cargo run --locked --package xtask -- package-certification",
            "cargo run --locked --package xtask -- docs check",
        ]),
        (audit, "Install site dependencies", vec!["working-directory: site", "run: pnpm install --frozen-lockfile"]),
        (audit, "Reject site audit bypass configuration", vec![
            "run: |",
            "for (const path of [\".npmrc\", \"site/.npmrc\"]) {",
            "if (existsSync(path)) {",
            "const manifest = JSON.parse(readFileSync(\"site/package.json\", \"utf8\"));",
            "if (Object.hasOwn(manifest.pnpm ?? {}, \"auditConfig\")) {",
            "const workspace = readFileSync(\"site/pnpm-workspace.yaml\", \"utf8\");",
            "if (/\\r(?!\\n)/.test(workspace)) {",
            "const rootIndent = Math.min(...lines.map(({ indent }) => indent));",
            "let seenRootKey = false;",
            "if (trimmed.startsWith(\"- \") && seenRootKey) continue;",
            "const match = /^([A-Za-z][A-Za-z0-9_-]*)\\s*:/.exec(trimmed);",
            "if (!match) throw Error(\"Noncanonical site workspace root mapping\");",
            "if (match[1] === \"auditConfig\" || match[1] === \"audit\") {",
        ]),
        (audit, "Audit the complete site graph", vec![
            "working-directory: site",
            "run: |",
            "const config = Object.keys(process.env).filter((key) =>",
            "/^(npm|pnpm)_config_/i.test(key)",
            "if (config.length) {",
            "throw Error(`Site audit configuration environment settings are prohibited: ${config.join(\", \")}`);",
            "audit_home=\"$(mktemp -d)\"",
            "export HOME=\"$audit_home\"",
            "export XDG_CONFIG_HOME=\"$audit_home\"",
            "pnpm audit --audit-level low",
        ]),
        (audit, "Audit isolated Rust graphs", vec![
            "cargo deny --locked --all-features --manifest-path \"$manifest\" --config deny.toml check advisories",
        ]),
    ] {
        let Some(step) = workflow_step(workflow, name) else {
            findings.push(format!("dependency-workflow: missing step {name}"));
            continue;
        };
        let lines: Vec<_> = step.lines().map(str::trim).collect();
        if lines.iter().any(|line| line.starts_with("if:") || line.starts_with("continue-on-error:"))
            || commands.iter().any(|command| !lines.contains(command))
        {
            findings.push(format!("dependency-workflow: {name} must run its complete blocking contract"));
        }
    }
    if !matches!((docs.find("      - name: Fetch locked Rust dependencies\n"), docs.find("      - name: Validate root content contracts\n")), (Some(fetch), Some(check)) if fetch < check)
    {
        findings.push("dependency-workflow: locked fetch must precede root validation".to_string());
    }
    if !matches!(
        (
            audit.find("      - name: Reject site audit bypass configuration\n"),
            audit.find("      - name: Audit the complete site graph\n")
        ),
        (Some(validation), Some(audit)) if validation < audit
    ) {
        findings.push("dependency-workflow: site audit bypass guard must precede audit".into());
    }
    if audit.contains("site-audit-exception-v1.json")
        || audit.contains("CVE-2026-112366")
        || audit.contains("GHSA-fc5q-39xc-vjpf")
    {
        findings.push("dependency-workflow: retired site advisory exception remains".into());
    }
    let site_audit = workflow_step(audit, "Audit the complete site graph").unwrap_or_default();
    let audit_lines: Vec<_> = site_audit.lines().map(str::trim).collect();
    if audit_lines
        .iter()
        .filter(|line| line.contains("pnpm audit"))
        .count()
        != 1
        || !audit_lines.ends_with(&[
            "audit_home=\"$(mktemp -d)\"",
            "export HOME=\"$audit_home\"",
            "export XDG_CONFIG_HOME=\"$audit_home\"",
            "pnpm audit --audit-level low",
        ])
    {
        findings.push("dependency-workflow: site must run one exact audit".into());
    }
    for required in [
        "pnpm/action-setup@v4",
        "version: \"10.26.0\"",
        "actions/setup-node@v4",
        "node-version: \"24\"",
    ] {
        if !audit.contains(required) {
            findings.push(format!("dependency-workflow: site audit lacks {required}"));
        }
    }
    let isolated = workflow_step(audit, "Audit isolated Rust graphs").unwrap_or_default();
    for manifest in [
        "fuzz/Cargo.toml",
        "performance/native-proxy/Cargo.toml",
        "spikes/native-proxy/Cargo.toml",
        "spikes/native-proxy/audit/Cargo.toml",
        "spikes/http-mitm-proxy/Cargo.toml",
        "spikes/http-mitm-proxy/audit/Cargo.toml",
    ] {
        if !isolated.contains(manifest) {
            findings.push(format!(
                "dependency-workflow: missing isolated graph {manifest}"
            ));
        }
    }
    for required in [
        "cold_cache:",
        "CARGO_HOME=$RUNNER_TEMP/fragcap-docs-cargo",
        "CARGO_TARGET_DIR=$RUNNER_TEMP/fragcap-docs-target",
        "if: inputs.cold_cache != true",
        "CARGO_NET_OFFLINE: ${{ inputs.cold_cache && 'true' || 'false' }}",
    ] {
        if !docs.contains(required) {
            findings.push(format!(
                "dependency-workflow: cold-cache qualification lacks {required}"
            ));
        }
    }
    if audit.contains("continue-on-error:")
        || audit.contains("|| true")
        || audit
            .lines()
            .any(|line| line.trim_start().starts_with("if:"))
    {
        findings.push("dependency-workflow: advisory failures cannot become success".to_string());
    }
    findings
}

fn validate_repository_wiring(root: &Path, policy: &Value) -> Result<Vec<String>, String> {
    let mut findings = Vec::new();
    findings.extend(validate_critical_declarations(root, policy)?);
    let deny = fs::read_to_string(root.join("deny.toml")).map_err(|e| e.to_string())?;
    validate_heapless_advisory_removal(policy, &deny, &mut findings);
    let audit =
        fs::read_to_string(root.join(".github/workflows/audit.yml")).map_err(|e| e.to_string())?;
    let docs =
        fs::read_to_string(root.join(".github/workflows/docs.yml")).map_err(|e| e.to_string())?;
    findings.extend(validate_dependency_workflows(&audit, &docs));
    let release = fs::read_to_string(root.join(".github/workflows/release.yml"))
        .map_err(|e| e.to_string())?;
    let packaging = fs::read_to_string(root.join(".github/workflows/package-certification.yml"))
        .map_err(|e| e.to_string())?;
    let wix = fs::read_to_string(root.join("crates/fragcap-cli/wix/main.wxs"))
        .map_err(|e| e.to_string())?;
    let procedure =
        fs::read_to_string(root.join("docs/maintainers/supply-chain.md")).unwrap_or_default();
    for required in [
        "pull_request:",
        "branches: [main]",
        "schedule:",
        "workflow_dispatch:",
    ] {
        if !audit.contains(required) {
            findings.push(format!("workflow-trigger: audit.yml lacks {required}"));
        }
    }
    for required in [
        "dtolnay/rust-toolchain@e2a55d2ffb04f378e9626c28d38b36d230d1e12f",
        "toolchain: 1.91.0",
        "cargo deny --locked --all-features check advisories licenses bans sources",
    ] {
        if !audit.contains(required) {
            findings.push(format!("workflow-tool-pin: audit.yml lacks {required}"));
        }
    }
    let deny_install = format!(
        "cargo install cargo-deny --version {} --locked",
        policy_tool_version(policy, "cargo-deny")?
    );
    if !audit.contains(&deny_install) {
        findings.push(format!("workflow-tool-pin: audit.yml lacks {deny_install}"));
    }
    let tools = policy
        .get("tools")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    for tool in tools {
        let name = tool.get("name").and_then(Value::as_str).unwrap_or("");
        let version = tool.get("version").and_then(Value::as_str).unwrap_or("");
        if name != "cargo-deny" && (!packaging.contains(name) || !packaging.contains(version)) {
            findings.push(format!(
                "workflow-tool-pin: package-certification.yml lacks {name} {version}"
            ));
        }
    }
    let generation = packaging.find("cargo cyclonedx");
    let validation = packaging.find("stamp-evidence");
    let assembly = packaging.find("Assemble candidate bytes once");
    if !matches!((generation, validation, assembly), (Some(g), Some(v), Some(a)) if g < v && v < a)
    {
        findings.push("workflow-order: evidence must be generated and validated before MSI and archive assembly".to_string());
    }
    for file in ["fragcap.cdx.json", "THIRD-PARTY-NOTICES.txt"] {
        if !packaging.contains(file) || !wix.contains(file) {
            findings.push(format!(
                "artifact-wiring: {file} is not in package-certification and WiX inputs"
            ));
        }
    }
    for required in [
        "uses: ./.github/workflows/package-certification.yml",
        "needs: package-certification",
        "name: fragcap-windows-x86_64",
    ] {
        if !release.contains(required) {
            findings.push(format!(
                "workflow-order: release.yml does not consume certified package bytes through {required}"
            ));
        }
    }
    for required in [
        "Routine update",
        "Emergency advisory",
        "Rollback",
        "cargo xtask supply-chain",
    ] {
        if !procedure.contains(required) {
            findings.push(format!(
                "workflow-order: maintenance procedure lacks {required}"
            ));
        }
    }
    Ok(findings)
}

fn validate_critical_declarations(root: &Path, policy: &Value) -> Result<Vec<String>, String> {
    let output = crate::hidden_command(env!("CARGO"))
        .current_dir(root)
        .args([
            "metadata",
            "--locked",
            "--offline",
            "--format-version",
            "1",
            "--no-deps",
        ])
        .output()
        .map_err(|e| format!("cargo metadata for declarations: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "cargo metadata for declarations failed: {}",
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    let metadata: Value = serde_json::from_slice(&output.stdout).map_err(|e| e.to_string())?;
    let dependencies: Vec<&Value> = metadata
        .get("packages")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .flat_map(|package| {
            package
                .get("dependencies")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
        })
        .filter(|dependency| dependency.get("kind").is_none_or(Value::is_null))
        .collect();
    let mut findings = Vec::new();
    for critical in policy
        .get("critical_dependencies")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let name = critical.get("name").and_then(Value::as_str).unwrap_or("");
        let version = critical
            .get("version")
            .and_then(Value::as_str)
            .unwrap_or("");
        let declarations: Vec<&&Value> = dependencies
            .iter()
            .filter(|dependency| dependency.get("name").and_then(Value::as_str) == Some(name))
            .collect();
        if declarations.is_empty() {
            findings.push(format!(
                "critical-declaration: {name} is not a direct runtime dependency"
            ));
        }
        let expected = format!("={version}");
        for declaration in declarations {
            if declaration.get("req").and_then(Value::as_str) != Some(expected.as_str()) {
                findings.push(format!(
                    "critical-declaration: {name} is not exact-pinned at {version}"
                ));
            }
            if declaration
                .get("uses_default_features")
                .and_then(Value::as_bool)
                != Some(false)
            {
                findings.push(format!(
                    "critical-default-features: {name} enables defaults"
                ));
            }
        }
    }
    Ok(findings)
}

fn stamp_evidence(root: &Path, sbom_path: &Path, notices_path: &Path) -> Result<(), String> {
    let policy = fs::read(root.join(POLICY_REL)).map_err(|e| e.to_string())?;
    let policy_document: Value = serde_json::from_slice(&policy).map_err(|e| e.to_string())?;
    let lock = fs::read(root.join("Cargo.lock")).map_err(|e| e.to_string())?;
    let version = workspace_version(root)?;
    let revision = std::env::var("GITHUB_SHA").unwrap_or_else(|_| "local-validation".to_string());
    let epoch = std::env::var("SOURCE_DATE_EPOCH").unwrap_or_else(|_| "0".to_string());
    let sbom_tool = format!(
        "cargo-cyclonedx {}",
        policy_tool_version(&policy_document, "cargo-cyclonedx")?
    );
    let notices_tool = format!(
        "cargo-about {}",
        policy_tool_version(&policy_document, "cargo-about")?
    );
    let fields = [
        ("fragcap:evidence-schema", "1"),
        ("fragcap:completeness", "complete"),
        ("fragcap:version", version.as_str()),
        ("fragcap:source-revision", revision.as_str()),
        ("fragcap:source-date-epoch", epoch.as_str()),
        ("fragcap:sbom-tool", sbom_tool.as_str()),
        ("fragcap:notices-tool", notices_tool.as_str()),
        ("fragcap:target", WINDOWS_TARGET),
        ("fragcap:features", "direct-route,etw,live,socket-table"),
        ("fragcap:lock-sha256", &sha256_hex(&lock)),
        ("fragcap:policy-sha256", &sha256_hex(&policy)),
    ];
    let release = metadata_graph(root, "windows-release", WINDOWS_TARGET, false, true)?;
    let allowed: BTreeSet<(String, String)> = release
        .packages
        .values()
        .map(|package| (package.name.clone(), package.version.clone()))
        .collect();
    let mut sbom: Value = serde_json::from_slice(&fs::read(sbom_path).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    filter_sbom(&mut sbom, &allowed)?;
    canonicalize_sbom_refs(&mut sbom)?;
    filter_sbom_edges(&mut sbom, &release)?;
    stamp_sbom_package_metadata(&mut sbom, &release)?;
    sbom.get_mut("components")
        .and_then(Value::as_array_mut)
        .ok_or("SBOM lacks components")?
        .push(windivert_component());
    sbom.get_mut("dependencies")
        .and_then(Value::as_array_mut)
        .ok_or("SBOM lacks dependencies")?
        .push(json!({"ref": WINDIVERT_REF, "dependsOn": []}));
    let metadata = sbom
        .as_object_mut()
        .ok_or("SBOM root is not an object")?
        .entry("metadata")
        .or_insert_with(|| json!({}));
    let metadata_obj = metadata
        .as_object_mut()
        .ok_or("SBOM metadata is not an object")?;
    metadata_obj.insert(
        "properties".to_string(),
        Value::Array(
            fields
                .iter()
                .map(|(name, value)| json!({"name": name, "value": value}))
                .collect(),
        ),
    );
    fs::write(
        sbom_path,
        serde_json::to_vec_pretty(&sbom).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    let body = fs::read_to_string(notices_path).map_err(|e| e.to_string())?;
    let mut header = String::from("fragcap dependency evidence\n");
    for (name, value) in fields {
        header.push_str(&format!("{name}: {value}\n"));
    }
    header.push_str("\nShipped third-party components:\n");
    for package in release
        .packages
        .values()
        .filter(|package| package.source.is_some())
    {
        header.push_str(&format!(
            "COMPONENT: {} {}\n",
            package.name, package.version
        ));
    }
    header.push_str(&format!("COMPONENT: {WINDIVERT_ID}\n"));
    header.push('\n');
    header.push_str(body.trim_start());
    header.push_str(&windivert_notice());
    fs::write(notices_path, header).map_err(|e| e.to_string())?;
    Ok(())
}

fn windivert_component() -> Value {
    json!({
        "type": "library",
        "bom-ref": WINDIVERT_REF,
        "name": "WinDivert",
        "version": "2.2.2-A",
        "licenses": [{"license": {"id": "LGPL-3.0-only"}}],
        "hashes": [{"alg": "SHA-256", "content": WINDIVERT_ARCHIVE_SHA256}],
        "externalReferences": [{"type": "website", "url": WINDIVERT_SOURCE}],
        "properties": [{"name": "fragcap:component-role", "value": "signed-direct-route-foundation"}]
    })
}

fn windivert_notice() -> String {
    format!("\n\n====================\nLICENSE: GNU Lesser General Public License v3 (LGPL-3.0-only)\nUSED BY: {WINDIVERT_ID}\nSOURCE: {WINDIVERT_SOURCE}\n\nWinDivert is distributed as a separate dynamically linked DLL and signed driver. The complete upstream license text is in WinDivert-LICENSE.txt, and corresponding source for the exact v2.2.2 release is in WinDivert-source.zip. Replace the DLL in the application directory with a compatible modified build to exercise the LGPL replacement right.\n")
}

fn filter_sbom(sbom: &mut Value, allowed: &BTreeSet<(String, String)>) -> Result<(), String> {
    let root = sbom.as_object_mut().ok_or("SBOM root is not an object")?;
    let components = root
        .get_mut("components")
        .and_then(Value::as_array_mut)
        .ok_or("SBOM components are missing")?;
    components.retain(|component| component_allowed(component, allowed));
    let mut allowed_refs: BTreeSet<String> = components
        .iter()
        .filter_map(|component| component.get("bom-ref").and_then(Value::as_str))
        .map(str::to_string)
        .collect();
    if let Some(root_ref) = root
        .get("metadata")
        .and_then(|metadata| metadata.get("component"))
        .and_then(|component| component.get("bom-ref"))
        .and_then(Value::as_str)
    {
        allowed_refs.insert(root_ref.to_string());
    }
    if let Some(dependencies) = root.get_mut("dependencies").and_then(Value::as_array_mut) {
        dependencies.retain_mut(|dependency| {
            let Some(reference) = dependency.get("ref").and_then(Value::as_str) else {
                return false;
            };
            if !allowed_refs.contains(reference) {
                return false;
            }
            if let Some(depends_on) = dependency
                .get_mut("dependsOn")
                .and_then(Value::as_array_mut)
            {
                depends_on.retain(|value| {
                    value
                        .as_str()
                        .is_some_and(|item| allowed_refs.contains(item))
                });
            }
            true
        });
    }
    Ok(())
}

fn component_allowed(component: &Value, allowed: &BTreeSet<(String, String)>) -> bool {
    match (
        component.get("name").and_then(Value::as_str),
        component.get("version").and_then(Value::as_str),
    ) {
        (Some(name), Some(version)) => allowed.contains(&(name.to_string(), version.to_string())),
        _ => false,
    }
}

fn stamp_sbom_package_metadata(sbom: &mut Value, release: &Graph) -> Result<(), String> {
    if let Some(components) = sbom.get_mut("components").and_then(Value::as_array_mut) {
        stamp_component_metadata_tree(components, release)?;
    }
    if let Some(component) = sbom
        .get_mut("metadata")
        .and_then(|value| value.get_mut("component"))
    {
        stamp_component_metadata(component, release)?;
    }
    Ok(())
}

fn stamp_component_metadata_tree(components: &mut [Value], release: &Graph) -> Result<(), String> {
    for component in components {
        stamp_component_metadata(component, release)?;
        if let Some(children) = component
            .get_mut("components")
            .and_then(Value::as_array_mut)
        {
            stamp_component_metadata_tree(children, release)?;
        }
    }
    Ok(())
}

fn stamp_component_metadata(component: &mut Value, release: &Graph) -> Result<(), String> {
    let name = component
        .get("name")
        .and_then(Value::as_str)
        .ok_or("SBOM component lacks name")?;
    let version = component
        .get("version")
        .and_then(Value::as_str)
        .ok_or("SBOM component lacks version")?;
    let package = graph_package(release, name, version)?;
    let source = package.source.as_deref().unwrap_or("workspace");
    let object = component
        .as_object_mut()
        .ok_or("SBOM component is not an object")?;
    let properties = object
        .entry("properties")
        .or_insert_with(|| Value::Array(Vec::new()))
        .as_array_mut()
        .ok_or("SBOM component properties are not an array")?;
    properties.retain(|property| {
        property.get("name").and_then(Value::as_str) != Some("fragcap:cargo-source")
    });
    properties.push(json!({"name": "fragcap:cargo-source", "value": source}));
    properties.sort_by(|left, right| {
        left.get("name")
            .and_then(Value::as_str)
            .cmp(&right.get("name").and_then(Value::as_str))
    });
    Ok(())
}

fn graph_package<'a>(graph: &'a Graph, name: &str, version: &str) -> Result<&'a Package, String> {
    let mut matches = graph
        .packages
        .values()
        .filter(|package| package.name == name && package.version == version);
    let package = matches
        .next()
        .ok_or_else(|| format!("SBOM component {name} {version} is not in the release graph"))?;
    if matches.next().is_some() {
        return Err(format!(
            "SBOM component {name} {version} has ambiguous release sources"
        ));
    }
    Ok(package)
}

fn canonicalize_sbom_refs(sbom: &mut Value) -> Result<(), String> {
    let mut replacements = BTreeMap::new();
    if let Some(components) = sbom.get("components").and_then(Value::as_array) {
        collect_ref_replacements(components, &mut replacements)?;
    }
    if let Some(component) = sbom
        .get("metadata")
        .and_then(|value| value.get("component"))
    {
        collect_ref_replacement(component, &mut replacements)?;
    }
    if let Some(components) = sbom.get_mut("components").and_then(Value::as_array_mut) {
        rewrite_component_refs(components, &replacements)?;
    }
    if let Some(component) = sbom
        .get_mut("metadata")
        .and_then(|value| value.get_mut("component"))
    {
        rewrite_component_ref(component, &replacements)?;
    }
    for dependency in sbom
        .get_mut("dependencies")
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
    {
        let object = dependency
            .as_object_mut()
            .ok_or("SBOM dependency is not an object")?;
        if let Some(reference) = object.get_mut("ref") {
            rewrite_ref_value(reference, &replacements)?;
        }
        for reference in object
            .get_mut("dependsOn")
            .and_then(Value::as_array_mut)
            .into_iter()
            .flatten()
        {
            rewrite_ref_value(reference, &replacements)?;
        }
    }
    Ok(())
}

fn collect_ref_replacements(
    components: &[Value],
    replacements: &mut BTreeMap<String, String>,
) -> Result<(), String> {
    for component in components {
        collect_ref_replacement(component, replacements)?;
        if let Some(children) = component.get("components").and_then(Value::as_array) {
            collect_ref_replacements(children, replacements)?;
        }
    }
    Ok(())
}

fn collect_ref_replacement(
    component: &Value,
    replacements: &mut BTreeMap<String, String>,
) -> Result<(), String> {
    let old = component
        .get("bom-ref")
        .and_then(Value::as_str)
        .ok_or("SBOM component lacks bom-ref")?;
    let purl = component
        .get("purl")
        .and_then(Value::as_str)
        .ok_or("SBOM component lacks purl")?;
    let canonical = purl.split('?').next().unwrap_or("");
    if !canonical.starts_with("pkg:cargo/") || !canonical.contains('@') {
        return Err(format!("SBOM component has unusable purl {purl}"));
    }
    replacements.insert(old.to_string(), canonical.to_string());
    Ok(())
}

fn rewrite_component_refs(
    components: &mut [Value],
    replacements: &BTreeMap<String, String>,
) -> Result<(), String> {
    for component in components {
        rewrite_component_ref(component, replacements)?;
        if let Some(children) = component
            .get_mut("components")
            .and_then(Value::as_array_mut)
        {
            rewrite_component_refs(children, replacements)?;
        }
    }
    Ok(())
}

fn rewrite_component_ref(
    component: &mut Value,
    replacements: &BTreeMap<String, String>,
) -> Result<(), String> {
    let object = component
        .as_object_mut()
        .ok_or("SBOM component is not an object")?;
    let old = object
        .get("bom-ref")
        .and_then(Value::as_str)
        .ok_or("SBOM component lacks bom-ref")?;
    let canonical = replacements
        .get(old)
        .ok_or_else(|| format!("SBOM component reference has no replacement: {old}"))?
        .clone();
    object.insert("bom-ref".to_string(), Value::String(canonical.clone()));
    object.insert("purl".to_string(), Value::String(canonical));
    Ok(())
}

fn rewrite_ref_value(
    value: &mut Value,
    replacements: &BTreeMap<String, String>,
) -> Result<(), String> {
    let old = value
        .as_str()
        .ok_or("SBOM dependency reference is not a string")?;
    let replacement = replacements
        .get(old)
        .ok_or_else(|| format!("SBOM dependency reference is dangling: {old}"))?
        .clone();
    *value = Value::String(replacement);
    Ok(())
}

fn filter_sbom_edges(sbom: &mut Value, release: &Graph) -> Result<(), String> {
    let mut identities = BTreeMap::new();
    let mut findings = Vec::new();
    if let Some(components) = sbom.get("components").and_then(Value::as_array) {
        collect_sbom_identities(components, &mut identities, &mut findings);
    }
    if let Some(component) = sbom
        .get("metadata")
        .and_then(|value| value.get("component"))
    {
        collect_sbom_identity(component, &mut identities, &mut findings);
    }
    if !findings.is_empty() {
        return Err(findings.join("; "));
    }
    let expected = expected_dependency_edges(release);
    for dependency in sbom
        .get_mut("dependencies")
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
    {
        let Some(from) = dependency
            .get("ref")
            .and_then(Value::as_str)
            .and_then(|reference| identities.get(reference))
            .cloned()
        else {
            continue;
        };
        if let Some(targets) = dependency
            .get_mut("dependsOn")
            .and_then(Value::as_array_mut)
        {
            targets.retain(|target| {
                target
                    .as_str()
                    .and_then(|reference| identities.get(reference))
                    .is_some_and(|to| expected.contains(&format!("{from}->{to}")))
            });
        }
    }
    Ok(())
}

fn validate_evidence(root: &Path, sbom_path: &Path, notices_path: &Path) -> Result<usize, String> {
    let policy_bytes = fs::read(root.join(POLICY_REL)).map_err(|e| e.to_string())?;
    let policy: Value = serde_json::from_slice(&policy_bytes).map_err(|e| e.to_string())?;
    let lock = fs::read(root.join("Cargo.lock")).map_err(|e| e.to_string())?;
    let release = metadata_graph(root, "windows-release", WINDOWS_TARGET, false, true)?;
    let mut expected: BTreeSet<String> = release
        .packages
        .values()
        .filter(|p| p.source.is_some())
        .map(|p| format!("{} {}", p.name, p.version))
        .collect();
    expected.insert(WINDIVERT_ID.to_string());
    let mut findings = Vec::new();
    let sbom_bytes = fs::read(sbom_path).map_err(|e| e.to_string())?;
    let sbom: Value = serde_json::from_slice(&sbom_bytes).map_err(|e| e.to_string())?;
    if sbom.get("specVersion").and_then(Value::as_str) != Some("1.5") {
        findings.push("sbom-schema: specVersion must be 1.5".to_string());
    }
    let mut observed = BTreeMap::<String, usize>::new();
    collect_components(sbom.get("components"), &mut observed);
    if let Some(component) = sbom.get("metadata").and_then(|v| v.get("component")) {
        collect_component(component, &mut observed);
    }
    if let Some(components) = sbom.get("components").and_then(Value::as_array) {
        validate_sbom_component_metadata_tree(components, &release, &mut findings);
        let windivert: Vec<&Value> = components
            .iter()
            .filter(|component| component.get("name").and_then(Value::as_str) == Some("WinDivert"))
            .collect();
        if windivert.as_slice() != [&windivert_component()] {
            findings.push(
                "sbom-component: WinDivert metadata is missing, duplicated, or stale".to_string(),
            );
        }
    }
    if let Some(component) = sbom.get("metadata").and_then(|v| v.get("component")) {
        validate_sbom_component_metadata(component, &release, &mut findings);
    }
    for package in &expected {
        match observed.get(package).copied().unwrap_or(0) {
            1 => {}
            0 => findings.push(format!("sbom-component: missing {package}")),
            count => findings.push(format!(
                "sbom-component: duplicated {package} {count} times"
            )),
        }
    }
    for package in observed.keys().filter(|p| !p.starts_with("fragcap")) {
        if !expected.contains(package) {
            findings.push(format!("sbom-component: unexpected {package}"));
        }
    }
    validate_sbom_dependencies(&sbom, &release, &mut findings);
    let properties = sbom
        .get("metadata")
        .and_then(|v| v.get("properties"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let props: BTreeMap<String, String> = properties
        .into_iter()
        .filter_map(|p| {
            Some((
                p.get("name")?.as_str()?.to_string(),
                p.get("value")?.as_str()?.to_string(),
            ))
        })
        .collect();
    for (name, value) in [
        ("fragcap:evidence-schema", "1".to_string()),
        ("fragcap:completeness", "complete".to_string()),
        ("fragcap:version", workspace_version(root)?),
        (
            "fragcap:sbom-tool",
            format!(
                "cargo-cyclonedx {}",
                policy_tool_version(&policy, "cargo-cyclonedx")?
            ),
        ),
        (
            "fragcap:notices-tool",
            format!(
                "cargo-about {}",
                policy_tool_version(&policy, "cargo-about")?
            ),
        ),
        ("fragcap:target", WINDOWS_TARGET.to_string()),
        (
            "fragcap:features",
            "direct-route,etw,live,socket-table".to_string(),
        ),
        ("fragcap:lock-sha256", sha256_hex(&lock)),
        ("fragcap:policy-sha256", sha256_hex(&policy_bytes)),
    ] {
        if props.get(name) != Some(&value) {
            findings.push(format!("sbom-identity: {name} is missing or stale"));
        }
    }
    let revision = props
        .get("fragcap:source-revision")
        .map(String::as_str)
        .unwrap_or("");
    if revision.is_empty() {
        findings.push("sbom-identity: source revision is missing".to_string());
    }
    let epoch = props
        .get("fragcap:source-date-epoch")
        .and_then(|value| value.parse::<u64>().ok());
    let timestamp = sbom
        .get("metadata")
        .and_then(|value| value.get("timestamp"))
        .and_then(Value::as_str)
        .unwrap_or("");
    match epoch {
        Some(epoch) if timestamp.starts_with(&civil_from_days((epoch / 86_400) as i64)) => {}
        _ => findings.push("sbom-identity: source date epoch and timestamp disagree".to_string()),
    }
    if sbom.get("serialNumber").is_some() {
        findings.push("sbom-identity: nondeterministic serial number is present".to_string());
    }
    let notices = fs::read_to_string(notices_path).map_err(|e| e.to_string())?;
    validate_notice_sections(&notices, &release, &mut findings);
    if !notices.contains(&windivert_notice()) {
        findings.push("notices-license: WinDivert notice is missing or stale".to_string());
    }
    for package in &expected {
        let marker = format!("COMPONENT: {package}");
        match notices.match_indices(&marker).count() {
            1 => {}
            0 => findings.push(format!("notices-component: missing {package}")),
            count => findings.push(format!(
                "notices-component: duplicated {package} {count} times"
            )),
        }
    }
    if notices
        .lines()
        .any(|line| line.starts_with("COMPONENT: fragcap"))
    {
        findings.push("notices-component: first-party workspace package present".to_string());
    }
    let notice_packages: BTreeSet<String> = notices
        .lines()
        .filter_map(|line| line.strip_prefix("USED BY: "))
        .map(str::to_string)
        .collect();
    for package in expected.symmetric_difference(&notice_packages) {
        findings.push(format!(
            "notices-license: component set differs at {package}"
        ));
    }
    let sbom_text = String::from_utf8_lossy(&sbom_bytes);
    if sbom_text.contains(root.to_string_lossy().as_ref())
        || sbom_text.contains("file://")
        || sbom_text.contains("C:\\Users\\")
        || sbom_text.contains("/home/")
    {
        findings.push("sbom-identity: absolute operator path present".to_string());
    }
    if notices.contains(root.to_string_lossy().as_ref())
        || notices.contains("C:\\Users\\")
        || notices.contains("/home/")
    {
        findings.push("notices-identity: absolute operator path present".to_string());
    }
    for (name, value) in &props {
        if name.starts_with("fragcap:") && !notices.contains(&format!("{name}: {value}")) {
            findings.push(format!("notices-identity: {name} is missing or stale"));
        }
    }
    normalize_findings(&mut findings);
    for finding in &findings {
        eprintln!("supply-chain: {finding}");
    }
    Ok(findings.len())
}

fn validate_notice_sections(notices: &str, release: &Graph, findings: &mut Vec<String>) {
    let lines: Vec<&str> = notices.lines().collect();
    let mut separators: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter_map(|(index, line)| {
            (line.len() >= 20 && line.bytes().all(|byte| byte == b'=')).then_some(index)
        })
        .collect();
    separators.push(lines.len());
    let mut coverage = BTreeMap::<String, NoticeCoverage>::new();
    for bounds in separators.windows(2) {
        let section = &lines[bounds[0] + 1..bounds[1]];
        let Some(license_line) = section
            .first()
            .and_then(|line| line.strip_prefix("LICENSE: "))
        else {
            continue;
        };
        let Some((_, license_id)) = license_line.rsplit_once(" (") else {
            findings.push("notices-license: malformed LICENSE line".to_string());
            continue;
        };
        let Some(license_id) = license_id.strip_suffix(')') else {
            findings.push("notices-license: malformed LICENSE identifier".to_string());
            continue;
        };
        let metadata_end = section
            .iter()
            .position(|line| line.is_empty())
            .unwrap_or(section.len());
        let legal_text_present = section
            .get(metadata_end + 1..)
            .is_some_and(|legal| legal.iter().any(|line| !line.trim().is_empty()));
        let mut index = 1;
        while index < metadata_end {
            let Some(package) = section[index].strip_prefix("USED BY: ") else {
                index += 1;
                continue;
            };
            let source = section
                .get(index + 1)
                .and_then(|line| line.strip_prefix("SOURCE: "));
            let entry = coverage.entry(package.to_string()).or_default();
            entry.licenses.insert(license_id.to_string());
            if let Some(source) = source {
                entry.sources.insert(source.to_string());
            } else {
                findings.push(format!("notices-license: {package} lacks a source line"));
            }
            if !legal_text_present {
                entry.missing_legal_text = true;
            }
            index += 2;
        }
    }
    for package in release
        .packages
        .values()
        .filter(|package| package.source.is_some())
    {
        let identity = format!("{} {}", package.name, package.version);
        let Some(observed) = coverage.get(&identity) else {
            findings.push(format!(
                "notices-license: {identity} has no resolved license section"
            ));
            continue;
        };
        let expected_source = package.source.as_deref().unwrap_or("");
        if observed.sources.len() != 1 || !observed.sources.contains(expected_source) {
            findings.push(format!(
                "notices-license: {identity} source is missing or stale"
            ));
        }
        if package
            .license
            .as_deref()
            .is_none_or(|expression| !license_expression_satisfied(expression, &observed.licenses))
        {
            findings.push(format!(
                "notices-license: {identity} license sections do not satisfy Cargo metadata"
            ));
        }
        if observed.missing_legal_text {
            findings.push(format!(
                "notices-license: {identity} has an empty legal-text section"
            ));
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum LicenseToken {
    Identifier(String),
    And,
    Or,
    With,
    Left,
    Right,
}

fn license_expression_satisfied(expression: &str, observed: &BTreeSet<String>) -> bool {
    let mut tokens = Vec::new();
    let spaced = expression
        .replace('(', " ( ")
        .replace(')', " ) ")
        .replace('/', " OR ");
    for token in spaced.split_whitespace() {
        tokens.push(match token {
            "AND" => LicenseToken::And,
            "OR" => LicenseToken::Or,
            "WITH" => LicenseToken::With,
            "(" => LicenseToken::Left,
            ")" => LicenseToken::Right,
            identifier => LicenseToken::Identifier(identifier.to_string()),
        });
    }
    let mut position = 0;
    parse_license_or(&tokens, &mut position, observed)
        .is_some_and(|value| value && position == tokens.len())
}

fn parse_license_or(
    tokens: &[LicenseToken],
    position: &mut usize,
    observed: &BTreeSet<String>,
) -> Option<bool> {
    let mut value = parse_license_and(tokens, position, observed)?;
    while tokens.get(*position) == Some(&LicenseToken::Or) {
        *position += 1;
        let right = parse_license_and(tokens, position, observed)?;
        value |= right;
    }
    Some(value)
}

fn parse_license_and(
    tokens: &[LicenseToken],
    position: &mut usize,
    observed: &BTreeSet<String>,
) -> Option<bool> {
    let mut value = parse_license_factor(tokens, position, observed)?;
    while tokens.get(*position) == Some(&LicenseToken::And) {
        *position += 1;
        let right = parse_license_factor(tokens, position, observed)?;
        value &= right;
    }
    Some(value)
}

fn parse_license_factor(
    tokens: &[LicenseToken],
    position: &mut usize,
    observed: &BTreeSet<String>,
) -> Option<bool> {
    match tokens.get(*position)?.clone() {
        LicenseToken::Identifier(identifier) => {
            *position += 1;
            if tokens.get(*position) == Some(&LicenseToken::With) {
                *position += 1;
                let LicenseToken::Identifier(exception) = tokens.get(*position)?.clone() else {
                    return None;
                };
                *position += 1;
                Some(observed.contains(&format!("{identifier} WITH {exception}")))
            } else {
                Some(observed.contains(&identifier))
            }
        }
        LicenseToken::Left => {
            *position += 1;
            let value = parse_license_or(tokens, position, observed)?;
            if tokens.get(*position) != Some(&LicenseToken::Right) {
                return None;
            }
            *position += 1;
            Some(value)
        }
        _ => None,
    }
}

fn validate_sbom_dependencies(sbom: &Value, release: &Graph, findings: &mut Vec<String>) {
    let mut identities = BTreeMap::new();
    if let Some(components) = sbom.get("components").and_then(Value::as_array) {
        collect_sbom_identities(components, &mut identities, findings);
    }
    if let Some(component) = sbom
        .get("metadata")
        .and_then(|value| value.get("component"))
    {
        collect_sbom_identity(component, &mut identities, findings);
    }
    let mut observed = BTreeSet::new();
    let mut rows = BTreeSet::new();
    for dependency in sbom
        .get("dependencies")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(reference) = dependency.get("ref").and_then(Value::as_str) else {
            findings.push("sbom-dependency: row lacks ref".to_string());
            continue;
        };
        if !rows.insert(reference.to_string()) {
            findings.push(format!("sbom-dependency: duplicate row {reference}"));
        }
        let Some(from) = identities.get(reference) else {
            findings.push(format!("sbom-dependency: unknown source {reference}"));
            continue;
        };
        for target in dependency
            .get("dependsOn")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let Some(target) = target.as_str() else {
                findings.push(format!(
                    "sbom-dependency: non-string target from {reference}"
                ));
                continue;
            };
            let Some(to) = identities.get(target) else {
                findings.push(format!("sbom-dependency: unknown target {target}"));
                continue;
            };
            observed.insert(format!("{from}->{to}"));
        }
    }
    for reference in identities
        .keys()
        .filter(|reference| !rows.contains(*reference))
    {
        findings.push(format!("sbom-dependency: missing row {reference}"));
    }
    let expected = expected_dependency_edges(release);
    for edge in expected.difference(&observed) {
        findings.push(format!("sbom-dependency: missing edge {edge}"));
    }
    for edge in observed.difference(&expected) {
        findings.push(format!("sbom-dependency: unexpected edge {edge}"));
    }
}

fn expected_dependency_edges(release: &Graph) -> BTreeSet<String> {
    release
        .edges
        .iter()
        .flat_map(|edge| {
            release.packages.values().flat_map(move |from| {
                let tail = edge.strip_prefix(&format!("{}->", from.key));
                release.packages.values().filter_map(move |to| {
                    tail.filter(|value| value.starts_with(&format!("{}|", to.key)))?;
                    Some(format!(
                        "{} {}->{} {}",
                        from.name, from.version, to.name, to.version
                    ))
                })
            })
        })
        .collect()
}

fn collect_sbom_identities(
    components: &[Value],
    identities: &mut BTreeMap<String, String>,
    findings: &mut Vec<String>,
) {
    for component in components {
        collect_sbom_identity(component, identities, findings);
        if let Some(children) = component.get("components").and_then(Value::as_array) {
            collect_sbom_identities(children, identities, findings);
        }
    }
}

fn collect_sbom_identity(
    component: &Value,
    identities: &mut BTreeMap<String, String>,
    findings: &mut Vec<String>,
) {
    let Some(reference) = component.get("bom-ref").and_then(Value::as_str) else {
        findings.push("sbom-dependency: component lacks bom-ref".to_string());
        return;
    };
    if reference == WINDIVERT_REF {
        if identities
            .insert(reference.to_string(), WINDIVERT_ID.to_string())
            .is_some()
        {
            findings.push(format!(
                "sbom-dependency: duplicate component ref {reference}"
            ));
        }
        return;
    }
    let Some(package) = reference.strip_prefix("pkg:cargo/") else {
        findings.push(format!("sbom-dependency: noncanonical ref {reference}"));
        return;
    };
    let Some((name, version)) = package.rsplit_once('@') else {
        findings.push(format!("sbom-dependency: noncanonical ref {reference}"));
        return;
    };
    if identities
        .insert(reference.to_string(), format!("{name} {version}"))
        .is_some()
    {
        findings.push(format!(
            "sbom-dependency: duplicate component ref {reference}"
        ));
    }
}

fn collect_components(value: Option<&Value>, observed: &mut BTreeMap<String, usize>) {
    for component in value.and_then(Value::as_array).into_iter().flatten() {
        collect_component(component, observed);
        collect_components(component.get("components"), observed);
    }
}

fn collect_component(component: &Value, observed: &mut BTreeMap<String, usize>) {
    if let (Some(name), Some(version)) = (
        component.get("name").and_then(Value::as_str),
        component.get("version").and_then(Value::as_str),
    ) {
        *observed.entry(format!("{name} {version}")).or_default() += 1;
    }
}

fn validate_sbom_component_metadata_tree(
    components: &[Value],
    release: &Graph,
    findings: &mut Vec<String>,
) {
    for component in components {
        validate_sbom_component_metadata(component, release, findings);
        if let Some(children) = component.get("components").and_then(Value::as_array) {
            validate_sbom_component_metadata_tree(children, release, findings);
        }
    }
}

fn validate_sbom_component_metadata(
    component: &Value,
    release: &Graph,
    findings: &mut Vec<String>,
) {
    let Some(name) = component.get("name").and_then(Value::as_str) else {
        findings.push("sbom-component: component lacks name".to_string());
        return;
    };
    if name == "WinDivert" {
        return;
    }
    let Some(version) = component.get("version").and_then(Value::as_str) else {
        findings.push(format!("sbom-component: {name} lacks version"));
        return;
    };
    let package = match graph_package(release, name, version) {
        Ok(package) => package,
        Err(error) => {
            findings.push(format!("sbom-component: {error}"));
            return;
        }
    };
    let identity = format!("{name} {version}");
    let expected_source = package.source.as_deref().unwrap_or("workspace");
    let sources: Vec<&str> = component
        .get("properties")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|property| {
            property.get("name").and_then(Value::as_str) == Some("fragcap:cargo-source")
        })
        .filter_map(|property| property.get("value").and_then(Value::as_str))
        .collect();
    if sources.as_slice() != [expected_source] {
        findings.push(format!(
            "sbom-component: {identity} cargo source is missing, duplicated, or stale"
        ));
    }
    match (package.license.as_deref(), component_license(component)) {
        (Some(expected), Some(observed))
            if normalize_license_expression(expected) == normalize_license_expression(observed) => {
        }
        _ => findings.push(format!(
            "sbom-component: {identity} license metadata is missing or stale"
        )),
    }
    if let Some(checksum) = package.checksum.as_deref() {
        let exact = component
            .get("hashes")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .any(|hash| {
                hash.get("alg").and_then(Value::as_str) == Some("SHA-256")
                    && hash.get("content").and_then(Value::as_str) == Some(checksum)
            });
        if !exact {
            findings.push(format!(
                "sbom-component: {identity} registry checksum is missing or stale"
            ));
        }
    }
}

fn component_license(component: &Value) -> Option<&str> {
    let licenses = component.get("licenses")?.as_array()?;
    if licenses.len() != 1 {
        return None;
    }
    licenses[0]
        .get("expression")
        .and_then(Value::as_str)
        .or_else(|| {
            licenses[0]
                .get("license")
                .and_then(|license| license.get("id").or_else(|| license.get("name")))
                .and_then(Value::as_str)
        })
}

fn normalize_license_expression(value: &str) -> String {
    value
        .replace('/', " OR ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn policy_tool_version(policy: &Value, name: &str) -> Result<String, String> {
    policy
        .get("tools")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .find(|tool| tool.get("name").and_then(Value::as_str) == Some(name))
        .and_then(|tool| tool.get("version"))
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| format!("policy tool {name} is missing"))
}

fn validate_governance(
    item: &Map<String, Value>,
    today: &str,
    label: &str,
    findings: &mut Vec<String>,
) {
    for key in ["owner", "rationale", "removal_condition"] {
        if item
            .get(key)
            .and_then(Value::as_str)
            .is_none_or(str::is_empty)
        {
            findings.push(format!("exception-schema: {label} lacks {key}"));
        }
    }
    validate_governance_dates(item, "created", today, label, findings);
}

fn validate_governance_dates(
    item: &Map<String, Value>,
    start_key: &str,
    today: &str,
    label: &str,
    findings: &mut Vec<String>,
) {
    let start = item.get(start_key).and_then(Value::as_str).unwrap_or("");
    let expires = item.get("expires").and_then(Value::as_str).unwrap_or("");
    if !valid_date(start) || !valid_date(expires) || start > expires || start > today {
        findings.push(format!("exception-schema: {label} has invalid dates"));
    } else if expires < today {
        findings.push(format!("exception-expired: {label} expired {expires}"));
    }
}

fn validate_maintenance(
    item: &Map<String, Value>,
    today: &str,
    label: &str,
    findings: &mut Vec<String>,
) {
    for key in ["name", "version", "owner"] {
        if item
            .get(key)
            .and_then(Value::as_str)
            .is_none_or(str::is_empty)
        {
            findings.push(format!("exception-schema: {label} lacks {key}"));
        }
    }
    let reviewed = item
        .get("last_reviewed")
        .and_then(Value::as_str)
        .unwrap_or("");
    let cadence = item
        .get("cadence_days")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    if !valid_date(reviewed) || cadence == 0 {
        findings.push(format!(
            "exception-schema: {label} has invalid maintenance cadence"
        ));
    } else {
        match days_between(reviewed, today) {
            Some(days) if days < 0 => findings.push(format!(
                "exception-schema: {label} has a future maintenance review"
            )),
            Some(days) if days > cadence as i64 => {
                findings.push(format!("critical-review-expired: {label}"));
            }
            Some(_) => {}
            None => findings.push(format!(
                "exception-schema: {label} has invalid maintenance cadence"
            )),
        }
    }
}

fn check_keys(
    object: &Map<String, Value>,
    expected: &[&str],
    label: &str,
    findings: &mut Vec<String>,
) {
    let expected: BTreeSet<&str> = expected.iter().copied().collect();
    for key in object.keys() {
        if !expected.contains(key.as_str()) {
            findings.push(format!("exception-schema: {label} has unknown field {key}"));
        }
    }
    for key in expected {
        if !object.contains_key(key) {
            findings.push(format!("exception-schema: {label} lacks {key}"));
        }
    }
}

fn check_keys_with_optional(
    object: &Map<String, Value>,
    required: &[&str],
    optional: &[&str],
    label: &str,
    findings: &mut Vec<String>,
) {
    let required: BTreeSet<&str> = required.iter().copied().collect();
    let allowed: BTreeSet<&str> = required
        .iter()
        .copied()
        .chain(optional.iter().copied())
        .collect();
    for key in object.keys() {
        if !allowed.contains(key.as_str()) {
            findings.push(format!("exception-schema: {label} has unknown field {key}"));
        }
    }
    for key in required {
        if !object.contains_key(key) {
            findings.push(format!("exception-schema: {label} lacks {key}"));
        }
    }
}

fn array<'a>(value: &'a Value, key: &str) -> Result<&'a Vec<Value>, String> {
    value
        .get(key)
        .and_then(Value::as_array)
        .ok_or_else(|| format!("{key} is missing"))
}

fn string(object: &Map<String, Value>, key: &str) -> Result<String, String> {
    object
        .get(key)
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| format!("{key} is missing"))
}

fn optional_string(object: &Map<String, Value>, key: &str) -> Option<String> {
    object.get(key).and_then(Value::as_str).map(str::to_string)
}

fn strings(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect()
}

fn compatibility_line(version: &str) -> String {
    let mut parts = version.split('.');
    let major = parts.next().unwrap_or("0");
    if major == "0" {
        format!("0.{}", parts.next().unwrap_or("0"))
    } else {
        major.to_string()
    }
}

fn version_gt(left: &str, right: &str) -> bool {
    let parse = |text: &str| {
        let mut parts = text
            .split('.')
            .map(|p| p.parse::<u64>().unwrap_or(u64::MAX));
        (
            parts.next().unwrap_or(0),
            parts.next().unwrap_or(0),
            parts.next().unwrap_or(0),
        )
    };
    parse(left) > parse(right)
}

fn valid_date(value: &str) -> bool {
    if value.len() != 10
        || value.as_bytes().get(4) != Some(&b'-')
        || value.as_bytes().get(7) != Some(&b'-')
    {
        return false;
    }
    let year = value[0..4].parse::<i64>().ok();
    let month = value[5..7].parse::<u32>().ok();
    let day = value[8..10].parse::<u32>().ok();
    matches!((year, month, day), (Some(y), Some(m), Some(d)) if y >= 1970 && (1..=12).contains(&m) && (1..=days_in_month(y, m)).contains(&d))
}

fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        4 | 6 | 9 | 11 => 30,
        2 if year % 400 == 0 || (year % 4 == 0 && year % 100 != 0) => 29,
        2 => 28,
        _ => 31,
    }
}

fn days_between(from: &str, to: &str) -> Option<i64> {
    Some(date_days(to)? - date_days(from)?)
}

fn date_days(value: &str) -> Option<i64> {
    if !valid_date(value) {
        return None;
    }
    let year = value[0..4].parse::<i64>().ok()?;
    let month = value[5..7].parse::<i64>().ok()?;
    let day = value[8..10].parse::<i64>().ok()?;
    let adjusted = year - i64::from(month <= 2);
    let era = adjusted.div_euclid(400);
    let year_of_era = adjusted - era * 400;
    let shifted_month = month + if month > 2 { -3 } else { 9 };
    let day_of_year = (153 * shifted_month + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    Some(era * 146_097 + day_of_era)
}

fn today_ymd() -> String {
    let days = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
        / 86_400;
    civil_from_days(days)
}

fn civil_from_days(days: i64) -> String {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let mut year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_prime + 2) / 5 + 1;
    let month = month_prime + if month_prime < 10 { 3 } else { -9 };
    year += i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

fn sha256_hex(bytes: &[u8]) -> String {
    digest(&SHA256, bytes)
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn normalize_findings(findings: &mut Vec<String>) {
    findings.sort();
    findings.dedup();
    if findings.len() > MAX_FINDINGS {
        let omitted = findings.len() - (MAX_FINDINGS - 1);
        findings.truncate(MAX_FINDINGS - 1);
        findings.push(format!(
            "finding-limit: {omitted} additional finding(s) omitted"
        ));
    }
}

fn workspace_version(root: &Path) -> Result<String, String> {
    let manifest = fs::read_to_string(root.join("Cargo.toml")).map_err(|e| e.to_string())?;
    manifest
        .lines()
        .find_map(|line| {
            line.trim()
                .strip_prefix("version")
                .and_then(|rest| rest.split('=').nth(1))
                .map(|value| value.trim().trim_matches('"').to_string())
        })
        .ok_or("workspace version is missing".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compatibility_lines_follow_cargo_semantics() {
        assert_eq!(compatibility_line("2.3.4"), "2");
        assert_eq!(compatibility_line("0.4.3"), "0.4");
    }

    #[test]
    fn version_comparison_is_numeric() {
        assert!(version_gt("1.89", "1.88"));
        assert!(!version_gt("1.8", "1.88"));
    }

    #[test]
    fn calendar_validation_catches_invalid_and_leap_dates() {
        assert!(valid_date("2028-02-29"));
        assert!(!valid_date("2027-02-29"));
        assert!(!valid_date("2026-13-01"));
    }

    #[test]
    fn calendar_distance_matches_known_interval() {
        assert_eq!(days_between("2026-09-05", "2026-12-04"), Some(90));
    }

    #[test]
    fn unix_epoch_converts_to_expected_date() {
        assert_eq!(civil_from_days(0), "1970-01-01");
    }

    #[test]
    fn diagnostics_are_sorted_deduplicated_and_bounded() {
        let mut findings: Vec<String> = (0..300)
            .rev()
            .flat_map(|index| [format!("finding-{index:03}"), format!("finding-{index:03}")])
            .collect();
        normalize_findings(&mut findings);
        assert_eq!(findings.len(), MAX_FINDINGS);
        assert_eq!(findings.first().map(String::as_str), Some("finding-000"));
        assert_eq!(
            findings.last().map(String::as_str),
            Some("finding-limit: 45 additional finding(s) omitted")
        );
    }

    #[test]
    fn lock_checksum_parser_joins_exact_package_identity() {
        let checksums = lock_checksums(
            "[[package]]\nname = \"demo\"\nversion = \"1.2.3\"\nsource = \"registry+example\"\nchecksum = \"abc\"\n",
        )
        .unwrap();
        assert_eq!(
            checksums.get(&(
                "demo".to_string(),
                "1.2.3".to_string(),
                "registry+example".to_string()
            )),
            Some(&"abc".to_string())
        );
    }

    #[test]
    fn graph_digest_is_independent_of_insertion_order() {
        let package = Package {
            id: "id".to_string(),
            key: "demo@1.0.0|registry+example".to_string(),
            name: "demo".to_string(),
            version: "1.0.0".to_string(),
            source: Some("registry+example".to_string()),
            checksum: Some("abc".to_string()),
            license: Some("MIT".to_string()),
            rust_version: Some("1.70".to_string()),
            features: vec!["std".to_string()],
        };
        let left = BTreeMap::from([(package.key.clone(), package.clone())]);
        let right = BTreeMap::from([(package.key.clone(), package)]);
        assert_eq!(
            graph_digest(&left, &BTreeSet::new()),
            graph_digest(&right, &BTreeSet::new())
        );
    }

    #[test]
    fn dependency_policy_rejects_unpatched_heapless() {
        let policy = json!({"allowed_sources": ["registry+example"]});
        let package = |version: &str| Package {
            id: format!("heapless {version}"),
            key: format!("heapless@{version}|registry+example"),
            name: "heapless".to_string(),
            version: version.to_string(),
            source: Some("registry+example".to_string()),
            checksum: Some("fixture".to_string()),
            license: Some("MIT".to_string()),
            rust_version: Some("1.88".to_string()),
            features: Vec::new(),
        };
        let graph = |package: Package| Graph {
            name: "windows-all".to_string(),
            packages: BTreeMap::from([(package.key.clone(), package)]),
            edges: BTreeSet::new(),
            digest: String::new(),
        };
        let mut findings = Vec::new();
        validate_packages(
            policy.as_object().unwrap(),
            &[graph(package("0.8.0"))],
            "1.91",
            &mut findings,
        );
        assert!(findings
            .iter()
            .any(|finding| finding.contains("advisory-version")));

        let mut findings = Vec::new();
        validate_packages(
            policy.as_object().unwrap(),
            &[graph(package("0.9.4"))],
            "1.91",
            &mut findings,
        );
        assert!(findings.is_empty(), "{findings:?}");
    }

    #[test]
    fn null_source_is_workspace_only_for_exact_workspace_members() {
        let workspace = BTreeSet::from(["path+file:///repo/member#1.0.0".to_string()]);
        assert_eq!(
            normalize_package_source("path+file:///repo/member#1.0.0", None, &workspace),
            None
        );
        assert_eq!(
            normalize_package_source("path+file:///outside/member#1.0.0", None, &workspace),
            Some("path+unapproved".to_string())
        );
    }

    #[test]
    fn sbom_filter_removes_nonrelease_components_and_edges() {
        let mut sbom = json!({
            "metadata": {"component": {"bom-ref": "root", "name": "fragcap-cli", "version": "0.9.0"}},
            "components": [
                {"bom-ref": "keep", "name": "keep", "version": "1.0.0"},
                {"bom-ref": "drop", "name": "drop", "version": "2.0.0"}
            ],
            "dependencies": [
                {"ref": "root", "dependsOn": ["keep", "drop"]},
                {"ref": "drop", "dependsOn": []}
            ]
        });
        filter_sbom(
            &mut sbom,
            &BTreeSet::from([("keep".to_string(), "1.0.0".to_string())]),
        )
        .unwrap();
        assert_eq!(sbom["components"].as_array().unwrap().len(), 1);
        assert_eq!(sbom["dependencies"].as_array().unwrap().len(), 1);
        assert_eq!(sbom["dependencies"][0]["dependsOn"], json!(["keep"]));
    }

    #[test]
    fn sbom_stamping_removes_local_paths_and_nonrelease_edges() {
        let package = |name: &str| Package {
            id: name.to_string(),
            key: format!("{name}@1.0.0|workspace"),
            name: name.to_string(),
            version: "1.0.0".to_string(),
            source: None,
            checksum: None,
            license: Some("Apache-2.0".to_string()),
            rust_version: Some("1.88".to_string()),
            features: Vec::new(),
        };
        let packages = ["root", "keep", "shared"]
            .into_iter()
            .map(|name| {
                let package = package(name);
                (package.key.clone(), package)
            })
            .collect();
        let graph = Graph {
            name: "windows-release".to_string(),
            packages,
            edges: BTreeSet::from([
                "root@1.0.0|workspace->keep@1.0.0|workspace|keep|normal|all".to_string(),
                "root@1.0.0|workspace->shared@1.0.0|workspace|shared|normal|all".to_string(),
            ]),
            digest: String::new(),
        };
        let mut sbom = json!({
            "metadata": {"component": {
                "bom-ref": "path+file:///workspace/root#1.0.0", "name": "root",
                "version": "1.0.0", "purl": "pkg:cargo/root@1.0.0?download_url=file://."
            }},
            "components": [
                {"bom-ref": "path+file:///workspace/keep#1.0.0", "name": "keep", "version": "1.0.0", "purl": "pkg:cargo/keep@1.0.0?download_url=file://keep"},
                {"bom-ref": "path+file:///workspace/shared#1.0.0", "name": "shared", "version": "1.0.0", "purl": "pkg:cargo/shared@1.0.0?download_url=file://shared"}
            ],
            "dependencies": [
                {"ref": "path+file:///workspace/root#1.0.0", "dependsOn": ["path+file:///workspace/keep#1.0.0", "path+file:///workspace/shared#1.0.0"]},
                {"ref": "path+file:///workspace/keep#1.0.0", "dependsOn": ["path+file:///workspace/shared#1.0.0"]},
                {"ref": "path+file:///workspace/shared#1.0.0", "dependsOn": []}
            ]
        });
        canonicalize_sbom_refs(&mut sbom).unwrap();
        filter_sbom_edges(&mut sbom, &graph).unwrap();
        let text = serde_json::to_string(&sbom).unwrap();
        assert!(!text.contains("file://"));
        assert_eq!(sbom["dependencies"][1]["dependsOn"], json!([]));
        let mut findings = Vec::new();
        validate_sbom_dependencies(&sbom, &graph, &mut findings);
        assert!(findings.is_empty(), "{findings:?}");
    }

    #[test]
    fn sbom_component_metadata_is_bound_to_the_release_graph() {
        let package = Package {
            id: "registry+example#demo@1.0.0".to_string(),
            key: "demo@1.0.0|registry+example".to_string(),
            name: "demo".to_string(),
            version: "1.0.0".to_string(),
            source: Some("registry+example".to_string()),
            checksum: Some("abc".to_string()),
            license: Some("MIT/Apache-2.0".to_string()),
            rust_version: Some("1.70".to_string()),
            features: Vec::new(),
        };
        let graph = Graph {
            name: "windows-release".to_string(),
            packages: BTreeMap::from([(package.key.clone(), package)]),
            edges: BTreeSet::new(),
            digest: String::new(),
        };
        let mut component = json!({
            "name": "demo",
            "version": "1.0.0",
            "licenses": [{"expression": "MIT OR Apache-2.0"}],
            "hashes": [{"alg": "SHA-256", "content": "abc"}]
        });
        stamp_component_metadata(&mut component, &graph).unwrap();
        let mut findings = Vec::new();
        validate_sbom_component_metadata(&component, &graph, &mut findings);
        assert!(findings.is_empty(), "{findings:?}");

        component["licenses"][0]["expression"] = json!("MIT");
        component["properties"][0]["value"] = json!("registry+wrong");
        component["hashes"][0]["content"] = json!("wrong");
        validate_sbom_component_metadata(&component, &graph, &mut findings);
        assert!(findings
            .iter()
            .any(|finding| finding.contains("license metadata")));
        assert!(findings
            .iter()
            .any(|finding| finding.contains("cargo source")));
        assert!(findings
            .iter()
            .any(|finding| finding.contains("registry checksum")));
    }

    #[test]
    fn notice_sections_bind_license_source_and_legal_text() {
        let package = Package {
            id: "registry+example#demo@1.0.0".to_string(),
            key: "demo@1.0.0|registry+example".to_string(),
            name: "demo".to_string(),
            version: "1.0.0".to_string(),
            source: Some("registry+example".to_string()),
            checksum: Some("abc".to_string()),
            license: Some("MIT OR Apache-2.0".to_string()),
            rust_version: None,
            features: Vec::new(),
        };
        let graph = Graph {
            name: "windows-release".to_string(),
            packages: BTreeMap::from([(package.key.clone(), package)]),
            edges: BTreeSet::new(),
            digest: String::new(),
        };
        let good = "====================\nLICENSE: MIT License (MIT)\nUSED BY: demo 1.0.0\nSOURCE: registry+example\n\nPermission is granted.\n";
        let mut findings = Vec::new();
        validate_notice_sections(good, &graph, &mut findings);
        assert!(findings.is_empty(), "{findings:?}");

        let broken = "====================\nLICENSE: ISC License (ISC)\nUSED BY: demo 1.0.0\nSOURCE: registry+wrong\n\n";
        validate_notice_sections(broken, &graph, &mut findings);
        assert!(findings
            .iter()
            .any(|finding| finding.contains("source is missing or stale")));
        assert!(findings
            .iter()
            .any(|finding| finding.contains("do not satisfy Cargo metadata")));
        assert!(findings
            .iter()
            .any(|finding| finding.contains("empty legal-text section")));
    }

    #[test]
    fn license_expression_evaluation_preserves_and_or_precedence() {
        let observed = BTreeSet::from(["Apache-2.0".to_string(), "Unicode-3.0".to_string()]);
        assert!(license_expression_satisfied(
            "(MIT OR Apache-2.0) AND Unicode-3.0",
            &observed
        ));
        assert!(!license_expression_satisfied(
            "MIT OR (Apache-2.0 AND ISC)",
            &observed
        ));
    }

    #[test]
    fn only_the_exact_governed_tool_exception_is_used() {
        let valid = Map::from_iter([
            (
                "tools".to_string(),
                json!([{"name": "cargo-cyclonedx", "version": "0.5.9"}]),
            ),
            (
                "exceptions".to_string(),
                json!([{
                    "id": "S130-TOOL-001", "rule": "tool-yanked", "package": "xml-rs@0.8.19",
                    "tool": "cargo-cyclonedx", "tool_version": "0.5.9",
                    "owner": "maintainers", "rationale": "generator only", "created": "2026-09-05",
                    "expires": "2026-12-04", "removal_condition": "upstream release"
                }]),
            ),
        ]);
        let mut findings = Vec::new();
        validate_exceptions(&valid, "2026-09-05", &mut findings);
        assert!(findings.is_empty());
        validate_exceptions(&valid, "2026-12-05", &mut findings);
        assert!(findings
            .iter()
            .any(|finding| finding.contains("exception-expired: exception S130-TOOL-001")));
        findings.clear();

        let wildcard = Map::from_iter([
            (
                "tools".to_string(),
                json!([{"name": "cargo-cyclonedx", "version": "0.6.0"}]),
            ),
            (
                "exceptions".to_string(),
                json!([{
                    "id": "bad", "rule": "tool-yanked", "package": "xml-rs@*",
                    "tool": "cargo-cyclonedx", "tool_version": "0.5.9",
                    "owner": "maintainers", "rationale": "too broad", "created": "2026-09-05",
                    "expires": "2026-12-04", "removal_condition": "unknown"
                }]),
            ),
        ]);
        validate_exceptions(&wildcard, "2026-09-05", &mut findings);
        assert!(findings
            .iter()
            .any(|finding| finding.contains("scope must be exact")));
        assert!(findings
            .iter()
            .any(|finding| finding.contains("exception-unused")));
    }

    #[test]
    fn unsafe_review_requires_the_full_windows_graph() {
        let graphs = ["windows-all", "windows-release", "linux-all"].map(|name| Graph {
            name: name.to_string(),
            digest: format!("digest-{name}"),
            packages: BTreeMap::new(),
            edges: BTreeSet::new(),
        });
        let check = |view: &str, digest: &str, day: &str| {
            let policy = json!({"unsafe_review": {
                "graph_view": view, "graph_digest": digest, "owner": "maintainers",
                "rationale": "Windows source review", "reviewed": "2027-01-01",
                "expires": "2027-01-31"
            }});
            let mut findings = Vec::new();
            validate_unsafe_review(policy.as_object().unwrap(), &graphs, day, &mut findings);
            findings
        };
        let windows = &graphs[0];
        assert!(check(&windows.name, &windows.digest, "2027-01-31").is_empty());
        assert!(check(&windows.name, &windows.digest, "2027-02-01")
            .iter()
            .any(|f| f.starts_with("exception-expired: unsafe review")));
        for other in &graphs[1..] {
            for view in [&windows.name, &other.name] {
                let findings = check(view, &other.digest, "2027-01-31");
                assert!(
                    findings
                        .iter()
                        .any(|f| f.starts_with("unsafe-review-drift:")),
                    "accepted {view} with {} digest",
                    other.name
                );
            }
        }
    }

    #[test]
    fn maintenance_includes_the_last_day_of_the_review_interval() {
        let item = json!({
            "name": "ring", "version": "0.17.14", "owner": "maintainers",
            "last_reviewed": "2026-12-06", "cadence_days": 30
        });
        let item = item.as_object().unwrap();
        let mut findings = Vec::new();
        validate_maintenance(item, "2027-01-05", "ring", &mut findings);
        assert!(findings.is_empty());
        validate_maintenance(item, "2027-01-06", "ring", &mut findings);
        assert_eq!(findings, ["critical-review-expired: ring"]);
    }

    #[test]
    fn maintenance_review_cannot_be_future_dated() {
        let item = json!({
            "name": "cargo-deny", "version": "0.21.0", "owner": "maintainers",
            "last_reviewed": "2026-09-06", "cadence_days": 30
        });
        let mut findings = Vec::new();
        validate_maintenance(
            item.as_object().unwrap(),
            "2026-09-05",
            "tool cargo-deny",
            &mut findings,
        );
        assert!(findings
            .iter()
            .any(|finding| finding.contains("future maintenance review")));
        findings.clear();
        validate_maintenance(
            item.as_object().unwrap(),
            "2027-01-01",
            "tool cargo-deny",
            &mut findings,
        );
        assert!(findings
            .iter()
            .any(|finding| finding.contains("critical-review-expired: tool cargo-deny")));
    }

    #[test]
    fn governance_start_dates_cannot_be_future_dated() {
        for start_key in ["created", "reviewed"] {
            let item = json!({
                (start_key): "2026-09-06",
                "expires": "2026-12-04"
            });
            let mut findings = Vec::new();
            validate_governance_dates(
                item.as_object().unwrap(),
                start_key,
                "2026-09-05",
                "governed record",
                &mut findings,
            );
            assert!(findings
                .iter()
                .any(|finding| finding.contains("invalid dates")));
        }
    }

    #[test]
    fn dependency_workflows_cover_cold_preparation_and_all_graphs() {
        let audit = include_str!("../../.github/workflows/audit.yml");
        let docs = include_str!("../../.github/workflows/docs.yml");
        let findings = validate_dependency_workflows(audit, docs);
        assert!(findings.is_empty(), "{findings:?}");
    }

    #[test]
    fn site_audit_rejects_repository_npmrc_files() {
        let root = tempfile::tempdir().unwrap();
        assert!(validate_site_npmrc_absence(root.path()).unwrap().is_empty());
        fs::create_dir(root.path().join("site")).unwrap();

        for relative in [".npmrc", "site/.npmrc"] {
            let path = root.path().join(relative);
            fs::write(&path, "ignore-registry-errors=true\n").unwrap();
            let findings = validate_site_npmrc_absence(root.path()).unwrap();
            assert!(
                findings.iter().any(|finding| finding.contains(relative)),
                "repository config bypass {relative} was not rejected: {findings:?}"
            );
            fs::remove_file(path).unwrap();
        }
    }

    #[test]
    fn site_package_manifest_rejects_audit_exceptions() {
        let current: Value = serde_json::from_str(include_str!("../../site/package.json")).unwrap();
        assert!(validate_site_package_manifest_value(&current).is_empty());
        let benign: Value = serde_json::from_str(
            r#"{"name":"fixture","pnpm":{"overrides":{"foo":"1.0.0"}},"scripts":{"build":"echo ok"}}"#,
        )
        .unwrap();
        assert!(validate_site_package_manifest_value(&benign).is_empty());

        for fixture in [
            r#"{"pnpm":{"auditConfig":{"ignoreCves":["CVE-2026-112366"]}}}"#,
            r#"{"pnpm":{"auditConfig":{"ignoreGhsas":["GHSA-fc5q-39xc-vjpf"]}}}"#,
            r#"{"pnpm":{"auditConfig":{}}}"#,
        ] {
            let manifest: Value = serde_json::from_str(fixture).unwrap();
            let findings = validate_site_package_manifest_value(&manifest);
            assert!(
                findings.iter().any(|finding| {
                    finding.contains("site/package.json") && finding.contains("pnpm.auditConfig")
                }),
                "package manifest audit bypass was not rejected: {findings:?}"
            );
        }
    }

    #[test]
    fn site_workspace_requires_unfiltered_audit_config() {
        let baseline = "packages:\n  - \".\"\n\n# auditConfig: is harmless comment text\n# audit: is also a comment\n# 'audit': false is harmless too\n# {auditConfig: {ignoreCves: []}} is just a comment\n";
        assert!(validate_site_workspace_audit_config(baseline).is_empty());
        assert!(validate_site_workspace_audit_config(
            "packages:\r\n  - \".\"\r\n# audit: comment\r\n"
        )
        .is_empty());
        assert!(validate_site_workspace_audit_config("packages:\n- \".\"\n").is_empty());
        assert!(validate_site_workspace_audit_config(
            "overrides:\n  audit: 1.2.3\n  auditConfig: 2.0.0\n"
        )
        .is_empty());
        assert!(validate_site_workspace_audit_config(include_str!(
            "../../site/pnpm-workspace.yaml"
        ))
        .is_empty());
        assert!(validate_site_workspace_audit_config("  audit: false\n")
            .iter()
            .any(|finding| finding.contains("site-audit-bypass")));

        for (name, fixture) in [
            (
                "auditConfig",
                "auditConfig:\n  ignoreCves:\n    - CVE-2026-000000\n",
            ),
            (
                "auditConfig",
                "auditConfig:\n  ignoreGhsas:\n    - GHSA-0000-0000-0000\n",
            ),
            (
                "noncanonical",
                "\"auditConfig\":\n  ignoreCves:\n    - CVE-2026-000000\n",
            ),
            ("audit", "audit:\n  ignore:\n    - GHSA-0000-0000-0000\n"),
            ("audit", "audit: false\n"),
            ("noncanonical", "'audit': false\n"),
        ] {
            let findings = validate_site_workspace_audit_config(&format!("{baseline}{fixture}"));
            assert!(
                findings.iter().any(|finding| {
                    finding.contains("site-audit-bypass") && finding.contains(name)
                }),
                "{name} bypass was not rejected: {findings:?}"
            );
        }

        for fixture in [
            "- auditConfig: {}\n",
            "{packages: [\".\"], auditConfig: {ignoreCves: [CVE-2026-112366]}}\n",
            "? auditConfig\n: {ignoreCves: [CVE-2026-112366]}\n",
            "defaults: &site\n  auditConfig:\n    ignoreCves:\n      - CVE-2026-112366\n<<: *site\n",
            "*site\n",
            "!site {packages: [\".\"]}\n",
            "\"aud\\u0069tConfig\":\n  ignoreCves:\n    - CVE-2026-112366\n",
            "packages:\r  - \".\"\rauditConfig:\r  ignoreCves:\r    - CVE-2026-112366\r",
        ] {
            let findings = validate_site_workspace_audit_config(fixture);
            assert!(
                findings.iter().any(|finding| finding.contains("site-audit-bypass")),
                "noncanonical root bypass was not rejected: {findings:?}"
            );
        }
    }

    #[test]
    fn retired_heapless_advisories_cannot_be_restored() {
        let policy: Value =
            serde_json::from_str(include_str!("../../supply-chain/policy-v1.json")).unwrap();
        let deny = include_str!("../../deny.toml");
        let mut findings = Vec::new();
        validate_exceptions(policy.as_object().unwrap(), "2026-12-06", &mut findings);
        validate_heapless_advisory_removal(&policy, deny, &mut findings);
        assert!(findings.is_empty(), "{findings:?}");

        let restored_ignore = deny.replacen(
            "ignore = []",
            "ignore = [{ id = \"RUSTSEC-2026-0574\", allow = [\"smoltcp\"] }]",
            1,
        );
        let mut findings = Vec::new();
        validate_heapless_advisory_removal(&policy, &restored_ignore, &mut findings);
        assert!(findings
            .iter()
            .any(|finding| finding.contains("cargo-deny ignores must be empty")));

        let mut restored_policy = policy.clone();
        restored_policy["exceptions"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id": "RUSTSEC-2026-0574"}));
        let mut findings = Vec::new();
        validate_heapless_advisory_removal(&restored_policy, deny, &mut findings);
        assert!(findings
            .iter()
            .any(|finding| finding.contains("retired heapless policy exception remains")));
    }

    #[test]
    fn dependency_workflows_reject_skips_unlocked_fetch_and_filtered_audits() {
        let audit = include_str!("../../.github/workflows/audit.yml");
        let docs = include_str!("../../.github/workflows/docs.yml");
        for (old, new) in [
            ("run: cargo fetch --locked", "run: cargo fetch"),
            ("      - name: Fetch locked Rust dependencies", "      - name: Fetch locked Rust dependencies\n        if: github.event_name == 'push'"),
            ("      - name: Validate root content contracts", "      - name: Validate root content contracts\n        if: github.event_name == 'push'"),
        ] {
            assert!(docs.contains(old));
            assert!(!validate_dependency_workflows(audit, &docs.replace(old, new)).is_empty());
        }
        let fetch =
            "      - name: Fetch locked Rust dependencies\n        run: cargo fetch --locked\n";
        let moved = docs.replace(fetch, "");
        let moved = format!("{moved}\n{fetch}");
        assert!(validate_dependency_workflows(audit, &moved)
            .iter()
            .any(|finding| finding.contains("must precede")));
        assert!(
            !validate_dependency_workflows(audit, &docs.replace("cold_cache:", "removed:"))
                .is_empty()
        );
        for (old, new) in [
            ("pnpm install --frozen-lockfile", "pnpm install"),
            (
                "pnpm audit --audit-level low",
                "pnpm audit --prod --audit-level low",
            ),
            (
                "pnpm audit --audit-level low",
                "pnpm audit --audit-level low --ignore-registry-errors",
            ),
            (
                "pnpm audit --audit-level low",
                "pnpm audit --audit-level low || true",
            ),
            (
                "pnpm audit --audit-level low",
                "pnpm audit --audit-level low --ignore-unfixable",
            ),
            (
                "pnpm audit --audit-level low",
                "pnpm audit --audit-level low --ignore GHSA-0000-0000-0000",
            ),
            (
                "if (match[1] === \"auditConfig\" || match[1] === \"audit\") {",
                "if (match[1] === \"unused\") {",
            ),
            (
                "if (Object.hasOwn(manifest.pnpm ?? {}, \"auditConfig\")) {",
                "if (false) {",
            ),
            ("if (existsSync(path)) {", "if (false) {"),
            (
                "/^(npm|pnpm)_config_/i.test(key)",
                "/^this_variable_does_not_exist_/i.test(key)",
            ),
            ("audit_home=\"$(mktemp -d)\"", "audit_home=\"$HOME\""),
            ("export HOME=\"$audit_home\"", "export HOME=\"$HOME\""),
            (
                "export XDG_CONFIG_HOME=\"$audit_home\"",
                "export XDG_CONFIG_HOME=\"$HOME\"",
            ),
            (
                "export HOME=\"$audit_home\"\n          export XDG_CONFIG_HOME=\"$audit_home\"",
                "export XDG_CONFIG_HOME=\"$audit_home\"\n          export HOME=\"$audit_home\"",
            ),
            ("if (/\\r(?!\\n)/.test(workspace)) {", "if (false) {"),
            (
                "Reject site audit bypass configuration\n",
                "Removed site audit bypass guard\n",
            ),
            (
                "Audit the complete site graph\n",
                "Audit the complete site graph\n        continue-on-error: true\n",
            ),
            ("spikes/native-proxy/audit/Cargo.toml", "omitted/Cargo.toml"),
        ] {
            assert!(audit.contains(old));
            assert!(!validate_dependency_workflows(&audit.replace(old, new), docs).is_empty());
        }
    }

    #[test]
    fn policy_rejects_unknown_fields_and_expired_records() {
        let policy = json!({
            "schema_version": 1,
            "release_root": "fragcap-cli",
            "release_target": WINDOWS_TARGET,
            "release_features": ["direct-route", "etw", "live", "socket-table"],
            "workspace_msrv": "1.91",
            "graph_views": [],
            "allowed_sources": [],
            "tools": [],
            "critical_dependencies": [],
            "duplicate_compatibility_exceptions": [{
                "name": "x", "lines": ["1", "2"], "owner": "o", "rationale": "r",
                "created": "2026-01-01", "expires": "2026-02-01", "removal_condition": "gone"
            }],
            "unsafe_review": {"graph_view": "windows-all", "graph_digest": "x", "owner": "o", "rationale": "r", "reviewed": "2026-01-01", "expires": "2026-02-01"},
            "exceptions": [],
            "surprise": true
        });
        let findings = validate_policy(&policy, &[], "2026-09-05".to_string());
        assert!(findings
            .iter()
            .any(|f| f.contains("unknown field surprise")));
        assert!(findings.iter().any(|f| f.contains("exception-expired")));
        assert!(findings
            .iter()
            .any(|f| f.contains("exception-expired: unsafe review")));
        assert!(findings.iter().any(|f| f.contains("unsafe-review-drift")));
    }
}

use crate::format::{human_mb, now_string};
use std::cmp::Reverse;
use std::collections::{BTreeMap, HashSet};
use std::process::Command;
use sysinfo::{ProcessesToUpdate, System};

const PRESSURE_LOW_PERCENT: u64 = 50;
const PRESSURE_MODERATE_PERCENT: u64 = 20;
const SWAP_SCAN_BATCH_SIZE: usize = 40;
const SWAP_SCAN_MIN_FOOTPRINT_MB: &str = "1";

// Ruby objects can grow instance variables dynamically.
// Rust structs keep a fixed typed shape, so every rendered process has the
// fields below available on every refresh.
#[derive(Clone, Debug)]
pub struct ProcessRecord {
    pub pid: u32,
    pub name: String,
    pub memory_kb: u64,
    pub parent_pid: Option<u32>,
    pub rss_kb: u64,
    pub user: Option<String>,
}

#[derive(Clone, Debug)]
pub struct AppGroup {
    pub process: ProcessRecord,
    pub children: Vec<AppGroup>,
    pub total_kb: u64,
}

impl AppGroup {
    pub fn total_kb(&self) -> u64 {
        self.total_kb
    }
}

#[derive(Clone, Debug)]
pub struct ProcessTreeRow {
    pub pid: Option<u32>,
    pub parent_pid: Option<u32>,
    pub name: String,
    pub memory_kb: u64,
    pub total_kb: u64,
    pub prefix: String,
    pub is_group: bool,
    pub expanded: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SwapAppRow {
    pub pid: u32,
    pub app_name: String,
    pub name: String,
    pub swapped_kb: u64,
    pub total_swapped_kb: u64,
    pub footprint_kb: u64,
    pub total_rss_kb: u64,
    pub measured_process_count: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SwapSnapshot {
    pub rows: Vec<SwapAppRow>,
    pub candidate_count: usize,
    pub measured_process_count: usize,
    pub source: String,
}

impl SwapSnapshot {
    pub fn status_line(&self) -> String {
        if self.source.is_empty() {
            return "Press s to scan swap usage".to_string();
        }

        format!(
            "{}; scanned {}, measured {}, {} with swap",
            self.source,
            self.candidate_count,
            self.measured_process_count,
            self.rows.len()
        )
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MemoryMetrics {
    pub free_percent: Option<u64>,
    pub total_kb: u64,
    pub reclaimable_kb: u64,
    pub used_kb: u64,
    pub active_kb: u64,
    pub wired_kb: u64,
    pub compressed_kb: u64,
    pub purgeable_kb: u64,
    pub swapins: u64,
    pub swapouts: u64,
}

impl MemoryMetrics {
    pub fn used_percent(self) -> Option<u64> {
        percent(self.used_kb, self.total_kb)
    }

    pub fn wired_percent(self) -> Option<u64> {
        percent(self.wired_kb, self.total_kb)
    }

    pub fn compressed_percent(self) -> Option<u64> {
        percent(self.compressed_kb, self.total_kb)
    }

    pub fn purgeable_percent(self) -> Option<u64> {
        percent(self.purgeable_kb, self.total_kb)
    }
}

#[derive(Clone, Debug)]
pub struct Snapshot {
    pub memory_rows: Vec<(String, String)>,
    pub recommendation_rows: Vec<String>,
    pub process_groups: Vec<AppGroup>,
    pub updated_at: String,
    pub metrics: MemoryMetrics,
}

impl Snapshot {
    pub fn collect_with_tick(_refresh_tick: u64) -> Self {
        let process_groups = group_processes(collect_processes());
        let (memory_rows, metrics) = collect_memory_rows();
        let recommendation_rows = build_recommendations(metrics, &process_groups);

        Self {
            memory_rows,
            recommendation_rows,
            process_groups,
            updated_at: now_string(),
            metrics,
        }
    }

    pub fn purge_memory() -> bool {
        Command::new("purge")
            .status()
            .map(|status| status.success())
            .unwrap_or(false)
    }

    pub fn collect_swap_snapshot(&self) -> SwapSnapshot {
        collect_swap_snapshot(&self.process_groups)
    }

    pub fn process_tree_rows(&self, expanded_groups: &HashSet<u32>) -> Vec<ProcessTreeRow> {
        process_tree_rows(&self.process_groups, expanded_groups)
    }

    pub fn process_by_pid(&self, target_pid: u32) -> Option<&ProcessRecord> {
        self.process_groups
            .iter()
            .find_map(|group| process_by_pid_in_group(group, target_pid))
    }
}

fn process_by_pid_in_group(group: &AppGroup, target_pid: u32) -> Option<&ProcessRecord> {
    if group.process.pid == target_pid {
        return Some(&group.process);
    }

    group
        .children
        .iter()
        .find_map(|child| process_by_pid_in_group(child, target_pid))
}

fn collect_memory_rows() -> (Vec<(String, String)>, MemoryMetrics) {
    let pressure_output = run_command(&["memory_pressure"]);
    let vm_output = run_command(&["vm_stat"]);
    let total_memory_output = run_command(&["sysctl", "-n", "hw.memsize"]);

    let pressure_output = pressure_output.as_deref().unwrap_or("");
    let vm = parse_vm_stat(vm_output.as_deref().unwrap_or(""));
    let total_kb =
        parse_memsize_kb(total_memory_output.as_deref()).unwrap_or_else(|| vm.estimated_total_kb());
    let parsed_pressure = parse_pressure_state(pressure_output);
    let free_percent_value = parse_pressure_free_percent(pressure_output);

    let reclaimable_kb = vm.reclaimable_kb();
    let used_kb = vm.used_kb();
    let derived_free_percent = derive_free_percent(total_kb, reclaimable_kb);
    let effective_free_percent = free_percent_value.or(derived_free_percent);
    let pressure_status_label = pressure_status(effective_free_percent, parsed_pressure);
    let pressure_free_source = if free_percent_value.is_some() {
        "memory_pressure"
    } else {
        "vm_stat"
    };

    let metrics = MemoryMetrics {
        free_percent: effective_free_percent,
        total_kb,
        reclaimable_kb,
        used_kb,
        active_kb: vm.pages_active_kb(),
        wired_kb: vm.pages_wired_kb(),
        compressed_kb: vm.pages_compressor_kb(),
        purgeable_kb: vm.pages_purgeable_kb(),
        swapins: vm.swapins,
        swapouts: vm.swapouts,
    };

    let rows = vec![
        ("Pressure status".to_string(), pressure_status_label),
        (
            "Pressure free".to_string(),
            effective_free_percent
                .map(|percent| format!("{percent}%"))
                .unwrap_or_else(|| "Unknown".to_string()),
        ),
        (
            "Pressure free source".to_string(),
            pressure_free_source.to_string(),
        ),
        ("Total memory".to_string(), human_mb(total_kb)),
        (
            "Available/reclaimable".to_string(),
            human_mb(reclaimable_kb),
        ),
        (
            "Used memory (active+wired+compressed)".to_string(),
            human_mb(used_kb),
        ),
        (
            "Estimated purge release".to_string(),
            human_mb(vm.estimated_purge_release_kb()),
        ),
        ("Pages active".to_string(), human_mb(vm.pages_active_kb())),
        ("Pages free".to_string(), human_mb(vm.pages_free_kb())),
        (
            "Pages inactive".to_string(),
            human_mb(vm.pages_inactive_kb()),
        ),
        (
            "Pages speculative".to_string(),
            human_mb(vm.pages_speculative_kb()),
        ),
        (
            "Pages purgeable".to_string(),
            human_mb(vm.pages_purgeable_kb()),
        ),
        ("Pages wired".to_string(), human_mb(vm.pages_wired_kb())),
        (
            "Pages compressed".to_string(),
            human_mb(vm.pages_compressor_kb()),
        ),
        ("Swapins".to_string(), vm.swapins.to_string()),
        ("Swapouts".to_string(), vm.swapouts.to_string()),
    ];

    (rows, metrics)
}

fn build_recommendations(metrics: MemoryMetrics, groups: &[AppGroup]) -> Vec<String> {
    let mut rows = Vec::new();

    match metrics.free_percent {
        Some(percent) if percent < 20 => rows.push(format!(
            "High pressure: only {percent}% free; inspect the largest RSS trees first."
        )),
        Some(percent) if percent < 50 => rows.push(format!(
            "Moderate pressure: {percent}% free; watch compressed memory and the top RSS trees."
        )),
        Some(percent) => rows.push(format!(
            "Low pressure: {percent}% free; no urgent memory action from pressure alone."
        )),
        None => rows
            .push("Pressure unknown; use RSS tree totals plus vm_stat page counters.".to_string()),
    }

    if metrics.compressed_percent().unwrap_or(0) >= 30 {
        rows.push(format!(
            "Compressed memory is {} of RAM; idle app restarts can reduce pressure if swap is growing.",
            percent_label(metrics.compressed_percent())
        ));
    }

    if metrics.wired_percent().unwrap_or(0) >= 25 {
        rows.push(format!(
            "Wired memory is {} of RAM; closing apps may not reclaim wired kernel/driver pages.",
            percent_label(metrics.wired_percent())
        ));
    }

    if percent(metrics.reclaimable_kb, metrics.total_kb).unwrap_or(0) >= 20 {
        rows.push(format!(
            "Reclaimable memory is {}; the Purge tab can show whether purge changes it.",
            human_mb(metrics.reclaimable_kb)
        ));
    }

    for group in groups
        .iter()
        .filter(|group| group.total_kb >= 512 * 1024)
        .take(3)
    {
        rows.push(format!(
            "Inspect PID {} tree: {} RSS total ({})",
            group.process.pid,
            human_mb(group.total_kb),
            group.process.name
        ));
    }

    if rows.len() == 1 {
        rows.push("No process tree is above 512 MB RSS total.".to_string());
    }

    rows
}

fn percent_label(value: Option<u64>) -> String {
    value
        .map(|percent| format!("{percent}%"))
        .unwrap_or_else(|| "unknown".to_string())
}

fn pressure_status(free_percent: Option<u64>, pressure_state: Option<String>) -> String {
    if let Some(state) = pressure_state {
        let lower = state.to_lowercase();
        if lower.contains("critical") || lower.contains("warn") || lower.contains("high") {
            return "High pressure".to_string();
        }
        if lower.contains("medium") || lower.contains("moderate") {
            return "Moderate pressure".to_string();
        }
        if lower.contains("normal") || lower.contains("nominal") {
            return "Low pressure".to_string();
        }
    }

    match free_percent {
        Some(percent) if percent >= PRESSURE_LOW_PERCENT => "Low pressure".to_string(),
        Some(percent) if percent >= PRESSURE_MODERATE_PERCENT => "Moderate pressure".to_string(),
        Some(_) => "High pressure".to_string(),
        None => "Unknown".to_string(),
    }
}

fn derive_free_percent(total_kb: u64, reclaimable_kb: u64) -> Option<u64> {
    percent(reclaimable_kb, total_kb)
}

fn percent(value: u64, total: u64) -> Option<u64> {
    if total == 0 {
        return None;
    }

    Some(
        ((value as f64 / total as f64) * 100.0)
            .round()
            .clamp(0.0, 100.0) as u64,
    )
}

fn parse_memsize_kb(output: Option<&str>) -> Option<u64> {
    output?
        .trim()
        .chars()
        .filter(|character| character.is_ascii_digit())
        .collect::<String>()
        .parse::<u64>()
        .ok()
        .map(|bytes| bytes / 1024)
}

fn collect_processes() -> Vec<ProcessRecord> {
    collect_processes_from_ps().unwrap_or_else(collect_processes_from_sysinfo)
}

fn collect_processes_from_ps() -> Option<Vec<ProcessRecord>> {
    let output = run_command(&["ps", "-axo", "pid=,ppid=,rss=,user=,comm="])?;
    let processes: Vec<_> = output.lines().filter_map(parse_ps_process_line).collect();

    if processes.is_empty() {
        None
    } else {
        Some(processes)
    }
}

fn parse_ps_process_line(line: &str) -> Option<ProcessRecord> {
    let mut parts = line.split_whitespace();
    let pid = parts.next()?.trim().parse::<u32>().ok()?;
    let parent_pid = parts.next()?.trim().parse::<u32>().ok()?;
    let rss_kb = parts.next()?.trim().parse::<u64>().ok()?;
    let user = parts.next()?.trim().to_string();
    let name = parts.collect::<Vec<&str>>().join(" ");

    if name.is_empty() {
        return None;
    }

    Some(ProcessRecord {
        pid,
        name,
        memory_kb: rss_kb,
        parent_pid: Some(parent_pid).filter(|pid| *pid > 0),
        rss_kb,
        user: Some(user).filter(|user| !user.is_empty()),
    })
}

fn collect_processes_from_sysinfo() -> Vec<ProcessRecord> {
    let mut system = System::new_all();
    system.refresh_processes(ProcessesToUpdate::All, true);

    system
        .processes()
        .iter()
        .map(|(pid, process)| {
            let rss_kb = process.memory() / 1024;
            ProcessRecord {
                pid: pid.as_u32(),
                name: process.name().to_string_lossy().to_string(),
                memory_kb: rss_kb,
                parent_pid: process.parent().map(|parent| parent.as_u32()),
                rss_kb,
                user: None,
            }
        })
        .collect()
}

fn collect_swap_snapshot(process_groups: &[AppGroup]) -> SwapSnapshot {
    let candidates = swap_scan_candidates(process_groups);
    let source = swap_scan_source();

    if candidates.is_empty() {
        return SwapSnapshot {
            source,
            ..Default::default()
        };
    }

    let usages = collect_footprint_swap_usages(&candidates);
    let rows = build_swap_app_rows(process_groups, &usages);

    SwapSnapshot {
        rows,
        candidate_count: candidates.len(),
        measured_process_count: usages.len(),
        source,
    }
}

fn swap_scan_candidates(process_groups: &[AppGroup]) -> Vec<ProcessRecord> {
    let current_user = std::env::var("USER").ok().filter(|user| !user.is_empty());
    let mut processes = Vec::new();
    collect_processes_in_groups(process_groups, &mut processes);

    let mut candidates: Vec<_> = processes
        .into_iter()
        .filter(|process| should_scan_process_for_swap(process, current_user.as_deref()))
        .cloned()
        .collect();
    candidates.sort_by_key(|process| process.pid);
    candidates.dedup_by_key(|process| process.pid);
    candidates
}

fn collect_processes_in_groups<'a>(groups: &'a [AppGroup], processes: &mut Vec<&'a ProcessRecord>) {
    for group in groups {
        processes.push(&group.process);
        collect_processes_in_groups(&group.children, processes);
    }
}

fn should_scan_process_for_swap(process: &ProcessRecord, current_user: Option<&str>) -> bool {
    if process.pid == 0 {
        return false;
    }

    match current_user {
        Some("root") | None => true,
        Some(user) => process
            .user
            .as_deref()
            .map(|process_user| process_user == user)
            .unwrap_or(true),
    }
}

fn swap_scan_source() -> String {
    match std::env::var("USER").ok().filter(|user| !user.is_empty()) {
        Some(user) if user != "root" => format!("footprint --swapped for user {user}"),
        _ => "footprint --swapped for visible processes".to_string(),
    }
}

fn collect_footprint_swap_usages(
    candidates: &[ProcessRecord],
) -> BTreeMap<u32, FootprintSwapUsage> {
    let mut usages = BTreeMap::new();
    let pids: Vec<_> = candidates.iter().map(|process| process.pid).collect();

    for chunk in pids.chunks(SWAP_SCAN_BATCH_SIZE) {
        if let Some(output) = run_footprint_swapped(chunk) {
            for usage in parse_footprint_swap_output(&output) {
                usages.insert(usage.pid, usage);
            }
        }
    }

    usages
}

fn run_footprint_swapped(pids: &[u32]) -> Option<String> {
    if pids.is_empty() {
        return None;
    }

    let mut command = Command::new("footprint");
    command.args([
        "--swapped",
        "-f",
        "bytes",
        "--minFootprint",
        SWAP_SCAN_MIN_FOOTPRINT_MB,
    ]);

    for pid in pids {
        command.arg("--pid").arg(pid.to_string());
    }

    let output = command.output().ok()?;
    if output.stdout.is_empty() {
        return None;
    }

    Some(String::from_utf8_lossy(&output.stdout).to_string())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FootprintSwapUsage {
    pid: u32,
    footprint_kb: u64,
    swapped_kb: u64,
}

fn parse_footprint_swap_output(output: &str) -> Vec<FootprintSwapUsage> {
    let mut rows = Vec::new();
    let mut current_process: Option<(u32, u64)> = None;

    for line in output.lines() {
        if let Some((pid, footprint_kb)) = parse_footprint_process_header(line) {
            current_process = Some((pid, footprint_kb));
            continue;
        }

        let Some((pid, footprint_kb)) = current_process else {
            continue;
        };

        if let Some(swapped_kb) = parse_footprint_total_swapped_kb(line) {
            rows.push(FootprintSwapUsage {
                pid,
                footprint_kb,
                swapped_kb,
            });
            current_process = None;
        }
    }

    rows
}

fn parse_footprint_process_header(line: &str) -> Option<(u32, u64)> {
    if line.starts_with("Shared with ")
        || line.starts_with("Shared Cache ")
        || line.starts_with("Summary Footprint")
        || !line.contains("Footprint:")
    {
        return None;
    }

    let (left, _) = line.split_once("]:")?;
    let (_, pid_text) = left.rsplit_once('[')?;
    let pid = pid_text.trim().parse::<u32>().ok()?;
    let footprint_bytes = line
        .split_once("Footprint:")?
        .1
        .split_whitespace()
        .next()?
        .parse::<u64>()
        .ok()?;

    Some((pid, bytes_to_kb(footprint_bytes)))
}

fn parse_footprint_total_swapped_kb(line: &str) -> Option<u64> {
    let parts = line.split_whitespace().collect::<Vec<_>>();
    if parts.last().copied() != Some("TOTAL") || parts.len() < 10 {
        return None;
    }

    let swapped_bytes = parts.get(2)?.parse::<u64>().ok()?;
    Some(bytes_to_kb(swapped_bytes))
}

fn bytes_to_kb(bytes: u64) -> u64 {
    bytes / 1024
}

fn app_name_from_process_name(name: &str) -> String {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return "-".to_string();
    }

    if let Some(bundle_name) = trimmed
        .split('/')
        .find_map(|part| part.strip_suffix(".app"))
        .filter(|part| !part.is_empty())
    {
        return bundle_name.to_string();
    }

    let executable = trimmed.split_whitespace().next().unwrap_or(trimmed);
    executable
        .trim_start_matches('-')
        .rsplit('/')
        .next()
        .filter(|part| !part.is_empty())
        .unwrap_or(trimmed)
        .split(':')
        .next()
        .unwrap_or(trimmed)
        .to_string()
}

fn build_swap_app_rows(
    groups: &[AppGroup],
    usage_by_pid: &BTreeMap<u32, FootprintSwapUsage>,
) -> Vec<SwapAppRow> {
    let mut processes = Vec::new();
    collect_processes_in_groups(groups, &mut processes);
    let process_by_pid: BTreeMap<u32, &ProcessRecord> = processes
        .into_iter()
        .map(|process| (process.pid, process))
        .collect();

    let mut rows: Vec<_> = usage_by_pid
        .values()
        .filter(|usage| usage.swapped_kb > 0)
        .filter_map(|usage| {
            let process = process_by_pid.get(&usage.pid)?;

            Some(SwapAppRow {
                pid: process.pid,
                app_name: app_name_from_process_name(&process.name),
                name: process.name.clone(),
                swapped_kb: usage.swapped_kb,
                total_swapped_kb: usage.swapped_kb,
                footprint_kb: usage.footprint_kb,
                total_rss_kb: process.rss_kb,
                measured_process_count: 1,
            })
        })
        .collect();

    rows.sort_by(|left, right| {
        right
            .total_swapped_kb
            .cmp(&left.total_swapped_kb)
            .then_with(|| right.swapped_kb.cmp(&left.swapped_kb))
            .then_with(|| left.name.cmp(&right.name))
    });
    rows
}

fn group_processes(processes: Vec<ProcessRecord>) -> Vec<AppGroup> {
    let by_pid: BTreeMap<u32, ProcessRecord> = processes
        .iter()
        .map(|process| (process.pid, process.clone()))
        .collect();

    let mut children_by_parent: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    let mut root_pids = Vec::new();

    for process in by_pid.values() {
        if let Some(parent_pid) = process.parent_pid {
            if by_pid.contains_key(&parent_pid) {
                children_by_parent
                    .entry(parent_pid)
                    .or_default()
                    .push(process.pid);
                continue;
            }
        }

        root_pids.push(process.pid);
    }

    for pids in children_by_parent.values_mut() {
        pids.sort_by_key(|pid| {
            by_pid
                .get(pid)
                .map(|process| Reverse(process.memory_kb))
                .unwrap_or(Reverse(0))
        });
    }

    root_pids.sort_by_key(|pid| {
        by_pid
            .get(pid)
            .map(|process| Reverse(process.memory_kb))
            .unwrap_or(Reverse(0))
    });

    let mut groups: Vec<_> = root_pids
        .into_iter()
        .filter_map(|pid| build_process_group(pid, &by_pid, &children_by_parent))
        .collect();

    groups.sort_by_key(|group| Reverse(group.total_kb()));
    groups
}

fn build_process_group(
    pid: u32,
    by_pid: &BTreeMap<u32, ProcessRecord>,
    children_by_parent: &BTreeMap<u32, Vec<u32>>,
) -> Option<AppGroup> {
    let process = by_pid.get(&pid)?.clone();
    let children: Vec<AppGroup> = children_by_parent
        .get(&pid)
        .map(|children| {
            children
                .iter()
                .filter_map(|child_pid| build_process_group(*child_pid, by_pid, children_by_parent))
                .collect()
        })
        .unwrap_or_default();
    let total_kb = children
        .iter()
        .fold(process.memory_kb, |acc, child: &AppGroup| {
            acc.saturating_add(child.total_kb)
        });

    Some(AppGroup {
        process,
        children,
        total_kb,
    })
}

fn process_tree_rows(groups: &[AppGroup], expanded_groups: &HashSet<u32>) -> Vec<ProcessTreeRow> {
    let mut rows = Vec::new();

    for group in process_tree_root_groups(groups) {
        rows.extend(process_tree_rows_for_group(
            group,
            expanded_groups,
            String::new(),
            true,
        ));
    }

    if rows.is_empty() {
        vec![ProcessTreeRow {
            pid: None,
            parent_pid: None,
            name: "-".to_string(),
            memory_kb: 0,
            total_kb: 0,
            prefix: String::new(),
            is_group: false,
            expanded: false,
        }]
    } else {
        rows
    }
}

fn process_tree_root_groups(groups: &[AppGroup]) -> &[AppGroup] {
    if groups.len() == 1 && is_launchd_group(&groups[0]) && !groups[0].children.is_empty() {
        return &groups[0].children;
    }

    groups
}

fn is_launchd_group(group: &AppGroup) -> bool {
    group.process.pid == 1
        && (group.process.name == "launchd" || group.process.name.ends_with("/launchd"))
}

fn process_tree_rows_for_group(
    group: &AppGroup,
    expanded_groups: &HashSet<u32>,
    prefix: String,
    root: bool,
) -> Vec<ProcessTreeRow> {
    if group.total_kb == 0 {
        return Vec::new();
    }

    let mut rows = Vec::new();
    let is_group = !group.children.is_empty();
    let expanded = expanded_groups.contains(&group.process.pid);
    rows.push(ProcessTreeRow {
        pid: Some(group.process.pid),
        parent_pid: group.process.parent_pid,
        name: group.process.name.clone(),
        memory_kb: group.process.memory_kb,
        total_kb: group.total_kb(),
        prefix: prefix.clone(),
        is_group,
        expanded,
    });

    if !is_group || !expanded {
        return rows;
    }

    for (index, child) in group.children.iter().enumerate() {
        let is_last = index + 1 == group.children.len();
        let connector = if is_last { "`- " } else { "|- " };
        let next_prefix = if root {
            connector.to_string()
        } else {
            format!("{prefix}{connector}")
        };

        rows.extend(process_tree_rows_for_group(
            child,
            expanded_groups,
            next_prefix,
            false,
        ));
    }

    rows
}

struct VmStat {
    page_size: u64,
    pages_free: u64,
    pages_active: u64,
    pages_inactive: u64,
    pages_speculative: u64,
    pages_wired: u64,
    pages_compressor: u64,
    pages_stored_in_compressor: Option<u64>,
    pages_purgeable: u64,
    swapins: u64,
    swapouts: u64,
}

impl VmStat {
    fn estimated_total_kb(&self) -> u64 {
        (self.pages_free
            + self.pages_active
            + self.pages_inactive
            + self.pages_speculative
            + self.pages_wired
            + self.pages_compressor
            + self.pages_purgeable)
            * self.page_size
            / 1024
    }

    fn reclaimable_kb(&self) -> u64 {
        let pages =
            self.pages_free + self.pages_inactive + self.pages_speculative + self.pages_purgeable;
        pages * self.page_size / 1024
    }

    fn used_kb(&self) -> u64 {
        (self.pages_active + self.pages_wired + self.pages_compressor) * self.page_size / 1024
    }

    fn estimated_purge_release_kb(&self) -> u64 {
        (self.pages_inactive + self.pages_speculative + self.pages_purgeable) * self.page_size
            / 1024
    }

    fn pages_active_kb(&self) -> u64 {
        self.pages_active * self.page_size / 1024
    }

    fn pages_free_kb(&self) -> u64 {
        self.pages_free * self.page_size / 1024
    }

    fn pages_inactive_kb(&self) -> u64 {
        self.pages_inactive * self.page_size / 1024
    }

    fn pages_speculative_kb(&self) -> u64 {
        self.pages_speculative * self.page_size / 1024
    }

    fn pages_purgeable_kb(&self) -> u64 {
        self.pages_purgeable * self.page_size / 1024
    }

    fn pages_wired_kb(&self) -> u64 {
        self.pages_wired * self.page_size / 1024
    }

    fn pages_compressor_kb(&self) -> u64 {
        self.pages_compressor * self.page_size / 1024
    }
}

fn parse_vm_stat(output: &str) -> VmStat {
    let page_size = output
        .lines()
        .find_map(|line| line.split_once("page size of "))
        .and_then(|(_, rest)| rest.split_once(" bytes"))
        .and_then(|(value, _)| value.parse().ok())
        .unwrap_or(16_384);

    let mut values = VmStat {
        page_size,
        pages_free: 0,
        pages_active: 0,
        pages_inactive: 0,
        pages_speculative: 0,
        pages_wired: 0,
        pages_compressor: 0,
        pages_stored_in_compressor: None,
        pages_purgeable: 0,
        swapins: 0,
        swapouts: 0,
    };

    for line in output.lines() {
        if let Some((name, value)) = line.split_once(':') {
            let digits = value
                .chars()
                .filter(|character| character.is_ascii_digit())
                .collect::<String>();
            let parsed = digits.parse::<u64>().unwrap_or(0);

            match name.trim() {
                "Pages free" => values.pages_free = parsed,
                "Pages active" => values.pages_active = parsed,
                "Pages inactive" => values.pages_inactive = parsed,
                "Pages speculative" => values.pages_speculative = parsed,
                "Pages wired down" => values.pages_wired = parsed,
                "Pages wired" => values.pages_wired = parsed,
                "Pages occupied by compressor" => values.pages_compressor = parsed,
                "Pages used by compressor" => {
                    values.pages_compressor = values.pages_compressor.max(parsed)
                }
                "Pages stored in compressor" => values.pages_stored_in_compressor = Some(parsed),
                "Pages purgeable" => values.pages_purgeable = parsed,
                "Swapins" => values.swapins = parsed,
                "Swapouts" => values.swapouts = parsed,
                _ => {}
            }
        }
    }

    values
}

fn parse_pressure_free_percent(output: &str) -> Option<u64> {
    output.lines().find_map(|line| {
        if line.contains("System-wide memory free percentage") {
            line.split_whitespace()
                .find_map(|part| {
                    part.trim_end_matches('%')
                        .chars()
                        .all(|c| c.is_ascii_digit())
                        .then_some(part)
                })
                .and_then(|candidate| candidate.trim_end_matches('%').parse::<u64>().ok())
        } else {
            None
        }
    })
}

fn parse_pressure_state(output: &str) -> Option<String> {
    output.lines().find_map(|line| {
        line.split_once(':').and_then(|(left, right)| {
            if left.eq_ignore_ascii_case("System-wide memory pressure") {
                Some(right.split_whitespace().next().unwrap_or("").to_string())
            } else {
                None
            }
        })
    })
}

fn run_command(args: &[&str]) -> Option<String> {
    let (program, rest) = args.split_first()?;
    let output = Command::new(program).args(rest).output().ok()?;
    Some(String::from_utf8_lossy(&output.stdout).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn process(pid: u32, parent_pid: Option<u32>, rss_kb: u64, name: &str) -> ProcessRecord {
        ProcessRecord {
            pid,
            name: name.to_string(),
            memory_kb: rss_kb,
            parent_pid,
            rss_kb,
            user: Some("marian".to_string()),
        }
    }

    #[test]
    fn parses_vm_stat_output() {
        let parsed = parse_vm_stat(
            "Mach Virtual Memory Statistics: (page size of 4096 bytes)\n\
             Pages free: 100.\n\
             Pages active: 200.\n\
             Pages inactive: 10.\n\
             Pages speculative: 2.\n\
             Pages wired down: 20.\n\
             Pages purgeable: 3.\n\
             Pages occupied by compressor: 4.\n\
             Swapins: 5.\n\
             Swapouts: 6.\n",
        );

        assert_eq!(parsed.page_size, 4096);
        assert_eq!(parsed.pages_free, 100);
        assert_eq!(parsed.pages_active, 200);
        assert_eq!(parsed.pages_inactive, 10);
        assert_eq!(parsed.pages_speculative, 2);
        assert_eq!(parsed.pages_wired, 20);
        assert_eq!(parsed.pages_purgeable, 3);
        assert_eq!(parsed.pages_compressor, 4);
        assert_eq!(parsed.swapins, 5);
        assert_eq!(parsed.swapouts, 6);
    }

    #[test]
    fn collects_some_processes() {
        let processes = collect_processes();
        assert!(
            !processes.is_empty(),
            "expected ps or sysinfo to return at least one process"
        );
    }

    #[test]
    fn snapshot_contains_process_rows() {
        let snapshot = Snapshot::collect_with_tick(0);
        assert!(
            !snapshot.process_groups.is_empty(),
            "expected snapshot to include process rows"
        );
        assert_ne!(snapshot.process_groups[0].process.name, "");
    }

    #[test]
    fn builds_parent_child_process_tree() {
        let groups = group_processes(vec![
            process(1, None, 10_000, "parent"),
            process(2, Some(1), 20_000, "child-a"),
            process(3, Some(1), 5_000, "child-b"),
        ]);

        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].process.pid, 1);
        assert_eq!(groups[0].total_kb(), 35_000);
        assert_eq!(groups[0].children[0].process.pid, 2);
    }

    #[test]
    fn tree_rows_expand_only_selected_parents() {
        let groups = group_processes(vec![
            process(1, None, 10_000, "parent"),
            process(2, Some(1), 20_000, "child-a"),
            process(3, Some(2), 5_000, "grandchild"),
        ]);

        let collapsed = process_tree_rows(&groups, &HashSet::new());
        assert_eq!(collapsed.len(), 1);

        let expanded = process_tree_rows(&groups, &HashSet::from_iter([1]));
        assert_eq!(expanded.len(), 2);
        assert_eq!(expanded[0].total_kb, 35_000);
        assert_eq!(expanded[1].pid, Some(2));
    }

    #[test]
    fn tree_rows_show_launchd_children_as_roots() {
        let groups = group_processes(vec![
            process(1, None, 5_000, "/sbin/launchd"),
            process(2, Some(1), 20_000, "window-server"),
            process(3, Some(1), 10_000, "finder"),
        ]);

        let rows = process_tree_rows(&groups, &HashSet::new());

        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].pid, Some(2));
        assert_eq!(rows[0].prefix, "");
        assert_eq!(rows[1].pid, Some(3));
    }

    #[test]
    fn tree_rows_keep_regular_single_roots_collapsed() {
        let groups = group_processes(vec![
            process(42, None, 10_000, "parent"),
            process(43, Some(42), 20_000, "child"),
        ]);

        let rows = process_tree_rows(&groups, &HashSet::new());

        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].pid, Some(42));
    }

    #[test]
    fn tree_rows_hide_zero_rss_trees() {
        let groups = group_processes(vec![
            process(1, None, 0, "empty"),
            process(2, None, 10_000, "visible"),
        ]);

        let rows = process_tree_rows(&groups, &HashSet::new());

        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].pid, Some(2));
    }

    #[test]
    fn groups_sorted_by_parent_tree_total_descending() {
        let groups = group_processes(vec![
            process(1, None, 10_000, "small-parent"),
            process(2, Some(1), 10_000, "small-child"),
            process(3, None, 5_000, "large-parent"),
            process(4, Some(3), 50_000, "large-child"),
        ]);

        assert_eq!(groups[0].process.pid, 3);
        assert_eq!(groups[0].total_kb(), 55_000);
        assert_eq!(groups[1].process.pid, 1);
    }

    #[test]
    fn parses_pressure_state() {
        let state = parse_pressure_state("System-wide memory pressure: normal\n");
        assert_eq!(state, Some("normal".to_string()));
    }

    #[test]
    fn parses_pressure_free_percent() {
        assert_eq!(
            parse_pressure_free_percent("System-wide memory free percentage: 83%\n"),
            Some(83)
        );
    }

    #[test]
    fn parses_ps_process_line_with_spaces_in_command() {
        let parsed = parse_ps_process_line("12345 9876 2048 marian Safari Web Content");
        let process = parsed.expect("expected process line");
        assert_eq!(process.pid, 12_345);
        assert_eq!(process.parent_pid, Some(9_876));
        assert_eq!(process.memory_kb, 2_048);
        assert_eq!(process.user.as_deref(), Some("marian"));
        assert_eq!(process.name, "Safari Web Content");
    }

    #[test]
    fn parses_footprint_swapped_totals_per_process() {
        let parsed = parse_footprint_swap_output(
            "================================================================================\n\
             ChatGPT [41330]: 64-bit    Footprint: 204719280 B (16384 bytes per page)\n\
             ================================================================================\n\
             \n\
                   Dirty     (Swapped)         Clean   Reclaimable    Regions    Category\n\
                     ---           ---           ---           ---        ---    ---\n\
              133382144 B    37093376 B           0 B     1949696 B         58    MALLOC_SMALL\n\
                     ---           ---           ---           ---        ---    ---\n\
              204588208 B    51183616 B    62423040 B     2162688 B       1650    TOTAL\n\
             \n\
             Shared with codex [48260]:\n\
                   Dirty     (Swapped)         Clean   Reclaimable    Regions    Category\n\
                     ---           ---           ---           ---        ---    ---\n\
                   81920 B           0 B     1015808 B           0 B         10    TOTAL\n\
             \n\
             Auxiliary data:\n\
                 phys_footprint: 204752048 B\n\
             \n\
             ================================================================================\n\
             codex [48260]: 64-bit    Footprint: 68584432 B (16384 bytes per page)\n\
             ================================================================================\n\
              68453360 B      475136 B    60932096 B    19709952 B        514    TOTAL\n\
             \n\
             ================================================================================\n\
             Summary Footprint: 290591136 B\n\
             ================================================================================\n\
              290591136 B    51658752 B   155615232 B    21872640 B      16775    TOTAL\n",
        );

        assert_eq!(parsed.len(), 2);
        assert_eq!(
            parsed[0],
            FootprintSwapUsage {
                pid: 41_330,
                footprint_kb: 199_921,
                swapped_kb: 49_984,
            }
        );
        assert_eq!(
            parsed[1],
            FootprintSwapUsage {
                pid: 48_260,
                footprint_kb: 66_976,
                swapped_kb: 464,
            }
        );
    }

    #[test]
    fn builds_swap_rows_ordered_by_process_swap() {
        let groups = group_processes(vec![
            process(
                1,
                None,
                900 * 1024,
                "/Applications/Ghostty.app/Contents/MacOS/ghostty",
            ),
            process(2, Some(1), 200 * 1024, "/usr/bin/large-child"),
            process(3, None, 100 * 1024, "postgres: checkpointer"),
        ]);
        let usage_by_pid = BTreeMap::from([
            (
                1,
                FootprintSwapUsage {
                    pid: 1,
                    footprint_kb: 100 * 1024,
                    swapped_kb: 5 * 1024,
                },
            ),
            (
                2,
                FootprintSwapUsage {
                    pid: 2,
                    footprint_kb: 200 * 1024,
                    swapped_kb: 30 * 1024,
                },
            ),
            (
                3,
                FootprintSwapUsage {
                    pid: 3,
                    footprint_kb: 10 * 1024,
                    swapped_kb: 10 * 1024,
                },
            ),
        ]);

        let rows = build_swap_app_rows(&groups, &usage_by_pid);

        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].pid, 2);
        assert_eq!(rows[0].swapped_kb, 30 * 1024);
        assert_eq!(rows[0].total_swapped_kb, 30 * 1024);
        assert_eq!(rows[0].measured_process_count, 1);
        assert_eq!(rows[0].app_name, "large-child");
        assert_eq!(rows[1].pid, 3);
        assert_eq!(rows[1].app_name, "postgres");
        assert_eq!(rows[2].app_name, "Ghostty");
    }

    #[test]
    fn derives_short_app_names_from_process_names() {
        assert_eq!(
            app_name_from_process_name("/Applications/Slack.app/Contents/MacOS/Slack"),
            "Slack"
        );
        assert_eq!(
            app_name_from_process_name("/opt/homebrew/opt/redis/bin/redis-server 127.0.0.1:6379"),
            "redis-server"
        );
        assert_eq!(app_name_from_process_name("-/bin/zsh"), "zsh");
        assert_eq!(
            app_name_from_process_name("postgres: checkpointer"),
            "postgres"
        );
    }

    #[test]
    fn estimates_purge_release() {
        let parsed = parse_vm_stat(
            "Mach Virtual Memory Statistics: (page size of 4096 bytes)\n\
             Pages inactive: 10.\n\
             Pages speculative: 2.\n\
             Pages purgeable: 3.\n",
        );

        assert_eq!(parsed.estimated_purge_release_kb(), 60);
    }

    #[test]
    fn recommendations_include_pressure_pages_and_large_trees() {
        let groups = group_processes(vec![
            process(1, None, 900 * 1024, "large-parent"),
            process(2, Some(1), 200 * 1024, "large-child"),
        ]);
        let recommendations = build_recommendations(
            MemoryMetrics {
                free_percent: Some(15),
                total_kb: 2 * 1024 * 1024,
                reclaimable_kb: 600 * 1024,
                used_kb: 1_400 * 1024,
                active_kb: 500 * 1024,
                wired_kb: 600 * 1024,
                compressed_kb: 700 * 1024,
                purgeable_kb: 100 * 1024,
                swapins: 1,
                swapouts: 2,
            },
            &groups,
        );

        assert!(recommendations
            .iter()
            .any(|row| row.contains("High pressure")));
        assert!(recommendations
            .iter()
            .any(|row| row.contains("Compressed memory")));
        assert!(recommendations
            .iter()
            .any(|row| row.contains("Wired memory")));
        assert!(recommendations
            .iter()
            .any(|row| row.contains("Inspect PID 1")));
    }
}

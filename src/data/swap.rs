use super::{AppGroup, ProcessRecord};
use std::collections::BTreeMap;
use std::process::Command;

const SWAP_SCAN_BATCH_SIZE: usize = 40;
const SWAP_SCAN_MIN_FOOTPRINT_MB: &str = "1";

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

pub(super) fn collect_swap_snapshot(process_groups: &[AppGroup]) -> SwapSnapshot {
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

#[cfg(test)]
mod tests {
    use super::super::{group_processes, process};
    use super::*;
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
}

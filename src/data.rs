mod memory;
mod processes;
mod swap;

use crate::format::now_string;
pub use memory::MemoryMetrics;
use memory::{build_recommendations, collect_memory_rows};
use processes::{collect_processes, group_processes, process_by_pid_in_group, process_tree_rows};
pub use processes::{AppGroup, ProcessRecord, ProcessTreeRow};
use std::collections::HashSet;
use std::process::Command;
use swap::collect_swap_snapshot;
pub use swap::{SwapAppRow, SwapSnapshot};

#[derive(Clone, Debug)]
pub struct Snapshot {
    pub memory_rows: Vec<(String, String)>,
    pub recommendation_rows: Vec<String>,
    pub process_groups: Vec<AppGroup>,
    pub updated_at: String,
    pub metrics: MemoryMetrics,
}

impl Snapshot {
    pub fn collect() -> Self {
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

fn run_command(args: &[&str]) -> Option<String> {
    let (program, rest) = args.split_first()?;
    let output = Command::new(program).args(rest).output().ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

#[cfg(test)]
fn process(pid: u32, parent_pid: Option<u32>, rss_kb: u64, name: &str) -> ProcessRecord {
    ProcessRecord {
        pid,
        name: name.to_string(),
        parent_pid,
        rss_kb,
        user: Some("marian".to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_contains_process_rows() {
        let snapshot = Snapshot::collect();
        assert!(
            !snapshot.process_groups.is_empty(),
            "expected snapshot to include process rows"
        );
        assert_ne!(snapshot.process_groups[0].process.name, "");
    }
}

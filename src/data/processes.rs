use super::run_command;
use std::cmp::Reverse;
use std::collections::{BTreeMap, HashSet};
use sysinfo::{ProcessesToUpdate, System};

#[derive(Clone, Debug)]
pub struct ProcessRecord {
    pub pid: u32,
    pub name: String,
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

pub(super) fn process_by_pid_in_group(group: &AppGroup, target_pid: u32) -> Option<&ProcessRecord> {
    if group.process.pid == target_pid {
        return Some(&group.process);
    }

    group
        .children
        .iter()
        .find_map(|child| process_by_pid_in_group(child, target_pid))
}

pub(super) fn collect_processes() -> Vec<ProcessRecord> {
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
                parent_pid: process.parent().map(|parent| parent.as_u32()),
                rss_kb,
                user: None,
            }
        })
        .collect()
}

pub(super) fn group_processes(processes: Vec<ProcessRecord>) -> Vec<AppGroup> {
    let by_pid: BTreeMap<u32, ProcessRecord> = processes
        .into_iter()
        .map(|process| (process.pid, process))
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
                .map(|process| Reverse(process.rss_kb))
                .unwrap_or(Reverse(0))
        });
    }

    root_pids.sort_by_key(|pid| {
        by_pid
            .get(pid)
            .map(|process| Reverse(process.rss_kb))
            .unwrap_or(Reverse(0))
    });

    let mut groups: Vec<_> = root_pids
        .into_iter()
        .filter_map(|pid| build_process_group(pid, &by_pid, &children_by_parent))
        .collect();

    groups.sort_by_key(|group| Reverse(group.total_kb));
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
        .fold(process.rss_kb, |acc, child: &AppGroup| {
            acc.saturating_add(child.total_kb)
        });

    Some(AppGroup {
        process,
        children,
        total_kb,
    })
}

pub(super) fn process_tree_rows(
    groups: &[AppGroup],
    expanded_groups: &HashSet<u32>,
) -> Vec<ProcessTreeRow> {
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
        memory_kb: group.process.rss_kb,
        total_kb: group.total_kb,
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

#[cfg(test)]
mod tests {
    use super::super::process;
    use super::*;
    #[test]
    fn collects_some_processes() {
        let processes = collect_processes();
        assert!(
            !processes.is_empty(),
            "expected ps or sysinfo to return at least one process"
        );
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
        assert_eq!(groups[0].total_kb, 35_000);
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
        assert_eq!(groups[0].total_kb, 55_000);
        assert_eq!(groups[1].process.pid, 1);
    }

    #[test]
    fn parses_ps_process_line_with_spaces_in_command() {
        let parsed = parse_ps_process_line("12345 9876 2048 marian Safari Web Content");
        let process = parsed.expect("expected process line");
        assert_eq!(process.pid, 12_345);
        assert_eq!(process.parent_pid, Some(9_876));
        assert_eq!(process.rss_kb, 2_048);
        assert_eq!(process.user.as_deref(), Some("marian"));
        assert_eq!(process.name, "Safari Web Content");
    }
}

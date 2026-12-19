use crate::data::{
    MemoryMetrics, ProcessRecord, ProcessTreeRow, Snapshot, SwapAppRow, SwapSnapshot,
};
use crate::ui;
use anyhow::Result;
use crossterm::event::{poll, read, Event, KeyCode};
use ratatui::DefaultTerminal;
use std::collections::HashSet;
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppSection {
    Main,
    Processes,
    Swap,
    Purge,
    Details,
}

impl AppSection {
    fn next(self) -> Self {
        match self {
            Self::Main => Self::Processes,
            Self::Processes => Self::Swap,
            Self::Swap => Self::Purge,
            Self::Purge => Self::Details,
            Self::Details => Self::Main,
        }
    }

    fn previous(self) -> Self {
        match self {
            Self::Main => Self::Details,
            Self::Processes => Self::Main,
            Self::Swap => Self::Processes,
            Self::Purge => Self::Swap,
            Self::Details => Self::Purge,
        }
    }
}

const SWAP_SCAN_INTERVAL: Duration = Duration::from_secs(10);
const SWAP_SCAN_POLL_INTERVAL: Duration = Duration::from_millis(250);
const SNAPSHOT_REFRESH_POLL_INTERVAL: Duration = Duration::from_millis(100);

struct Job<T> {
    started_at: Instant,
    receiver: Receiver<T>,
}

impl<T: Send + 'static> Job<T> {
    fn spawn(work: impl FnOnce() -> T + Send + 'static) -> Self {
        let (sender, receiver) = mpsc::channel();
        thread::spawn(move || {
            let _ = sender.send(work());
        });
        Self {
            started_at: Instant::now(),
            receiver,
        }
    }

    fn poll(job: &mut Option<Self>) -> Option<T> {
        let result = job.as_ref()?.receiver.try_recv();
        if matches!(result, Err(mpsc::TryRecvError::Empty)) {
            return None;
        }
        *job = None;
        result.ok()
    }
}

pub struct App {
    interval: Duration,
    snapshot: Snapshot,
    process_rows: Vec<ProcessTreeRow>,
    last_refresh: Instant,
    metrics_history: Vec<MemoryMetrics>,
    active_section: AppSection,
    selected_process_row: usize,
    selected_process_pid: Option<u32>,
    selected_detail_pid: Option<u32>,
    expanded_groups: HashSet<u32>,
    purge_status: String,
    swap_snapshot: SwapSnapshot,
    last_swap_refresh: Option<Instant>,
    swap_scan: Option<Job<SwapSnapshot>>,
    snapshot_refresh: Option<Job<Snapshot>>,
}

impl App {
    pub fn new(interval: Duration) -> Self {
        let snapshot = Snapshot::collect();
        let metrics_history = vec![snapshot.metrics];
        let expanded_groups = HashSet::new();

        let mut app = Self {
            interval,
            snapshot,
            process_rows: Vec::new(),
            last_refresh: Instant::now(),
            metrics_history,
            active_section: AppSection::Main,
            selected_process_row: 0,
            selected_process_pid: None,
            selected_detail_pid: None,
            expanded_groups,
            purge_status: "Press p to run purge".to_string(),
            swap_snapshot: SwapSnapshot::default(),
            last_swap_refresh: None,
            swap_scan: None,
            snapshot_refresh: None,
        };

        app.rebuild_process_rows();
        app
    }

    pub fn run(mut self, terminal: &mut DefaultTerminal) -> Result<()> {
        terminal.draw(|frame| ui::render(frame, &self))?;

        loop {
            let timeout = self.next_timeout();
            if poll(timeout)? {
                if let Event::Key(key) = read()? {
                    if key.code == KeyCode::Char('q') {
                        break;
                    }
                    self.handle_key(key.code);
                }
            }
            if self.last_refresh.elapsed() >= self.interval {
                self.start_snapshot_refresh();
            }

            self.receive_snapshot_refresh_result();
            self.receive_swap_scan_result();
            terminal.draw(|frame| ui::render(frame, &self))?;
        }

        Ok(())
    }

    fn handle_key(&mut self, key: KeyCode) {
        use AppSection::{Details, Processes, Purge, Swap};
        use KeyCode::{Char, Down, Enter, Left, Right, Tab, Up};

        match (self.active_section, key) {
            (_, Tab | Right) => self.activate_section(self.active_section.next()),
            (_, Left) => self.activate_section(self.active_section.previous()),
            (Processes, Char('j') | Down) => self.move_selected_process_row(1),
            (Processes, Char('k') | Up) => self.move_selected_process_row(-1),
            (Processes, Enter) => self.open_selected_process_details(),
            (Details, Enter) => self.activate_section(Processes),
            (Processes, Char(' ')) => self.toggle_selected_group(),
            (Purge, Char('p')) => self.purge_memory(),
            (Swap, Char('s')) => self.start_swap_scan(),
            _ => {}
        }
    }

    pub fn interval_label(&self) -> String {
        if self.interval >= Duration::from_secs(1) {
            format!("{}s", self.interval.as_secs())
        } else {
            format!("{}ms", self.interval.as_millis())
        }
    }

    pub fn snapshot(&self) -> &Snapshot {
        &self.snapshot
    }

    pub fn metrics_history(&self) -> &[MemoryMetrics] {
        &self.metrics_history
    }

    pub fn active_section(&self) -> AppSection {
        self.active_section
    }

    pub fn process_rows(&self) -> &[ProcessTreeRow] {
        &self.process_rows
    }

    pub fn swap_rows(&self) -> &[SwapAppRow] {
        &self.swap_snapshot.rows
    }

    pub fn is_swap_scanning(&self) -> bool {
        self.swap_scan.is_some()
    }

    pub fn is_snapshot_refreshing(&self) -> bool {
        self.snapshot_refresh.is_some()
    }

    pub fn swap_status(&self) -> String {
        if let Some(scan) = &self.swap_scan {
            let started_at = scan.started_at;
            let elapsed = started_at.elapsed().as_secs();
            let spinner = swap_scan_spinner(started_at);
            return format!("Scanning swap usage {spinner} {elapsed}s; running footprint");
        }

        if self.last_swap_refresh.is_none() {
            return "Press s to scan swap usage".to_string();
        }

        self.swap_snapshot.status_line()
    }

    pub fn selected_process_row(&self) -> usize {
        self.selected_process_row
    }

    pub fn selected_process_row_count(&self) -> usize {
        self.process_rows.len()
    }

    pub fn selected_detail(&self) -> Option<&ProcessRecord> {
        let pid = self.selected_detail_pid?;
        self.snapshot.process_by_pid(pid)
    }

    pub fn selected_detail_row(&self) -> Option<&ProcessTreeRow> {
        let pid = self.selected_detail_pid?;
        self.process_rows.iter().find(|row| row.pid == Some(pid))
    }

    pub fn purge_status(&self) -> &str {
        &self.purge_status
    }

    fn rebuild_process_rows(&mut self) {
        let selected_pid = self
            .selected_process_pid
            .or_else(|| self.selected_process_pid());
        self.process_rows = self.snapshot.process_tree_rows(&self.expanded_groups);
        self.restore_selected_process_row(selected_pid);

        if self.active_section == AppSection::Details {
            if let Some(pid) = self.selected_detail_pid {
                if self.snapshot.process_by_pid(pid).is_none() {
                    self.selected_detail_pid = None;
                    self.active_section = AppSection::Processes;
                }
            }
        }
    }

    fn start_snapshot_refresh(&mut self) {
        if self.snapshot_refresh.is_some() {
            return;
        }

        self.last_refresh = Instant::now();
        self.snapshot_refresh = Some(Job::spawn(Snapshot::collect));
    }

    fn receive_snapshot_refresh_result(&mut self) {
        if let Some(snapshot) = Job::poll(&mut self.snapshot_refresh) {
            self.apply_snapshot(snapshot);
        }
    }

    fn apply_snapshot(&mut self, next_snapshot: Snapshot) {
        self.expanded_groups
            .retain(|pid| next_snapshot.process_by_pid(*pid).is_some());
        self.snapshot = next_snapshot;
        self.metrics_history.push(self.snapshot.metrics);
        if self.metrics_history.len() > 120 {
            self.metrics_history.remove(0);
        }

        self.rebuild_process_rows();
        self.refresh_swap_usage_if_stale();
    }

    fn activate_section(&mut self, section: AppSection) {
        self.active_section = section;
        if matches!(self.active_section, AppSection::Swap) && self.last_swap_refresh.is_none() {
            self.start_swap_scan();
        }
    }

    fn refresh_swap_usage_if_stale(&mut self) {
        if !matches!(self.active_section, AppSection::Swap) {
            return;
        }

        let Some(last_swap_refresh) = self.last_swap_refresh else {
            return;
        };

        if last_swap_refresh.elapsed() >= SWAP_SCAN_INTERVAL {
            self.start_swap_scan();
        }
    }

    fn start_swap_scan(&mut self) {
        if self.swap_scan.is_some() {
            return;
        }

        let snapshot = self.snapshot.clone();
        self.swap_scan = Some(Job::spawn(move || snapshot.collect_swap_snapshot()));
    }

    fn receive_swap_scan_result(&mut self) {
        if let Some(snapshot) = Job::poll(&mut self.swap_scan) {
            self.swap_snapshot = snapshot;
            self.last_swap_refresh = Some(Instant::now());
        }
    }

    fn next_timeout(&self) -> Duration {
        let refresh_timeout = self.interval.saturating_sub(self.last_refresh.elapsed());
        let mut timeout = refresh_timeout;

        if self.snapshot_refresh.is_some() {
            timeout = SNAPSHOT_REFRESH_POLL_INTERVAL;
        }

        if self.swap_scan.is_some() {
            timeout = timeout.min(SWAP_SCAN_POLL_INTERVAL);
        }

        timeout
    }

    fn move_selected_process_row(&mut self, delta: isize) {
        if self.process_rows.is_empty() {
            self.selected_process_row = 0;
            return;
        }

        let current = self.selected_process_row as isize;
        let next = (current + delta).clamp(0, self.process_rows.len().saturating_sub(1) as isize);
        self.selected_process_row = next as usize;
        self.selected_process_pid = self.selected_process_pid();
    }

    fn clamp_selected_process_row(&mut self) {
        if self.process_rows.is_empty() {
            self.selected_process_row = 0;
            return;
        }

        if self.selected_process_row >= self.process_rows.len() {
            self.selected_process_row = self.process_rows.len() - 1;
        }
        self.selected_process_pid = self.selected_process_pid();
    }

    fn restore_selected_process_row(&mut self, selected_pid: Option<u32>) {
        if self.process_rows.is_empty() {
            self.selected_process_row = 0;
            self.selected_process_pid = None;
            return;
        }

        if let Some(pid) = selected_pid {
            if let Some(index) = self
                .process_rows
                .iter()
                .position(|row| row.pid == Some(pid))
            {
                self.selected_process_row = index;
                self.selected_process_pid = Some(pid);
                return;
            }
        }

        self.clamp_selected_process_row();
    }

    fn selected_process_pid(&self) -> Option<u32> {
        self.process_rows
            .get(self.selected_process_row)
            .and_then(|row| row.pid)
    }

    fn open_selected_process_details(&mut self) {
        let Some(selected_row) = self.process_rows.get(self.selected_process_row) else {
            return;
        };

        self.selected_detail_pid = selected_row.pid;
        self.active_section = AppSection::Details;
    }

    fn toggle_selected_group(&mut self) {
        let Some(row) = self.process_rows.get(self.selected_process_row) else {
            return;
        };
        if row.is_group {
            if let Some(pid) = row.pid {
                if self.expanded_groups.contains(&pid) {
                    self.expanded_groups.remove(&pid);
                } else {
                    self.expanded_groups.insert(pid);
                }
            }

            self.rebuild_process_rows();
        }
    }

    fn purge_memory(&mut self) {
        self.purge_status = "Running purge...".to_string();
        self.snapshot_refresh = None;
        let before = self.snapshot.metrics.reclaimable_kb;
        let succeeded = Snapshot::purge_memory();
        self.apply_snapshot(Snapshot::collect());
        self.last_refresh = Instant::now();
        let after = self.snapshot.metrics.reclaimable_kb;
        let delta = before.abs_diff(after);
        self.purge_status = if succeeded {
            format!("purge finished; reclaimable changed by {} MB", delta / 1024)
        } else {
            "purge command failed or is unavailable".to_string()
        };
    }
}

fn swap_scan_spinner(started_at: Instant) -> char {
    match (started_at.elapsed().as_millis() / 250) % 4 {
        0 => '|',
        1 => '/',
        2 => '-',
        _ => '\\',
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::{AppGroup, ProcessRecord, Snapshot};

    fn app_with_rows(rows: usize) -> App {
        let mut process_rows = vec![ProcessTreeRow {
            pid: Some(0),
            parent_pid: None,
            name: "Processes".to_string(),
            memory_kb: 10 * rows as u64,
            total_kb: 10 * rows as u64,
            prefix: "".to_string(),
            is_group: true,
            expanded: true,
        }];

        process_rows.extend((0..rows).map(|index| ProcessTreeRow {
            pid: Some(index as u32 + 1),
            parent_pid: Some(0),
            name: format!("App{index}"),
            memory_kb: 10,
            total_kb: 10,
            prefix: "|- ".to_string(),
            is_group: false,
            expanded: false,
        }));

        App {
            interval: Duration::from_secs(1),
            snapshot: Snapshot {
                memory_rows: vec![("Status".to_string(), "Low pressure".to_string())],
                recommendation_rows: vec!["No urgent action".to_string()],
                process_groups: vec![AppGroup {
                    process: ProcessRecord {
                        pid: 0,
                        name: "Processes".to_string(),
                        parent_pid: None,
                        rss_kb: 10 * rows as u64,
                        user: Some("marian".to_string()),
                    },
                    children: (0..rows)
                        .map(|index| AppGroup {
                            process: ProcessRecord {
                                pid: index as u32 + 1,
                                name: format!("App{index}"),
                                parent_pid: Some(0),
                                rss_kb: 10,
                                user: Some("marian".to_string()),
                            },
                            children: Vec::new(),
                            total_kb: 10,
                        })
                        .collect(),
                    total_kb: 10 * rows as u64,
                }],
                updated_at: "12:00:00".to_string(),
                metrics: MemoryMetrics {
                    free_percent: Some(40),
                    total_kb: 100,
                    reclaimable_kb: 40,
                    used_kb: 60,
                    active_kb: 20,
                    wired_kb: 20,
                    compressed_kb: 20,
                    purgeable_kb: 5,
                    swapins: 0,
                    swapouts: 0,
                },
            },
            process_rows,
            last_refresh: Instant::now(),
            metrics_history: vec![MemoryMetrics {
                free_percent: Some(40),
                total_kb: 100,
                reclaimable_kb: 40,
                used_kb: 60,
                active_kb: 20,
                wired_kb: 20,
                compressed_kb: 20,
                purgeable_kb: 5,
                swapins: 0,
                swapouts: 0,
            }],
            active_section: AppSection::Processes,
            selected_process_row: 0,
            selected_process_pid: Some(0),
            selected_detail_pid: None,
            expanded_groups: HashSet::from_iter([0]),
            purge_status: "Press p to run purge".to_string(),
            swap_snapshot: SwapSnapshot::default(),
            last_swap_refresh: None,
            swap_scan: None,
            snapshot_refresh: None,
        }
    }

    #[test]
    fn j_and_k_move_within_the_process_tree() {
        let mut app = app_with_rows(2);

        app.move_selected_process_row(1);
        assert_eq!(app.selected_process_row, 1);

        app.move_selected_process_row(1);
        assert_eq!(app.selected_process_row, 2);

        app.move_selected_process_row(-1);
        assert_eq!(app.selected_process_row, 1);
    }

    #[test]
    fn selection_clamps_after_refresh() {
        let mut app = app_with_rows(1);
        app.expanded_groups = HashSet::new();
        app.selected_process_row = 3;

        app.clamp_selected_process_row();

        assert_eq!(app.selected_process_row, 1);
    }

    #[test]
    fn selected_group_toggles_visibility() {
        let mut app = app_with_rows(2);
        assert!(app.expanded_groups.contains(&0));

        app.toggle_selected_group();
        assert!(!app.expanded_groups.contains(&0));
        assert_eq!(app.selected_process_row_count(), 1);

        app.toggle_selected_group();
        assert!(app.expanded_groups.contains(&0));
        assert_eq!(app.selected_process_row_count(), 3);
    }

    #[test]
    fn selected_process_is_restored_by_pid_after_row_rebuild() {
        let mut app = app_with_rows(3);
        app.selected_process_row = 2;
        app.selected_process_pid = Some(2);

        app.process_rows.swap(1, 2);
        app.rebuild_process_rows();

        assert_eq!(app.process_rows[app.selected_process_row].pid, Some(2));
    }

    #[test]
    fn enter_opens_details_and_space_toggles_groups() {
        let mut app = app_with_rows(1);

        app.open_selected_process_details();
        assert_eq!(app.active_section, AppSection::Details);
        assert_eq!(app.selected_detail_row().map(|row| row.total_kb), Some(10));

        app.active_section = AppSection::Processes;
        app.toggle_selected_group();
        assert!(!app.expanded_groups.contains(&0));
    }

    #[test]
    fn tab_navigation_includes_swap() {
        assert_eq!(AppSection::Processes.next(), AppSection::Swap);
        assert_eq!(AppSection::Swap.next(), AppSection::Purge);
        assert_eq!(AppSection::Purge.previous(), AppSection::Swap);
    }

    #[test]
    fn swap_status_reports_loading_during_scan() {
        let mut app = app_with_rows(1);
        app.swap_scan = Some(Job {
            started_at: Instant::now(),
            receiver: mpsc::channel().1,
        });

        assert!(app.swap_status().contains("Scanning swap usage"));
        assert!(app.swap_status().contains("running footprint"));
    }

    #[test]
    fn scan_loading_shortens_poll_timeout() {
        let mut app = app_with_rows(1);
        app.swap_scan = Some(Job {
            started_at: Instant::now(),
            receiver: mpsc::channel().1,
        });

        assert!(app.next_timeout() <= SWAP_SCAN_POLL_INTERVAL);
    }

    #[test]
    fn slow_refresh_does_not_busy_poll() {
        let mut app = app_with_rows(1);
        app.last_refresh -= app.interval;
        app.snapshot_refresh = Some(Job {
            started_at: Instant::now(),
            receiver: mpsc::channel().1,
        });
        assert_eq!(app.next_timeout(), SNAPSHOT_REFRESH_POLL_INTERVAL);
    }

    #[test]
    fn snapshot_refresh_shortens_poll_timeout() {
        let mut app = app_with_rows(1);
        app.snapshot_refresh = Some(Job {
            started_at: Instant::now(),
            receiver: mpsc::channel().1,
        });

        assert!(app.next_timeout() <= SNAPSHOT_REFRESH_POLL_INTERVAL);
    }

    #[test]
    fn refresh_preserves_expanded_subtrees_and_forgets_missing_pids() {
        let mut app = app_with_rows(2);
        let mut next = app.snapshot.clone();
        let root = &mut next.process_groups[0];
        let child = root.children.pop().unwrap();
        root.children[0].children.push(child);
        app.expanded_groups = HashSet::from([0, 1, 99]);
        app.apply_snapshot(next);
        assert_eq!(app.expanded_groups, HashSet::from([0, 1]));
        assert_eq!(app.process_rows.len(), 3);
    }

    #[test]
    fn received_snapshot_replaces_old_rows() {
        let mut app = app_with_rows(1);
        let mut next_snapshot = app.snapshot.clone();
        next_snapshot.process_groups[0].process.name = "Updated".to_string();
        next_snapshot.updated_at = "12:00:01".to_string();
        let (sender, receiver) = mpsc::channel();
        sender.send(next_snapshot).unwrap();
        app.snapshot_refresh = Some(Job {
            started_at: Instant::now(),
            receiver,
        });

        app.receive_snapshot_refresh_result();

        assert_eq!(app.snapshot.updated_at, "12:00:01");
        assert_eq!(app.process_rows[0].name, "Updated");
        assert!(!app.is_snapshot_refreshing());
    }
}

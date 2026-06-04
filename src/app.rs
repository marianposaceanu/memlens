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

pub struct Config {
    pub interval: Duration,
}

impl Config {
    pub fn from_args(args: impl Iterator<Item = String>) -> Result<Self> {
        let mut interval = Duration::from_secs(1);
        let mut pending_interval = false;

        for arg in args.skip(1) {
            if pending_interval {
                interval = parse_interval(&arg)?;
                pending_interval = false;
                continue;
            }

            match arg.as_str() {
                "-h" | "--help" => {
                    print_help();
                    std::process::exit(0);
                }
                "-i" | "--interval" => pending_interval = true,
                value if value.starts_with("--interval=") => {
                    let value = value.trim_start_matches("--interval=");
                    interval = parse_interval(value)?;
                }
                _ => {}
            }
        }

        if pending_interval {
            anyhow::bail!("--interval requires a value");
        }

        Ok(Self { interval })
    }
}

pub struct App {
    interval: Duration,
    snapshot: Snapshot,
    refresh_tick: u64,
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
    swap_scan_started_at: Option<Instant>,
    swap_scan_receiver: Option<Receiver<SwapSnapshot>>,
    snapshot_refresh_started_at: Option<Instant>,
    snapshot_refresh_receiver: Option<Receiver<Snapshot>>,
}

impl App {
    pub fn new(interval: Duration) -> Self {
        let refresh_tick = 1;
        let snapshot = Snapshot::collect_with_tick(refresh_tick);
        let metrics_history = vec![snapshot.metrics];
        let expanded_groups = HashSet::new();

        let mut app = Self {
            interval,
            refresh_tick,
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
            swap_scan_started_at: None,
            swap_scan_receiver: None,
            snapshot_refresh_started_at: None,
            snapshot_refresh_receiver: None,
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
                    match key.code {
                        KeyCode::Char('q') => break,
                        KeyCode::Tab => self.activate_section(self.active_section.next()),
                        KeyCode::Right => self.activate_section(self.active_section.next()),
                        KeyCode::Left => self.activate_section(self.active_section.previous()),
                        KeyCode::Char('j') | KeyCode::Down => {
                            if matches!(self.active_section, AppSection::Processes) {
                                self.move_selected_process_row(1);
                            }
                        }
                        KeyCode::Char('k') | KeyCode::Up => {
                            if matches!(self.active_section, AppSection::Processes) {
                                self.move_selected_process_row(-1);
                            }
                        }
                        KeyCode::Enter => match self.active_section {
                            AppSection::Processes => self.open_selected_process_details(),
                            AppSection::Details => self.active_section = AppSection::Processes,
                            _ => {}
                        },
                        KeyCode::Char(' ') => {
                            if matches!(self.active_section, AppSection::Processes) {
                                self.toggle_selected_group();
                            }
                        }
                        KeyCode::Char('p') => {
                            if matches!(self.active_section, AppSection::Purge) {
                                self.purge_memory();
                            }
                        }
                        KeyCode::Char('s') => {
                            if matches!(self.active_section, AppSection::Swap) {
                                self.start_swap_scan();
                            }
                        }
                        _ => {}
                    }
                }
            } else if self.last_refresh.elapsed() >= self.interval {
                self.start_snapshot_refresh();
            }

            self.receive_snapshot_refresh_result();
            self.receive_swap_scan_result();
            terminal.draw(|frame| ui::render(frame, &self))?;
        }

        Ok(())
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
        self.swap_scan_started_at.is_some()
    }

    pub fn is_snapshot_refreshing(&self) -> bool {
        self.snapshot_refresh_started_at.is_some()
    }

    pub fn swap_status(&self) -> String {
        if let Some(started_at) = self.swap_scan_started_at {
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
        if self.snapshot_refresh_receiver.is_some() {
            return;
        }

        self.refresh_tick = self.refresh_tick.saturating_add(1);
        let refresh_tick = self.refresh_tick;
        let (sender, receiver) = mpsc::channel();
        self.last_refresh = Instant::now();
        self.snapshot_refresh_started_at = Some(self.last_refresh);
        self.snapshot_refresh_receiver = Some(receiver);

        thread::spawn(move || {
            let _ = sender.send(Snapshot::collect_with_tick(refresh_tick));
        });
    }

    fn receive_snapshot_refresh_result(&mut self) {
        let Some(receiver) = self.snapshot_refresh_receiver.take() else {
            return;
        };

        match receiver.try_recv() {
            Ok(snapshot) => {
                self.apply_snapshot(snapshot);
                self.snapshot_refresh_started_at = None;
            }
            Err(mpsc::TryRecvError::Empty) => {
                self.snapshot_refresh_receiver = Some(receiver);
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                self.snapshot_refresh_started_at = None;
            }
        }
    }

    fn apply_snapshot(&mut self, next_snapshot: Snapshot) {
        let mut next_expanded = HashSet::new();

        for group in &next_snapshot.process_groups {
            let pid = group.process.pid;
            if self.expanded_groups.contains(&pid) {
                next_expanded.insert(pid);
            }
        }

        self.snapshot = next_snapshot;
        self.expanded_groups = next_expanded;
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
        if self.swap_scan_receiver.is_some() {
            return;
        }

        let snapshot = self.snapshot.clone();
        let (sender, receiver) = mpsc::channel();
        self.swap_scan_started_at = Some(Instant::now());
        self.swap_scan_receiver = Some(receiver);

        thread::spawn(move || {
            let _ = sender.send(snapshot.collect_swap_snapshot());
        });
    }

    fn receive_swap_scan_result(&mut self) {
        let Some(receiver) = self.swap_scan_receiver.take() else {
            return;
        };

        match receiver.try_recv() {
            Ok(snapshot) => {
                self.swap_snapshot = snapshot;
                self.last_swap_refresh = Some(Instant::now());
                self.swap_scan_started_at = None;
            }
            Err(mpsc::TryRecvError::Empty) => {
                self.swap_scan_receiver = Some(receiver);
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                self.swap_scan_started_at = None;
            }
        }
    }

    fn next_timeout(&self) -> Duration {
        let refresh_timeout = self.interval.saturating_sub(self.last_refresh.elapsed());
        let mut timeout = refresh_timeout;

        if self.snapshot_refresh_started_at.is_some() {
            timeout = timeout.min(SNAPSHOT_REFRESH_POLL_INTERVAL);
        }

        if self.swap_scan_started_at.is_some() {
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
        self.snapshot_refresh_receiver = None;
        self.snapshot_refresh_started_at = None;
        let before = self.snapshot.metrics.reclaimable_kb;
        let succeeded = Snapshot::purge_memory();
        self.refresh_tick = self.refresh_tick.saturating_add(1);
        self.apply_snapshot(Snapshot::collect_with_tick(self.refresh_tick));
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

fn parse_interval(value: &str) -> Result<Duration> {
    let parsed: f64 = value.parse()?;
    if parsed < 0.1 {
        anyhow::bail!("interval must be at least 0.1s");
    }
    Ok(Duration::from_secs_f64(parsed))
}

fn print_help() {
    println!("Usage: memory_report [--interval SECONDS]");
    println!("  -i, --interval SECONDS  Refresh interval, minimum 0.1s");
    println!("  -h, --help              Show this help");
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
            refresh_tick: 1,
            snapshot: Snapshot {
                memory_rows: vec![("Status".to_string(), "Low pressure".to_string())],
                recommendation_rows: vec!["No urgent action".to_string()],
                process_groups: vec![AppGroup {
                    process: ProcessRecord {
                        pid: 0,
                        name: "Processes".to_string(),
                        memory_kb: 10 * rows as u64,
                        parent_pid: None,
                        rss_kb: 10 * rows as u64,
                        user: Some("marian".to_string()),
                    },
                    children: (0..rows)
                        .map(|index| AppGroup {
                            process: ProcessRecord {
                                pid: index as u32 + 1,
                                name: format!("App{index}"),
                                memory_kb: 10,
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
            swap_scan_started_at: None,
            swap_scan_receiver: None,
            snapshot_refresh_started_at: None,
            snapshot_refresh_receiver: None,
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
        app.swap_scan_started_at = Some(Instant::now());

        assert!(app.swap_status().contains("Scanning swap usage"));
        assert!(app.swap_status().contains("running footprint"));
    }

    #[test]
    fn scan_loading_shortens_poll_timeout() {
        let mut app = app_with_rows(1);
        app.swap_scan_started_at = Some(Instant::now());

        assert!(app.next_timeout() <= SWAP_SCAN_POLL_INTERVAL);
    }

    #[test]
    fn snapshot_refresh_shortens_poll_timeout() {
        let mut app = app_with_rows(1);
        app.snapshot_refresh_started_at = Some(Instant::now());

        assert!(app.next_timeout() <= SNAPSHOT_REFRESH_POLL_INTERVAL);
    }

    #[test]
    fn received_snapshot_replaces_old_rows() {
        let mut app = app_with_rows(1);
        let mut next_snapshot = app.snapshot.clone();
        next_snapshot.process_groups[0].process.name = "Updated".to_string();
        next_snapshot.updated_at = "12:00:01".to_string();
        let (sender, receiver) = mpsc::channel();
        sender.send(next_snapshot).unwrap();
        app.snapshot_refresh_receiver = Some(receiver);
        app.snapshot_refresh_started_at = Some(Instant::now());

        app.receive_snapshot_refresh_result();

        assert_eq!(app.snapshot.updated_at, "12:00:01");
        assert_eq!(app.process_rows[0].name, "Updated");
        assert!(!app.is_snapshot_refreshing());
    }
}

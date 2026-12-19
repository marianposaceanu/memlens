use super::{run_command, AppGroup};
use crate::format::human_mb;

const PRESSURE_LOW_PERCENT: u64 = 50;
const PRESSURE_MODERATE_PERCENT: u64 = 20;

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

pub(super) fn collect_memory_rows() -> (Vec<(String, String)>, MemoryMetrics) {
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

pub(super) fn build_recommendations(metrics: MemoryMetrics, groups: &[AppGroup]) -> Vec<String> {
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
                .find(|part| {
                    part.trim_end_matches('%')
                        .chars()
                        .all(|c| c.is_ascii_digit())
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

#[cfg(test)]
mod tests {
    use super::super::{group_processes, process};
    use super::*;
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

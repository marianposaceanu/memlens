use chrono::{DateTime, Local};

pub fn human_mb(kb: u64) -> String {
    human_mb_from_kb(kb)
}

pub fn human_mb_from_kb(kb: u64) -> String {
    if kb < 1024 {
        return format!("{kb} KB");
    }

    let mb = kb as f64 / 1024.0;
    if mb >= 100.0 {
        format!("{mb:.0} MB")
    } else if mb >= 10.0 {
        format!("{mb:.1} MB")
    } else {
        format!("{mb:.2} MB")
    }
}

pub fn now_string() -> String {
    let now: DateTime<Local> = Local::now();
    now.format("%H:%M:%S").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_memory_in_megabytes() {
        assert_eq!(human_mb_from_kb(1024), "1.00 MB");
        assert_eq!(human_mb_from_kb(1536), "1.50 MB");
    }

    #[test]
    fn formats_small_memory_in_kilobytes() {
        assert_eq!(human_mb_from_kb(512), "512 KB");
        assert_eq!(human_mb_from_kb(0), "0 KB");
    }
}

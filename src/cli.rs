use anyhow::{bail, Context, Result};
use std::time::Duration;

pub struct Config {
    pub interval: Duration,
}

impl Config {
    pub fn from_args(mut args: impl Iterator<Item = String>) -> Result<Option<Self>> {
        let mut interval = Duration::from_secs(1);
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "-h" | "--help" => {
                    println!("{}", crate::TITLE);
                    println!("Usage: memlens [--interval SECONDS]");
                    println!(
                        "  -i, --interval SECONDS  Refresh interval (default 1s, minimum 0.1s)"
                    );
                    println!("  -h, --help              Show this help");
                    return Ok(None);
                }
                "-i" | "--interval" => {
                    interval =
                        parse_interval(&args.next().context("--interval requires a value")?)?;
                }
                _ => match arg.strip_prefix("--interval=") {
                    Some(value) => interval = parse_interval(value)?,
                    None => bail!("unknown argument: {arg}"),
                },
            }
        }
        Ok(Some(Self { interval }))
    }
}

fn parse_interval(value: &str) -> Result<Duration> {
    let seconds: f64 = value.parse().context("expected an interval in seconds")?;
    if seconds < 0.1 {
        bail!("interval must be at least 0.1s");
    }
    Duration::try_from_secs_f64(seconds).context("invalid refresh interval")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_invalid_intervals_without_panicking() {
        for value in ["NaN", "inf", "1e100", "0.01"] {
            assert!(parse_interval(value).is_err());
        }
    }

    #[test]
    fn accepts_both_interval_forms() {
        for args in [vec!["-i", "0.1"], vec!["--interval=0.1"]] {
            let config = Config::from_args(args.into_iter().map(String::from))
                .unwrap()
                .unwrap();
            assert_eq!(config.interval, Duration::from_millis(100));
        }
    }
}

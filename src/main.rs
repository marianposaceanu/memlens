mod app;
mod cli;
mod data;
mod format;
mod ui;

use anyhow::Result;

const TITLE: &str = "Memlens =^.^=";

fn main() -> Result<()> {
    let Some(config) = cli::Config::from_args(std::env::args().skip(1))? else {
        return Ok(());
    };

    ratatui::run(|terminal| {
        let app = app::App::new(config.interval);
        app.run(terminal)
    })
}

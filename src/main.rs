mod app;
mod data;
mod format;
mod ui;

use anyhow::Result;

fn main() -> Result<()> {
    let config = app::Config::from_args(std::env::args())?;

    ratatui::run(|terminal| {
        let app = app::App::new(config.interval);
        app.run(terminal)
    })
}

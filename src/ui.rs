use crate::app::{App, AppSection};
use crate::data::{ProcessTreeRow, SwapAppRow};
use crate::format::human_mb;
use ratatui::{
    layout::{Constraint, Layout, Rect},
    prelude::*,
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Paragraph, Sparkline},
};

const GENERAL_INFO_SUMMARY_ROWS: usize = 7;
const GENERAL_INFO_MIN_RECOMMENDATION_ROWS: usize = 4;

pub fn render(frame: &mut Frame, app: &App) {
    let area = frame.area();
    let chunks = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(1),
        Constraint::Length(1),
    ])
    .split(area);

    render_tabs(frame, chunks[0], app);

    match app.active_section() {
        AppSection::Main => render_main(frame, chunks[1], app),
        AppSection::Processes => render_processes(frame, chunks[1], app),
        AppSection::Swap => render_swap(frame, chunks[1], app),
        AppSection::Purge => render_purge(frame, chunks[1], app),
        AppSection::Details => render_details(frame, chunks[1], app),
    }

    render_status(frame, chunks[2], app);
}

fn render_tabs(frame: &mut Frame, area: Rect, app: &App) {
    frame.render_widget(
        Paragraph::new(tab_line(app.active_section(), area.width))
            .style(Style::default().bg(Color::DarkGray)),
        area,
    );
}

fn tab_line(active: AppSection, width: u16) -> Line<'static> {
    let sections = [
        (" Main ", active == AppSection::Main),
        (" Processes ", active == AppSection::Processes),
        (" Swap ", active == AppSection::Swap),
        (" Purge ", active == AppSection::Purge),
        (" Details ", active == AppSection::Details),
    ];

    let mut spans = Vec::new();
    for (index, (label, active)) in sections.iter().enumerate() {
        if index > 0 {
            spans.push(Span::raw(" "));
        }

        let style = if *active {
            Style::default()
                .bg(Color::Cyan)
                .fg(Color::Black)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::White)
        };
        spans.push(Span::styled(*label, style));
    }

    let mut line = Line::from(spans);
    if line.width() + crate::TITLE.len() + 2 <= usize::from(width) {
        line.push_span(Span::styled(
            format!("  {}", crate::TITLE),
            Style::default().fg(Color::Cyan).bold(),
        ));
    }
    line
}

fn render_main(frame: &mut Frame, area: Rect, app: &App) {
    let block = section_block(" Main ", Color::Cyan);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if inner.width < 100 {
        render_main_compact(frame, inner, app);
        return;
    }

    let columns =
        Layout::horizontal([Constraint::Percentage(42), Constraint::Percentage(58)]).split(inner);
    let graph_rows = Layout::vertical([
        Constraint::Length(3),
        Constraint::Length(3),
        Constraint::Length(3),
        Constraint::Length(3),
        Constraint::Min(1),
    ])
    .split(columns[1]);

    render_general_info(frame, columns[0], app, Color::Cyan);

    render_graph(
        frame,
        graph_rows[0],
        "Pressure free %",
        metric_series(app, |metrics| metrics.free_percent),
        Color::Green,
    );
    render_graph(
        frame,
        graph_rows[1],
        "Used %",
        metric_series(app, |metrics| metrics.used_percent()),
        Color::Yellow,
    );
    render_graph(
        frame,
        graph_rows[2],
        "Compressed %",
        metric_series(app, |metrics| metrics.compressed_percent()),
        Color::LightMagenta,
    );
    render_graph(
        frame,
        graph_rows[3],
        "Wired %",
        metric_series(app, |metrics| metrics.wired_percent()),
        Color::LightBlue,
    );
    render_graph(
        frame,
        graph_rows[4],
        "Purgeable %",
        metric_series(app, |metrics| metrics.purgeable_percent()),
        Color::Cyan,
    );
}

fn render_main_compact(frame: &mut Frame, area: Rect, app: &App) {
    let rows = Layout::vertical([
        Constraint::Length(14),
        Constraint::Length(3),
        Constraint::Min(3),
    ])
    .split(area);

    render_general_info(frame, rows[0], app, Color::Cyan);

    let top_graphs = Layout::horizontal([
        Constraint::Percentage(34),
        Constraint::Percentage(33),
        Constraint::Percentage(33),
    ])
    .split(rows[1]);
    let bottom_graphs =
        Layout::horizontal([Constraint::Percentage(50), Constraint::Percentage(50)]).split(rows[2]);

    render_graph(
        frame,
        top_graphs[0],
        "Pressure free %",
        metric_series(app, |metrics| metrics.free_percent),
        Color::Green,
    );
    render_graph(
        frame,
        top_graphs[1],
        "Used %",
        metric_series(app, |metrics| metrics.used_percent()),
        Color::Yellow,
    );
    render_graph(
        frame,
        top_graphs[2],
        "Compressed %",
        metric_series(app, |metrics| metrics.compressed_percent()),
        Color::LightMagenta,
    );
    render_graph(
        frame,
        bottom_graphs[0],
        "Wired %",
        metric_series(app, |metrics| metrics.wired_percent()),
        Color::LightBlue,
    );
    render_graph(
        frame,
        bottom_graphs[1],
        "Purgeable %",
        metric_series(app, |metrics| metrics.purgeable_percent()),
        Color::Cyan,
    );
}

fn render_processes(frame: &mut Frame, area: Rect, app: &App) {
    let block = section_block(" Processes ", Color::Magenta);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let rows = app.process_rows();
    let row_count = app.selected_process_row_count();
    let selected = app.selected_process_row().min(row_count.saturating_sub(1));
    let visible_rows =
        visible_row_range(row_count, inner.height.saturating_sub(1) as usize, selected);

    let mut lines = vec![process_header_line(inner.width as usize)];
    for (index, row) in rows[visible_rows.start..visible_rows.end]
        .iter()
        .enumerate()
    {
        let is_selected = visible_rows.start + index == selected;
        lines.push(process_tree_line(row, inner.width as usize, is_selected));
    }

    frame.render_widget(Paragraph::new(lines), inner);
}

fn render_swap(frame: &mut Frame, area: Rect, app: &App) {
    let block = section_block(" Swap ", Color::LightRed);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let rows = Layout::vertical([Constraint::Length(2), Constraint::Min(1)]).split(inner);
    let status = fit_line(&app.swap_status(), rows[0].width.saturating_sub(8) as usize);
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled("Status: ", Style::default().fg(Color::LightRed)),
            Span::raw(status),
        ])),
        rows[0],
    );

    let width = rows[1].width as usize;
    let visible_height = rows[1].height.saturating_sub(1) as usize;
    let mut lines = vec![swap_header_line(width)];

    if app.swap_rows().is_empty() && app.is_swap_scanning() {
        lines.push(Line::from(fit_line(
            "Scanning swap usage; results will appear when footprint finishes.",
            width,
        )));
    } else if app.swap_rows().is_empty() {
        lines.push(Line::from(fit_line(
            "No swapped/compressed dirty memory found in the latest scan.",
            width,
        )));
    } else {
        lines.extend(
            app.swap_rows()
                .iter()
                .take(visible_height)
                .map(|row| swap_usage_line(row, width)),
        );
    }

    frame.render_widget(Paragraph::new(lines), rows[1]);
}

fn render_purge(frame: &mut Frame, area: Rect, app: &App) {
    let block = section_block(" Purge ", Color::Yellow);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let rows = Layout::vertical([
        Constraint::Length(2),
        Constraint::Length(4),
        Constraint::Length(4),
        Constraint::Length(4),
        Constraint::Min(1),
    ])
    .split(inner);

    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled("Status: ", Style::default().fg(Color::Yellow)),
            Span::raw(app.purge_status().to_string()),
        ])),
        rows[0],
    );

    render_graph(
        frame,
        rows[1],
        "Reclaimable %",
        metric_series(app, |metrics| {
            metrics
                .total_kb
                .checked_sub(0)
                .and_then(|_| percent(metrics.reclaimable_kb, metrics.total_kb))
        }),
        Color::Green,
    );
    render_graph(
        frame,
        rows[2],
        "Purgeable %",
        metric_series(app, |metrics| metrics.purgeable_percent()),
        Color::Cyan,
    );
    render_graph(
        frame,
        rows[3],
        "Pressure free %",
        metric_series(app, |metrics| metrics.free_percent),
        Color::LightBlue,
    );
    render_graph(
        frame,
        rows[4],
        "Used %",
        metric_series(app, |metrics| metrics.used_percent()),
        Color::Yellow,
    );
}

fn render_details(frame: &mut Frame, area: Rect, app: &App) {
    let block = section_block(" Details ", Color::Blue);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if let Some(process) = app.selected_detail() {
        let row = app.selected_detail_row();
        let tree_rss = row
            .map(|row| human_mb(row.total_kb))
            .unwrap_or_else(|| "-".to_string());
        let row_type = row
            .map(|row| if row.is_group { "parent" } else { "process" })
            .unwrap_or("-");
        let lines = vec![
            Line::from("Process detail").style(
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
            ),
            Line::from(format!("PID: {}", process.pid)),
            Line::from(format!(
                "Parent PID: {}",
                process
                    .parent_pid
                    .map_or_else(|| "-".to_string(), |pid| pid.to_string())
            )),
            Line::from(fit_line(
                &format!("Name: {}", process.name),
                inner.width as usize,
            )),
            Line::from(format!("RSS: {}", human_mb(process.rss_kb))),
            Line::from(format!("Tree RSS: {tree_rss}")),
            Line::from(format!("Type: {row_type}")),
            Line::from("Source: rss"),
        ];
        frame.render_widget(Paragraph::new(lines), inner);
        return;
    }

    frame.render_widget(
        Paragraph::new(Line::from(
            "No process selected. Press Enter on a process row to open details.",
        )),
        inner,
    );
}

fn render_status(frame: &mut Frame, area: Rect, app: &App) {
    let section_hint = match app.active_section() {
        AppSection::Main => "main",
        AppSection::Processes => "processes",
        AppSection::Swap => "swap",
        AppSection::Purge => "purge",
        AppSection::Details => "details",
    };

    let mut status = match app.active_section() {
        AppSection::Processes => format!(
            "q quit | tab tabs | j/k move | enter details | space expand | {} | {}",
            app.interval_label(),
            app.snapshot().updated_at,
        ),
        AppSection::Purge => format!(
            "q quit | tab tabs | p purge | {} | {}",
            app.interval_label(),
            app.snapshot().updated_at,
        ),
        AppSection::Swap => format!(
            "q quit | tab tabs | s scan | {} | {}",
            app.interval_label(),
            app.snapshot().updated_at,
        ),
        _ => format!(
            "q quit | tab tabs | {section_hint} | {} | {}",
            app.interval_label(),
            app.snapshot().updated_at,
        ),
    };

    if app.is_snapshot_refreshing() {
        status.push_str(" | refreshing");
    }

    let fitted = fit_line(&status, area.width as usize);
    let padded = format!("{fitted:<width$}", width = area.width as usize);
    frame.render_widget(
        Paragraph::new(Line::from(padded))
            .style(Style::default().bg(Color::DarkGray).fg(Color::White)),
        area,
    );
}

fn render_graph(frame: &mut Frame, area: Rect, title: &str, data: Vec<Option<u64>>, color: Color) {
    let title = graph_title(title, &data);
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(color))
        .title(title);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    frame.render_widget(
        Sparkline::default()
            .data(data)
            .max(100)
            .style(Style::default().fg(color).add_modifier(Modifier::BOLD))
            .absent_value_style(Style::default().fg(Color::DarkGray)),
        inner,
    );
}

fn render_general_info(frame: &mut Frame, area: Rect, app: &App, color: Color) {
    let block = section_block(" General info ", color);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let lines = render_general_info_lines(
        &app.snapshot().memory_rows,
        app.snapshot().recommendation_rows.as_slice(),
        inner.width as usize,
        inner.height as usize,
    );
    frame.render_widget(Paragraph::new(lines), inner);
}

fn render_general_info_lines(
    memory_rows: &[(String, String)],
    recommendation_rows: &[String],
    width: usize,
    height: usize,
) -> Vec<Line<'static>> {
    if height == 0 {
        return Vec::new();
    }

    let recommendation_height = GENERAL_INFO_MIN_RECOMMENDATION_ROWS.min(height);
    let summary_height = GENERAL_INFO_SUMMARY_ROWS
        .min(memory_rows.len())
        .min(height.saturating_sub(recommendation_height));

    let mut lines = render_memory_summary(memory_rows)
        .into_iter()
        .take(summary_height)
        .collect::<Vec<_>>();

    let remaining_height = height.saturating_sub(lines.len());
    if remaining_height > 0 {
        lines.extend(
            render_recommendations(recommendation_rows, width)
                .into_iter()
                .take(remaining_height),
        );
    }

    lines
}

fn graph_title(title: &str, data: &[Option<u64>]) -> String {
    let value = data
        .iter()
        .rev()
        .find_map(|value| *value)
        .map(|value| format!("{value}%"))
        .unwrap_or_else(|| "-".to_string());
    format!("{title}: {value}")
}

fn render_memory_summary(rows: &[(String, String)]) -> Vec<Line<'static>> {
    rows.iter()
        .map(|(label, value)| {
            let (label_style, value_style) = memory_row_style(label, value);
            Line::from(vec![
                Span::styled(format!("{label}: "), label_style),
                Span::styled(value.clone(), value_style),
            ])
        })
        .collect()
}

fn render_recommendations(rows: &[String], width: usize) -> Vec<Line<'static>> {
    let mut lines = vec![Line::from("Recommendations").style(
        Style::default()
            .fg(Color::Yellow)
            .add_modifier(Modifier::BOLD),
    )];

    lines.extend(
        rows.iter()
            .take(5)
            .map(|row| Line::from(fit_line(&format!("- {row}"), width))),
    );

    lines
}

fn process_header_line(width: usize) -> Line<'static> {
    Line::from(fit_line(
        "PID     PPID    RSS       Tree RSS  Type       Process",
        width,
    ))
    .style(
        Style::default()
            .fg(Color::DarkGray)
            .add_modifier(Modifier::BOLD),
    )
}

fn process_tree_line(row: &ProcessTreeRow, width: usize, selected: bool) -> Line<'static> {
    let indicator = if row.is_group {
        if row.expanded {
            "v"
        } else {
            ">"
        }
    } else {
        " "
    };
    let pid = row
        .pid
        .map_or_else(|| "-".to_string(), |pid| pid.to_string());
    let ppid = row
        .parent_pid
        .map_or_else(|| "-".to_string(), |pid| pid.to_string());
    let name_width = width.saturating_sub(49).max(12);
    let name = fit_line(
        &format!("{}{}{}", row.prefix, indicator, row.name),
        name_width,
    );
    let rss = fit_line(&human_mb(row.memory_kb), 9);
    let total = fit_line(&human_mb(row.total_kb), 9);
    let kind = if row.is_group { "parent" } else { "process" };

    let mut style = if row.is_group {
        Style::default()
            .fg(Color::Yellow)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::Green)
    };

    if selected {
        style = Style::default()
            .fg(Color::Black)
            .bg(Color::Cyan)
            .add_modifier(Modifier::BOLD);
    }

    Line::from(fit_line(
        &format!("{pid:>6}  {ppid:>6}  {rss:>9}  {total:>9}  {kind:<8}  {name}"),
        width,
    ))
    .style(style)
}

fn swap_header_line(width: usize) -> Line<'static> {
    Line::from(fit_line(
        "PID     Swap/Comp  Footprint  RSS       App             Process",
        width,
    ))
    .style(
        Style::default()
            .fg(Color::DarkGray)
            .add_modifier(Modifier::BOLD),
    )
}

fn swap_usage_line(row: &SwapAppRow, width: usize) -> Line<'static> {
    let name_width = width.saturating_sub(61).max(12);
    let app_name = fit_line(&row.app_name, 14);
    let name = fit_line(&row.name, name_width);
    let swap = fit_line(&human_mb(row.swapped_kb), 9);
    let footprint = fit_line(&human_mb(row.footprint_kb), 9);
    let rss = fit_line(&human_mb(row.total_rss_kb), 9);

    let style = if row.total_swapped_kb >= 1024 * 1024 {
        Style::default()
            .fg(Color::LightRed)
            .add_modifier(Modifier::BOLD)
    } else if row.total_swapped_kb >= 128 * 1024 {
        Style::default().fg(Color::Yellow)
    } else {
        Style::default().fg(Color::Green)
    };

    Line::from(fit_line(
        &format!(
            "{pid:>6}  {swap:>9}  {footprint:>9}  {rss:>9}  {app_name:<14}  {name}",
            pid = row.pid,
        ),
        width,
    ))
    .style(style)
}

fn section_block(title: &str, color: Color) -> Block<'static> {
    Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(color))
        .title(Line::styled(
            title.to_string(),
            Style::default().fg(color).add_modifier(Modifier::BOLD),
        ))
}

fn metric_series(
    app: &App,
    mapper: impl Fn(crate::data::MemoryMetrics) -> Option<u64>,
) -> Vec<Option<u64>> {
    app.metrics_history().iter().copied().map(mapper).collect()
}

fn percent(value: u64, total: u64) -> Option<u64> {
    if total == 0 {
        None
    } else {
        Some(
            ((value as f64 / total as f64) * 100.0)
                .round()
                .clamp(0.0, 100.0) as u64,
        )
    }
}

fn visible_row_range(total: usize, height: usize, selected: usize) -> std::ops::Range<usize> {
    if total == 0 || height == 0 {
        return 0..0;
    }

    if total <= height {
        return 0..total;
    }

    let half = height / 2;
    let mut start = selected.saturating_sub(half);
    let max_start = total.saturating_sub(height);
    if start > max_start {
        start = max_start;
    }

    start..(start + height)
}

fn parse_percent(value: &str) -> Option<u64> {
    let normalized = value.trim().trim_end_matches('%');
    normalized.parse::<u64>().ok()
}

fn memory_row_style(label: &str, value: &str) -> (Style, Style) {
    if label == "Pressure status" {
        if value.contains("High") {
            return (
                Style::default()
                    .fg(Color::LightRed)
                    .add_modifier(Modifier::BOLD),
                Style::default().fg(Color::LightRed),
            );
        }

        if value.contains("Moderate") {
            return (
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
                Style::default().fg(Color::Yellow),
            );
        }

        return (
            Style::default()
                .fg(Color::Green)
                .add_modifier(Modifier::BOLD),
            Style::default().fg(Color::Green),
        );
    }

    if label == "Pressure free" {
        if let Some(free_percent) = parse_percent(value) {
            let color = if free_percent < 25 {
                Color::LightRed
            } else if free_percent < 45 {
                Color::Yellow
            } else {
                Color::Green
            };
            return (
                Style::default()
                    .fg(Color::White)
                    .add_modifier(Modifier::BOLD),
                Style::default().fg(color),
            );
        }
    }

    (
        Style::default()
            .fg(Color::Cyan)
            .add_modifier(Modifier::BOLD),
        Style::default().fg(Color::White),
    )
}

fn fit_line(text: &str, width: usize) -> String {
    if width == 0 {
        return String::new();
    }

    let count = text.chars().count();
    if count <= width {
        return text.to_string();
    }

    if width <= 3 {
        return text.chars().take(width).collect();
    }

    let mut clipped = text.chars().take(width - 3).collect::<String>();
    clipped.push_str("...");
    clipped
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn title_only_appears_when_all_tabs_fit() {
        let wide = tab_line(AppSection::Main, 80).to_string();
        let narrow = tab_line(AppSection::Main, 48).to_string();
        assert!(wide.ends_with("Memlens =^.^="));
        assert!(narrow.contains("Details"));
        assert!(!narrow.contains("Memlens"));
    }

    #[test]
    fn graph_title_includes_latest_number() {
        assert_eq!(
            graph_title("Used %", &[Some(10), None, Some(42)]),
            "Used %: 42%"
        );
    }

    #[test]
    fn graph_title_reports_missing_number() {
        assert_eq!(graph_title("Purgeable %", &[None, None]), "Purgeable %: -");
    }

    #[test]
    fn general_info_reserves_space_for_recommendations() {
        let memory_rows = (0..10)
            .map(|index| (format!("Metric {index}"), format!("{index}%")))
            .collect::<Vec<_>>();
        let recommendation_rows = vec![
            "First recommendation".to_string(),
            "Second recommendation".to_string(),
        ];

        let lines = render_general_info_lines(&memory_rows, &recommendation_rows, 80, 9);

        assert!(lines.len() <= 9);
        assert!(lines
            .iter()
            .any(|line| line.to_string().contains("Recommendations")));
        assert!(lines
            .iter()
            .any(|line| line.to_string().contains("First recommendation")));
    }
}

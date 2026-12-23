//! Interactive terminal UI (`ratatui` + `crossterm`) for `elan7001-installer`.
//!
//! Manages the standalone `ELAN7001` Rust driver (`elan7001-cli` +
//! `pam_elan7001.so`) with no `libfprint` or `fprintd` requirement.

use std::io::{self, BufRead, Stdout};
use std::path::Path;
use std::time::Duration;

use crossterm::event::{self, Event, KeyCode, KeyEventKind};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph, Wrap};
use ratatui::Terminal;

use crate::installer::{
    build_install_plan, execute_install_or_repair, execute_uninstall_or_rollback, run_doctor,
    ActionPlan, CheckSeverity, DoctorReport, PlanKind, CLI_INSTALL_DEST,
};
use crate::system::SystemOps;

const MENU_ITEMS: &[&str] = &[
    "Doctor: Refresh compatibility, libpam & SPI checks (read-only)",
    "Install: Build CLI + PAM module, persist spidev/udev & install",
    "Repair: Rebuild & reinstall standalone driver cleanly",
    "Uninstall: Remove CLI, PAM module & managed spidev/udev configs",
    "Rollback: Restore previous state from latest backup manifest",
    "Quit",
];

struct TerminalSession {
    terminal: Terminal<CrosstermBackend<Stdout>>,
}

impl TerminalSession {
    fn enter() -> io::Result<Self> {
        enable_raw_mode()?;
        let mut stdout = io::stdout();
        execute!(stdout, EnterAlternateScreen)?;
        let backend = CrosstermBackend::new(stdout);
        let terminal = Terminal::new(backend)?;
        Ok(Self { terminal })
    }

    fn suspend_and_run<F, R>(&mut self, action: F) -> io::Result<R>
    where
        F: FnOnce() -> R,
    {
        disable_raw_mode()?;
        execute!(self.terminal.backend_mut(), LeaveAlternateScreen)?;
        self.terminal.show_cursor()?;

        let res = action();

        println!("\nPress Enter to return to ELAN7001 installer TUI...");
        let mut line = String::new();
        let _ = io::stdin().lock().read_line(&mut line);

        enable_raw_mode()?;
        execute!(self.terminal.backend_mut(), EnterAlternateScreen)?;
        self.terminal.clear()?;
        Ok(res)
    }
}

impl Drop for TerminalSession {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        let _ = execute!(self.terminal.backend_mut(), LeaveAlternateScreen);
        let _ = self.terminal.show_cursor();
    }
}

enum ModalState {
    None,
    ConfirmPlan {
        plan: ActionPlan,
        force_rebuild: bool,
    },
}

pub fn run_tui(sys: &dyn SystemOps, repo_root: Option<&Path>) -> Result<(), String> {
    let mut session =
        TerminalSession::enter().map_err(|e| format!("failed to enter TUI terminal: {e}"))?;
    let mut report = run_doctor(sys, repo_root);
    let mut menu_state = ListState::default();
    menu_state.select(Some(0));
    let mut logs: Vec<String> = vec![
        "Ready. Standalone mode (no libfprint/fprintd). No system files or PAM modified.".to_string(),
    ];
    let mut modal = ModalState::None;

    loop {
        session
            .terminal
            .draw(|f| draw_ui(f, &report, &menu_state, &logs, &modal))
            .map_err(|e| format!("TUI draw error: {e}"))?;

        if !event::poll(Duration::from_millis(200)).map_err(|e| e.to_string())? {
            continue;
        }
        let Event::Key(key) = event::read().map_err(|e| e.to_string())? else {
            continue;
        };
        if key.kind != KeyEventKind::Press {
            continue;
        }

        match &modal {
            ModalState::ConfirmPlan {
                plan,
                force_rebuild,
            } => match key.code {
                KeyCode::Char('y') | KeyCode::Char('Y') => {
                    let chosen_plan = plan.clone();
                    let rebuild = *force_rebuild;
                    let rep_snapshot = report.clone();
                    modal = ModalState::None;
                    let outcome = session
                        .suspend_and_run(|| match chosen_plan.kind {
                            PlanKind::Install | PlanKind::Repair => execute_install_or_repair(
                                sys,
                                &rep_snapshot,
                                &chosen_plan,
                                rebuild,
                                false,
                            ),
                            PlanKind::Uninstall | PlanKind::Rollback => {
                                execute_uninstall_or_rollback(sys, &rep_snapshot, &chosen_plan, false)
                            }
                        })
                        .map_err(|e| e.to_string())?;
                    match outcome {
                        Ok(entries) => logs.extend(entries),
                        Err(err) => logs.push(format!("ERROR: {err}")),
                    }
                    report = run_doctor(sys, repo_root);
                }
                KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => {
                    logs.push("Cancelled before making privileged changes.".to_string());
                    modal = ModalState::None;
                }
                _ => {}
            },
            ModalState::None => match key.code {
                KeyCode::Char('q') | KeyCode::Esc => break,
                KeyCode::Up | KeyCode::Char('k') => {
                    let i = menu_state.selected().unwrap_or(0);
                    menu_state.select(Some(if i == 0 { MENU_ITEMS.len() - 1 } else { i - 1 }));
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    let i = menu_state.selected().unwrap_or(0);
                    menu_state.select(Some((i + 1) % MENU_ITEMS.len()));
                }
                KeyCode::Enter => match menu_state.selected().unwrap_or(0) {
                    0 => {
                        report = run_doctor(sys, repo_root);
                        logs.push("Refreshed doctor checks.".to_string());
                    }
                    1 => match build_install_plan(&report, PlanKind::Install, sys.epoch_secs(), false)
                    {
                        Ok(plan) => {
                            modal = ModalState::ConfirmPlan {
                                plan,
                                force_rebuild: false,
                            };
                        }
                        Err(e) => logs.push(format!("BLOCKED: {e}")),
                    },
                    2 => {
                        match build_install_plan(&report, PlanKind::Repair, sys.epoch_secs(), true)
                        {
                            Ok(plan) => {
                                modal = ModalState::ConfirmPlan {
                                    plan,
                                    force_rebuild: true,
                                };
                            }
                            Err(e) => logs.push(format!("BLOCKED: {e}")),
                        }
                    }
                    3 => match build_install_plan(&report, PlanKind::Uninstall, 0, false) {
                        Ok(plan) => {
                            modal = ModalState::ConfirmPlan {
                                plan,
                                force_rebuild: false,
                            };
                        }
                        Err(e) => logs.push(format!("ERROR: {e}")),
                    },
                    4 => match build_install_plan(&report, PlanKind::Rollback, 0, false) {
                        Ok(plan) => {
                            modal = ModalState::ConfirmPlan {
                                plan,
                                force_rebuild: false,
                            };
                        }
                        Err(e) => logs.push(format!("ERROR: {e}")),
                    },
                    5 => break,
                    _ => {}
                },
                _ => {}
            },
        }
    }

    Ok(())
}

fn draw_ui(
    f: &mut ratatui::Frame<'_>,
    report: &DoctorReport,
    menu_state: &ListState,
    logs: &[String],
    modal: &ModalState,
) {
    let outer = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Min(14),
            Constraint::Length(7),
            Constraint::Length(1),
        ])
        .split(f.area());

    let title = Paragraph::new(Line::from(vec![
        Span::styled(
            " ELAN7001 Standalone Installer (No libfprint) ",
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw(format!(
            "| {} ({}) | PAM: Untouched | HID Reset: Disabled",
            if report.os_pretty.is_empty() {
                &report.os_id
            } else {
                &report.os_pretty
            },
            report.arch
        )),
    ]))
    .block(Block::default().borders(Borders::ALL));
    f.render_widget(title, outer[0]);

    let mid = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
        .split(outer[1]);

    let mut check_lines = Vec::new();
    for c in &report.checks {
        let (tag, color) = match c.severity {
            CheckSeverity::Ok => ("[OK] ", Color::Green),
            CheckSeverity::Warn => ("[!!] ", Color::Yellow),
            CheckSeverity::Error => ("[ERR]", Color::Red),
        };
        check_lines.push(Line::from(vec![
            Span::styled(tag, Style::default().fg(color).add_modifier(Modifier::BOLD)),
            Span::styled(
                format!(" {}: ", c.name),
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw(&c.detail),
        ]));
    }
    check_lines.push(Line::from(format!(
        "CLI dest: {CLI_INSTALL_DEST} (installed={})",
        report.cli_installed
    )));
    check_lines.push(Line::from(format!(
        "PAM dest: {} (installed={})",
        report.pam_dest.display(),
        report.pam_installed
    )));
    check_lines.push(Line::from(format!(
        "Available backups: {}",
        report.available_backups.len()
    )));
    let checks_widget = Paragraph::new(check_lines).wrap(Wrap { trim: true }).block(
        Block::default()
            .title(" System, libpam & SPI Status ")
            .borders(Borders::ALL),
    );
    f.render_widget(checks_widget, mid[0]);

    let items: Vec<ListItem<'_>> = MENU_ITEMS.iter().map(|s| ListItem::new(*s)).collect();
    let list = List::new(items)
        .block(Block::default().title(" Actions ").borders(Borders::ALL))
        .highlight_style(
            Style::default()
                .bg(Color::Blue)
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        )
        .highlight_symbol("> ");
    let mut st = menu_state.clone();
    f.render_stateful_widget(list, mid[1], &mut st);

    let start = logs.len().saturating_sub(5);
    let log_lines: Vec<Line<'_>> = logs[start..]
        .iter()
        .map(|s| Line::from(s.as_str()))
        .collect();
    let log_widget = Paragraph::new(log_lines).wrap(Wrap { trim: true }).block(
        Block::default()
            .title(" Activity Log ")
            .borders(Borders::ALL),
    );
    f.render_widget(log_widget, outer[2]);

    let footer = Paragraph::new(" Up/Down or j/k: Navigate | Enter: Select | q: Quit ");
    f.render_widget(footer, outer[3]);

    if let ModalState::ConfirmPlan { plan, .. } = modal {
        let area = centered_rect(82, 74, f.area());
        f.render_widget(Clear, area);
        let mut lines = vec![
            Line::from(Span::styled(
                &plan.summary,
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
            )),
            Line::from(""),
            Line::from("Exact changes & commands:"),
        ];
        for (i, s) in plan.steps.iter().enumerate() {
            lines.push(Line::from(format!("  {}. {s}", i + 1)));
        }
        lines.push(Line::from(""));
        lines.push(Line::from("Safety guarantees:"));
        for g in &plan.safety_guarantees {
            lines.push(Line::from(format!("  - {g}")));
        }
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            "Proceed with privileged changes? [y] Confirm  [n / Esc] Cancel",
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        )));
        let popup = Paragraph::new(lines).wrap(Wrap { trim: false }).block(
            Block::default()
                .title(" Confirm Privileged Action ")
                .borders(Borders::ALL)
                .style(Style::default().bg(Color::Black)),
        );
        f.render_widget(popup, area);
    }
}

fn centered_rect(percent_x: u16, percent_y: u16, r: Rect) -> Rect {
    let vert = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Percentage((100 - percent_y) / 2),
            Constraint::Percentage(percent_y),
            Constraint::Percentage((100 - percent_y) / 2),
        ])
        .split(r);
    Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage((100 - percent_x) / 2),
            Constraint::Percentage(percent_x),
            Constraint::Percentage((100 - percent_x) / 2),
        ])
        .split(vert[1])[1]
}

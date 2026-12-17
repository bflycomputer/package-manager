use std::collections::HashMap;
use std::error::Error;
use std::io;
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::Duration;

use image::{imageops, DynamicImage};
use libpm::{App as Package, Catalog, InstallOutcome, Installed};
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::{prelude::*, widgets::*, DefaultTerminal};
use ratatui_image::picker::{Picker, ProtocolType};
use ratatui_image::protocol::Protocol;
use ratatui_image::{FilterType, Image, Resize};

const RESULT_LIMIT: usize = 5;
const ROW_HEIGHT: u16 = 2;
const NO_ICON: &[u8] = include_bytes!("../../launcher-extension/assets/no-icon.webp");

fn icon_side(cell_height: u16) -> u16 {
    cell_height.saturating_add(cell_height / 4)
}

#[derive(Clone, Copy, PartialEq)]
enum Tab {
    Install,
    Uninstall,
}

impl Tab {
    fn verb(self) -> &'static str {
        match self {
            Tab::Install => "Install",
            Tab::Uninstall => "Uninstall",
        }
    }
}

struct Model {
    manager: Option<Catalog>,
    manager_rx: Receiver<Result<Catalog, String>>,
    installed: Option<Installed>,
    installed_rx: Option<Receiver<Result<Installed, String>>>,
    tab: Tab,
    query: String,
    hits: Vec<Package>,
    selected: usize,
    error: Option<String>,
    confirmation: Option<Package>,
    chosen: Option<Package>,
    picker: Option<Picker>,
    icons: HashMap<String, Protocol>,
}

impl Model {
    fn new(query: String) -> Self {
        let (manager_tx, manager_rx) = mpsc::channel();
        thread::spawn(move || {
            let manager = Catalog::load().map_err(|error| format!("{error:#}"));
            let _ = manager_tx.send(manager);
        });

        Self {
            manager: None,
            manager_rx,
            installed: None,
            installed_rx: None,
            tab: Tab::Install,
            query,
            hits: Vec::new(),
            selected: 0,
            error: None,
            confirmation: None,
            chosen: None,
            picker: None,
            icons: HashMap::new(),
        }
    }

    fn icon_size(&self) -> Size {
        self.picker.as_ref().map_or(Size::ZERO, |picker| {
            let font = picker.font_size();
            Size::new(icon_side(font.height).div_ceil(font.width), ROW_HEIGHT)
        })
    }

    fn load_icons(&mut self) {
        let size = self.icon_size();
        let Some(picker) = &self.picker else {
            return;
        };
        let font = picker.font_size();
        let side = u32::from(icon_side(font.height));
        let width = u32::from(size.width) * u32::from(font.width);
        let height = u32::from(size.height) * u32::from(font.height);

        for package in &self.hits {
            let hash = package.icon.clone().unwrap_or_default();
            if self.icons.contains_key(&hash) {
                continue;
            }
            let image = package.icon_path().and_then(|path| image::open(path).ok());
            let Some(image) = image.or_else(|| image::load_from_memory(NO_ICON).ok()) else {
                continue;
            };
            let scaled = image.resize(side, side, FilterType::Lanczos3);
            let mut canvas = DynamicImage::new_rgba8(width, height);
            let x = (width - scaled.width()) / 2;
            let y = (height - scaled.height()) / 2;
            imageops::overlay(&mut canvas, &scaled, x.into(), y.into());
            if let Ok(icon) = picker.new_protocol(canvas, size, Resize::Fit(None)) {
                self.icons.insert(hash, icon);
            }
        }
    }

    fn loading(&self) -> bool {
        match self.tab {
            Tab::Install => self.manager.is_none(),
            Tab::Uninstall => self.installed.is_none(),
        }
    }

    fn switch_tab(&mut self) {
        self.tab = match self.tab {
            Tab::Install => Tab::Uninstall,
            Tab::Uninstall => Tab::Install,
        };
        if self.tab == Tab::Uninstall {
            self.installed_rx.get_or_insert_with(|| {
                let (installed_tx, installed_rx) = mpsc::channel();
                thread::spawn(move || {
                    let installed = Installed::load().map_err(|error| format!("{error:#}"));
                    let _ = installed_tx.send(installed);
                });
                installed_rx
            });
        }
        self.search();
    }

    fn search(&mut self) {
        let hits = match self.tab {
            Tab::Install => self
                .manager
                .as_ref()
                .map(|catalog| catalog.search(&self.query, RESULT_LIMIT)),
            Tab::Uninstall => self
                .installed
                .as_ref()
                .map(|installed| installed.search(&self.query, RESULT_LIMIT)),
        };
        let Some(hits) = hits else {
            self.hits.clear();
            self.error = None;
            return;
        };

        match hits {
            Ok(hits) => {
                self.hits = hits;
                self.selected = 0;
                self.error = None;
                self.load_icons();
            }
            Err(error) => {
                self.hits.clear();
                self.error = Some(format!("{error:#}"));
            }
        }
    }

    fn run(&mut self, terminal: &mut DefaultTerminal) -> io::Result<()> {
        self.picker = Picker::from_query_stdio()
            .ok()
            .filter(|picker| picker.protocol_type() != ProtocolType::Halfblocks);

        loop {
            if let Ok(manager) = self.manager_rx.try_recv() {
                self.manager = Some(manager.map_err(io::Error::other)?);
                self.search();
            }
            if let Some(Ok(installed)) = self.installed_rx.as_ref().map(Receiver::try_recv) {
                self.installed = Some(installed.map_err(io::Error::other)?);
                self.search();
            }

            terminal.draw(|frame| self.render(frame))?;

            if (self.manager.is_none() || self.loading())
                && !event::poll(Duration::from_millis(16))?
            {
                continue;
            }

            if let Event::Key(key) = event::read()? {
                if key.kind != KeyEventKind::Release && self.handle_key(key) {
                    return Ok(());
                }
            }
        }
    }

    fn handle_key(&mut self, key: KeyEvent) -> bool {
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            return true;
        }

        if self.confirmation.is_some() {
            return match key.code {
                KeyCode::Enter | KeyCode::Char('y' | 'Y') => {
                    self.chosen = self.confirmation.take();
                    true
                }
                KeyCode::Esc | KeyCode::Char('n' | 'N') => {
                    self.confirmation = None;
                    false
                }
                _ => false,
            };
        }

        match key.code {
            KeyCode::Esc => return true,
            KeyCode::Up => self.selected = self.selected.saturating_sub(1),
            KeyCode::Down => {
                self.selected = (self.selected + 1).min(self.hits.len().saturating_sub(1));
            }
            KeyCode::Tab => self.switch_tab(),
            KeyCode::Enter => self.confirmation = self.hits.get(self.selected).cloned(),
            KeyCode::Backspace => {
                if self.query.pop().is_some() {
                    self.search();
                }
            }
            KeyCode::Char(character)
                if !key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                self.query.push(character);
                // currently doing synchronously so it blocks keyboard input (buffered anyways)
                // generally sub-millisecond tho so not worth async unless search time can get high
                self.search();
            }
            _ => {}
        }

        false
    }

    fn render(&self, frame: &mut Frame) {
        let [search_area, results_area, status_area] = frame.area().layout(&Layout::vertical([
            Constraint::Length(3),
            Constraint::Fill(1),
            Constraint::Length(1),
        ]));

        let tabs = Line::from_iter([Tab::Install, Tab::Uninstall].map(|tab| {
            let style = if tab == self.tab {
                Style::new().bold().reversed()
            } else {
                Style::new().fg(Color::DarkGray)
            };
            Span::styled(format!(" {} ", tab.verb()), style)
        }));
        let search = Block::bordered().title("Search");
        let [input_area, tabs_area] = search.inner(search_area).layout(&Layout::horizontal([
            Constraint::Fill(1),
            Constraint::Length(tabs.width() as u16),
        ]));
        frame.render_widget(search, search_area);
        frame.render_widget(Paragraph::new(format!("{}▌", self.query)), input_area);
        frame.render_widget(tabs, tabs_area);

        let icon_size = self.icon_size();
        let indent = match icon_size.width {
            0 => String::new(),
            width => " ".repeat(width as usize + 1),
        };
        let results = Block::bordered().title(match self.tab {
            Tab::Install => "Packages",
            Tab::Uninstall => "Installed",
        });
        let rows = results.inner(results_area);
        let items = self.hits.iter().enumerate().map(|(index, package)| {
            let marker = if index == self.selected { "▎" } else { " " };
            let item = ListItem::new(vec![
                Line::styled(
                    format!("{marker} {indent}{}", package.name),
                    Style::new().bold(),
                ),
                Line::from(format!("{marker} {indent}{}", package.description)),
            ]);
            if index == self.selected {
                item.style(
                    Style::new()
                        .bg(Color::Rgb(44, 44, 44))
                        .fg(Color::Rgb(232, 228, 210)),
                )
            } else {
                item
            }
        });
        frame.render_widget(List::new(items).block(results), results_area);

        for (index, package) in self.hits.iter().enumerate() {
            let y = rows.y + index as u16 * ROW_HEIGHT;
            let source = Span::styled(
                package.package_source.manager.as_str(),
                Style::new().fg(Color::DarkGray).not_bold(),
            );
            frame.render_widget(
                Line::from(source).right_aligned(),
                Rect::new(rows.x, y, rows.width.saturating_sub(1), 1).intersection(rows),
            );

            let area = Rect::new(rows.x + 2, y, icon_size.width, icon_size.height);
            let icon = self.icons.get(package.icon.as_deref().unwrap_or_default());
            if let Some(icon) = icon.filter(|_| rows.intersection(area) == area) {
                frame.render_widget(Image::new(icon), area);
            }
        }

        let status = if let Some(error) = &self.error {
            Line::styled(error.clone(), Color::Red)
        } else if self.loading() {
            Line::styled("Loading packages…", Color::DarkGray)
        } else if self.hits.is_empty() {
            Line::styled("No packages found", Color::DarkGray)
        } else {
            Line::styled(
                format!(
                    "↑/↓ select  •  Tab switch  •  Enter {}  •  Esc quit",
                    self.tab.verb().to_lowercase()
                ),
                Color::DarkGray,
            )
        };
        frame.render_widget(status, status_area);

        if let Some(package) = &self.confirmation {
            let area = frame
                .area()
                .centered(Constraint::Percentage(70), Constraint::Length(5));
            let dialog = Paragraph::new(vec![
                Line::from(format!("{} {}?", self.tab.verb(), package.name)),
                Line::from(""),
                Line::from("Enter/y confirm  •  Esc/n cancel"),
            ])
            .alignment(Alignment::Center)
            .block(Block::bordered().title("Confirm"));
            frame.render_widget(Clear, area);
            frame.render_widget(dialog, area);
        }
    }
}

fn update_exit_code(outcome: &libpm::UpdateOutcome) -> u8 {
    if outcome.restart_required {
        // Exit 2 tells the launcher shell that a restart is recommended.
        2
    } else if outcome.restart_detection_error.is_some() {
        // Exit 3 means the update finished but restart requirements are unknown.
        3
    } else if !outcome.failures.is_empty() {
        1
    } else {
        0
    }
}

fn main() -> Result<(), Box<dyn Error>> {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    if args == ["-u"] {
        let outcome = libpm::update();
        for failure in &outcome.failures {
            eprintln!("error: {failure}");
        }
        if let Some(error) = &outcome.restart_detection_error {
            eprintln!("error: could not determine whether a restart is required: {error}");
        }
        match &outcome.boot_trial {
            libpm::BootTrialStatus::NotRequired => {}
            libpm::BootTrialStatus::Armed => {
                eprintln!("info: next boot is armed as a trial; it will roll back if it fails");
            }
            libpm::BootTrialStatus::Skipped(reason) => {
                eprintln!("warning: boot-trial rollback protection was not armed: {reason}");
            }
            libpm::BootTrialStatus::Failed(error) => {
                eprintln!("warning: boot-trial rollback protection was not armed: {error}");
            }
        }
        if outcome.restart_required && !outcome.failures.is_empty() {
            eprintln!("warning: restart required despite update failures");
        }
        if !matches!(outcome.boot_trial, libpm::BootTrialStatus::Armed)
            && std::path::Path::new("/run/pond-boot-rolled-back").exists()
        {
            eprintln!(
                "warning: this boot used the fallback entry after a failed trial; install a fix or run 'sudo pond-boot-bless clear' once ready"
            );
        }
        let code = update_exit_code(&outcome);
        if code != 0 {
            std::process::exit(code.into());
        }
        return Ok(());
    }
    if args == ["-a"] {
        println!("{}", libpm::updates_available()?);
        return Ok(());
    }

    let query = args.join(" ");
    let mut model = Model::new(query);
    ratatui::run(|terminal| model.run(terminal))?;

    match (model.chosen, model.tab, model.manager, model.installed) {
        (Some(package), Tab::Install, Some(manager), _) => {
            println!("Installing {}…", package.name);

            match manager.install(package.id)? {
                InstallOutcome::Installed => println!("Installed {}.", package.name),
                InstallOutcome::AlreadyInstalled => {
                    println!("{} is already installed.", package.name);
                }
            }
        }
        (Some(package), Tab::Uninstall, _, Some(installed)) => {
            println!("Uninstalling {}…", package.name);
            installed.uninstall(&package.package_source)?;
            println!("Uninstalled {}.", package.name);
        }
        _ => {}
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::update_exit_code;
    use libpm::{BootTrialStatus, UpdateOutcome};

    #[test]
    fn exit_codes_distinguish_success_failure_restart_and_unknown() {
        assert_eq!(update_exit_code(&UpdateOutcome::default()), 0);

        let failed = UpdateOutcome {
            failures: vec!["Paru update failed: boom".to_string()],
            ..UpdateOutcome::default()
        };
        assert_eq!(update_exit_code(&failed), 1);

        let restart = UpdateOutcome {
            restart_required: true,
            failures: vec!["Paru update failed: boom".to_string()],
            boot_trial: BootTrialStatus::Failed("pkexec denied".to_string()),
            ..UpdateOutcome::default()
        };
        assert_eq!(update_exit_code(&restart), 2);

        let unknown = UpdateOutcome {
            restart_detection_error: Some("cannot read kernel release".to_string()),
            ..UpdateOutcome::default()
        };
        assert_eq!(update_exit_code(&unknown), 3);
    }
}

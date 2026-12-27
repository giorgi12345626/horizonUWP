//! The screen of a game started without its prepared files: the game build
//! run by hand instead of through a launcher. It says where to get them, and
//! quits. Drawn in Horizon's design language with the bundled fonts: none of
//! Minecraft's files are there.
//!
//! The page it sends the player to comes from a hook (`horizon_hooks::Hooks::get_the_game`,
//! Horizon's launcher in the official executable). With none, it says how to prepare the files
//! and has only Quit.
use crate::lang;
use crate::ui_theme::{self, Face, Ui, color};
use horizon_hooks::GetTheGame;

const COLUMN: f32 = 560.0;
const BUTTON_GAP: f32 = 12.0;

/// What a click on the screen does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// Open the hook's page.
    Open(&'static str),
    Quit,
}

pub struct NoResources {
    title: String,
    paragraphs: Vec<String>,
    /// The buttons' labels and actions, the hook's first.
    buttons: Vec<(String, Action)>,
    /// Where the prepared files were looked for, for whoever starts the game by hand on purpose.
    looked_in: String,
}

impl NoResources {
    /// The screen in the current language, with `get`'s page when a hook answered
    /// (`horizon_hooks::engine::get_the_game`).
    pub fn new(looked_in: &std::path::Path, get: Option<GetTheGame>) -> Self {
        let shown = std::path::absolute(looked_in).unwrap_or_else(|_| looked_in.to_path_buf());
        let quit = (lang::get("horizon.no_resources.quit"), Action::Quit);
        let (title, paragraphs, buttons) = match get {
            Some(get) => {
                let site = get
                    .address
                    .split_once("://")
                    .map_or(get.address, |(_, s)| s);
                (
                    lang::get(get.title),
                    get.paragraphs
                        .iter()
                        .map(|p| lang::tr(p, &[&site]))
                        .collect(),
                    vec![(lang::get(get.button), Action::Open(get.address)), quit],
                )
            }
            None => (
                lang::get("horizon.no_resources.title"),
                vec![lang::get("horizon.no_resources.prepare")],
                vec![quit],
            ),
        };
        Self {
            title,
            paragraphs,
            buttons,
            looked_in: lang::tr("horizon.no_resources.looked_in", &[&shown.display()]),
        }
    }

    /// The buttons' labels, actions and rectangles in dp, and the paragraphs' wrapped
    /// lines: one layout for drawing and clicks.
    fn layout(&self, ui: &Ui) -> Layout {
        let width = COLUMN.min(ui.w - 64.0).max(160.0);
        let x = ((ui.w - width) / 2.0).round();
        let lines: Vec<Vec<String>> = self
            .paragraphs
            .iter()
            .map(|p| wrap(ui, Face::Regular, body(), p, width))
            .collect();
        let text_h = lines.iter().map(|l| l.len() as f32 * LINE).sum::<f32>()
            + (lines.len() - 1) as f32 * PARAGRAPH_GAP;
        let height = TITLE_LINE + 16.0 + text_h + 28.0 + control() + 20.0 + SMALL_LINE;
        let y = ((ui.h - height) / 2.0).max(24.0).round();
        let buttons_y = y + TITLE_LINE + 16.0 + text_h + 28.0;
        let mut buttons = Vec::new();
        let mut bx = x;
        for (label, action) in &self.buttons {
            let w = (ui.measure(Face::Medium, button_text(), label) + 40.0).round();
            buttons.push(Button {
                label: label.clone(),
                action: *action,
                x: bx,
                y: buttons_y,
                w,
            });
            bx += w + BUTTON_GAP;
        }
        Layout {
            x,
            y,
            width,
            lines,
            buttons,
        }
    }

    pub fn draw(&self, ui: &mut Ui) {
        let layout = self.layout(ui);
        ui.rounded(0.0, 0.0, ui.w, ui.h, 0.0, color::bg());
        let mut y = layout.y;
        ui.text_line(
            Face::Medium,
            title_size(),
            TITLE_LINE,
            layout.x,
            y,
            color::text(),
            &self.title,
        );
        y += TITLE_LINE + 16.0;
        for paragraph in &layout.lines {
            for line in paragraph {
                ui.text_line(
                    Face::Regular,
                    body(),
                    LINE,
                    layout.x,
                    y,
                    color::text(),
                    line,
                );
                y += LINE;
            }
            y += PARAGRAPH_GAP;
        }
        for button in &layout.buttons {
            let hovered = button.contains(ui.cursor);
            let (plate, ink) = match (button.action, hovered) {
                (Action::Open(_), false) => (color::accent(), color::on_accent()),
                (Action::Open(_), true) => {
                    (color::with_alpha(color::accent(), 0.85), color::on_accent())
                }
                (Action::Quit, false) => (color::raised(), color::text()),
                (Action::Quit, true) => (color::hover(), color::text()),
            };
            let h = control();
            ui.rounded(button.x, button.y, button.w, h, h / 2.0, plate);
            let lw = ui.measure(Face::Medium, button_text(), &button.label);
            let lx = button.x + ((button.w - lw) / 2.0).round();
            ui.text_line(
                Face::Medium,
                button_text(),
                h,
                lx,
                button.y,
                ink,
                &button.label,
            );
        }
        let small_y = layout.buttons[0].y + control() + 20.0;
        for (i, line) in wrap(
            ui,
            Face::Regular,
            ui_theme::small(),
            &self.looked_in,
            layout.width,
        )
        .iter()
        .enumerate()
        {
            let line_y = small_y + i as f32 * SMALL_LINE;
            ui.text_line(
                Face::Regular,
                ui_theme::small(),
                SMALL_LINE,
                layout.x,
                line_y,
                color::muted(),
                line,
            );
        }
    }

    /// The button under the cursor (`ui.cursor`, in dp), if any.
    pub fn click(&self, ui: &Ui) -> Option<Action> {
        self.layout(ui)
            .buttons
            .iter()
            .find(|b| b.contains(ui.cursor))
            .map(|b| b.action)
    }
}

fn title_size() -> f32 {
    ui_theme::sizes().title
}
const TITLE_LINE: f32 = 40.0;
fn body() -> f32 {
    ui_theme::sizes().body
}
const LINE: f32 = 24.0;
const PARAGRAPH_GAP: f32 = 10.0;
fn button_text() -> f32 {
    ui_theme::sizes().ui
}
const SMALL_LINE: f32 = 18.0;
fn control() -> f32 {
    ui_theme::sizes().control_large
}

struct Layout {
    x: f32,
    y: f32,
    width: f32,
    lines: Vec<Vec<String>>,
    buttons: Vec<Button>,
}

struct Button {
    label: String,
    action: Action,
    x: f32,
    y: f32,
    w: f32,
}

impl Button {
    fn contains(&self, (cx, cy): (f32, f32)) -> bool {
        cx >= self.x && cx < self.x + self.w && cy >= self.y && cy < self.y + control()
    }
}

/// `text` broken at spaces into lines no wider than `width` dp (a longer word,
/// such as a path, gets a line of its own).
fn wrap(ui: &Ui, face: Face, size: f32, text: &str, width: f32) -> Vec<String> {
    let mut lines = Vec::new();
    let mut line = String::new();
    for word in text.split(' ') {
        let candidate = if line.is_empty() {
            word.to_owned()
        } else {
            format!("{line} {word}")
        };
        if !line.is_empty() && ui.measure(face, size, &candidate) > width {
            lines.push(std::mem::replace(&mut line, word.to_owned()));
        } else {
            line = candidate;
        }
    }
    if !line.is_empty() {
        lines.push(line);
    }
    lines
}

/// Shortens the middle of `path` (preferring whole path segments, keeping root and
/// trailing destination directories) so `format!("{prefix}{shortened}")` is guaranteed
/// to fit within `max_w` dp.
#[cfg(any(target_abi = "uwp", test))]
fn shorten_path_middle(
    ui: &Ui,
    face: Face,
    size: f32,
    prefix: &str,
    path: &str,
    max_w: f32,
) -> String {
    let full = format!("{prefix}{path}");
    if ui.measure(face, size, &full) <= max_w {
        return full;
    }

    let sep = if path.contains('\\') { '\\' } else { '/' };
    let sep_str = if sep == '\\' { "\\" } else { "/" };
    let leading_sep = &path[..path.len() - path.trim_start_matches(sep).len()];
    let parts: Vec<&str> = path.split(sep).filter(|s| !s.is_empty()).collect();

    if parts.len() >= 3 {
        let mut best: Option<(usize, usize, usize, String)> = None;
        for head_n in 1..parts.len() {
            for tail_n in 1..(parts.len() - head_n) {
                let head = parts[..head_n].join(sep_str);
                let tail = parts[parts.len() - tail_n..].join(sep_str);
                let candidate = format!("{prefix}{leading_sep}{head}{sep_str}...{sep_str}{tail}");
                if ui.measure(face, size, &candidate) <= max_w {
                    // Prioritize preserving up to the last 3 destination components
                    // (e.g. `LocalState\resources\26.4.1`), then up to 2 leading
                    // components (e.g. `Q:\Users`), then the longest readable fit.
                    let key = (tail_n.min(3), head_n.min(2), candidate.len());
                    if best
                        .as_ref()
                        .is_none_or(|(bt, bh, bl, _)| key > (*bt, *bh, *bl))
                    {
                        best = Some((key.0, key.1, key.2, candidate));
                    }
                }
            }
        }
        if let Some((_, _, _, chosen)) = best {
            return chosen;
        }
    }

    // Character-level middle truncation fallback when a single component is too wide.
    let chars: Vec<char> = path.chars().collect();
    if chars.len() >= 4 {
        for keep in (2..chars.len()).rev() {
            let tail_len = (keep * 2 / 3).max(1).min(keep - 1);
            let head_len = keep - tail_len;
            let head: String = chars[..head_len].iter().copied().collect();
            let tail: String = chars[chars.len() - tail_len..].iter().copied().collect();
            let candidate = format!("{prefix}{head}...{tail}");
            if ui.measure(face, size, &candidate) <= max_w {
                return candidate;
            }
        }
    }

    // Final hard clamp for extremely narrow widths.
    let all: Vec<char> = full.chars().collect();
    for end in (1..all.len()).rev() {
        let head: String = all[..end].iter().copied().collect();
        let candidate = format!("{head}...");
        if ui.measure(face, size, &candidate) <= max_w {
            return candidate;
        }
    }
    "...".into()
}

/// Like [`wrap`], but also splits oversized unbroken tokens (such as long UWP paths
/// or URLs) at separator or character boundaries so no line exceeds `width` dp.
#[cfg(any(target_abi = "uwp", test))]
fn wrap_clamped(ui: &Ui, face: Face, size: f32, text: &str, width: f32) -> Vec<String> {
    let mut lines = Vec::new();
    let mut line = String::new();
    for word in text.split(' ') {
        let candidate = if line.is_empty() {
            word.to_owned()
        } else {
            format!("{line} {word}")
        };
        if ui.measure(face, size, &candidate) <= width {
            line = candidate;
            continue;
        }
        if !line.is_empty() {
            lines.push(std::mem::take(&mut line));
        }
        if ui.measure(face, size, word) <= width {
            line = word.to_owned();
            continue;
        }
        let mut rest = word;
        while !rest.is_empty() {
            if ui.measure(face, size, rest) <= width {
                line = rest.to_owned();
                break;
            }
            let mut split_byte = 0;
            let mut last_sep_byte = 0;
            for (idx, ch) in rest.char_indices() {
                let end = idx + ch.len_utf8();
                if ui.measure(face, size, &rest[..end]) <= width {
                    split_byte = end;
                    if matches!(ch, '\\' | '/' | '-' | '_' | '.') {
                        last_sep_byte = end;
                    }
                } else {
                    break;
                }
            }
            if split_byte == 0 {
                split_byte = rest.chars().next().map_or(rest.len(), char::len_utf8);
            }
            let cut = if last_sep_byte > 0 && last_sep_byte >= split_byte / 2 {
                last_sep_byte
            } else {
                split_byte
            };
            lines.push(rest[..cut].to_owned());
            rest = &rest[cut..];
        }
    }
    if !line.is_empty() {
        lines.push(line);
    }
    lines
}

/// Interactive Xbox UWP setup screen that downloads official Minecraft 26.4.1 resources from
/// Mojang and assembles them with `horizon_prepare::facts::assemble` (without Java), drawn
/// solely with Horizon's bundled design-system fonts (`ui_theme::Ui`).
#[cfg(target_abi = "uwp")]
pub mod uwp_setup {
    use super::*;
    use crate::gamepad::{Button as PadButton, GlyphStyle, PadSettings};
    use crate::osk::{self, Keyboard};
    use crate::pad_glyph::Glyphs;
    use crate::uwp_resources::{self, FactsSource, ProgressSnapshot, SetupWorker, TerminalEvent};
    use std::path::{Path, PathBuf};

    const SETUP_COLUMN: f32 = 680.0;
    const BAR_HEIGHT: f32 = 16.0;
    const FIELD_HEIGHT: f32 = 38.0;
    const GREEN_PLATE: u32 = 0xFF1F_4D2E;
    const GREEN_TEXT: u32 = 0xFF8C_F5A6;
    const ERROR_PLATE: u32 = 0xFF4D_1F24;
    const ERROR_TEXT: u32 = 0xFFFF_A3A8;
    const FOCUS_RING: u32 = 0xFFFF_FFFF;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ControlId {
        UrlField,
        OpenOsk,
        Start,
        Cancel,
        Quit,
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum Phase {
        Ready,
        Running,
        Failed(String),
        Cancelled,
        Done,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ScreenCommand {
        None,
        Exit,
    }

    pub struct UwpSetupScreen {
        target_dir: PathBuf,
        facts_source: FactsSource,
        url_input: String,
        url_focused: bool,
        show_url_override: bool,
        phase: Phase,
        progress: ProgressSnapshot,
        worker: Option<SetupWorker>,
        focused: ControlId,
        osk: Option<Keyboard>,
        show_mouse_cursor: bool,
        missing_reason: String,
    }

    impl UwpSetupScreen {
        pub fn new(target_dir: &Path) -> Self {
            let facts_source = uwp_resources::discover_facts_source();
            let url_input = uwp_resources::load_saved_facts_url();
            let needs_url = matches!(facts_source, FactsSource::NeedsUrl);
            let focused = if needs_url && url_input.is_empty() {
                ControlId::UrlField
            } else {
                ControlId::Start
            };
            let missing_reason = uwp_resources::check_incomplete(target_dir)
                .unwrap_or_else(|| "Minecraft 26.4.1 resources not found.".into());
            Self {
                target_dir: target_dir.to_path_buf(),
                facts_source,
                url_input,
                url_focused: needs_url && focused == ControlId::UrlField,
                show_url_override: false,
                phase: Phase::Ready,
                progress: ProgressSnapshot::default(),
                worker: None,
                focused,
                osk: None,
                show_mouse_cursor: false,
                missing_reason,
            }
        }

        pub fn is_running(&self) -> bool {
            self.phase == Phase::Running
        }

        pub fn osk_open(&self) -> bool {
            self.osk.is_some()
        }

        pub fn set_mouse_active(&mut self, active: bool) {
            self.show_mouse_cursor = active;
        }

        fn needs_url_ui(&self) -> bool {
            matches!(self.facts_source, FactsSource::NeedsUrl) || self.show_url_override
        }

        fn active_controls(&self) -> Vec<ControlId> {
            match self.phase {
                Phase::Ready | Phase::Failed(_) | Phase::Cancelled => {
                    let mut list = Vec::with_capacity(4);
                    if self.needs_url_ui() {
                        list.push(ControlId::UrlField);
                        list.push(ControlId::OpenOsk);
                    }
                    list.push(ControlId::Start);
                    list.push(ControlId::Quit);
                    list
                }
                Phase::Running => vec![ControlId::Cancel],
                Phase::Done => vec![ControlId::Quit],
            }
        }

        fn ensure_valid_focus(&mut self) {
            let controls = self.active_controls();
            if !controls.contains(&self.focused) {
                self.focused = controls.first().copied().unwrap_or(ControlId::Quit);
            }
            if self.focused != ControlId::UrlField {
                self.url_focused = false;
            }
        }

        /// Polls the background setup worker; returns `true` if UI should redraw.
        pub fn poll_worker(&mut self) -> bool {
            let Some(worker) = &self.worker else {
                return false;
            };
            self.progress = worker.snapshot();
            match worker.try_recv() {
                Ok(TerminalEvent::Completed) => {
                    self.worker = None;
                    self.osk = None;
                    self.url_focused = false;
                    self.facts_source = uwp_resources::discover_facts_source();
                    self.phase = Phase::Done;
                    self.focused = ControlId::Quit;
                    true
                }
                Ok(TerminalEvent::Cancelled) => {
                    self.worker = None;
                    self.phase = Phase::Cancelled;
                    self.facts_source = uwp_resources::discover_facts_source();
                    self.focused = ControlId::Start;
                    true
                }
                Ok(TerminalEvent::Failed(msg)) => {
                    self.worker = None;
                    self.facts_source = uwp_resources::discover_facts_source();
                    if msg.contains(uwp_resources::FACTS_FILENAME)
                        || msg.contains("facts")
                        || msg.contains("URL")
                    {
                        self.show_url_override = true;
                    }
                    self.phase = Phase::Failed(msg);
                    self.focused = ControlId::Start;
                    true
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => true,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.worker = None;
                    self.phase = Phase::Failed("Download worker exited unexpectedly.".into());
                    self.focused = ControlId::Start;
                    true
                }
            }
        }

        fn start_download(&mut self) {
            if self.phase == Phase::Running {
                return;
            }
            self.facts_source = uwp_resources::discover_facts_source();
            let url_arg = if self.needs_url_ui() {
                match uwp_resources::validate_url(&self.url_input) {
                    Ok(valid) => {
                        self.url_input = valid.clone();
                        Some(valid)
                    }
                    Err(err) => {
                        self.phase = Phase::Failed(err);
                        self.focused = ControlId::UrlField;
                        self.url_focused = true;
                        return;
                    }
                }
            } else {
                None
            };
            self.osk = None;
            self.url_focused = false;
            self.phase = Phase::Running;
            self.focused = ControlId::Cancel;
            self.progress = ProgressSnapshot {
                stage_label: "Starting Minecraft 26.4.1 download...".into(),
                detail_line: "Preparing cache and verifying sources...".into(),
                fraction: 0.0,
                ..Default::default()
            };
            self.worker = Some(SetupWorker::start(self.target_dir.clone(), url_arg));
        }

        fn cancel_download(&mut self) {
            if let Some(worker) = &self.worker {
                worker.cancel();
                self.progress.stage_label = "Cancelling download...".into();
                self.progress.detail_line =
                    "Already downloaded valid files remain cached for resume.".into();
            }
        }

        fn step_focus(&mut self, delta: isize) {
            let controls = self.active_controls();
            if controls.is_empty() {
                return;
            }
            let idx = controls
                .iter()
                .position(|&c| c == self.focused)
                .unwrap_or(0) as isize;
            let len = controls.len() as isize;
            let next = ((idx + delta) % len + len) % len;
            self.focused = controls[next as usize];
            self.url_focused = self.focused == ControlId::UrlField;
        }

        fn activate(&mut self, id: ControlId, from_gamepad: bool) -> ScreenCommand {
            match id {
                ControlId::UrlField => {
                    self.focused = ControlId::UrlField;
                    self.url_focused = true;
                    if from_gamepad {
                        self.osk = Some(Keyboard::new(false, false));
                    }
                    ScreenCommand::None
                }
                ControlId::OpenOsk => {
                    self.focused = ControlId::UrlField;
                    self.url_focused = true;
                    self.osk = Some(Keyboard::new(false, false));
                    ScreenCommand::None
                }
                ControlId::Start => {
                    self.start_download();
                    ScreenCommand::None
                }
                ControlId::Cancel => {
                    self.cancel_download();
                    ScreenCommand::None
                }
                ControlId::Quit => {
                    if let Some(worker) = self.worker.take() {
                        worker.cancel();
                    }
                    ScreenCommand::Exit
                }
            }
        }

        /// Handles a controller button press (Xbox WGI).
        pub fn on_pad_button(&mut self, button: PadButton) -> ScreenCommand {
            self.show_mouse_cursor = false;
            self.ensure_valid_focus();
            if let Some(kb) = self.osk.as_mut() {
                if let Some(out) = kb.button(button) {
                    match out {
                        osk::Output::Text(text) => {
                            for ch in text.chars() {
                                if !ch.is_whitespace() && !ch.is_control() && self.url_input.len() < 512 {
                                    self.url_input.push(ch);
                                }
                            }
                        }
                        osk::Output::Backspace => {
                            self.url_input.pop();
                        }
                        osk::Output::Done | osk::Output::Enter => {
                            self.osk = None;
                            if !self.url_input.trim().is_empty() {
                                self.focused = ControlId::Start;
                                self.url_focused = false;
                            }
                        }
                        osk::Output::Close => {
                            self.osk = None;
                        }
                        osk::Output::Complete | osk::Output::Previous | osk::Output::Next => {}
                    }
                }
                return ScreenCommand::None;
            }

            match button {
                PadButton::DPadUp | PadButton::DPadLeft => {
                    self.step_focus(-1);
                    ScreenCommand::None
                }
                PadButton::DPadDown | PadButton::DPadRight => {
                    self.step_focus(1);
                    ScreenCommand::None
                }
                PadButton::South => self.activate(self.focused, true),
                PadButton::East => match self.phase {
                    Phase::Running => {
                        self.cancel_download();
                        ScreenCommand::None
                    }
                    Phase::Done => ScreenCommand::Exit,
                    _ => {
                        self.url_focused = false;
                        ScreenCommand::None
                    }
                },
                PadButton::Start => match self.phase {
                    Phase::Ready | Phase::Failed(_) | Phase::Cancelled => {
                        self.start_download();
                        ScreenCommand::None
                    }
                    Phase::Done => ScreenCommand::Exit,
                    Phase::Running => ScreenCommand::None,
                },
                _ => ScreenCommand::None,
            }
        }

        /// Handles USB keyboard input (navigation + URL editing).
        pub fn on_key_press(
            &mut self,
            code: winit::keyboard::KeyCode,
            text: Option<&str>,
        ) -> ScreenCommand {
            use winit::keyboard::KeyCode;
            self.ensure_valid_focus();

            if self.osk.is_some() {
                if code == KeyCode::Escape {
                    self.osk = None;
                    return ScreenCommand::None;
                }
                if code == KeyCode::Enter {
                    self.osk = None;
                    if !self.url_input.trim().is_empty() {
                        self.focused = ControlId::Start;
                        self.url_focused = false;
                    }
                    return ScreenCommand::None;
                }
            }

            let typing_url = self.needs_url_ui()
                && !matches!(self.phase, Phase::Running | Phase::Done)
                && (self.url_focused || self.focused == ControlId::UrlField);

            if typing_url {
                match code {
                    KeyCode::Backspace => {
                        self.url_input.pop();
                        return ScreenCommand::None;
                    }
                    KeyCode::Escape => {
                        self.url_focused = false;
                        self.focused = ControlId::Start;
                        return ScreenCommand::None;
                    }
                    KeyCode::Enter => {
                        self.url_focused = false;
                        self.start_download();
                        return ScreenCommand::None;
                    }
                    KeyCode::Tab | KeyCode::ArrowDown => {
                        self.step_focus(1);
                        return ScreenCommand::None;
                    }
                    KeyCode::ArrowUp => {
                        self.step_focus(-1);
                        return ScreenCommand::None;
                    }
                    _ => {}
                }
                if let Some(s) = text {
                    let mut consumed = false;
                    for ch in s.chars() {
                        if !ch.is_control() && !ch.is_whitespace() && self.url_input.len() < 512 {
                            self.url_input.push(ch);
                            consumed = true;
                        }
                    }
                    if consumed {
                        return ScreenCommand::None;
                    }
                }
            }

            match code {
                KeyCode::ArrowUp | KeyCode::ArrowLeft => {
                    self.step_focus(-1);
                    ScreenCommand::None
                }
                KeyCode::ArrowDown | KeyCode::ArrowRight | KeyCode::Tab => {
                    self.step_focus(1);
                    ScreenCommand::None
                }
                KeyCode::Enter | KeyCode::Space => self.activate(self.focused, false),
                KeyCode::Escape => match self.phase {
                    Phase::Running => {
                        self.cancel_download();
                        ScreenCommand::None
                    }
                    _ => self.activate(ControlId::Quit, false),
                },
                _ => ScreenCommand::None,
            }
        }

        pub fn on_click(&mut self, ui: &Ui) -> ScreenCommand {
            self.show_mouse_cursor = true;
            self.ensure_valid_focus();
            if self.osk.is_some() {
                self.osk = None;
                return ScreenCommand::None;
            }
            let layout = self.compute_layout(ui);
            if let Some(field) = layout.url_field
                && rect_contains(field, ui.cursor)
            {
                return self.activate(ControlId::UrlField, false);
            }
            if let Some(btn) = layout.buttons.iter().find(|b| rect_contains(b.rect, ui.cursor)) {
                self.focused = btn.id;
                return self.activate(btn.id, false);
            }
            ScreenCommand::None
        }

        fn compute_layout(&self, ui: &Ui) -> SetupLayout {
            let width = SETUP_COLUMN.min(ui.w - 64.0).max(260.0);
            let x = ((ui.w - width) / 2.0).round();

            let mut y = if self.osk.is_some() { 26.0 } else { 54.0 };
            let title_y = y;
            y += TITLE_LINE + 10.0;

            let subtitle_y = y;
            let target_str = self.target_dir.display().to_string();
            let display_reason = if !target_str.is_empty() && self.missing_reason.contains(&target_str) {
                let short_target =
                    shorten_path_middle(ui, Face::Regular, body(), "", &target_str, width);
                self.missing_reason.replace(&target_str, &short_target)
            } else {
                self.missing_reason.clone()
            };
            let info_text = match &self.phase {
                Phase::Done => "All official Minecraft 26.4.1 assets, sounds, fonts, and Horizon tables are ready in LocalState. Restart Horizon Xbox to play.".to_owned(),
                _ => format!(
                    "Missing or incomplete resources ({display_reason}). Download size: ~503 MB from official Mojang servers (resume supported)."
                ),
            };
            let info_lines = wrap_clamped(ui, Face::Regular, body(), &info_text, width);
            y += info_lines.len() as f32 * LINE + 10.0;

            let source_y = y;
            let source_text = format!(
                "Facts table ({}): {}",
                uwp_resources::FACTS_FILENAME,
                self.facts_source.description()
            );
            let source_lines =
                wrap_clamped(ui, Face::Regular, ui_theme::small(), &source_text, width);
            y += source_lines.len() as f32 * SMALL_LINE + 14.0;

            let mut url_field = None;
            let mut url_label_y = None;
            if self.needs_url_ui() && !matches!(self.phase, Phase::Running | Phase::Done) {
                url_label_y = Some(y);
                y += SMALL_LINE + 6.0;
                url_field = Some([x, y, width, FIELD_HEIGHT]);
                y += FIELD_HEIGHT + 12.0;
            }

            let progress_y = if matches!(self.phase, Phase::Running | Phase::Done) {
                let py = y;
                y += LINE + 8.0 + BAR_HEIGHT + 8.0 + SMALL_LINE + 16.0;
                Some(py)
            } else {
                None
            };

            let banner_lines = match &self.phase {
                Phase::Failed(err) => Some((
                    ERROR_PLATE,
                    ERROR_TEXT,
                    wrap_clamped(
                        ui,
                        Face::Medium,
                        ui_theme::small(),
                        &format!("{err}  (Cached files are kept — press Retry to resume.)"),
                        width - 24.0,
                    ),
                )),
                Phase::Cancelled => Some((
                    ERROR_PLATE,
                    ERROR_TEXT,
                    wrap_clamped(
                        ui,
                        Face::Medium,
                        ui_theme::small(),
                        "Download cancelled. Already downloaded valid files stay cached — press Retry Download to resume.",
                        width - 24.0,
                    ),
                )),
                Phase::Done => Some((
                    GREEN_PLATE,
                    GREEN_TEXT,
                    wrap_clamped(
                        ui,
                        Face::Medium,
                        body(),
                        "Done! Restart Horizon Xbox to play Minecraft 26.4.1.",
                        width - 24.0,
                    ),
                )),
                _ => None,
            };

            let banner_rect = banner_lines.as_ref().map(|(_, _, lines)| {
                let h = lines.len() as f32 * LINE + 16.0;
                let r = [x, y, width, h];
                y += h + 16.0;
                r
            });

            let h = control();
            let mut buttons = Vec::new();
            let mut bx = x;
            let push_btn = |buttons: &mut Vec<SetupButton>,
                            bx: &mut f32,
                            by: &mut f32,
                            id: ControlId,
                            label: &str,
                            primary: bool| {
                let w = (ui.measure(Face::Medium, button_text(), label) + 38.0).round();
                if *bx > x && *bx + w > x + width {
                    *bx = x;
                    *by += h + 10.0;
                }
                buttons.push(SetupButton {
                    id,
                    label: label.to_owned(),
                    rect: [*bx, *by, w, h],
                    primary,
                });
                *bx += w + BUTTON_GAP;
            };

            let mut by = y;
            match self.phase {
                Phase::Ready => {
                    if self.needs_url_ui() {
                        push_btn(
                            &mut buttons,
                            &mut bx,
                            &mut by,
                            ControlId::OpenOsk,
                            "On-Screen Keyboard",
                            false,
                        );
                    }
                    push_btn(
                        &mut buttons,
                        &mut bx,
                        &mut by,
                        ControlId::Start,
                        "Download & Prepare 26.4.1",
                        true,
                    );
                    push_btn(&mut buttons, &mut bx, &mut by, ControlId::Quit, "Quit", false);
                }
                Phase::Failed(_) | Phase::Cancelled => {
                    if self.needs_url_ui() {
                        push_btn(
                            &mut buttons,
                            &mut bx,
                            &mut by,
                            ControlId::OpenOsk,
                            "On-Screen Keyboard",
                            false,
                        );
                    }
                    push_btn(
                        &mut buttons,
                        &mut bx,
                        &mut by,
                        ControlId::Start,
                        "Retry Download",
                        true,
                    );
                    push_btn(&mut buttons, &mut bx, &mut by, ControlId::Quit, "Quit", false);
                }
                Phase::Running => {
                    push_btn(
                        &mut buttons,
                        &mut bx,
                        &mut by,
                        ControlId::Cancel,
                        "Cancel",
                        false,
                    );
                }
                Phase::Done => {
                    push_btn(
                        &mut buttons,
                        &mut bx,
                        &mut by,
                        ControlId::Quit,
                        "Exit (Restart Horizon Xbox)",
                        true,
                    );
                }
            }
            let footer_y = by + h + 20.0;
            let target_line = shorten_path_middle(
                ui,
                Face::Regular,
                ui_theme::small(),
                "Target folder: ",
                &target_str,
                width,
            );
            let hints = if self.osk.is_some() {
                "On-Screen Keyboard active: D-Pad Move   A Type   X Delete   LB/RB Symbols   Start Done   B Close"
            } else {
                "Controls: D-Pad / Stick Navigate   A Select   B Back / Cancel   Keyboard & USB Mouse supported"
            };
            let hint_lines = wrap_clamped(ui, Face::Regular, ui_theme::small(), hints, width);

            SetupLayout {
                x,
                width,
                title_y,
                subtitle_y,
                info_lines,
                source_y,
                source_lines,
                url_label_y,
                url_field,
                progress_y,
                banner_rect,
                banner_lines,
                buttons,
                footer_y,
                target_line,
                hint_lines,
            }
        }

        pub fn draw(&self, ui: &mut Ui) {
            let layout = self.compute_layout(ui);
            ui.rounded(0.0, 0.0, ui.w, ui.h, 0.0, color::bg());

            let title = if self.phase == Phase::Done {
                "Minecraft 26.4.1 Resources Ready"
            } else {
                "Download Minecraft 26.4.1 Resources"
            };
            ui.text_line(
                Face::SemiBold,
                title_size(),
                TITLE_LINE,
                layout.x,
                layout.title_y,
                color::text(),
                title,
            );

            let mut iy = layout.subtitle_y;
            for line in &layout.info_lines {
                ui.text_line(
                    Face::Regular,
                    body(),
                    LINE,
                    layout.x,
                    iy,
                    color::text(),
                    line,
                );
                iy += LINE;
            }

            let mut sy = layout.source_y;
            for line in &layout.source_lines {
                ui.text_line(
                    Face::Regular,
                    ui_theme::small(),
                    SMALL_LINE,
                    layout.x,
                    sy,
                    color::muted(),
                    line,
                );
                sy += SMALL_LINE;
            }

            if let (Some(label_y), Some(field)) = (layout.url_label_y, layout.url_field) {
                ui.text_line(
                    Face::Medium,
                    ui_theme::small(),
                    SMALL_LINE,
                    layout.x,
                    label_y,
                    color::text(),
                    "Facts archive URL (press A for On-Screen Keyboard, or type on USB keyboard):",
                );
                let hovered = self.show_mouse_cursor && rect_contains(field, ui.cursor);
                let is_focused = self.focused == ControlId::UrlField || self.url_focused;
                let bg = if is_focused || hovered {
                    color::hover()
                } else {
                    color::raised()
                };
                ui.rounded(field[0], field[1], field[2], field[3], ui_theme::radius(), bg);
                ui.border(
                    field[0],
                    field[1],
                    field[2],
                    field[3],
                    ui_theme::radius(),
                    if is_focused {
                        color::accent()
                    } else {
                        color::border()
                    },
                );
                let (shown, ink) = if self.url_input.is_empty() {
                    (
                        "https://example.com/horizon-facts-26.4.1.zip".to_owned(),
                        color::muted(),
                    )
                } else if is_focused {
                    (format!("{}|", self.url_input), color::text())
                } else {
                    (self.url_input.clone(), color::text())
                };
                let max_text_w = (field[2] - 20.0).max(40.0);
                let shown = clip_left_to_fit(ui, Face::Mono, ui_theme::small(), &shown, max_text_w);
                ui.text_line(
                    Face::Mono,
                    ui_theme::small(),
                    field[3],
                    field[0] + 10.0,
                    field[1],
                    ink,
                    &shown,
                );
            }

            if let Some(py) = layout.progress_y {
                let pct = (self.progress.fraction.clamp(0.0, 1.0) * 100.0).round() as u32;
                let pct_text = format!("{pct}%");
                let pct_w = ui.measure(Face::Mono, body(), &pct_text);
                let stage_max_w = (layout.width - pct_w - 12.0).max(40.0);
                let stage_text = clip_right_to_fit(
                    ui,
                    Face::Medium,
                    body(),
                    &self.progress.stage_label,
                    stage_max_w,
                );
                ui.text_line(
                    Face::Medium,
                    body(),
                    LINE,
                    layout.x,
                    py,
                    color::text(),
                    &stage_text,
                );
                ui.text_line(
                    Face::Mono,
                    body(),
                    LINE,
                    layout.x + layout.width - pct_w,
                    py,
                    color::accent(),
                    &pct_text,
                );

                let bar_y = py + LINE + 8.0;
                ui.rounded(
                    layout.x,
                    bar_y,
                    layout.width,
                    BAR_HEIGHT,
                    BAR_HEIGHT / 2.0,
                    color::raised(),
                );
                let fill_w = (layout.width * self.progress.fraction.clamp(0.0, 1.0)).round();
                if fill_w >= 4.0 {
                    ui.rounded(
                        layout.x,
                        bar_y,
                        fill_w.min(layout.width),
                        BAR_HEIGHT,
                        BAR_HEIGHT / 2.0,
                        if self.phase == Phase::Done {
                            GREEN_TEXT
                        } else {
                            color::accent()
                        },
                    );
                }

                let detail_y = bar_y + BAR_HEIGHT + 8.0;
                let detail = clip_right_to_fit(
                    ui,
                    Face::Mono,
                    ui_theme::small(),
                    &self.progress.detail_line,
                    layout.width,
                );
                ui.text_line(
                    Face::Mono,
                    ui_theme::small(),
                    SMALL_LINE,
                    layout.x,
                    detail_y,
                    color::muted(),
                    &detail,
                );
            }

            if let (Some(rect), Some((plate, ink, lines))) =
                (layout.banner_rect, &layout.banner_lines)
            {
                ui.rounded(rect[0], rect[1], rect[2], rect[3], ui_theme::radius(), *plate);
                let mut by = rect[1] + 8.0;
                for line in lines {
                    ui.text_line(
                        Face::Medium,
                        if self.phase == Phase::Done {
                            body()
                        } else {
                            ui_theme::small()
                        },
                        LINE,
                        rect[0] + 12.0,
                        by,
                        *ink,
                        line,
                    );
                    by += LINE;
                }
            }

            for btn in &layout.buttons {
                let hovered = self.show_mouse_cursor && rect_contains(btn.rect, ui.cursor);
                let is_focused = self.focused == btn.id && self.osk.is_none();
                let (plate, ink) = match (btn.primary, hovered || is_focused) {
                    (true, false) => (color::accent(), color::on_accent()),
                    (true, true) => (color::with_alpha(color::accent(), 0.88), color::on_accent()),
                    (false, false) => (color::raised(), color::text()),
                    (false, true) => (color::hover(), color::text()),
                };
                let [bx, by, bw, bh] = btn.rect;
                ui.rounded(bx, by, bw, bh, bh / 2.0, plate);
                if is_focused {
                    ui.border(bx - 2.0, by - 2.0, bw + 4.0, bh + 4.0, (bh + 4.0) / 2.0, FOCUS_RING);
                }
                let lw = ui.measure(Face::Medium, button_text(), &btn.label);
                let lx = bx + ((bw - lw) / 2.0).round();
                ui.text_line(Face::Medium, button_text(), bh, lx, by, ink, &btn.label);
            }

            ui.text_line(
                Face::Regular,
                ui_theme::small(),
                SMALL_LINE,
                layout.x,
                layout.footer_y,
                color::muted(),
                &layout.target_line,
            );

            let mut hy = layout.footer_y + SMALL_LINE + 6.0;
            for line in &layout.hint_lines {
                ui.text_line(
                    Face::Regular,
                    ui_theme::small(),
                    SMALL_LINE,
                    layout.x,
                    hy,
                    color::muted(),
                    line,
                );
                hy += SMALL_LINE;
            }

            if let Some(kb) = &self.osk {
                let glyphs = Glyphs::of(&PadSettings::default(), GlyphStyle::Xbox);
                kb.draw(ui, false, glyphs);
            }

            // Software mouse cursor (Xbox Game mode may hide the system CoreCursor).
            if self.show_mouse_cursor {
                let (cx, cy) = ui.cursor;
                ui.rounded(cx - 1.0, cy - 1.0, 12.0, 12.0, 6.0, 0xCC00_0000);
                ui.rounded(cx + 1.0, cy + 1.0, 8.0, 8.0, 4.0, 0xFFFF_FFFF);
            }
        }
    }

    struct SetupButton {
        id: ControlId,
        label: String,
        rect: [f32; 4],
        primary: bool,
    }

    struct SetupLayout {
        x: f32,
        width: f32,
        title_y: f32,
        subtitle_y: f32,
        info_lines: Vec<String>,
        source_y: f32,
        source_lines: Vec<String>,
        url_label_y: Option<f32>,
        url_field: Option<[f32; 4]>,
        progress_y: Option<f32>,
        banner_rect: Option<[f32; 4]>,
        banner_lines: Option<(u32, u32, Vec<String>)>,
        buttons: Vec<SetupButton>,
        footer_y: f32,
        target_line: String,
        hint_lines: Vec<String>,
    }

    fn rect_contains(r: [f32; 4], (cx, cy): (f32, f32)) -> bool {
        cx >= r[0] && cx < r[0] + r[2] && cy >= r[1] && cy < r[1] + r[3]
    }

    fn clip_left_to_fit(ui: &Ui, face: Face, size: f32, text: &str, max_w: f32) -> String {
        if ui.measure(face, size, text) <= max_w {
            return text.to_owned();
        }
        let chars: Vec<char> = text.chars().collect();
        for start in 1..chars.len() {
            let tail: String = std::iter::once('…')
                .chain(chars[start..].iter().copied())
                .collect();
            if ui.measure(face, size, &tail) <= max_w {
                return tail;
            }
        }
        "…".into()
    }

    fn clip_right_to_fit(ui: &Ui, face: Face, size: f32, text: &str, max_w: f32) -> String {
        if ui.measure(face, size, text) <= max_w {
            return text.to_owned();
        }
        let chars: Vec<char> = text.chars().collect();
        for end in (1..chars.len()).rev() {
            let head: String = chars[..end]
                .iter()
                .copied()
                .chain(std::iter::once('…'))
                .collect();
            if ui.measure(face, size, &head) <= max_w {
                return head;
            }
        }
        "…".into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hud::{HudAtlas, HudBatch};

    /// A Ui over a `size` window at GUI scale 1, the cursor at `cursor` pixels.
    fn with_ui<R>(size: [u32; 2], cursor: (f32, f32), f: impl FnOnce(&mut Ui) -> R) -> R {
        // Fonts cache glyphs internally, so reuse the atlas only on this test thread.
        // Window size and cursor still belong to a fresh batch for every call.
        thread_local! {
            static ATLAS: HudAtlas = HudAtlas::build(
                &horizon_assets::resource_source::ResourceSource::directory(
                    std::path::Path::new("/nonexistent/horizon-test-assets").to_owned(),
                ),
            ).unwrap();
        }
        ATLAS.with(|atlas| {
            let mut batch = HudBatch::scratch(size);
            let cursor = (cursor.0 / batch.scale, cursor.1 / batch.scale);
            let mut ui = Ui::new(atlas, &mut batch, cursor);
            f(&mut ui)
        })
    }

    /// A hook's answer, with the game's own Horizon strings and another page.
    const GET: GetTheGame = GetTheGame {
        address: "https://example.org/get",
        title: "horizon.get_the_game.title",
        paragraphs: &[
            "horizon.get_the_game.about",
            "horizon.get_the_game.minecraft",
            "horizon.get_the_game.download",
        ],
        button: "horizon.get_the_game.button",
    };

    /// The screen in English, every key it asks for there.
    fn screen(get: Option<GetTheGame>) -> NoResources {
        let (screen, missed) = lang::scoped(lang::Language::load(&[], "en_us"), || {
            NoResources::new(std::path::Path::new(".local/horizon-client/26.3"), get)
        });
        assert_eq!(missed, Vec::<String>::new());
        screen
    }

    #[test]
    fn without_a_hook_it_names_no_site_and_opens_no_page() {
        let screen = screen(None);
        let all = [&screen.title, &screen.looked_in]
            .into_iter()
            .chain(&screen.paragraphs)
            .chain(screen.buttons.iter().map(|(label, _)| label));
        for text in all {
            assert!(!text.to_lowercase().contains("playhorizon"), "{text}");
            assert!(!text.contains("launcher"), "{text}");
        }
        assert!(screen.paragraphs[0].contains("horizon-prepare --prepare"));
        assert_eq!(
            screen.buttons,
            [("Quit".to_owned(), Action::Quit)],
            "only Quit"
        );
    }

    #[test]
    fn a_hook_gives_the_text_and_the_page() {
        let screen = screen(Some(GET));
        assert_eq!(screen.title, "Start Horizon from the launcher");
        assert_eq!(
            screen.paragraphs[2],
            "Download the launcher at example.org/get, then press Play there."
        );
        assert_eq!(
            screen.buttons[0],
            (
                "Download the launcher".to_owned(),
                Action::Open("https://example.org/get")
            )
        );
    }

    #[test]
    fn the_buttons_are_where_they_are_drawn() {
        let screen = screen(Some(GET));
        for size in [[1280, 720], [800, 600], [2560, 1440]] {
            let (open, quit, density) = with_ui(size, (0.0, 0.0), |ui| {
                let layout = screen.layout(ui);
                let center = |b: &Button| (b.x + b.w / 2.0, b.y + control() / 2.0);
                (
                    center(&layout.buttons[0]),
                    center(&layout.buttons[1]),
                    ui.density,
                )
            });
            let at = |p: (f32, f32)| (p.0 * density, p.1 * density);
            assert_eq!(
                with_ui(size, at(open), |ui| screen.click(ui)),
                Some(Action::Open(GET.address)),
                "{size:?}"
            );
            assert_eq!(
                with_ui(size, at(quit), |ui| screen.click(ui)),
                Some(Action::Quit)
            );
            assert_eq!(with_ui(size, (1.0, 1.0), |ui| screen.click(ui)), None);
            // Everything fits in the window.
            with_ui(size, (0.0, 0.0), |ui| {
                let layout = screen.layout(ui);
                let last = layout.buttons.last().unwrap();
                assert!(
                    last.x + last.w <= ui.w && last.y + control() <= ui.h,
                    "{size:?}"
                );
            });
        }
    }

    #[test]
    fn scaled_draw_and_click_agree() {
        let screen = screen(Some(GET));
        let atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
            std::path::PathBuf::from("/nonexistent/horizon-test-assets"),
        ))
        .unwrap();
        for unicode in [false, true] {
            let settings = crate::hud::GuiScale {
                requested: 3,
                unicode,
            };
            let mut draw = HudBatch::new([960, 720], settings);
            assert_eq!(draw.scale, if unicode { 4.0 } else { 3.0 });
            let mut ui = Ui::new(&atlas, &mut draw, (0.0, 0.0));
            let layout = screen.layout(&ui);
            let button = &layout.buttons[0];
            let physical = (
                (button.x + button.w / 2.0) * ui.density,
                (button.y + control() / 2.0) * ui.density,
            );
            screen.draw(&mut ui);
            let mut hit = HudBatch::new([960, 720], settings);
            let cursor = (physical.0 / hit.scale, physical.1 / hit.scale);
            let ui = Ui::new(&atlas, &mut hit, cursor);
            assert_eq!(screen.click(&ui), Some(Action::Open(GET.address)));
        }
    }

    #[test]
    fn text_wraps_within_the_column_and_keeps_every_word() {
        let screen = screen(Some(GET));
        with_ui([1280, 720], (0.0, 0.0), |ui| {
            for paragraph in &screen.paragraphs {
                let lines = wrap(ui, Face::Regular, body(), paragraph, 300.0);
                assert!(lines.len() > 1, "{paragraph}");
                for line in &lines {
                    assert!(ui.measure(Face::Regular, body(), line) <= 300.0, "{line}");
                }
                assert_eq!(&lines.join(" "), paragraph);
            }
        });
    }

    #[test]
    fn uwp_target_folder_and_paths_fit_within_1080p_and_1440p() {
        let long_uwp_path = r"Q:\Users\UserMgr0\AppData\Local\Packages\HorizonRust.XboxDevMode_1234567890abc\LocalState\resources\26.4.1";
        for size in [[1920, 1080], [2560, 1440], [1280, 720], [800, 600]] {
            with_ui(size, (0.0, 0.0), |ui| {
                let col_w = 680.0_f32.min(ui.w - 64.0).max(260.0);
                let narrow_w = 340.0_f32;

                // Middle-shortening at full column width and narrow width fits strictly inside bounds
                // and keeps both the drive root and the destination suffix.
                for max_w in [col_w, narrow_w] {
                    let shown = shorten_path_middle(
                        ui,
                        Face::Regular,
                        ui_theme::small(),
                        "Target folder: ",
                        long_uwp_path,
                        max_w,
                    );
                    assert!(
                        ui.measure(Face::Regular, ui_theme::small(), &shown) <= max_w,
                        "{size:?} max_w={max_w}: {shown}"
                    );
                    assert!(shown.starts_with(r"Target folder: Q:\"), "{shown}");
                    assert!(shown.ends_with(r"LocalState\resources\26.4.1"), "{shown}");
                    if ui.measure(
                        Face::Regular,
                        ui_theme::small(),
                        &format!("Target folder: {long_uwp_path}"),
                    ) > max_w
                    {
                        assert!(shown.contains("..."), "{shown}");
                    }
                }

                // Unbroken paths inside paragraphs wrap cleanly inside the column width.
                let para = format!(
                    "Missing or incomplete resources (Missing horizon-resources.json in {long_uwp_path})."
                );
                let lines = wrap_clamped(ui, Face::Regular, body(), &para, col_w);
                for line in &lines {
                    assert!(
                        ui.measure(Face::Regular, body(), line) <= col_w,
                        "{size:?}: overflowed line: {line}"
                    );
                }
            });
        }
    }
}

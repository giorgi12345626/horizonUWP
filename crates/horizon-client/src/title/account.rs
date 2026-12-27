//! In-game Account screen for Xbox UWP:
//! - Microsoft Device Code Flow (`microsoft.com/link`) with large TV-readable code,
//!   status indicator, countdown, and Cancel button (no system browser launch).
//! - Seamless switching between licensed Microsoft account and Offline nickname mode,
//!   plus Sign Out and optional Azure Client ID setup (`LocalState/msa_client_id.txt`).

use super::*;
use crate::uwp_auth::{self, BackgroundStatus, SignInWorker, WorkerEvent};
use std::time::{SystemTime, UNIX_EPOCH};

pub(super) const OFFLINE_NAME_FIELD: crate::clipboard::FieldId = ("account.offline-name", 0);
pub(super) const CLIENT_ID_FIELD: crate::clipboard::FieldId = ("account.client-id", 0);

// Button IDs unique within Mode::Account (below ADDED_BUTTON_BASE = 128).
pub(super) const BTN_SIGN_IN_MS: u8 = 110;
pub(super) const BTN_USE_MS: u8 = 111;
pub(super) const BTN_SIGN_OUT_MS: u8 = 112;
pub(super) const BTN_USE_OFFLINE: u8 = 113;
pub(super) const BTN_CLIENT_ID_SCREEN: u8 = 114;
pub(super) const BTN_BACK: u8 = 115;
pub(super) const BTN_CANCEL_FLOW: u8 = 116;
pub(super) const BTN_RETRY_FLOW: u8 = 117;
pub(super) const BTN_SAVE_CLIENT_ID_AND_SIGN_IN: u8 = 118;
pub(super) const BTN_SAVE_CLIENT_ID: u8 = 119;

const CYAN: u32 = 0xFF55_FFFF;
const YELLOW: u32 = 0xFFFF_FF55;
const LIGHT_GRAY: u32 = 0xFFCC_CCCC;
const DARK_GRAY: u32 = 0xFF99_9999;
const GREEN_ARGB: u32 = 0xFF55_FF55;
const RED_ARGB: u32 = 0xFFFF_5555;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Page {
    Overview,
    DeviceCode,
    ClientId,
}

#[derive(Clone, Debug)]
pub struct State {
    pub page: Page,
    pub offline_input: String,
    pub offline_focused: bool,
    pub client_id_input: String,
    pub client_id_focused: bool,
    pub saved_ms_name: Option<String>,
    pub saved_ms_uuid: Option<String>,
    pub has_client_id: bool,
    pub status_message: Option<String>,
    pub error_message: Option<String>,
    /// Device Code Flow live state
    pub user_code: Option<String>,
    pub verification_uri: String,
    pub expires_at: Option<u64>,
    pub flow_stage: String,
    pub flow_busy: bool,
}

impl State {
    pub fn open() -> Self {
        let dir = uwp_auth::account_dir();
        let cache = uwp_auth::load_cache(&dir);
        let offline_input = crate::offline_name::load_or_create(&dir);
        let client_id = uwp_auth::client_id(&dir);
        let (status_message, error_message) = match uwp_auth::background_status() {
            BackgroundStatus::Refreshing => (Some("Refreshing Microsoft session...".into()), None),
            BackgroundStatus::NeedsReauth(m) => (None, Some(m)),
            BackgroundStatus::Error(m) => (None, Some(m)),
            _ => (None, None),
        };
        Self {
            page: Page::Overview,
            offline_input,
            offline_focused: false,
            client_id_input: client_id.clone().unwrap_or_default(),
            client_id_focused: false,
            saved_ms_name: cache.microsoft.as_ref().map(|a| a.name.clone()),
            saved_ms_uuid: cache.microsoft.as_ref().map(|a| a.uuid.clone()),
            has_client_id: client_id.is_some(),
            status_message,
            error_message,
            user_code: None,
            verification_uri: "microsoft.com/link".into(),
            expires_at: None,
            flow_stage: String::new(),
            flow_busy: false,
        }
    }

    pub fn refresh_disk_info(&mut self) {
        let dir = uwp_auth::account_dir();
        let cache = uwp_auth::load_cache(&dir);
        self.saved_ms_name = cache.microsoft.as_ref().map(|a| a.name.clone());
        self.saved_ms_uuid = cache.microsoft.as_ref().map(|a| a.uuid.clone());
        self.has_client_id = uwp_auth::client_id(&dir).is_some();
    }

    pub fn screen_hash(&self) -> u8 {
        match self.page {
            Page::Overview => 0,
            Page::DeviceCode => 1,
            Page::ClientId => 2,
        }
    }
}

/// Short label for the Main Title screen's Account button on Xbox UWP.
pub(super) fn main_button_label() -> String {
    if let Some(session) = crate::auth::current() {
        return format!("Account: {} [Microsoft]", session.name);
    }
    if matches!(uwp_auth::background_status(), BackgroundStatus::Refreshing) {
        return "Account: Refreshing Microsoft...".into();
    }
    let dir = uwp_auth::account_dir();
    let nick = crate::offline_name::kept(&dir).unwrap_or_else(|| "Offline".into());
    format!("Account: {nick} [Offline]")
}

/// Top-right status badge drawn on the Main Title screen on Xbox UWP.
pub(super) fn draw_main_badge(atlas: &HudAtlas, batch: &mut HudBatch, w: f32) {
    let (text, color) = if let Some(session) = crate::auth::current() {
        (format!("Microsoft: {}", session.name), GREEN_ARGB)
    } else if matches!(uwp_auth::background_status(), BackgroundStatus::Refreshing) {
        ("Microsoft: Refreshing...".into(), YELLOW)
    } else {
        let dir = uwp_auth::account_dir();
        let nick = crate::offline_name::kept(&dir).unwrap_or_else(|| "Player".into());
        (format!("Offline: {nick}"), LIGHT_GRAY)
    };
    let tw = HudBatch::text_width(atlas, &text).ceil();
    let pad_x = 5.0;
    let bx = (w - tw - pad_x * 2.0 - 4.0).max(2.0);
    let by = 4.0;
    batch.fill(atlas, bx, by, tw + pad_x * 2.0, 14.0, rgba(0, 0, 0, 145));
    batch.text(atlas, &text, bx + pad_x, by + 3.0, color, true);
}

pub(super) fn offline_field_rect(w: f32, h: f32) -> [f32; 4] {
    let cx = (w.ceil() / 2.0).floor();
    let top = overview_top(h);
    [cx - 150.0, top + 114.0, 168.0, 20.0]
}

pub(super) fn client_id_field_rect(w: f32, h: f32) -> [f32; 4] {
    let cx = (w.ceil() / 2.0).floor();
    let top = ((h.ceil() - 150.0) / 2.0).floor().max(32.0);
    [cx - 140.0, top + 58.0, 280.0, 20.0]
}

fn overview_top(h: f32) -> f32 {
    ((h.ceil() - 186.0) / 2.0).floor().max(26.0)
}

pub(super) fn focused_rect(state: &State, (w, h): (f32, f32)) -> Option<[f32; 4]> {
    match state.page {
        Page::Overview if state.offline_focused => Some(offline_field_rect(w, h)),
        Page::ClientId if state.client_id_focused => Some(client_id_field_rect(w, h)),
        _ => None,
    }
}

pub(super) fn caret_field(
    state: &mut State,
) -> Option<(crate::clipboard::FieldId, &mut String, usize)> {
    match state.page {
        Page::Overview if state.offline_focused => {
            Some((OFFLINE_NAME_FIELD, &mut state.offline_input, 16))
        }
        Page::ClientId if state.client_id_focused => {
            Some((CLIENT_ID_FIELD, &mut state.client_id_input, 64))
        }
        _ => None,
    }
}

pub(super) fn blur_fields(state: &mut State) {
    state.offline_focused = false;
    state.client_id_focused = false;
}

pub(super) fn buttons(w: f32, h: f32, state: &State) -> Vec<Button> {
    let (w, h) = (w.ceil(), h.ceil());
    let cx = (w / 2.0).floor();
    let b = |x: f32, y: f32, bw: f32, label: &str, enabled: bool, id: u8| Button {
        x,
        y,
        w: bw,
        label: label.into(),
        label_key: None,
        enabled,
        id,
        agent_id: None,
        icon: None,
        trailing: None,
        action: None,
    };

    match state.page {
        Page::Overview => {
            let top = overview_top(h);
            let active_ms = crate::auth::current().is_some();
            let mut out = Vec::new();
            let ms_y = top + 72.0;
            if state.saved_ms_name.is_some() {
                let primary_label = if active_ms {
                    "Refresh MS Token"
                } else {
                    "Use Microsoft"
                };
                out.push(
                    b(cx - 150.0, ms_y, 126.0, primary_label, !state.flow_busy, BTN_USE_MS)
                        .identified("account-use-ms"),
                );
                out.push(
                    b(cx - 20.0, ms_y, 82.0, "Re-sign in", !state.flow_busy, BTN_SIGN_IN_MS)
                        .identified("account-resign-ms"),
                );
                out.push(
                    b(cx + 66.0, ms_y, 84.0, "Sign Out", !state.flow_busy, BTN_SIGN_OUT_MS)
                        .identified("account-sign-out"),
                );
            } else {
                out.push(
                    b(
                        cx - 150.0,
                        ms_y,
                        204.0,
                        "Sign in with Microsoft",
                        !state.flow_busy,
                        BTN_SIGN_IN_MS,
                    )
                    .identified("account-sign-in-ms"),
                );
                out.push(
                    b(
                        cx + 58.0,
                        ms_y,
                        92.0,
                        "Client ID...",
                        !state.flow_busy,
                        BTN_CLIENT_ID_SCREEN,
                    )
                    .identified("account-client-id"),
                );
            }

            let off_y = top + 114.0;
            let nick_valid = crate::offline_name::is_valid(state.offline_input.trim());
            out.push(
                b(
                    cx + 22.0,
                    off_y,
                    128.0,
                    "Use Offline Nick",
                    nick_valid && !state.flow_busy,
                    BTN_USE_OFFLINE,
                )
                .identified("account-use-offline"),
            );

            let footer_y = (top + 158.0).min(h - 28.0);
            if state.saved_ms_name.is_some() {
                out.push(
                    b(
                        cx - 150.0,
                        footer_y,
                        110.0,
                        "Client ID...",
                        !state.flow_busy,
                        BTN_CLIENT_ID_SCREEN,
                    )
                    .identified("account-client-id"),
                );
                out.push(
                    b(
                        cx - 34.0,
                        footer_y,
                        184.0,
                        &lang::get_or("gui.done", "Done"),
                        true,
                        BTN_BACK,
                    )
                    .identified("account-done")
                    .does(crate::widgets::Action::Back),
                );
            } else {
                out.push(
                    b(
                        cx - 100.0,
                        footer_y,
                        200.0,
                        &lang::get_or("gui.done", "Done"),
                        true,
                        BTN_BACK,
                    )
                    .identified("account-done")
                    .does(crate::widgets::Action::Back),
                );
            }
            out
        }
        Page::DeviceCode => {
            let footer_y = (h - 34.0).max(180.0);
            if state.error_message.is_some() && !state.flow_busy {
                vec![
                    b(cx - 154.0, footer_y, 150.0, "Try Again", true, BTN_RETRY_FLOW)
                        .identified("account-retry"),
                    b(
                        cx + 4.0,
                        footer_y,
                        150.0,
                        &lang::get_or("gui.cancel", "Cancel"),
                        true,
                        BTN_CANCEL_FLOW,
                    )
                    .identified("account-cancel")
                    .does(crate::widgets::Action::Back),
                ]
            } else {
                vec![
                    b(
                        cx - 100.0,
                        footer_y,
                        200.0,
                        &lang::get_or("gui.cancel", "Cancel"),
                        true,
                        BTN_CANCEL_FLOW,
                    )
                    .identified("account-cancel")
                    .does(crate::widgets::Action::Back),
                ]
            }
        }
        Page::ClientId => {
            let top = ((h - 150.0) / 2.0).floor().max(32.0);
            let btn_y = top + 90.0;
            let trimmed = state.client_id_input.trim();
            let valid = !trimmed.is_empty()
                && trimmed.len() <= 64
                && trimmed
                    .bytes()
                    .all(|ch| ch.is_ascii_alphanumeric() || ch == b'-');
            vec![
                b(
                    cx - 140.0,
                    btn_y,
                    136.0,
                    "Save & Sign In",
                    valid,
                    BTN_SAVE_CLIENT_ID_AND_SIGN_IN,
                )
                .identified("account-save-signin"),
                b(cx + 4.0, btn_y, 136.0, "Save Only", valid, BTN_SAVE_CLIENT_ID)
                    .identified("account-save-cid"),
                b(
                    cx - 100.0,
                    btn_y + 28.0,
                    200.0,
                    &lang::get_or("gui.back", "Back"),
                    true,
                    BTN_CANCEL_FLOW,
                )
                .identified("account-cid-back")
                .does(crate::widgets::Action::Back),
            ]
        }
    }
}

/// Draw text centered horizontally at `y`, scaled by `scale` around `(center_x, y)`.
fn draw_centered_scaled(
    atlas: &HudAtlas,
    batch: &mut HudBatch,
    text: &str,
    y: f32,
    scale: f32,
    color: u32,
) {
    let w = batch.width.ceil();
    let tw = HudBatch::text_width(atlas, text);
    let cx = (w / 2.0).floor();
    let start = batch.vertices.len();
    batch.text(atlas, text, -(tw / 2.0), 0.0, color, true);
    for v in &mut batch.vertices[start..] {
        v.pos[0] = cx + v.pos[0] * scale;
        v.pos[1] = y + v.pos[1] * scale;
    }
}

fn format_display_uri(uri: &str) -> &str {
    uri.strip_prefix("https://www.")
        .or_else(|| uri.strip_prefix("https://"))
        .or_else(|| uri.strip_prefix("http://"))
        .unwrap_or(uri)
}

fn format_code_spaced(code: &str) -> String {
    if code.len() == 8 && code.chars().all(|c| c.is_ascii_alphanumeric()) {
        format!("{} - {}", &code[..4], &code[4..])
    } else {
        code.to_owned()
    }
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

pub(super) fn draw(
    atlas: &HudAtlas,
    batch: &mut HudBatch,
    caret: &mut crate::ui::Caret,
    started: std::time::Instant,
    cursor: (f32, f32),
    state: &State,
    phases: &mut dyn FnMut(crate::screen_draw::RenderPhase, &mut HudBatch),
) {
    let (w, h) = (batch.width.ceil(), batch.height.ceil());
    let cx = (w / 2.0).floor();
    crate::ui::menu_background(batch, atlas, 0.0, 0.0, w, h, false);
    phases(crate::screen_draw::RenderPhase::Background, batch);

    match state.page {
        Page::Overview => {
            let top = overview_top(h);
            centered(atlas, batch, "Account & Sign-In", (top - 18.0).max(8.0), u32::MAX);

            // Active status card
            let card_x = cx - 150.0;
            let card_y = top;
            let card_w = 300.0;
            let card_h = 54.0;
            batch.fill(
                atlas,
                card_x - 1.0,
                card_y - 1.0,
                card_w + 2.0,
                card_h + 2.0,
                rgba(160, 160, 160, 200),
            );
            batch.fill(atlas, card_x, card_y, card_w, card_h, rgba(16, 20, 28, 220));

            if let Some(session) = crate::auth::current() {
                batch.text(
                    atlas,
                    "Mode: Microsoft Account (Online & Skins)",
                    card_x + 8.0,
                    card_y + 7.0,
                    GREEN_ARGB,
                    true,
                );
                batch.text(
                    atlas,
                    &format!("Player: {}", session.name),
                    card_x + 8.0,
                    card_y + 20.0,
                    u32::MAX,
                    true,
                );
                let uuid_str = horizon_protocol::crypto::uuid_string(session.uuid);
                batch.text(
                    atlas,
                    &format!("UUID: {uuid_str}"),
                    card_x + 8.0,
                    card_y + 33.0,
                    DARK_GRAY,
                    true,
                );
            } else {
                let dir = uwp_auth::account_dir();
                let nick = crate::offline_name::kept(&dir)
                    .unwrap_or_else(|| state.offline_input.clone());
                batch.text(
                    atlas,
                    "Mode: Offline (Nickname)",
                    card_x + 8.0,
                    card_y + 7.0,
                    YELLOW,
                    true,
                );
                batch.text(
                    atlas,
                    &format!("Nickname: {nick}"),
                    card_x + 8.0,
                    card_y + 20.0,
                    u32::MAX,
                    true,
                );
                let hint = if let Some(ms_name) = &state.saved_ms_name {
                    format!("Saved Microsoft account: {ms_name}")
                } else {
                    "Sign in with Microsoft for online servers & skins".into()
                };
                batch.text(atlas, &hint, card_x + 8.0, card_y + 33.0, LIGHT_GRAY, true);
            }

            // Microsoft section label
            let ms_label = match &state.saved_ms_name {
                Some(name) => format!("Microsoft Account ({name}):"),
                None => "Microsoft Account (Device Code via microsoft.com/link):".into(),
            };
            batch.text(atlas, &ms_label, cx - 150.0, top + 60.0, LIGHT_GRAY, true);

            // Offline nickname section label + EditBox
            batch.text(
                atlas,
                "Offline Nickname (1-16 chars, A-Z / 0-9 / _):",
                cx - 150.0,
                top + 102.0,
                LIGHT_GRAY,
                true,
            );
            let field_rect = offline_field_rect(w, h);
            let field_hovered = crate::ui::hovered(
                cursor,
                field_rect[0],
                field_rect[1],
                field_rect[2],
                field_rect[3],
            );
            caret.draw_hovered(
                batch,
                atlas,
                (OFFLINE_NAME_FIELD, &state.offline_input, 16),
                field_rect,
                state.offline_focused,
                started,
                field_hovered,
            );
            crate::widgets::name_last_edit_box(|| "Offline Nickname".into());

            // Feedback message (error or status)
            let msg_y = top + 140.0;
            if let Some(err) = &state.error_message {
                let lines = wrapped(atlas, err, 320.0);
                if let Some(first) = lines.first() {
                    centered(atlas, batch, first, msg_y, RED_ARGB);
                }
            } else if let Some(msg) = &state.status_message {
                centered(atlas, batch, msg, msg_y, GREEN_ARGB);
            }
        }
        Page::DeviceCode => {
            centered(atlas, batch, "Sign in with Microsoft", 16.0, u32::MAX);

            if let Some(code) = &state.user_code {
                let short_uri = format_display_uri(&state.verification_uri);
                let body_top = ((h - 170.0) / 2.0).floor().max(34.0);

                centered(
                    atlas,
                    batch,
                    "1. Open this link on your phone or PC:",
                    body_top,
                    LIGHT_GRAY,
                );
                draw_centered_scaled(atlas, batch, short_uri, body_top + 15.0, 2.0, CYAN);

                centered(
                    atlas,
                    batch,
                    "2. Enter this code:",
                    body_top + 44.0,
                    LIGHT_GRAY,
                );

                // Framed high-contrast code box for TV readability
                let spaced = format_code_spaced(code);
                let code_scale = if w >= 380.0 { 2.5 } else { 2.0 };
                let code_w = (HudBatch::text_width(atlas, &spaced) * code_scale).ceil();
                let box_w = (code_w + 32.0).max(180.0);
                let box_h = (9.0 * code_scale + 18.0).ceil();
                let box_x = cx - (box_w / 2.0).floor();
                let box_y = body_top + 58.0;
                batch.fill(
                    atlas,
                    box_x - 1.0,
                    box_y - 1.0,
                    box_w + 2.0,
                    box_h + 2.0,
                    u32::MAX,
                );
                batch.fill(atlas, box_x, box_y, box_w, box_h, rgba(12, 16, 24, 235));
                draw_centered_scaled(
                    atlas,
                    batch,
                    &spaced,
                    box_y + 9.0,
                    code_scale,
                    YELLOW,
                );

                let status_y = box_y + box_h + 12.0;
                if let Some(err) = &state.error_message {
                    for (i, line) in wrapped(atlas, err, (w - 40.0).min(340.0))
                        .iter()
                        .take(3)
                        .enumerate()
                    {
                        centered(atlas, batch, line, status_y + i as f32 * 10.0, RED_ARGB);
                    }
                } else {
                    let status_line = if !state.flow_stage.is_empty() {
                        state.flow_stage.clone()
                    } else if let Some(exp) = state.expires_at {
                        let rem = exp.saturating_sub(now_secs());
                        format!("Waiting for sign-in... ({:02}:{:02} left)", rem / 60, rem % 60)
                    } else {
                        "Waiting for sign-in...".into()
                    };
                    centered(atlas, batch, &status_line, status_y, GREEN_ARGB);
                }
            } else {
                let mid = (h / 2.0).floor() - 12.0;
                if let Some(err) = &state.error_message {
                    for (i, line) in wrapped(atlas, err, (w - 40.0).min(340.0))
                        .iter()
                        .take(4)
                        .enumerate()
                    {
                        centered(atlas, batch, line, mid - 8.0 + i as f32 * 10.0, RED_ARGB);
                    }
                } else {
                    let msg = if state.flow_stage.is_empty() {
                        "Contacting Microsoft..."
                    } else {
                        &state.flow_stage
                    };
                    centered(atlas, batch, msg, mid, YELLOW);
                }
            }
        }
        Page::ClientId => {
            let top = ((h - 150.0) / 2.0).floor().max(32.0);
            centered(atlas, batch, "Microsoft Azure Client ID", top, u32::MAX);
            for (i, line) in [
                "Enter your Mojang-approved Azure App Client ID (GUID).",
                "Saved to LocalState/msa_client_id.txt (no rebuild needed).",
                "Register at portal.azure.com -> Public client flows: Yes.",
            ]
            .iter()
            .enumerate()
            {
                centered(atlas, batch, line, top + 16.0 + i as f32 * 11.0, LIGHT_GRAY);
            }
            let rect = client_id_field_rect(w, h);
            let hovered = crate::ui::hovered(cursor, rect[0], rect[1], rect[2], rect[3]);
            caret.draw_hovered(
                batch,
                atlas,
                (CLIENT_ID_FIELD, &state.client_id_input, 64),
                rect,
                state.client_id_focused,
                started,
                hovered,
            );
            crate::widgets::name_last_edit_box(|| "Azure Client ID".into());
            if let Some(err) = &state.error_message {
                centered(atlas, batch, err, top + 146.0, RED_ARGB);
            }
        }
    }
}

impl Title {
    /// Open the UWP Account screen from the main title menu.
    pub(super) fn open_account_screen(&mut self) {
        self.cancel_account_worker();
        self.set_mode(Mode::Account(State::open()));
    }

    pub(super) fn cancel_account_worker(&mut self) {
        if let Some(worker) = self.account_worker.take() {
            worker.cancel();
        }
    }

    /// Start the Microsoft Device Code Flow on a background worker thread.
    fn start_device_code_signin(&mut self) {
        let dir = uwp_auth::account_dir();
        let Some(cid) = uwp_auth::client_id(&dir) else {
            if let Mode::Account(state) = &mut self.mode {
                state.page = Page::ClientId;
                state.client_id_focused = true;
                state.offline_focused = false;
                state.error_message = Some(
                    "Set your Azure App Client ID first (or upload LocalState/msa_client_id.txt)."
                        .into(),
                );
            }
            return;
        };
        self.cancel_account_worker();
        self.account_worker = Some(SignInWorker::start_device_code(dir, cid));
        if let Mode::Account(state) = &mut self.mode {
            state.page = Page::DeviceCode;
            state.offline_focused = false;
            state.client_id_focused = false;
            state.user_code = None;
            state.verification_uri = "microsoft.com/link".into();
            state.expires_at = None;
            state.flow_stage = "Contacting Microsoft...".into();
            state.flow_busy = true;
            state.error_message = None;
            state.status_message = None;
        }
    }

    pub(super) fn click_account(&mut self, hit: Option<u8>, x: f32, y: f32, (w, h): (f32, f32)) {
        if hit.is_some()
            && let Mode::Account(state) = &mut self.mode
        {
            state.offline_focused = false;
            state.client_id_focused = false;
        }
        match hit {
            Some(BTN_BACK) => {
                self.cancel_account_worker();
                self.set_mode(Mode::Main);
            }
            Some(BTN_SIGN_IN_MS) => {
                self.start_device_code_signin();
            }
            Some(BTN_USE_MS) => {
                let dir = uwp_auth::account_dir();
                let active_ms = crate::auth::current().is_some();
                if active_ms {
                    // Explicit token refresh when already on Microsoft account.
                    let cache = uwp_auth::load_cache(&dir);
                    if let (Some(cid), Some(saved)) = (uwp_auth::client_id(&dir), cache.microsoft) {
                        self.cancel_account_worker();
                        self.account_worker = Some(SignInWorker::start_refresh(dir, cid, saved));
                        if let Mode::Account(state) = &mut self.mode {
                            state.flow_busy = true;
                            state.status_message = Some("Refreshing Microsoft token...".into());
                            state.error_message = None;
                        }
                    } else {
                        self.start_device_code_signin();
                    }
                } else {
                    match uwp_auth::switch_to_saved_microsoft(&dir) {
                        uwp_auth::SwitchMicrosoftOutcome::ActivatedNow(name) => {
                            self.reset_account_status();
                            if let Mode::Account(state) = &mut self.mode {
                                state.refresh_disk_info();
                                state.status_message =
                                    Some(format!("Switched to Microsoft account: {name}"));
                                state.error_message = None;
                            }
                        }
                        uwp_auth::SwitchMicrosoftOutcome::Refreshing(worker) => {
                            self.cancel_account_worker();
                            self.account_worker = Some(worker);
                            if let Mode::Account(state) = &mut self.mode {
                                state.flow_busy = true;
                                state.status_message =
                                    Some("Refreshing Microsoft session...".into());
                                state.error_message = None;
                            }
                        }
                        uwp_auth::SwitchMicrosoftOutcome::NeedsSignIn => {
                            self.start_device_code_signin();
                        }
                    }
                }
            }
            Some(BTN_SIGN_OUT_MS) => {
                self.cancel_account_worker();
                let dir = uwp_auth::account_dir();
                match uwp_auth::sign_out_microsoft(&dir) {
                    Ok(()) => {
                        self.reset_account_status();
                        if let Mode::Account(state) = &mut self.mode {
                            state.refresh_disk_info();
                            state.flow_busy = false;
                            state.status_message =
                                Some("Signed out of Microsoft. Using offline mode.".into());
                            state.error_message = None;
                        }
                    }
                    Err(e) => {
                        if let Mode::Account(state) = &mut self.mode {
                            state.error_message = Some(e);
                        }
                    }
                }
            }
            Some(BTN_USE_OFFLINE) => {
                self.cancel_account_worker();
                let dir = uwp_auth::account_dir();
                let nick = if let Mode::Account(state) = &self.mode {
                    state.offline_input.clone()
                } else {
                    return;
                };
                match uwp_auth::activate_offline(&dir, &nick) {
                    Ok(saved) => {
                        self.reset_account_status();
                        if let Mode::Account(state) = &mut self.mode {
                            state.offline_input = saved.clone();
                            state.offline_focused = false;
                            state.flow_busy = false;
                            state.status_message =
                                Some(format!("Switched to Offline nickname: {saved}"));
                            state.error_message = None;
                        }
                    }
                    Err(e) => {
                        if let Mode::Account(state) = &mut self.mode {
                            state.error_message = Some(e);
                        }
                    }
                }
            }
            Some(BTN_CLIENT_ID_SCREEN) => {
                if let Mode::Account(state) = &mut self.mode {
                    state.page = Page::ClientId;
                    state.offline_focused = false;
                    state.client_id_focused = true;
                    state.error_message = None;
                }
            }
            Some(BTN_CANCEL_FLOW) => {
                self.cancel_account_worker();
                if let Mode::Account(state) = &mut self.mode {
                    state.page = Page::Overview;
                    state.flow_busy = false;
                    state.client_id_focused = false;
                    state.user_code = None;
                    state.error_message = None;
                    state.refresh_disk_info();
                }
            }
            Some(BTN_RETRY_FLOW) => {
                self.start_device_code_signin();
            }
            Some(id @ (BTN_SAVE_CLIENT_ID | BTN_SAVE_CLIENT_ID_AND_SIGN_IN)) => {
                let dir = uwp_auth::account_dir();
                let input = if let Mode::Account(state) = &self.mode {
                    state.client_id_input.clone()
                } else {
                    return;
                };
                match uwp_auth::save_client_id(&dir, &input) {
                    Ok(saved) => {
                        if let Mode::Account(state) = &mut self.mode {
                            state.client_id_input = saved;
                            state.has_client_id = true;
                            state.client_id_focused = false;
                            state.error_message = None;
                        }
                        if id == BTN_SAVE_CLIENT_ID_AND_SIGN_IN {
                            self.start_device_code_signin();
                        } else if let Mode::Account(state) = &mut self.mode {
                            state.page = Page::Overview;
                            state.status_message = Some("Saved Azure Client ID.".into());
                        }
                    }
                    Err(e) => {
                        if let Mode::Account(state) = &mut self.mode {
                            state.error_message = Some(e);
                        }
                    }
                }
            }
            None => {
                if let Mode::Account(state) = &mut self.mode {
                    match state.page {
                        Page::Overview => {
                            let r = offline_field_rect(w, h);
                            state.offline_focused = crate::ui::hovered((x, y), r[0], r[1], r[2], r[3]);
                            state.client_id_focused = false;
                        }
                        Page::ClientId => {
                            let r = client_id_field_rect(w, h);
                            state.client_id_focused = crate::ui::hovered((x, y), r[0], r[1], r[2], r[3]);
                            state.offline_focused = false;
                        }
                        Page::DeviceCode => {
                            state.offline_focused = false;
                            state.client_id_focused = false;
                        }
                    }
                }
            }
            _ => {}
        }
    }

    pub(super) fn escape_account(&mut self) {
        let on_subpage = matches!(
            &self.mode,
            Mode::Account(state) if state.page != Page::Overview
        );
        if on_subpage {
            self.cancel_account_worker();
            if let Mode::Account(state) = &mut self.mode {
                state.page = Page::Overview;
                state.flow_busy = false;
                state.client_id_focused = false;
                state.user_code = None;
                state.error_message = None;
                state.refresh_disk_info();
            }
        } else {
            self.cancel_account_worker();
            self.set_mode(Mode::Main);
        }
    }

    /// Poll background Device Code Flow / token refresh events once per rendered frame.
    pub(super) fn poll_account_worker(&mut self) {
        // Also notice if startup background refresh finished while we were on Main/Account.
        let session_gen = uwp_auth::session_generation();
        if session_gen != self.account_session_gen {
            self.account_session_gen = session_gen;
            self.reset_account_status();
            if let Mode::Account(state) = &mut self.mode {
                state.refresh_disk_info();
                if let BackgroundStatus::Ready(name) = uwp_auth::background_status() {
                    state.status_message = Some(format!("Signed in as {name}"));
                    state.error_message = None;
                }
            }
        }

        let mut finished = false;
        let mut signed_in_name: Option<String> = None;
        while let Some(event) = self
            .account_worker
            .as_ref()
            .and_then(|w| match w.try_recv() {
                Ok(ev) => Some(ev),
                Err(mpsc::TryRecvError::Empty) => None,
                Err(mpsc::TryRecvError::Disconnected) => {
                    finished = true;
                    None
                }
            })
        {
            match event {
                WorkerEvent::DeviceCode {
                    user_code,
                    verification_uri,
                    expires_at,
                } => {
                    if let Mode::Account(state) = &mut self.mode {
                        state.user_code = Some(user_code);
                        state.verification_uri = verification_uri;
                        state.expires_at = Some(expires_at);
                        state.flow_stage.clear();
                        state.error_message = None;
                    }
                }
                WorkerEvent::Stage(stage) => {
                    if let Mode::Account(state) = &mut self.mode {
                        state.flow_stage = stage;
                    }
                }
                WorkerEvent::SignedIn { name, .. } => {
                    finished = true;
                    signed_in_name = Some(name);
                }
                WorkerEvent::Failed(msg) => {
                    finished = true;
                    if let Mode::Account(state) = &mut self.mode {
                        state.flow_busy = false;
                        state.error_message = Some(msg);
                        state.status_message = None;
                    }
                }
                WorkerEvent::Cancelled => {
                    finished = true;
                    if let Mode::Account(state) = &mut self.mode {
                        state.flow_busy = false;
                    }
                }
            }
        }
        if finished {
            self.account_worker = None;
        }
        if let Some(name) = signed_in_name {
            self.reset_account_status();
            if let Mode::Account(state) = &mut self.mode {
                state.page = Page::Overview;
                state.flow_busy = false;
                state.user_code = None;
                state.flow_stage.clear();
                state.error_message = None;
                state.status_message = Some(format!("Signed in as {name}"));
                state.refresh_disk_info();
            }
        }
    }
}

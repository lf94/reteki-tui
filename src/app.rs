use crate::protocol::edn::{Edn, parse as parse_edn};
use crate::protocol::reteki::RetekiHttp;
use crate::protocol::sente::{SenteClient, SenteEvent, ServerEvent};
use crate::state::{
    DeckEditor, DeckPickerKind, Focus, Model, deck_payload, default_lobby_payload, field_str,
    game_action_payload, game_say_payload, gameid_str_payload, lobby_join_payload,
    lobby_say_payload, prompt_choice_payload,
};
use crate::ui::{TerminalSession, draw, move_game_focus, move_selected_card_within_section};
use anyhow::{Result, anyhow};
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use serde_json::{Map, Value, json};
use std::{
    process::Command,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::sync::mpsc;

const DECK_CARD_START_LINE: usize = 3;

pub async fn run(
    mut model: Model,
    connected: Option<(SenteClient, mpsc::Receiver<SenteEvent>)>,
    mut http: Option<RetekiHttp>,
    notify_new_game: bool,
    notify_program: String,
) -> Result<()> {
    let (client, mut events) = match connected {
        Some((client, events)) => (Some(client), Some(events)),
        None => (None, None),
    };

    let mut terminal = TerminalSession::start()?;
    let mut last_draw = Instant::now() - Duration::from_secs(1);

    loop {
        if last_draw.elapsed() >= Duration::from_millis(33) {
            terminal.draw(|frame| draw(frame, &model))?;
            last_draw = Instant::now();
        }

        if let Some(events) = events.as_mut() {
            while let Ok(event) = events.try_recv() {
                handle_sente_event(&mut model, event, notify_new_game, &notify_program).await?;
            }
        }

        if event::poll(Duration::from_millis(30))? {
            let Event::Key(key) = event::read()? else {
                continue;
            };
            if key.kind != KeyEventKind::Press {
                continue;
            }
            if handle_key(&mut model, client.as_ref(), http.as_mut(), key).await? {
                break;
            }
        }
    }

    Ok(())
}

async fn handle_sente_event(
    model: &mut Model,
    event: SenteEvent,
    notify_new_game: bool,
    notify_program: &str,
) -> Result<()> {
    match event {
        SenteEvent::Disconnected(reason) => {
            model.connected = false;
            model.status = format!("disconnected: {reason}");
        }
        SenteEvent::Callback { value } => handle_callback(model, value),
        SenteEvent::Event(event) => {
            handle_server_event(model, event, notify_new_game, notify_program).await?
        }
    }
    Ok(())
}

async fn handle_server_event(
    model: &mut Model,
    event: ServerEvent,
    notify_new_game: bool,
    notify_program: &str,
) -> Result<()> {
    match event.id.as_str() {
        "chsk/handshake" => {
            model.connected = true;
            let uid = event
                .data
                .as_ref()
                .and_then(Edn::as_vector)
                .and_then(|parts| parts.first())
                .and_then(Edn::as_string_like)
                .unwrap_or("unknown");
            model.status = format!("Sente handshake as {uid}");
        }
        "chsk/ws-ping" => {
            model.status = "Sente keepalive".to_string();
        }
        "games/list" => {
            if let Some(data) = event.data {
                model.apply_lobby_list(data);
                set_lobby_count_status(model);
            }
        }
        "games/diff" => {
            let should_notify = notify_new_game && has_open_game_create(event.data.as_ref());
            model.apply_lobby_diff(event.data);
            if should_notify {
                notify_new_game_opened(notify_program);
            }
            set_lobby_count_status(model);
        }
        "lobby/select" => {
            model.apply_lobby_select(event.data)?;
            model.status = selected_lobby_status(model);
            model.focus = if model.current_lobby.is_none() {
                Focus::Lobby
            } else if model.active_game_selected() {
                Focus::Game
            } else {
                Focus::Decks
            };
        }
        "netrunner/start" | "netrunner/state" => {
            model.apply_full_game_state(event.data)?;
            model.status = event.id.replace('/', " ");
            model.focus = Focus::Game;
        }
        "netrunner/diff" => {
            let patched = model.apply_diff(event.data)?;
            if patched {
                model.status = "diff applied".to_string();
            } else {
                model.status = "diff received".to_string();
            }
        }
        "netrunner/error" => {
            model.status = "server reported game error".to_string();
        }
        "netrunner/typing" => {}
        "lobby/notification" => {
            model.status = event
                .data
                .map(|data| format!("notification: {}", data.to_edn()))
                .unwrap_or_else(|| "lobby notification".to_string());
        }
        "lobby/timeout" | "netrunner/timeout" => {
            model.status = "game closed due to inactivity".to_string();
        }
        other => {
            model.status = format!("unhandled event {other}");
        }
    }

    Ok(())
}

fn has_open_game_create(data: Option<&Edn>) -> bool {
    let Some(data) = data else {
        return false;
    };
    let json = data.to_json();
    let diff = json.get("diff").unwrap_or(&json);
    diff.get("create").is_some_and(has_open_lobby_entry)
}

fn has_open_lobby_entry(entry: &Value) -> bool {
    match entry {
        Value::Object(entries) => entries.values().any(is_open_lobby),
        Value::Array(entries) => entries.iter().any(is_open_lobby),
        _ => false,
    }
}

fn is_open_lobby(lobby: &Value) -> bool {
    !lobby
        .get("started")
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

fn notify_new_game_opened(program: &str) {
    let _ = Command::new(program).arg("Reteki: New game").spawn();
}

async fn handle_key(
    model: &mut Model,
    client: Option<&SenteClient>,
    http: Option<&mut RetekiHttp>,
    key: KeyEvent,
) -> Result<bool> {
    if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
        return Ok(true);
    }
    if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('r') {
        refresh_card_definitions(model, http).await?;
        return Ok(false);
    }
    if is_alt_tab(key) {
        model.help_scroll = model.help_scroll.wrapping_add(1);
        return Ok(false);
    }
    if model.active_game_selected() {
        match key.code {
            KeyCode::PageUp => {
                model.log_scroll = model.log_scroll.saturating_add(1);
                return Ok(false);
            }
            KeyCode::PageDown => {
                model.log_scroll = model.log_scroll.saturating_sub(1);
                return Ok(false);
            }
            _ => {}
        }
    }

    if deck_editor_active(model) {
        if (key.code == KeyCode::Tab && !deck_editor_tab_completes(model)) || is_back_tab(key) {
            if let Some(editor) = model.deck_editor.as_mut() {
                editor.active = false;
            }
            model.focus = if is_back_tab(key) {
                model.focus.previous()
            } else {
                model.focus.next()
            };
            return Ok(false);
        }
        handle_deck_editor_key(model, http, key).await?;
        return Ok(false);
    }

    if model.input_active && (key.code == KeyCode::Tab || is_back_tab(key)) {
        if model.active_game_selected() {
            model.focus = Focus::Game;
            move_game_focus(model, if is_back_tab(key) { -1 } else { 1 });
        } else {
            model.input_active = false;
            model.typing_sent = false;
            model.manual_action_active = false;
            model.focus = if is_back_tab(key) {
                model.focus.previous()
            } else {
                model.focus.next()
            };
        }
        return Ok(false);
    }

    if model.input_active {
        handle_input_key(model, client, key).await?;
        return Ok(false);
    }

    if !model.active_game_selected() {
        match key.code {
            KeyCode::Char('r') => {
                if model.current_lobby.is_some() {
                    set_lobby_side(model, client, "Runner").await?;
                } else {
                    start_deck_draft(model, "Runner");
                }
                return Ok(false);
            }
            KeyCode::Char('c') => {
                if model.current_lobby.is_some() {
                    set_lobby_side(model, client, "Corp").await?;
                } else {
                    start_deck_draft(model, "Corp");
                }
                return Ok(false);
            }
            _ => {}
        }
    }

    if model.focus == Focus::Decks {
        match key.code {
            KeyCode::Char('e') => {
                edit_selected_deck(model);
                return Ok(false);
            }
            KeyCode::Char('s') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                save_deck_editor(model, http).await?;
                return Ok(false);
            }
            KeyCode::Delete | KeyCode::Backspace => {
                delete_selected_deck(model, http).await?;
                return Ok(false);
            }
            _ => {}
        }
    }

    if is_back_tab(key) {
        if model.active_game_selected() {
            model.focus = Focus::Game;
            move_game_focus(model, -1);
        } else {
            model.focus = model.focus.previous();
        }
        return Ok(false);
    }

    match key.code {
        KeyCode::Char('q') => return Ok(true),
        KeyCode::Tab => {
            if model.active_game_selected() {
                model.focus = Focus::Game;
                move_game_focus(model, 1);
            } else {
                model.focus = model.focus.next();
            }
        }
        KeyCode::Left if model.active_game_selected() => {
            move_selected_card_within_section(model, -1);
        }
        KeyCode::Right if model.active_game_selected() => {
            move_selected_card_within_section(model, 1);
        }
        KeyCode::Up if model.active_game_selected() => move_selected_card_within_section(model, -1),
        KeyCode::Down if model.active_game_selected() => {
            move_selected_card_within_section(model, 1)
        }
        KeyCode::Up => model.move_selection(-1),
        KeyCode::Down => model.move_selection(1),
        KeyCode::Char('r') => {
            if client.is_some() {
                model.status = "Reteki pushes lobby updates automatically".to_string();
            }
        }
        KeyCode::Char('i') if model.current_gameid().is_some() => {
            model.input_active = true;
            model.manual_action_active = false;
        }
        KeyCode::Char('!') if model.game.is_some() => {
            model.input_active = true;
            model.manual_action_active = true;
            model.chat_input.clear();
            model.status = "manual action: command [args]".to_string();
        }
        KeyCode::Char('n') => {
            if let Some(client) = client {
                let title = format!("{}'s TUI game", model.user_name());
                client
                    .send("lobby/create", Some(default_lobby_payload(title)))
                    .await?;
                model.status = "created default lobby".to_string();
            }
        }
        KeyCode::Char('j') => {
            if let (Some(client), Some(gameid)) = (
                client,
                model.selected_lobby_gameid().map(ToString::to_string),
            ) {
                let (event, status, wants_callback) = if model.selected_lobby_rejoinable() {
                    ("netrunner/rejoin", "rejoining", false)
                } else if model.selected_lobby_started() {
                    ("lobby/watch", "watching", true)
                } else {
                    ("lobby/join", "joining", true)
                };

                if wants_callback {
                    client
                        .send_with_callback(event, Some(lobby_join_payload(&gameid)))
                        .await?;
                } else {
                    client
                        .send(event, Some(lobby_join_payload(&gameid)))
                        .await?;
                }

                model.pending_lobby_gameid = Some(gameid.clone());
                model.status = format!("{status} {gameid}");
            }
        }
        KeyCode::Char('w') => {
            if let (Some(client), Some(lobby)) = (client, model.selected_lobby())
                && let Some(gameid) = lobby
                    .get("gameid")
                    .and_then(|value| value.as_str())
                    .map(ToString::to_string)
            {
                client
                    .send_with_callback("lobby/watch", Some(lobby_join_payload(&gameid)))
                    .await?;
                model.pending_lobby_gameid = Some(gameid.clone());
                model.status = format!("watching {gameid}");
            }
        }
        KeyCode::Char('s') if !key.modifiers.contains(KeyModifiers::CONTROL) => {
            send_gameid_string(model, client, "netrunner/start").await?;
        }
        KeyCode::Char('x') => {
            if model.game.is_some() {
                send_gameid_str_payload(model, client, "netrunner/leave").await?;
            } else {
                send_without_payload(model, client, "lobby/leave").await?;
                model.clear_current_lobby();
                model.status = "left lobby".to_string();
            }
        }
        KeyCode::Enter => {
            if model.focus == Focus::Decks {
                if model.current_gameid().is_some() {
                    select_lobby_deck(model, client).await?;
                } else {
                    edit_selected_deck(model);
                }
            }
        }
        KeyCode::Char('c') => send_action(model, client, "credit", None).await?,
        KeyCode::Char('d') => send_action(model, client, "draw", None).await?,
        KeyCode::Char(' ') => send_action(model, client, "continue", None).await?,
        KeyCode::Char('e') => send_action(model, client, "end-turn", None).await?,
        KeyCode::Char('t') => send_action(model, client, "start-turn", None).await?,
        KeyCode::Char('k') => send_gameid_str_payload(model, client, "netrunner/concede").await?,
        KeyCode::Char(ch) if ch.is_ascii_digit() && ch != '0' => {
            if let Some(index) = ch.to_digit(10).map(|d| d as usize - 1)
                && let Some(game) = model.game.as_ref()
                && let Some(args) = prompt_choice_payload(game, index)
            {
                send_action(model, client, "choice", Some(args)).await?;
            }
        }
        _ => {}
    }

    Ok(false)
}

fn is_back_tab(key: KeyEvent) -> bool {
    key.code == KeyCode::BackTab
        || (key.code == KeyCode::Tab && key.modifiers.contains(KeyModifiers::SHIFT))
}

fn is_alt_tab(key: KeyEvent) -> bool {
    key.code == KeyCode::Tab && key.modifiers.contains(KeyModifiers::ALT)
}

async fn refresh_card_definitions(model: &mut Model, http: Option<&mut RetekiHttp>) -> Result<()> {
    let Some(http) = http else {
        model.status = "cannot refresh cards while offline".to_string();
        return Ok(());
    };
    match http.refresh_cards_cache().await {
        Ok(cards) => {
            model.card_definitions = cards;
            model.status = format!("refreshed {} cards", model.card_definitions.len());
        }
        Err(err) => {
            model.status = format!("card refresh failed: {err}");
        }
    }
    Ok(())
}

async fn select_lobby_deck(model: &mut Model, client: Option<&SenteClient>) -> Result<()> {
    let (deck_id, side) = match selected_deck_for_lobby(model) {
        Ok(selection) => selection,
        Err(status) => {
            model.status = status;
            return Ok(());
        }
    };

    let Some(client) = client else {
        model.status = "cannot select deck while offline".to_string();
        return Ok(());
    };

    client
        .send("lobby/deck", Some(deck_payload(&deck_id)))
        .await?;
    model.status = format!("selected {side} deck");
    Ok(())
}

fn selected_deck_for_lobby(model: &Model) -> std::result::Result<(String, String), String> {
    let Some(lobby_side) = model.current_lobby_player_side().map(side_label) else {
        return Err("join the lobby as a player to select a deck".to_string());
    };
    let Some(deck) = model.decks.get(model.selected_deck) else {
        return Err("no deck selected".to_string());
    };
    let Some(deck_id) = field_str(Some(deck), &["_id"]) else {
        return Err("selected deck has no id".to_string());
    };
    let Some(deck_side) = deck_identity_side(deck).map(side_label) else {
        return Err("selected deck has no side".to_string());
    };

    if !same_side(&deck_side, &lobby_side) {
        return Err(format!("cannot select {deck_side} deck as {lobby_side}"));
    }

    Ok((deck_id.to_string(), lobby_side))
}

async fn delete_selected_deck(model: &mut Model, http: Option<&mut RetekiHttp>) -> Result<()> {
    let Some(deck_id) = model.selected_deck_id().map(ToString::to_string) else {
        model.status = "no deck selected".to_string();
        return Ok(());
    };
    if model.pending_delete_deck_id.as_deref() != Some(deck_id.as_str()) {
        model.pending_delete_deck_id = Some(deck_id);
        model.status = "press delete again to delete deck".to_string();
        return Ok(());
    }

    let Some(http) = http else {
        model.status = "cannot delete deck while offline".to_string();
        return Ok(());
    };
    match http.delete_deck(&deck_id).await {
        Ok(decks) => {
            model.decks = decks;
            model.selected_deck = model.selected_deck.min(model.decks.len().saturating_sub(1));
            model.pending_delete_deck_id = None;
            if model
                .deck_editor
                .as_ref()
                .is_some_and(|editor| editor.deck_id.as_deref() == Some(deck_id.as_str()))
            {
                model.deck_editor = None;
            }
            model.status = "deleted deck".to_string();
        }
        Err(err) => {
            model.status = format!("deck delete failed: {err}");
        }
    }
    Ok(())
}

fn start_deck_draft(model: &mut Model, side: &str) {
    let Some(identity) = default_identity(model, side) else {
        model.status = format!("no {side} identity available for new deck");
        return;
    };

    model.focus = Focus::Decks;
    model.pending_delete_deck_id = None;
    let text = deck_editor_text("", &card_display_title(&identity), "reboot", &[]);
    model.deck_editor = Some(DeckEditor {
        deck_id: None,
        is_new: true,
        side: side.to_string(),
        cursor: name_field_cursor(&text),
        text,
        active: true,
        picker: None,
        picker_index: 0,
    });
    model.status = format!("editing new {side} deck");
}

fn edit_selected_deck(model: &mut Model) {
    let Some(deck) = model.decks.get(model.selected_deck) else {
        model.status = "no deck selected".to_string();
        return;
    };
    model.deck_editor = Some(editor_from_deck(deck, true));
    model.pending_delete_deck_id = None;
    model.status = "editing deck".to_string();
}

async fn save_deck_editor(model: &mut Model, http: Option<&mut RetekiHttp>) -> Result<()> {
    let Some(editor) = model.deck_editor.as_ref().cloned() else {
        model.status = "no deck draft open".to_string();
        return Ok(());
    };
    let Some(http) = http else {
        model.status = "cannot save deck while offline".to_string();
        return Ok(());
    };

    let deck = match deck_payload_from_editor(model, &editor) {
        Ok(deck) => deck,
        Err(err) => {
            model.status = format!("deck invalid: {err}");
            return Ok(());
        }
    };

    let result = if editor.is_new {
        http.create_deck(&deck).await
    } else {
        http.update_deck(&deck).await
    };

    match result {
        Ok(decks) => {
            model.decks = decks;
            model.pending_delete_deck_id = None;
            select_saved_deck(model, &deck);
            model.deck_editor = model
                .decks
                .get(model.selected_deck)
                .map(|deck| editor_from_deck(deck, false));
            model.status = if editor.is_new {
                "created deck".to_string()
            } else {
                "saved deck".to_string()
            };
        }
        Err(err) => {
            model.status = format!("deck save failed: {err}");
        }
    }
    Ok(())
}

fn deck_editor_active(model: &Model) -> bool {
    model
        .deck_editor
        .as_ref()
        .is_some_and(|editor| editor.active)
}

fn deck_editor_tab_completes(model: &Model) -> bool {
    model.deck_editor.as_ref().is_some_and(|editor| {
        editor.picker.is_some() || editor_cursor_line_col(editor).0 >= DECK_CARD_START_LINE
    })
}

async fn handle_deck_editor_key(
    model: &mut Model,
    http: Option<&mut RetekiHttp>,
    key: KeyEvent,
) -> Result<()> {
    if key.code == KeyCode::Char('s') && key.modifiers.contains(KeyModifiers::CONTROL) {
        save_deck_editor(model, http).await?;
        return Ok(());
    }

    if model
        .deck_editor
        .as_ref()
        .and_then(|editor| editor.picker)
        .is_some()
    {
        handle_deck_picker_key(model, key);
        return Ok(());
    }

    match key.code {
        KeyCode::Esc => {
            if let Some(editor) = model.deck_editor.as_mut() {
                editor.active = false;
                editor.picker = None;
            }
            model.status = "stopped editing deck".to_string();
        }
        KeyCode::Backspace => {
            if let Some(editor) = model.deck_editor.as_mut() {
                delete_before_cursor(editor);
            }
        }
        KeyCode::Delete => {
            if let Some(editor) = model.deck_editor.as_mut() {
                delete_at_cursor(editor);
            }
        }
        KeyCode::Enter => {
            let line = model
                .deck_editor
                .as_ref()
                .map(editor_cursor_line_col)
                .map(|(line, _)| line);
            match line {
                Some(1) => open_deck_picker(model, DeckPickerKind::Identity),
                Some(2) => open_deck_picker(model, DeckPickerKind::Format),
                _ => {
                    if let Some(editor) = model.deck_editor.as_mut() {
                        editor_enter(editor);
                    }
                }
            }
        }
        KeyCode::Tab => {
            if model
                .deck_editor
                .as_ref()
                .is_some_and(|editor| editor_cursor_line_col(editor).0 >= DECK_CARD_START_LINE)
            {
                open_deck_picker(model, DeckPickerKind::Card);
            }
        }
        KeyCode::Left => {
            if let Some(editor) = model.deck_editor.as_mut() {
                move_editor_cursor_left(editor);
            }
        }
        KeyCode::Right => {
            if let Some(editor) = model.deck_editor.as_mut() {
                editor.cursor = (editor.cursor + 1).min(editor_char_len(editor));
                clamp_editor_cursor(editor);
            }
        }
        KeyCode::Up => {
            if let Some(editor) = model.deck_editor.as_mut() {
                move_editor_cursor_line(editor, -1);
            }
        }
        KeyCode::Down => {
            if let Some(editor) = model.deck_editor.as_mut() {
                move_editor_cursor_line(editor, 1);
            }
        }
        KeyCode::Home => {
            if let Some(editor) = model.deck_editor.as_mut() {
                let line = editor_cursor_line_col(editor).0;
                editor.cursor = editor_line_start(editor, line) + editor_min_column(editor, line);
            }
        }
        KeyCode::End => {
            if let Some(editor) = model.deck_editor.as_mut() {
                let (line, _) = editor_cursor_line_col(editor);
                editor.cursor = editor_line_start(editor, line) + editor_line_len(editor, line);
            }
        }
        KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            if let Some(editor) = model.deck_editor.as_mut() {
                clear_editor_line(editor);
            }
        }
        KeyCode::Char(ch) if key.modifiers.is_empty() || key.modifiers == KeyModifiers::SHIFT => {
            if let Some(editor) = model.deck_editor.as_mut() {
                insert_editor_char(editor, ch);
            }
        }
        _ => {}
    }
    Ok(())
}

fn handle_deck_picker_key(model: &mut Model, key: KeyEvent) {
    match key.code {
        KeyCode::Esc => {
            if let Some(editor) = model.deck_editor.as_mut() {
                editor.picker = None;
            }
        }
        KeyCode::Enter => apply_deck_picker(model),
        KeyCode::Up => move_deck_picker(model, -1),
        KeyCode::Down => move_deck_picker(model, 1),
        _ => {}
    }
}

fn open_deck_picker(model: &mut Model, kind: DeckPickerKind) {
    let Some(editor) = model.deck_editor.as_ref() else {
        return;
    };
    let side = editor.side.clone();
    let current = match kind {
        DeckPickerKind::Identity | DeckPickerKind::Format => {
            metadata_line_value(editor, deck_picker_line(kind)).unwrap_or_default()
        }
        DeckPickerKind::Card => current_card_query(editor),
    };
    let options = deck_picker_options(model, &side, kind);
    let index = options
        .iter()
        .position(|option| option.eq_ignore_ascii_case(&current))
        .unwrap_or(0);

    if let Some(editor) = model.deck_editor.as_mut() {
        if options.is_empty() {
            model.status = "no card matches".to_string();
        } else {
            editor.picker = Some(kind);
            editor.picker_index = index;
        }
    }
}

fn move_deck_picker(model: &mut Model, delta: isize) {
    let Some(editor) = model.deck_editor.as_ref() else {
        return;
    };
    let Some(kind) = editor.picker else {
        return;
    };
    let options_len = deck_picker_options(model, &editor.side, kind).len();
    if options_len == 0 {
        return;
    }

    if let Some(editor) = model.deck_editor.as_mut() {
        editor.picker_index =
            (editor.picker_index as isize + delta).rem_euclid(options_len as isize) as usize;
    }
}

fn apply_deck_picker(model: &mut Model) {
    let Some(editor) = model.deck_editor.as_ref() else {
        return;
    };
    let Some(kind) = editor.picker else {
        return;
    };
    let options = deck_picker_options(model, &editor.side, kind);
    let Some(selected) = options.get(editor.picker_index.min(options.len().saturating_sub(1)))
    else {
        return;
    };
    let selected = selected.clone();
    let selected_side = if kind == DeckPickerKind::Identity {
        identity_by_title(model, &selected)
            .and_then(card_side)
            .map(str::to_string)
    } else {
        None
    };

    if let Some(editor) = model.deck_editor.as_mut() {
        match kind {
            DeckPickerKind::Identity | DeckPickerKind::Format => {
                replace_metadata_value(editor, deck_picker_line(kind), &selected);
                if let Some(side) = selected_side {
                    editor.side = side;
                }
            }
            DeckPickerKind::Card => replace_card_line_title(editor, &selected),
        }
        editor.picker = None;
    }
}

fn deck_picker_options(model: &Model, side: &str, kind: DeckPickerKind) -> Vec<String> {
    match kind {
        DeckPickerKind::Identity => identity_options(model, side),
        DeckPickerKind::Format => deck_format_options()
            .into_iter()
            .map(ToString::to_string)
            .collect(),
        DeckPickerKind::Card => card_completion_options(model, side, model.deck_editor.as_ref()),
    }
}

fn identity_options(model: &Model, side: &str) -> Vec<String> {
    let mut options = model
        .card_definitions
        .iter()
        .filter(|card| is_identity_for_side(card, side))
        .map(card_display_title)
        .filter(|title| !title.is_empty())
        .collect::<Vec<_>>();
    options.sort();
    options.dedup();
    options
}

fn deck_format_options() -> [&'static str; 3] {
    ["reboot", "jumpstart", "everything"]
}

fn deck_picker_line(kind: DeckPickerKind) -> usize {
    match kind {
        DeckPickerKind::Identity => 1,
        DeckPickerKind::Format => 2,
        DeckPickerKind::Card => DECK_CARD_START_LINE,
    }
}

fn card_completion_options(model: &Model, side: &str, editor: Option<&DeckEditor>) -> Vec<String> {
    let query = editor.map(current_card_query).unwrap_or_default();
    let query = query.to_ascii_lowercase();
    let mut options = model
        .card_definitions
        .iter()
        .filter(|card| is_deck_card_for_side(card, side))
        .map(card_display_title)
        .filter(|title| {
            !title.is_empty()
                && (query.is_empty() || title.to_ascii_lowercase().contains(query.as_str()))
        })
        .collect::<Vec<_>>();
    options.sort();
    options.dedup();
    options
}

fn editor_from_deck(deck: &Value, active: bool) -> DeckEditor {
    let text = deck_text(deck);
    DeckEditor {
        deck_id: field_str(Some(deck), &["_id"]).map(ToString::to_string),
        is_new: false,
        side: deck_identity_side(deck).unwrap_or("Runner").to_string(),
        cursor: name_field_cursor(&text),
        text,
        active,
        picker: None,
        picker_index: 0,
    }
}

fn deck_payload_from_editor(model: &Model, editor: &DeckEditor) -> Result<Value> {
    let parsed = parse_deck_text(&editor.text)?;
    let identity = identity_by_title(model, &parsed.identity)
        .ok_or_else(|| anyhow!("unknown identity {}", parsed.identity))?;
    let mut deck = json!({
        "name": parsed.name,
        "cards": parsed.cards,
        "identity": identity_payload(identity),
        "format": parsed.format,
        "date": current_iso_timestamp(),
    });

    if !editor.is_new
        && let Some(deck_id) = editor.deck_id.as_ref()
        && let Some(object) = deck.as_object_mut()
    {
        object.insert("_id".to_string(), Value::String(deck_id.clone()));
    }
    Ok(deck)
}

struct ParsedDeck {
    name: String,
    identity: String,
    format: String,
    cards: Vec<Value>,
}

fn parse_deck_text(text: &str) -> Result<ParsedDeck> {
    let mut name = None;
    let mut identity = None;
    let mut format = None;
    let mut cards = Vec::new();

    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(value) = metadata_value(line, "name") {
            name = Some(value.to_string());
            continue;
        }
        if let Some(value) = metadata_value(line, "identity") {
            identity = Some(value.to_string());
            continue;
        }
        if let Some(value) = metadata_value(line, "format") {
            format = Some(value.to_string());
            continue;
        }

        let mut parts = line.splitn(2, char::is_whitespace);
        let qty = parts
            .next()
            .and_then(|qty| qty.parse::<i64>().ok())
            .filter(|qty| *qty > 0)
            .ok_or_else(|| anyhow!("bad card quantity in '{line}'"))?;
        let Some(title) = parts
            .next()
            .map(str::trim)
            .filter(|title| !title.is_empty())
        else {
            continue;
        };
        cards.push(json!({ "qty": qty, "card": title }));
    }

    Ok(ParsedDeck {
        name: name
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| "New deck".to_string()),
        identity: identity
            .filter(|identity| !identity.is_empty())
            .ok_or_else(|| anyhow!("missing Identity line"))?,
        format: format
            .filter(|format| !format.is_empty())
            .unwrap_or_else(|| "reboot".to_string()),
        cards,
    })
}

fn metadata_value<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let (left, right) = line.split_once(':')?;
    if left.trim().eq_ignore_ascii_case(key) {
        Some(right.trim())
    } else {
        None
    }
}

fn select_saved_deck(model: &mut Model, deck: &Value) {
    let name = field_str(Some(deck), &["name"]);
    let identity = field_str(Some(deck), &["identity", "title"]);
    if let Some(index) = model.decks.iter().position(|candidate| {
        field_str(Some(candidate), &["name"]) == name
            && field_str(Some(candidate), &["identity", "title"]) == identity
    }) {
        model.selected_deck = index;
    } else {
        model.selected_deck = 0;
    }
}

fn deck_text(deck: &Value) -> String {
    let name = field_str(Some(deck), &["name"]).unwrap_or("New deck");
    let identity = deck_identity_title(deck).unwrap_or("");
    let format = field_str(Some(deck), &["format"]).unwrap_or("reboot");
    let cards = deck_card_lines(deck);
    deck_editor_text(name, identity, format, &cards)
}

fn deck_editor_text(name: &str, identity: &str, format: &str, cards: &[String]) -> String {
    let mut lines = vec![
        format!("Name: {name}"),
        format!("Identity: {identity}"),
        format!("Format: {format}"),
    ];
    if cards.is_empty() {
        lines.push("1 ".to_string());
    } else {
        lines.extend(cards.iter().cloned());
    }
    lines.join("\n")
}

fn name_field_cursor(text: &str) -> usize {
    text.lines()
        .next()
        .map(str::chars)
        .map(Iterator::count)
        .unwrap_or(0)
}

fn deck_card_lines(deck: &Value) -> Vec<String> {
    deck.get("cards")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            let qty = field_str(Some(entry), &["qty"])
                .and_then(|qty| qty.parse::<i64>().ok())
                .or_else(|| entry.get("qty").and_then(Value::as_i64))
                .unwrap_or(1);
            let title = field_str(Some(entry), &["card", "title"])
                .or_else(|| field_str(Some(entry), &["card"]))
                .or_else(|| field_str(Some(entry), &["title"]))?;
            Some(format!("{qty} {title}"))
        })
        .collect()
}

fn deck_identity_title(deck: &Value) -> Option<&str> {
    field_str(Some(deck), &["identity", "title"])
        .or_else(|| field_str(Some(deck), &["identity", "name"]))
        .or_else(|| field_str(Some(deck), &["identity"]))
}

fn deck_identity_side(deck: &Value) -> Option<&str> {
    field_str(Some(deck), &["identity", "side"])
        .or_else(|| field_str(Some(deck), &["identity", "side_code"]))
        .or_else(|| {
            deck_identity_title(deck).and_then(|title| {
                if title.starts_with("Haas-Bioroid")
                    || title.starts_with("Jinteki")
                    || title.starts_with("NBN")
                    || title.starts_with("Weyland")
                {
                    Some("Corp")
                } else {
                    None
                }
            })
        })
}

fn side_label(side: &str) -> String {
    if side.eq_ignore_ascii_case("corp") {
        "Corp".to_string()
    } else if side.eq_ignore_ascii_case("runner") {
        "Runner".to_string()
    } else {
        side.to_string()
    }
}

fn same_side(left: &str, right: &str) -> bool {
    left.eq_ignore_ascii_case(right)
}

fn identity_by_title<'a>(model: &'a Model, title: &str) -> Option<&'a Value> {
    model.card_definitions.iter().find(|card| {
        field_str(Some(card), &["title"]) == Some(title)
            || field_str(Some(card), &["printed-title"]) == Some(title)
            || field_str(Some(card), &["name"]) == Some(title)
    })
}

fn card_side(card: &Value) -> Option<&str> {
    field_str(Some(card), &["side"]).or_else(|| field_str(Some(card), &["side_code"]))
}

fn is_deck_card_for_side(card: &Value, side: &str) -> bool {
    let is_identity = field_str(Some(card), &["type"])
        .or_else(|| field_str(Some(card), &["type_code"]))
        .is_some_and(|card_type| card_type.eq_ignore_ascii_case("Identity"));
    if is_identity {
        return false;
    }
    card_side(card).is_none_or(|card_side| {
        card_side.eq_ignore_ascii_case(side) || card_side.eq_ignore_ascii_case("Neutral")
    })
}

fn identity_payload(identity: &Value) -> Value {
    let mut out = Map::new();
    if let Some(title) = field_str(Some(identity), &["title"])
        .or_else(|| field_str(Some(identity), &["printed-title"]))
        .or_else(|| field_str(Some(identity), &["name"]))
    {
        out.insert("title".to_string(), Value::String(title.to_string()));
    }
    if let Some(side) =
        field_str(Some(identity), &["side"]).or_else(|| field_str(Some(identity), &["side_code"]))
    {
        out.insert("side".to_string(), Value::String(side.to_string()));
    }
    if let Some(code) = field_str(Some(identity), &["code"]) {
        out.insert("code".to_string(), Value::String(code.to_string()));
    }
    Value::Object(out)
}

fn insert_editor_char(editor: &mut DeckEditor, ch: char) {
    clamp_editor_cursor(editor);
    if ch == '\n' && editor_cursor_line_col(editor).0 < 3 {
        editor_enter(editor);
        return;
    }
    let byte = byte_index(&editor.text, editor.cursor);
    editor.text.insert(byte, ch);
    editor.cursor += 1;
    clamp_editor_cursor(editor);
}

fn delete_before_cursor(editor: &mut DeckEditor) {
    if editor.cursor == 0 {
        return;
    }
    clamp_editor_cursor(editor);
    let (line, column) = editor_cursor_line_col(editor);
    if line <= 3 && column <= editor_min_column(editor, line) {
        return;
    }
    let start = byte_index(&editor.text, editor.cursor - 1);
    let end = byte_index(&editor.text, editor.cursor);
    editor.text.replace_range(start..end, "");
    editor.cursor -= 1;
    clamp_editor_cursor(editor);
}

fn delete_at_cursor(editor: &mut DeckEditor) {
    if editor.cursor >= editor_char_len(editor) {
        return;
    }
    clamp_editor_cursor(editor);
    let (line, column) = editor_cursor_line_col(editor);
    let line_len = editor_line_len(editor, line);
    if line < 3 && (column < editor_min_column(editor, line) || column >= line_len) {
        return;
    }
    let start = byte_index(&editor.text, editor.cursor);
    let end = byte_index(&editor.text, editor.cursor + 1);
    editor.text.replace_range(start..end, "");
    clamp_editor_cursor(editor);
}

fn editor_enter(editor: &mut DeckEditor) {
    clamp_editor_cursor(editor);
    let (line, _) = editor_cursor_line_col(editor);
    if line < 3 {
        let next_line = line + 1;
        if next_line >= editor_line_count(editor) {
            insert_card_row_after(editor, line);
        } else {
            editor.cursor =
                editor_line_start(editor, next_line) + editor_min_column(editor, next_line);
        }
        return;
    }
    if line < DECK_CARD_START_LINE {
        if editor_line_count(editor) > DECK_CARD_START_LINE {
            editor.cursor = editor_line_start(editor, DECK_CARD_START_LINE)
                + editor_line_len(editor, DECK_CARD_START_LINE);
        } else {
            insert_card_row_after(editor, line);
        }
        return;
    }
    if editor_line_text(editor, line).trim().is_empty() {
        replace_editor_line(editor, line, "1 ");
    } else {
        insert_card_row_after(editor, line);
    }
}

fn move_editor_cursor_left(editor: &mut DeckEditor) {
    let (line, column) = editor_cursor_line_col(editor);
    let min_column = editor_min_column(editor, line);
    if column > min_column {
        editor.cursor = editor.cursor.saturating_sub(1);
        return;
    }
    if line > 0 {
        let previous_line = line - 1;
        editor.cursor =
            editor_line_start(editor, previous_line) + editor_line_len(editor, previous_line);
        clamp_editor_cursor(editor);
    }
}

fn move_editor_cursor_line(editor: &mut DeckEditor, delta: isize) {
    let (line, column) = editor_cursor_line_col(editor);
    let line_count = editor_line_count(editor);
    let next_line =
        (line as isize + delta).clamp(0, line_count.saturating_sub(1) as isize) as usize;
    let min_column = editor_min_column(editor, next_line);
    let target_column = column.clamp(min_column, editor_line_len(editor, next_line));
    editor.cursor = editor_line_start(editor, next_line) + target_column;
}

fn clear_editor_line(editor: &mut DeckEditor) {
    let (line, _) = editor_cursor_line_col(editor);
    let start = editor_line_start(editor, line);
    let min_column = editor_min_column(editor, line);
    let value_start = start + min_column;
    let end = start + editor_line_len(editor, line);
    let value_start_byte = byte_index(&editor.text, value_start);
    let end_byte = byte_index(&editor.text, end);
    editor.text.replace_range(value_start_byte..end_byte, "");
    editor.cursor = value_start;
}

fn metadata_line_value(editor: &DeckEditor, line: usize) -> Option<String> {
    let start = editor_line_start(editor, line);
    let line_len = editor_line_len(editor, line);
    if line_len == 0 && line >= editor_line_count(editor) {
        return None;
    }
    let value_start = start + editor_min_column(editor, line);
    let value_len = line_len.saturating_sub(editor_min_column(editor, line));
    Some(
        editor
            .text
            .chars()
            .skip(value_start)
            .take(value_len)
            .collect(),
    )
}

fn current_card_query(editor: &DeckEditor) -> String {
    let (line, _) = editor_cursor_line_col(editor);
    card_query_from_line(&editor_line_text(editor, line))
}

fn card_query_from_line(line: &str) -> String {
    let content = line.trim_start();
    let Some((qty, title)) = content.split_once(char::is_whitespace) else {
        return if content.parse::<i64>().is_ok() {
            String::new()
        } else {
            content.to_string()
        };
    };
    if qty.parse::<i64>().is_ok() {
        title.trim_start().to_string()
    } else {
        content.to_string()
    }
}

fn replace_card_line_title(editor: &mut DeckEditor, title: &str) {
    let (line, _) = editor_cursor_line_col(editor);
    let line_start = editor_line_start(editor, line);
    let line_end = line_start + editor_line_len(editor, line);
    let line_text = editor_line_text(editor, line);
    let leading = line_text
        .chars()
        .take_while(|ch| ch.is_whitespace())
        .count();
    let content = line_text.trim_start();
    let qty = content
        .split_once(char::is_whitespace)
        .and_then(|(qty, _)| qty.parse::<i64>().ok())
        .or_else(|| content.parse::<i64>().ok())
        .filter(|qty| *qty > 0)
        .unwrap_or(1);
    let replacement = format!("{}{qty} {title}", " ".repeat(leading));
    let start_byte = byte_index(&editor.text, line_start);
    let end_byte = byte_index(&editor.text, line_end);
    editor
        .text
        .replace_range(start_byte..end_byte, &replacement);
    editor.cursor = line_start + replacement.chars().count();
}

fn replace_metadata_value(editor: &mut DeckEditor, line: usize, value: &str) {
    let start = editor_line_start(editor, line);
    let min_column = editor_min_column(editor, line);
    let value_start = start + min_column;
    let end = start + editor_line_len(editor, line);
    let value_start_byte = byte_index(&editor.text, value_start);
    let end_byte = byte_index(&editor.text, end);
    editor.text.replace_range(value_start_byte..end_byte, value);
    editor.cursor = value_start + value.chars().count();
}

fn editor_line_text(editor: &DeckEditor, line: usize) -> String {
    let start = editor_line_start(editor, line);
    editor
        .text
        .chars()
        .skip(start)
        .take_while(|ch| *ch != '\n')
        .collect()
}

fn replace_editor_line(editor: &mut DeckEditor, line: usize, replacement: &str) {
    let start = editor_line_start(editor, line);
    let end = start + editor_line_len(editor, line);
    let start_byte = byte_index(&editor.text, start);
    let end_byte = byte_index(&editor.text, end);
    editor.text.replace_range(start_byte..end_byte, replacement);
    editor.cursor = start + replacement.chars().count();
}

fn insert_card_row_after(editor: &mut DeckEditor, line: usize) {
    let insert_at = editor_line_start(editor, line) + editor_line_len(editor, line);
    let insert_byte = byte_index(&editor.text, insert_at);
    editor.text.insert_str(insert_byte, "\n1 ");
    editor.cursor = insert_at + "\n1 ".chars().count();
}

fn clamp_editor_cursor(editor: &mut DeckEditor) {
    editor.cursor = editor.cursor.min(editor_char_len(editor));
    let (line, column) = editor_cursor_line_col(editor);
    let min_column = editor_min_column(editor, line);
    if column < min_column {
        editor.cursor = editor_line_start(editor, line) + min_column;
    }
}

fn editor_cursor_line_col(editor: &DeckEditor) -> (usize, usize) {
    let mut line = 0;
    let mut column = 0;
    for (idx, ch) in editor.text.chars().enumerate() {
        if idx >= editor.cursor {
            break;
        }
        if ch == '\n' {
            line += 1;
            column = 0;
        } else {
            column += 1;
        }
    }
    (line, column)
}

fn editor_line_count(editor: &DeckEditor) -> usize {
    editor.text.chars().filter(|ch| *ch == '\n').count() + 1
}

fn editor_line_start(editor: &DeckEditor, target_line: usize) -> usize {
    if target_line == 0 {
        return 0;
    }
    let mut line = 0;
    for (idx, ch) in editor.text.chars().enumerate() {
        if ch == '\n' {
            line += 1;
            if line == target_line {
                return idx + 1;
            }
        }
    }
    editor_char_len(editor)
}

fn editor_line_len(editor: &DeckEditor, target_line: usize) -> usize {
    let start = editor_line_start(editor, target_line);
    editor
        .text
        .chars()
        .skip(start)
        .take_while(|ch| *ch != '\n')
        .count()
}

fn editor_min_column(editor: &DeckEditor, line: usize) -> usize {
    let label_len = match line {
        0 => "Name: ".chars().count(),
        1 => "Identity: ".chars().count(),
        2 => "Format: ".chars().count(),
        _ => 0,
    };
    label_len.min(editor_line_len(editor, line))
}

fn default_identity(model: &Model, side: &str) -> Option<Value> {
    model
        .card_definitions
        .iter()
        .filter(|card| is_identity_for_side(card, side))
        .min_by(|left, right| card_display_title(left).cmp(&card_display_title(right)))
        .cloned()
}

fn is_identity_for_side(card: &Value, side: &str) -> bool {
    field_str(Some(card), &["type"])
        .or_else(|| field_str(Some(card), &["type_code"]))
        .is_some_and(|card_type| card_type.eq_ignore_ascii_case("Identity"))
        && field_str(Some(card), &["side"])
            .or_else(|| field_str(Some(card), &["side_code"]))
            .is_some_and(|card_side| card_side.eq_ignore_ascii_case(side))
}

fn card_display_title(card: &Value) -> String {
    field_str(Some(card), &["title"])
        .or_else(|| field_str(Some(card), &["name"]))
        .or_else(|| field_str(Some(card), &["printed-title"]))
        .unwrap_or("")
        .to_string()
}

fn current_iso_timestamp() -> String {
    let duration = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    epoch_millis_to_iso(duration.as_millis() as i128)
}

fn epoch_millis_to_iso(millis: i128) -> String {
    let seconds = millis.div_euclid(1000);
    let millis_part = millis.rem_euclid(1000);
    let days = seconds.div_euclid(86_400);
    let second_of_day = seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let hour = second_of_day / 3600;
    let minute = (second_of_day % 3600) / 60;
    let second = second_of_day % 60;
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis_part:03}Z")
}

fn civil_from_days(days_since_unix_epoch: i128) -> (i128, i128, i128) {
    let days = days_since_unix_epoch + 719_468;
    let era = days.div_euclid(146_097);
    let doe = days - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = mp + if mp < 10 { 3 } else { -9 };
    let year = year + i128::from(month <= 2);
    (year, month, day)
}

fn editor_char_len(editor: &DeckEditor) -> usize {
    editor.text.chars().count()
}

fn byte_index(text: &str, char_index: usize) -> usize {
    text.char_indices()
        .nth(char_index)
        .map(|(idx, _)| idx)
        .unwrap_or(text.len())
}

async fn handle_input_key(
    model: &mut Model,
    client: Option<&SenteClient>,
    key: KeyEvent,
) -> Result<()> {
    match key.code {
        KeyCode::Esc => {
            model.input_active = false;
            model.typing_sent = false;
            model.manual_action_active = false;
        }
        KeyCode::Enter => {
            if model.manual_action_active {
                send_manual_action_input(model, client).await?;
            } else {
                send_chat_input(model, client).await?;
            }
        }
        KeyCode::Backspace => {
            model.chat_input.pop();
        }
        KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            model.chat_input.clear();
        }
        KeyCode::Char(ch) if key.modifiers.is_empty() || key.modifiers == KeyModifiers::SHIFT => {
            if !model.manual_action_active && model.chat_input.is_empty() {
                send_typing_once(model, client).await?;
            }
            model.chat_input.push(ch);
        }
        _ => {}
    }
    Ok(())
}

async fn send_typing_once(model: &mut Model, client: Option<&SenteClient>) -> Result<()> {
    if model.typing_sent || model.game.is_none() {
        return Ok(());
    }
    let (Some(client), Some(gameid)) = (client, model.current_gameid()) else {
        return Ok(());
    };

    client
        .send("netrunner/typing", Some(gameid_str_payload(&gameid)))
        .await?;
    model.typing_sent = true;
    Ok(())
}

async fn send_manual_action_input(model: &mut Model, client: Option<&SenteClient>) -> Result<()> {
    let input = model.chat_input.trim().to_string();
    if input.is_empty() {
        model.chat_input.clear();
        model.manual_action_active = false;
        return Ok(());
    }

    let Some((command, args)) = parse_manual_action(&input) else {
        model.status = "manual action needs a command".to_string();
        return Ok(());
    };

    send_action(model, client, &command, args).await?;
    model.chat_input.clear();
    model.input_active = false;
    model.manual_action_active = false;
    model.status = format!("sent manual {command}");
    Ok(())
}

fn parse_manual_action(input: &str) -> Option<(String, Option<Edn>)> {
    let input = input.trim();
    if input.is_empty() {
        return None;
    }

    let (command, rest) = input
        .split_once(char::is_whitespace)
        .map(|(command, rest)| (command, rest.trim()))
        .unwrap_or((input, ""));
    if rest.is_empty() {
        return Some((command.to_string(), None));
    }

    let args = parse_edn(rest).unwrap_or_else(|_| {
        Edn::Vector(
            rest.split_whitespace()
                .map(|token| parse_edn(token).unwrap_or_else(|_| Edn::string(token)))
                .collect(),
        )
    });
    Some((command.to_string(), Some(args)))
}

async fn send_chat_input(model: &mut Model, client: Option<&SenteClient>) -> Result<()> {
    let msg = model.chat_input.trim().to_string();
    if msg.is_empty() {
        model.chat_input.clear();
        model.typing_sent = false;
        return Ok(());
    }

    let Some(client) = client else {
        model.status = "cannot send chat while offline".to_string();
        return Ok(());
    };
    let Some(gameid) = model.current_gameid() else {
        model.status = "no lobby or game selected for chat".to_string();
        return Ok(());
    };

    if model.game.is_some() {
        client
            .send("netrunner/say", Some(game_say_payload(&gameid, &msg)))
            .await?;
    } else {
        client
            .send("lobby/say", Some(lobby_say_payload(&gameid, &msg)))
            .await?;
    }

    model.chat_input.clear();
    model.typing_sent = false;
    model.status = "sent chat".to_string();
    Ok(())
}

fn callback_status(value: Edn) -> String {
    match value {
        Edn::Integer(200) => "server accepted request".to_string(),
        Edn::Integer(403) => "server rejected request: invalid password or not allowed".to_string(),
        Edn::Integer(404) => "server rejected request: game not found".to_string(),
        other => format!("server callback: {}", other.to_edn()),
    }
}

fn handle_callback(model: &mut Model, value: Edn) {
    match value {
        Edn::Integer(200)
            if model.pending_lobby_gameid.is_some() || model.current_lobby.is_some() => {}
        value => {
            if !matches!(value, Edn::Integer(200)) {
                model.pending_lobby_gameid = None;
            }
            model.status = callback_status(value);
        }
    }
}

fn set_lobby_count_status(model: &mut Model) {
    if model.pending_lobby_gameid.is_none() && model.current_lobby.is_none() && model.game.is_none()
    {
        model.status = format!("{} lobbies", model.lobbies.len());
    }
}

fn selected_lobby_status(model: &Model) -> String {
    let title = model
        .current_lobby
        .as_ref()
        .and_then(|lobby| field_str(Some(lobby), &["title"]));
    let gameid = model.current_gameid();

    match (title, gameid) {
        (Some(title), Some(gameid)) => format!("selected lobby {title} ({gameid})"),
        (Some(title), None) => format!("selected lobby {title}"),
        (None, Some(gameid)) => format!("selected lobby {gameid}"),
        (None, None) => "left lobby".to_string(),
    }
}

async fn send_without_payload(
    model: &mut Model,
    client: Option<&SenteClient>,
    event: &str,
) -> Result<()> {
    if let Some(client) = client {
        client.send(event, None).await?;
        model.status = format!("sent {event}");
    }
    Ok(())
}

async fn set_lobby_side(
    model: &mut Model,
    client: Option<&SenteClient>,
    target_side: &str,
) -> Result<()> {
    let target_side = side_label(target_side);
    if model.current_lobby.is_none() {
        model.status = "join a lobby to choose a side".to_string();
        return Ok(());
    }
    if model.active_game_selected() {
        model.status = "cannot change sides after the game starts".to_string();
        return Ok(());
    }
    let Some(current_side) = model.current_lobby_player_side().map(side_label) else {
        model.status = "join the lobby as a player to choose a side".to_string();
        return Ok(());
    };
    if same_side(&current_side, &target_side) {
        model.status = format!("already {target_side}");
        return Ok(());
    }
    if !model.current_lobby_user_can_swap() {
        model.status = "only the lobby creator can change sides".to_string();
        return Ok(());
    }

    let Some(client) = client else {
        model.status = "cannot change sides while offline".to_string();
        return Ok(());
    };
    let Some(gameid) = model.current_gameid() else {
        model.status = "no lobby selected".to_string();
        return Ok(());
    };

    client.send("lobby/swap", Some(Edn::uuid(gameid))).await?;
    model.status = format!("switching to {target_side}");
    Ok(())
}

async fn send_gameid_string(
    model: &mut Model,
    client: Option<&SenteClient>,
    event: &str,
) -> Result<()> {
    if let (Some(client), Some(gameid)) = (client, model.current_gameid()) {
        client.send(event, Some(Edn::string(gameid))).await?;
        model.status = format!("sent {event}");
    }
    Ok(())
}

async fn send_gameid_str_payload(
    model: &mut Model,
    client: Option<&SenteClient>,
    event: &str,
) -> Result<()> {
    if let (Some(client), Some(gameid)) = (client, model.current_gameid()) {
        client
            .send(event, Some(gameid_str_payload(&gameid)))
            .await?;
        model.status = format!("sent {event}");
    }
    Ok(())
}

async fn send_action(
    model: &mut Model,
    client: Option<&SenteClient>,
    command: &str,
    args: Option<Edn>,
) -> Result<()> {
    if let (Some(client), Some(gameid)) = (client, model.current_gameid()) {
        client
            .send(
                "netrunner/action",
                Some(game_action_payload(&gameid, command, args)),
            )
            .await?;
        model.status = format!("sent {command}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn editor() -> DeckEditor {
        DeckEditor {
            deck_id: None,
            is_new: true,
            side: "Runner".to_string(),
            text: deck_editor_text(
                "",
                "The Professor",
                "reboot",
                &["3 Sure Gamble".to_string()],
            ),
            cursor: "Name: ".chars().count(),
            active: true,
            picker: None,
            picker_index: 0,
        }
    }

    #[test]
    fn deck_editor_protects_metadata_labels() {
        let mut editor = editor();
        delete_before_cursor(&mut editor);
        assert!(editor.text.starts_with("Name: "));

        delete_at_cursor(&mut editor);
        assert!(editor.text.starts_with("Name: "));

        insert_editor_char(&mut editor, 'A');
        assert!(editor.text.starts_with("Name: A"));

        editor.cursor = 0;
        clamp_editor_cursor(&mut editor);
        assert_eq!(editor.cursor, "Name: ".chars().count());
    }

    #[test]
    fn deck_editor_enter_moves_between_metadata_values() {
        let mut editor = editor();
        editor_enter(&mut editor);
        let (line, column) = editor_cursor_line_col(&editor);
        assert_eq!(line, 1);
        assert_eq!(column, "Identity: ".chars().count());

        let before = editor.text.clone();
        delete_before_cursor(&mut editor);
        assert_eq!(editor.text, before);
    }

    #[test]
    fn deck_editor_enter_inserts_one_card_row() {
        let mut editor = editor();
        editor.text = deck_editor_text(
            "Deck",
            "The Professor",
            "reboot",
            &["3 Sure Gamble".to_string(), "2 Diesel".to_string()],
        );
        editor.cursor = editor_line_start(&editor, DECK_CARD_START_LINE)
            + editor_line_len(&editor, DECK_CARD_START_LINE);

        editor_enter(&mut editor);

        let lines = editor.text.split('\n').collect::<Vec<_>>();
        assert_eq!(lines[DECK_CARD_START_LINE], "3 Sure Gamble");
        assert_eq!(lines[DECK_CARD_START_LINE + 1], "1 ");
        assert_eq!(lines[DECK_CARD_START_LINE + 2], "2 Diesel");
    }

    #[test]
    fn empty_deck_editor_keeps_placeholder_card_row() {
        let text = deck_editor_text("Deck", "The Professor", "reboot", &[]);
        let lines = text.split('\n').collect::<Vec<_>>();
        assert_eq!(lines[DECK_CARD_START_LINE], "1 ");

        let parsed = parse_deck_text(&text).unwrap();
        assert!(parsed.cards.is_empty());
    }

    #[test]
    fn deck_date_uses_reteki_iso_format() {
        assert_eq!(epoch_millis_to_iso(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(
            epoch_millis_to_iso(1_756_029_809_123),
            "2025-08-24T10:03:29.123Z"
        );
    }

    #[test]
    fn lobby_deck_selection_accepts_matching_side() {
        let mut model = Model::new("https://reteki.fun".to_string());
        model.user = Some(json!({"_id": "user-1", "username": "alice"}));
        model.current_lobby = Some(json!({
            "players": [
                {"side": "Corp", "user": {"_id": "user-1", "username": "alice"}}
            ]
        }));
        model.decks = vec![json!({
            "_id": "deck-1",
            "identity": {"title": "Jinteki", "side": "Corp"}
        })];

        let selection = selected_deck_for_lobby(&model).unwrap();

        assert_eq!(selection, ("deck-1".to_string(), "Corp".to_string()));
    }

    #[test]
    fn lobby_deck_selection_rejects_wrong_side() {
        let mut model = Model::new("https://reteki.fun".to_string());
        model.user = Some(json!({"_id": "user-1", "username": "alice"}));
        model.current_lobby = Some(json!({
            "players": [
                {"side": "Corp", "user": {"_id": "user-1", "username": "alice"}}
            ]
        }));
        model.decks = vec![json!({
            "_id": "deck-1",
            "identity": {"title": "The Professor", "side": "Runner"}
        })];

        let error = selected_deck_for_lobby(&model).unwrap_err();

        assert_eq!(error, "cannot select Runner deck as Corp");
    }
}

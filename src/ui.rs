use crate::state::{
    DeckEditor, DeckPickerKind, Focus, Model, array_len, card_title, field, field_i64, field_str,
};
use anyhow::Result;
use crossterm::{
    execute,
    style::ResetColor,
    terminal::{EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode},
};
use ratatui::{
    Frame, Terminal,
    backend::CrosstermBackend,
    layout::{Alignment, Constraint, Layout, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, List, ListItem, Paragraph, Wrap},
};
use serde_json::Value;
use std::{
    io::{self, Stdout},
    time::{SystemTime, UNIX_EPOCH},
};

const ACTION_BAR_HEIGHT: u16 = 3;

pub struct TerminalSession {
    terminal: Terminal<CrosstermBackend<Stdout>>,
}

impl TerminalSession {
    pub fn start() -> Result<Self> {
        enable_raw_mode()?;
        execute!(io::stdout(), EnterAlternateScreen)?;
        let backend = CrosstermBackend::new(io::stdout());
        let terminal = Terminal::new(backend)?;
        Ok(Self { terminal })
    }

    pub fn draw(&mut self, f: impl FnOnce(&mut Frame)) -> Result<()> {
        self.terminal.draw(f)?;
        Ok(())
    }
}

impl Drop for TerminalSession {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        let _ = execute!(
            self.terminal.backend_mut(),
            ResetColor,
            LeaveAlternateScreen
        );
        let _ = self.terminal.show_cursor();
    }
}

pub fn draw(frame: &mut Frame, model: &Model) {
    let (area, actions_area) = split_action_bar(frame.area());
    if model.active_game_selected() {
        render_game(frame, area, model);
    } else {
        let body = Layout::horizontal([
            Constraint::Percentage(34),
            Constraint::Percentage(41),
            Constraint::Percentage(25),
        ])
        .split(area);
        render_lobby(frame, body[0], model);
        render_game(frame, body[1], model);
        render_deck_side(frame, body[2], model);
    }
    if let Some(actions_area) = actions_area {
        render_action_bar(frame, actions_area, model);
    }
}

fn split_action_bar(area: Rect) -> (Rect, Option<Rect>) {
    if area.height <= ACTION_BAR_HEIGHT + 4 {
        return (area, None);
    }

    let chunks =
        Layout::vertical([Constraint::Min(1), Constraint::Length(ACTION_BAR_HEIGHT)]).split(area);
    (chunks[0], Some(chunks[1]))
}

struct ActionItem {
    key: Option<String>,
    label: String,
}

fn render_action_bar(frame: &mut Frame, area: Rect, model: &Model) {
    let block = Block::default().borders(Borders::ALL);
    let inner_width = block.inner(area).width as usize;
    frame.render_widget(
        Paragraph::new(action_line(model, inner_width)).block(block),
        area,
    );
}

fn action_line(model: &Model, width: usize) -> Line<'static> {
    let label_limit = if width < 90 { 14 } else { 24 };
    let mut spans = Vec::new();
    for item in action_items(model, label_limit) {
        if !spans.is_empty() {
            spans.push(Span::raw("  "));
        }
        if let Some(key) = item.key {
            spans.push(Span::styled(
                key,
                Style::default().add_modifier(Modifier::REVERSED),
            ));
            if !item.label.is_empty() {
                spans.push(Span::raw(" "));
            }
        }
        if !item.label.is_empty() {
            spans.push(Span::raw(item.label));
        }
    }
    if let Some(status) = action_bar_status(model, width) {
        if !spans.is_empty() {
            spans.push(Span::raw("  |  "));
        }
        spans.push(Span::raw(status));
    }

    if spans.is_empty() {
        Line::from("[none]")
    } else {
        scroll_line(spans, width, model.help_scroll)
    }
}

fn scroll_line(spans: Vec<Span<'static>>, width: usize, scroll: usize) -> Line<'static> {
    if width == 0 {
        return Line::from("");
    }

    let total_width = spans_width(&spans);
    if total_width <= width {
        return Line::from(spans);
    }

    let offset = scroll % (total_width - width + 1);
    Line::from(slice_spans(spans.as_slice(), offset, width))
}

fn spans_width(spans: &[Span<'_>]) -> usize {
    spans.iter().map(|span| span.content.chars().count()).sum()
}

fn slice_spans(spans: &[Span<'_>], skip: usize, take: usize) -> Vec<Span<'static>> {
    let mut out = Vec::new();
    let mut consumed = 0;
    let mut remaining = take;

    for span in spans {
        if remaining == 0 {
            break;
        }

        let span_width = span.content.chars().count();
        if consumed + span_width <= skip {
            consumed += span_width;
            continue;
        }

        let start = skip.saturating_sub(consumed);
        let count = (span_width - start).min(remaining);
        let text = span
            .content
            .chars()
            .skip(start)
            .take(count)
            .collect::<String>();

        if !text.is_empty() {
            out.push(Span::styled(text, span.style));
            remaining -= count;
        }
        consumed += span_width;
    }

    out
}

fn action_items(model: &Model, label_limit: usize) -> Vec<ActionItem> {
    if model
        .deck_editor
        .as_ref()
        .is_some_and(|editor| editor.active)
    {
        if model
            .deck_editor
            .as_ref()
            .and_then(|editor| editor.picker)
            .is_some()
        {
            return vec![
                action("Enter", "select"),
                action("Esc", "cancel"),
                action("Up/Down", "choice"),
                action("Ctrl-S", "save deck"),
                action("Ctrl-R", "refresh cards"),
                action("Ctrl-C", "quit"),
            ];
        }
        return vec![
            action("Ctrl-S", "save deck"),
            action("Enter", "pick field"),
            action("Esc", "stop editing"),
            action("Tab", "autocomplete/focus"),
            action("Arrows", "cursor"),
            action("Ctrl-U", "clear"),
            action("Ctrl-R", "refresh cards"),
            action("Ctrl-C", "quit"),
        ];
    }

    if model.input_active {
        return vec![
            action("Enter", "send"),
            action("Tab", "board"),
            action("Esc", "stop typing"),
            action("Ctrl-U", "clear"),
            action("Ctrl-C", "quit"),
        ];
    }

    if model.active_game_selected() {
        return active_game_actions(model, label_limit);
    }

    match model.focus {
        Focus::Lobby => lobby_actions(model),
        Focus::Game => inactive_game_actions(model),
        Focus::Decks => deck_actions(model),
    }
}

fn active_game_actions(model: &Model, label_limit: usize) -> Vec<ActionItem> {
    let mut items = Vec::new();
    if let Some(game) = model.game.as_ref() {
        items.extend(prompt_choice_actions(game, label_limit).into_iter().take(5));
        if items.is_empty() {
            items.extend(
                selected_card_actions(model, game, label_limit)
                    .into_iter()
                    .take(2),
            );
        }
        if items.is_empty() {
            items.extend([
                action("c", "credit"),
                action("d", "draw"),
                action("Space", "continue"),
                action("e", "end turn"),
                action("t", "start turn"),
            ]);
        }
        items.extend([
            action("Tab", "next section/input"),
            action("Shift-Tab", "prev section/input"),
            action("Arrows", "card"),
        ]);
    } else {
        items.push(note("waiting for game state"));
    }

    if model.current_gameid().is_some() {
        items.extend([action("i", "chat"), action("x", "leave")]);
    }
    items.extend([action("k", "concede"), action("q", "quit")]);
    items
}

fn prompt_choice_actions(game: &Value, label_limit: usize) -> Vec<ActionItem> {
    let Some(prompt) = current_prompt(game, viewer_side(game)) else {
        return Vec::new();
    };

    if let Some(choices) = prompt.get("choices").and_then(Value::as_array) {
        return choices
            .iter()
            .take(9)
            .enumerate()
            .map(|(idx, choice)| {
                action(
                    (idx + 1).to_string(),
                    truncate_text(&prompt_choice_label(choice), label_limit),
                )
            })
            .collect();
    }

    if let Some(number) = field_i64(Some(prompt), &["choices", "number"]) {
        return vec![note(format!("choose number up to {number}"))];
    }

    vec![note("prompt active")]
}

fn selected_card_actions(model: &Model, game: &Value, label_limit: usize) -> Vec<ActionItem> {
    let sections = board_sections(game);
    let section = sections
        .get(model.selected_section)
        .or_else(|| sections.first());
    let selected = selected_card_in_section(section, model.selected_card);
    let Some(selected) = selected else {
        return section
            .map(|section| note(format!("{}: {}", section.label, section.empty)))
            .into_iter()
            .collect();
    };

    card_ability_labels(selected.card)
        .into_iter()
        .map(|ability| note(format!("card: {}", truncate_text(&ability, label_limit))))
        .collect()
}

fn lobby_actions(model: &Model) -> Vec<ActionItem> {
    let mut items = Vec::new();
    if !model.lobbies.is_empty() {
        items.push(action("Up/Down", "lobby"));
        let join_label = if model.selected_lobby_rejoinable() {
            "rejoin"
        } else if model.selected_lobby_started() {
            "watch"
        } else {
            "join"
        };
        items.push(action("j", join_label));
        items.push(action("w", "watch"));
    }
    if model.current_lobby.is_some() && !model.active_game_selected() {
        items.extend([
            action("r", "be Runner"),
            action("c", "be Corp"),
            action("i", "chat"),
        ]);
    }
    items.extend([
        action("n", "new lobby"),
        action("Tab", "focus"),
        action("q", "quit"),
    ]);
    items
}

fn inactive_game_actions(model: &Model) -> Vec<ActionItem> {
    let mut items = Vec::new();
    if model.current_lobby.is_some() {
        items.extend([
            action("r", "be Runner"),
            action("c", "be Corp"),
            action("s", "start"),
            action("x", "leave"),
            action("i", "chat"),
        ]);
    } else {
        items.push(note("[inactive]"));
    }
    items.extend([action("Tab", "focus"), action("q", "quit")]);
    items
}

fn deck_actions(model: &Model) -> Vec<ActionItem> {
    let mut items = Vec::new();
    if !model.decks.is_empty() {
        items.push(action("Up/Down", "deck"));
        if model.current_gameid().is_some() {
            items.push(action("Enter", "select"));
        } else {
            items.push(action("Enter", "edit"));
        }
        items.push(action("e", "edit"));
        let delete_label = if model
            .selected_deck_id()
            .is_some_and(|deck_id| model.pending_delete_deck_id.as_deref() == Some(deck_id))
        {
            "confirm delete"
        } else {
            "delete"
        };
        items.push(action("Del", delete_label));
    }
    if model.current_lobby.is_some() && !model.active_game_selected() {
        items.extend([
            action("r", "be Runner"),
            action("c", "be Corp"),
            action("i", "chat"),
        ]);
    } else {
        items.extend([action("r", "new runner"), action("c", "new corp")]);
    }
    items.extend([
        action("Ctrl-S", "save draft"),
        action("Ctrl-R", "refresh cards"),
        action("Tab", "focus"),
        action("q", "quit"),
    ]);
    items
}

fn action_bar_status(model: &Model, width: usize) -> Option<String> {
    let status = model.status.as_str();
    if status.is_empty()
        || status.starts_with("diff ")
        || status == "Sente keepalive"
        || status.starts_with("websocket opened")
    {
        return None;
    }
    Some(truncate_text(status, width.saturating_div(3).clamp(16, 48)))
}

fn action(key: impl Into<String>, label: impl Into<String>) -> ActionItem {
    ActionItem {
        key: Some(key.into()),
        label: label.into(),
    }
}

fn note(label: impl Into<String>) -> ActionItem {
    ActionItem {
        key: None,
        label: label.into(),
    }
}

fn render_lobby(frame: &mut Frame, area: Rect, model: &Model) {
    let items = model
        .lobbies
        .iter()
        .enumerate()
        .map(|(idx, lobby)| {
            let selected = idx == model.selected_lobby && model.focus == Focus::Lobby;
            let title = field_str(Some(lobby), &["title"]).unwrap_or("[untitled]");
            let format = field_str(Some(lobby), &["format"]).unwrap_or("?");
            let room = field_str(Some(lobby), &["room"]).unwrap_or("?");
            let started = lobby
                .get("started")
                .and_then(Value::as_bool)
                .map(|started| if started { "running" } else { "open" })
                .unwrap_or("open");
            let players = lobby
                .get("players")
                .and_then(Value::as_array)
                .map(|players| {
                    players
                        .iter()
                        .filter_map(|player| field_str(Some(player), &["user", "username"]))
                        .collect::<Vec<_>>()
                        .join(" vs ")
                })
                .unwrap_or_default();
            let prefix = if selected { "> " } else { "  " };
            ListItem::new(vec![
                Line::from(vec![
                    Span::raw(prefix),
                    Span::styled(
                        title,
                        Style::default().add_modifier(if selected {
                            Modifier::REVERSED
                        } else {
                            Modifier::empty()
                        }),
                    ),
                ]),
                Line::from(format!("   {format} / {room} / {started}  {players}")),
            ])
        })
        .collect::<Vec<_>>();

    let block = titled_block("Lobbies", model.focus == Focus::Lobby);
    if items.is_empty() {
        let inner = block.inner(area);
        frame.render_widget(block, area);
        if inner.height > 0 && inner.width > 0 {
            let line = Rect {
                y: inner.y + inner.height / 2,
                height: 1,
                ..inner
            };
            frame.render_widget(Paragraph::new("[none]").alignment(Alignment::Center), line);
        }
    } else {
        frame.render_widget(List::new(items).block(block), area);
    }
}

fn render_game(frame: &mut Frame, area: Rect, model: &Model) {
    if let Some(game) = model.game.as_ref() {
        render_active_game(frame, area, model, game);
        return;
    }

    let block = if model.active_game_selected() {
        Block::default().borders(Borders::ALL)
    } else {
        titled_block("Lobby", model.focus == Focus::Game)
    };
    if let Some(lobby) = model.current_lobby.as_ref() {
        render_pending_lobby(frame, area, model, lobby, block);
    } else {
        let inner = block.inner(area);
        frame.render_widget(block, area);
        if inner.height > 0 && inner.width > 0 {
            let line = Rect {
                y: inner.y + inner.height / 2,
                height: 1,
                ..inner
            };
            frame.render_widget(
                Paragraph::new("[inactive]").alignment(Alignment::Center),
                line,
            );
        }
    }
}

fn render_active_game(frame: &mut Frame, area: Rect, model: &Model, game: &Value) {
    if area.height < 12 || area.width < 60 {
        render_compact_game(frame, area, game);
        return;
    }

    let chunks = Layout::vertical([Constraint::Length(3), Constraint::Min(8)]).split(area);
    render_game_summary(frame, chunks[0], game);

    let body = if chunks[1].width >= 80 {
        Layout::horizontal([Constraint::Percentage(68), Constraint::Percentage(32)])
            .split(chunks[1])
    } else {
        Layout::vertical([Constraint::Percentage(68), Constraint::Percentage(32)]).split(chunks[1])
    };
    let focus = focused_board_focus(game, model.selected_section, model.selected_card);
    render_board_stack(frame, body[0], game, focus);
    render_action_panel(frame, body[1], model, game, focus);
}

fn render_compact_game(frame: &mut Frame, area: Rect, game: &Value) {
    let mut lines = vec![game_summary_line(game)];
    lines.extend(hand_lines(game, area.width, 5));
    lines.extend(side_summary_lines(
        game,
        "corp",
        None,
        None,
        usize::MAX,
        usize::MAX,
    ));
    lines.extend(side_summary_lines(
        game,
        "runner",
        None,
        None,
        usize::MAX,
        usize::MAX,
    ));
    lines.extend(prompt_lines(game));
    lines.extend(log_lines(game, 6));

    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), area);
}

fn render_game_summary(frame: &mut Frame, area: Rect, game: &Value) {
    frame.render_widget(
        Paragraph::new(vec![
            game_summary_line(game),
            Line::from(vec![
                Span::styled("Corp ", Style::default().add_modifier(Modifier::REVERSED)),
                Span::raw(identity_title(game, "corp")),
                Span::raw("  vs  "),
                Span::styled("Runner ", Style::default().add_modifier(Modifier::REVERSED)),
                Span::raw(identity_title(game, "runner")),
            ]),
        ])
        .block(Block::default().borders(Borders::BOTTOM)),
        area,
    );
}

fn game_summary_line(game: &Value) -> Line<'static> {
    let active_player = field_str(Some(game), &["active-player"]).unwrap_or("-");
    let turn = field_i64(Some(game), &["turn"]).unwrap_or(0);
    let side = viewer_side(game);
    let run = run_summary(game);
    Line::from(vec![
        Span::styled(
            format!("Turn {turn}"),
            Style::default().add_modifier(Modifier::REVERSED),
        ),
        Span::raw(format!("  active {active_player}  you: {side}")),
        Span::raw(run.map(|run| format!("  {run}")).unwrap_or_default()),
    ])
}

fn viewer_side(game: &Value) -> &'static str {
    match field_str(Some(game), &["side"]) {
        Some(side) if side.eq_ignore_ascii_case("corp") => "corp",
        Some(side) if side.eq_ignore_ascii_case("runner") => "runner",
        _ => "spectator",
    }
}

fn side_order(game: &Value) -> (&'static str, &'static str) {
    match viewer_side(game) {
        "corp" => ("runner", "corp"),
        "runner" => ("corp", "runner"),
        _ => ("corp", "runner"),
    }
}

fn render_board_stack(frame: &mut Frame, area: Rect, game: &Value, focus: BoardFocus) {
    let run_height = 3;
    let (top_side, bottom_side) = side_order(game);
    let mut counters = BoardCounters::default();
    let chunks = Layout::vertical([
        Constraint::Percentage(45),
        Constraint::Length(run_height),
        Constraint::Percentage(55),
    ])
    .split(area);

    render_side_board(frame, chunks[0], game, top_side, true, &mut counters, focus);
    render_run_strip(frame, chunks[1], game);
    render_side_board(
        frame,
        chunks[2],
        game,
        bottom_side,
        false,
        &mut counters,
        focus,
    );
}

fn render_run_strip(frame: &mut Frame, area: Rect, game: &Value) {
    if area.height == 0 {
        return;
    }

    let text = run_summary(game).unwrap_or_else(|| "No active run".to_string());
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled("Run  ", Style::default().add_modifier(Modifier::REVERSED)),
            Span::raw(text),
        ]))
        .block(Block::default().borders(Borders::TOP | Borders::BOTTOM)),
        area,
    );
}

fn render_side_board(
    frame: &mut Frame,
    area: Rect,
    game: &Value,
    side: &str,
    top_side: bool,
    counters: &mut BoardCounters,
    focus: BoardFocus,
) {
    if side == "corp" {
        render_corp_board(frame, area, game, top_side, counters, focus);
        return;
    }
    if side == "runner" {
        render_runner_board(frame, area, game, top_side, counters, focus);
        return;
    }

    frame.render_widget(
        Paragraph::new(side_board_lines(
            game, side, top_side, counters, focus, area,
        ))
        .wrap(Wrap { trim: false }),
        area,
    );
}

fn render_corp_board(
    frame: &mut Frame,
    area: Rect,
    game: &Value,
    top_side: bool,
    counters: &mut BoardCounters,
    focus: BoardFocus,
) {
    if area.height == 0 || area.width == 0 {
        return;
    }

    let identity = identity_board_card(game, "corp", &mut counters.card);
    let identity_section = identity.as_ref().map(|_| counters.take_section());
    let summary_lines = side_summary_lines(
        game,
        "corp",
        identity.as_ref(),
        identity_section,
        focus.section,
        focus.card,
    );
    let summary_height = (summary_lines.len() as u16).min(area.height);
    let chunks =
        Layout::vertical([Constraint::Length(summary_height), Constraint::Min(0)]).split(area);
    frame.render_widget(Paragraph::new(summary_lines), chunks[0]);

    let sections = corp_board_sections(game, top_side, &mut counters.card);
    render_corp_sections(frame, chunks[1], sections, top_side, counters, focus);
}

fn render_corp_sections(
    frame: &mut Frame,
    area: Rect,
    sections: CorpBoardSections<'_>,
    top_side: bool,
    counters: &mut BoardCounters,
    focus: BoardFocus,
) {
    if area.height == 0 || area.width == 0 {
        return;
    }

    let scored_section = if top_side {
        Some(counters.take_section())
    } else {
        None
    };
    let scored_height = scored_group_height(&sections.scored, area).min(area.height);
    if scored_height == 0 {
        render_corp_server_columns(frame, area, &sections.servers, counters, focus);
        if !top_side {
            counters.take_section();
        }
        return;
    }

    let chunks = if top_side {
        Layout::vertical([Constraint::Length(scored_height), Constraint::Min(0)]).split(area)
    } else {
        Layout::vertical([Constraint::Min(0), Constraint::Length(scored_height)]).split(area)
    };
    let (scored_area, server_area) = if top_side {
        (chunks[0], chunks[1])
    } else {
        (chunks[1], chunks[0])
    };

    if let Some(scored_section) = scored_section {
        render_card_group(
            frame,
            scored_area,
            &sections.scored,
            focus.card,
            scored_section == focus.section,
        );
    }
    render_corp_server_columns(frame, server_area, &sections.servers, counters, focus);
    if !top_side {
        let scored_section = counters.take_section();
        render_card_group(
            frame,
            scored_area,
            &sections.scored,
            focus.card,
            scored_section == focus.section,
        );
    }
}

fn scored_group_height(group: &CardGroup<'_>, area: Rect) -> u16 {
    if area.height <= 1 {
        return area.height;
    }
    let wanted = if group.cards.is_empty() {
        2
    } else {
        (group.cards.len() as u16 + 1).min(4)
    };
    wanted.min(area.height.saturating_sub(1))
}

fn render_corp_server_columns(
    frame: &mut Frame,
    area: Rect,
    columns: &[ServerColumn<'_>],
    counters: &mut BoardCounters,
    focus: BoardFocus,
) {
    if area.height == 0 || area.width == 0 {
        return;
    }
    if columns.is_empty() {
        frame.render_widget(Paragraph::new("Servers: none"), area);
        return;
    }

    let chunks = overlapping_server_column_areas(area, columns.len());
    let mut render_jobs = columns
        .iter()
        .zip(chunks)
        .map(|(column, chunk)| {
            let section_index = counters.take_section();
            (column, chunk, section_index)
        })
        .collect::<Vec<_>>();

    let selected = render_jobs
        .iter()
        .position(|(_, _, section_index)| *section_index == focus.section);
    if let Some(selected) = selected {
        let job = render_jobs.remove(selected);
        render_jobs.push(job);
    }

    for (column, chunk, section_index) in render_jobs {
        render_server_column(
            frame,
            chunk,
            column,
            focus.card,
            section_index == focus.section,
        );
    }
}

fn overlapping_server_column_areas(area: Rect, count: usize) -> Vec<Rect> {
    if count == 0 || area.width == 0 {
        return Vec::new();
    }

    let column_width = SERVER_COLUMN_WIDTH.min(area.width);
    if count == 1 {
        return vec![Rect {
            width: column_width,
            ..area
        }];
    }

    let ideal_width = (column_width as usize * count) + count.saturating_sub(1);
    (0..count)
        .map(|index| {
            let offset = if ideal_width <= area.width as usize {
                (column_width + 1).saturating_mul(index as u16)
            } else {
                let available = area.width.saturating_sub(column_width) as usize;
                ((available * index) / count.saturating_sub(1)) as u16
            };
            let x = area.x + offset;
            Rect {
                x,
                width: column_width,
                ..area
            }
        })
        .collect()
}

fn render_server_column(
    frame: &mut Frame,
    area: Rect,
    column: &ServerColumn<'_>,
    selected_card: usize,
    section_selected: bool,
) {
    if area.height == 0 || area.width == 0 {
        return;
    }

    let style = selected_style(section_selected);
    let block = Block::default()
        .title(Span::styled(
            section_title(&column.label, section_selected),
            style,
        ))
        .border_style(style)
        .borders(Borders::ALL);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.height == 0 || inner.width == 0 {
        return;
    }

    let mut lines = Vec::new();
    for group in &column.groups {
        if matches!(group.visibility, CardGroupVisibility::WhenSelected)
            && !section_selected
            && !group.cards.iter().any(|card| card.index == selected_card)
        {
            continue;
        }
        let group_area = Rect {
            height: inner.height.saturating_sub(lines.len() as u16),
            ..inner
        };
        lines.extend(card_group_body_lines(group, group_area, selected_card));
        if lines.len() >= inner.height as usize {
            break;
        }
    }
    if lines.is_empty() {
        lines.push(Line::from("none"));
    }
    frame.render_widget(Paragraph::new(lines), inner);
}

fn render_card_group(
    frame: &mut Frame,
    area: Rect,
    group: &CardGroup<'_>,
    selected_card: usize,
    section_selected: bool,
) {
    if area.height == 0 || area.width == 0 {
        return;
    }

    let mut lines = Vec::new();
    append_card_group_lines(&mut lines, group, area, selected_card, section_selected);
    frame.render_widget(Paragraph::new(lines), area);
}

fn render_runner_board(
    frame: &mut Frame,
    area: Rect,
    game: &Value,
    top_side: bool,
    counters: &mut BoardCounters,
    focus: BoardFocus,
) {
    if area.height == 0 || area.width == 0 {
        return;
    }

    let identity = identity_board_card(game, "runner", &mut counters.card);
    let identity_section = identity.as_ref().map(|_| counters.take_section());
    let summary_lines = side_summary_lines(
        game,
        "runner",
        identity.as_ref(),
        identity_section,
        focus.section,
        focus.card,
    );
    let summary_height = (summary_lines.len() as u16).min(area.height);
    let chunks =
        Layout::vertical([Constraint::Length(summary_height), Constraint::Min(0)]).split(area);
    frame.render_widget(Paragraph::new(summary_lines), chunks[0]);

    let sections = runner_board_sections(game, top_side, &mut counters.card);
    render_runner_sections(frame, chunks[1], &sections, counters, focus);
}

fn render_runner_sections(
    frame: &mut Frame,
    area: Rect,
    sections: &RunnerBoardSections<'_>,
    counters: &mut BoardCounters,
    focus: BoardFocus,
) {
    if area.height == 0 || area.width == 0 {
        return;
    }

    let narrow_width = RUNNER_LIST_COLUMN_WIDTH.min(area.width);
    let right_min = area
        .width
        .saturating_sub((narrow_width + 1).saturating_mul(2));
    let chunks = if right_min >= 18 {
        Layout::horizontal([
            Constraint::Length(narrow_width),
            Constraint::Length(narrow_width),
            Constraint::Min(18),
        ])
        .spacing(1)
        .split(area)
    } else {
        Layout::horizontal([
            Constraint::Ratio(1, 4),
            Constraint::Ratio(1, 4),
            Constraint::Ratio(1, 2),
        ])
        .spacing(1)
        .split(area)
    };

    let scored_section = counters.take_section();
    render_card_group_block(
        frame,
        chunks[0],
        &sections.scored,
        focus.card,
        scored_section == focus.section,
    );

    let list_chunks =
        Layout::vertical([Constraint::Ratio(1, 2), Constraint::Ratio(1, 2)]).split(chunks[1]);
    let archives_section = counters.take_section();
    render_card_group_block(
        frame,
        list_chunks[0],
        &sections.archives,
        focus.card,
        archives_section == focus.section,
    );
    let grip_section = counters.take_section();
    render_card_group_block(
        frame,
        list_chunks[1],
        &sections.grip,
        focus.card,
        grip_section == focus.section,
    );
    render_runner_rig_columns(frame, chunks[2], &sections.rows, counters, focus);
}

fn render_runner_rig_columns(
    frame: &mut Frame,
    area: Rect,
    groups: &[CardGroup<'_>],
    counters: &mut BoardCounters,
    focus: BoardFocus,
) {
    if area.height == 0 || area.width == 0 || groups.is_empty() {
        return;
    }

    let count = groups.len();
    let ideal_width = (RUNNER_LIST_COLUMN_WIDTH as usize * count) + count.saturating_sub(1);
    let constraints = if ideal_width <= area.width as usize {
        (0..count)
            .map(|_| Constraint::Length(RUNNER_LIST_COLUMN_WIDTH))
            .collect::<Vec<_>>()
    } else {
        (0..count)
            .map(|_| Constraint::Ratio(1, count as u32))
            .collect::<Vec<_>>()
    };
    let chunks = Layout::horizontal(constraints).spacing(1).split(area);
    for (group, chunk) in groups.iter().zip(chunks.iter()) {
        let section_index = counters.take_section();
        render_card_group_block(
            frame,
            *chunk,
            group,
            focus.card,
            section_index == focus.section,
        );
    }
}

fn render_card_group_block(
    frame: &mut Frame,
    area: Rect,
    group: &CardGroup<'_>,
    selected_card: usize,
    section_selected: bool,
) {
    if area.height == 0 || area.width == 0 {
        return;
    }

    let style = selected_style(section_selected);
    let block = Block::default()
        .title(Span::styled(
            section_title(&group.label, section_selected),
            style,
        ))
        .border_style(style)
        .borders(Borders::ALL);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.height == 0 || inner.width == 0 {
        return;
    }

    let lines = card_group_body_lines(group, inner, selected_card);
    frame.render_widget(Paragraph::new(lines), inner);
}

fn selected_style(selected: bool) -> Style {
    if selected {
        Style::default().add_modifier(Modifier::REVERSED)
    } else {
        Style::default()
    }
}

fn section_title(label: &str, selected: bool) -> String {
    if selected {
        format!("> {label}")
    } else {
        label.to_string()
    }
}

fn card_group_body_lines(
    group: &CardGroup<'_>,
    area: Rect,
    selected_card: usize,
) -> Vec<Line<'static>> {
    match group.layout {
        CardLayout::Grid => card_tile_grid_lines(
            &group.cards,
            area.width as usize,
            area.height as usize,
            selected_card,
            &group.empty,
        ),
        CardLayout::List => card_tile_list_lines(
            &group.cards,
            group.hidden_count,
            area.width as usize,
            area.height as usize,
            selected_card,
            &group.empty,
        ),
        CardLayout::Stack => card_tile_stack_lines(
            &group.cards,
            area.width as usize,
            area.height as usize,
            selected_card,
            &group.empty,
        ),
    }
}

fn side_board_lines(
    game: &Value,
    side: &str,
    top_side: bool,
    counters: &mut BoardCounters,
    focus: BoardFocus,
    area: Rect,
) -> Vec<Line<'static>> {
    let identity = identity_board_card(game, side, &mut counters.card);
    let identity_section = identity.as_ref().map(|_| counters.take_section());
    let mut lines = side_summary_lines(
        game,
        side,
        identity.as_ref(),
        identity_section,
        focus.section,
        focus.card,
    );
    lines.push(Line::from(""));
    for group in side_card_groups(game, side, top_side, &mut counters.card) {
        let section_index = counters.take_section();
        append_card_group_lines(
            &mut lines,
            &group,
            area,
            focus.card,
            section_index == focus.section,
        );
        if lines.len() >= area.height as usize {
            break;
        }
    }
    lines
}

fn append_card_group_lines(
    lines: &mut Vec<Line<'static>>,
    group: &CardGroup<'_>,
    area: Rect,
    selected_card: usize,
    section_selected: bool,
) {
    if matches!(group.visibility, CardGroupVisibility::WhenSelected)
        && !section_selected
        && !group.cards.iter().any(|card| card.index == selected_card)
    {
        return;
    }
    if lines.len() >= area.height as usize {
        return;
    }
    let style = selected_style(section_selected);
    lines.push(Line::from(Span::styled(
        section_title(&group.label, section_selected),
        style,
    )));
    let remaining = (area.height as usize).saturating_sub(lines.len());
    if remaining == 0 {
        return;
    }
    lines.extend(match group.layout {
        CardLayout::Grid => card_tile_grid_lines(
            &group.cards,
            area.width as usize,
            remaining,
            selected_card,
            &group.empty,
        ),
        CardLayout::List => card_tile_list_lines(
            &group.cards,
            group.hidden_count,
            area.width as usize,
            remaining,
            selected_card,
            &group.empty,
        ),
        CardLayout::Stack => card_tile_stack_lines(
            &group.cards,
            area.width as usize,
            remaining,
            selected_card,
            &group.empty,
        ),
    });
}

fn side_summary_lines(
    game: &Value,
    side: &str,
    identity: Option<&BoardCard<'_>>,
    identity_section: Option<usize>,
    selected_section: usize,
    selected_card: usize,
) -> Vec<Line<'static>> {
    let credit = field_i64(Some(game), &[side, "credit"]).unwrap_or(0);
    let click = field_i64(Some(game), &[side, "click"]).unwrap_or(0);
    let points = field_i64(Some(game), &[side, "agenda-point"]).unwrap_or(0);
    let deck = zone_count(game, side, "deck", "deck-count");
    let discard = array_len(Some(game), &[side, "discard"]);
    let selected = identity.is_some_and(|identity| identity.index == selected_card)
        && identity_section == Some(selected_section);
    let marker = if selected { "> " } else { "  " };
    let identity_style = selected_style(selected);

    let mut lines = vec![
        Line::from(vec![
            Span::raw(marker),
            Span::styled(identity_title(game, side), identity_style),
        ]),
        Line::from(format!("{click} clicks  {credit} credits  {points} agenda")),
    ];

    if side != "corp" {
        let memory = field_i64(Some(game), &[side, "memory"])
            .map(|memory| format!("  MU {memory}"))
            .unwrap_or_default();
        lines.push(Line::from(format!("Stack {deck}  Heap {discard}{memory}")));
    }

    lines
}

#[derive(Clone, Copy)]
struct BoardFocus {
    section: usize,
    card: usize,
}

#[derive(Default)]
struct BoardCounters {
    card: usize,
    section: usize,
}

impl BoardCounters {
    fn take_section(&mut self) -> usize {
        let section = self.section;
        self.section += 1;
        section
    }
}

#[derive(Clone)]
struct BoardCard<'a> {
    index: usize,
    side: String,
    zone: String,
    card: &'a Value,
}

struct BoardSection<'a> {
    label: String,
    empty: String,
    cards: Vec<BoardCard<'a>>,
}

#[derive(Clone, Copy)]
enum CardLayout {
    Grid,
    List,
    Stack,
}

#[derive(Clone, Copy)]
enum CardGroupVisibility {
    Always,
    WhenSelected,
}

struct CardGroup<'a> {
    label: String,
    empty: String,
    cards: Vec<BoardCard<'a>>,
    hidden_count: usize,
    layout: CardLayout,
    visibility: CardGroupVisibility,
}

struct ServerColumn<'a> {
    label: String,
    groups: Vec<CardGroup<'a>>,
}

struct CorpBoardSections<'a> {
    servers: Vec<ServerColumn<'a>>,
    scored: CardGroup<'a>,
}

struct RunnerBoardSections<'a> {
    scored: CardGroup<'a>,
    archives: CardGroup<'a>,
    grip: CardGroup<'a>,
    rows: Vec<CardGroup<'a>>,
}

fn render_action_panel(
    frame: &mut Frame,
    area: Rect,
    model: &Model,
    game: &Value,
    focus: BoardFocus,
) {
    let sections = board_sections(game);
    let selected_section = sections.get(focus.section).or_else(|| sections.first());
    let selected = selected_card_in_section(selected_section, focus.card);

    if area.height < 10 {
        let mut lines = selected_detail_lines(selected_section, selected, model);
        lines.extend(prompt_lines(game));
        lines.extend(log_lines(game, 4));
        lines.push(input_line(model, area.width.saturating_sub(2) as usize));
        frame.render_widget(
            Paragraph::new(lines)
                .block(
                    Block::default()
                        .title("Card / Prompt / Log / Input")
                        .borders(Borders::ALL),
                )
                .wrap(Wrap { trim: false }),
            area,
        );
        return;
    }

    let detail_height = if selected.is_some() {
        (area.height / 2).clamp(8, 18)
    } else {
        5
    };
    let chunks =
        Layout::vertical([Constraint::Length(detail_height), Constraint::Min(6)]).split(area);

    frame.render_widget(
        Paragraph::new(selected_detail_lines(selected_section, selected, model))
            .block(
                Block::default()
                    .title(Span::styled(
                        selected_section
                            .map(|section| section.label.as_str())
                            .unwrap_or("Selection"),
                        Style::default().add_modifier(Modifier::REVERSED),
                    ))
                    .borders(Borders::ALL),
            )
            .wrap(Wrap { trim: false }),
        chunks[0],
    );

    render_prompt_log_panel(frame, chunks[1], model, game);
}

fn focused_board_focus(game: &Value, selected_section: usize, selected_card: usize) -> BoardFocus {
    let sections = board_sections(game);
    if sections.is_empty() {
        return BoardFocus {
            section: 0,
            card: usize::MAX,
        };
    }

    let section = selected_section.min(sections.len().saturating_sub(1));
    let card = selected_card_in_section(sections.get(section), selected_card)
        .map(|card| card.index)
        .unwrap_or(usize::MAX);

    BoardFocus { section, card }
}

fn selected_card_in_section<'a>(
    section: Option<&'a BoardSection<'a>>,
    selected_card: usize,
) -> Option<&'a BoardCard<'a>> {
    let section = section?;
    section
        .cards
        .iter()
        .find(|card| card.index == selected_card)
        .or_else(|| section.cards.first())
}

pub fn move_selected_card_section(model: &mut Model, delta: isize) {
    let Some(game) = model.game.as_ref() else {
        model.selected_section = 0;
        model.selected_card = 0;
        return;
    };
    let sections = board_sections(game);
    if sections.is_empty() {
        model.selected_section = 0;
        model.selected_card = 0;
        return;
    }

    let current = model.selected_section.min(sections.len().saturating_sub(1));
    let next = (current as isize + delta).rem_euclid(sections.len() as isize) as usize;
    model.selected_section = next;
    if let Some(card) = sections[next].cards.first() {
        model.selected_card = card.index;
    } else {
        model.selected_card = usize::MAX;
    }
}

pub fn move_selected_card_within_section(model: &mut Model, delta: isize) {
    let Some(game) = model.game.as_ref() else {
        model.selected_section = 0;
        model.selected_card = 0;
        return;
    };
    let sections = board_sections(game);
    if sections.is_empty() {
        model.selected_section = 0;
        model.selected_card = 0;
        return;
    }

    let section_index = model.selected_section.min(sections.len().saturating_sub(1));
    model.selected_section = section_index;
    let section = &sections[section_index];
    if section.cards.is_empty() {
        model.selected_card = usize::MAX;
        return;
    }

    let current = section
        .cards
        .iter()
        .position(|card| card.index == model.selected_card)
        .unwrap_or(0);
    let next = (current as isize + delta).rem_euclid(section.cards.len() as isize) as usize;
    model.selected_card = section.cards[next].index;
}

pub fn move_game_focus(model: &mut Model, delta: isize) {
    let Some(game) = model.game.as_ref() else {
        if model.current_gameid().is_some() {
            model.input_active = !model.input_active;
        }
        return;
    };
    let sections = board_sections(game);
    if sections.is_empty() {
        if model.current_gameid().is_some() {
            model.input_active = !model.input_active;
        }
        return;
    }

    if model.input_active {
        let section_index = if delta < 0 {
            sections.len().saturating_sub(1)
        } else {
            0
        };
        model.selected_section = section_index;
        model.selected_card = sections[section_index]
            .cards
            .first()
            .map(|card| card.index)
            .unwrap_or(usize::MAX);
        model.input_active = false;
        return;
    }

    let current = model.selected_section.min(sections.len().saturating_sub(1));
    let moving_past_last = delta > 0 && current + 1 >= sections.len();
    let moving_before_first = delta < 0 && current == 0;
    if model.current_gameid().is_some() && (moving_past_last || moving_before_first) {
        model.input_active = true;
        return;
    }
    drop(sections);

    move_selected_card_section(model, delta);
}

fn board_sections<'a>(game: &'a Value) -> Vec<BoardSection<'a>> {
    let (top_side, bottom_side) = side_order(game);
    let mut next = 0;
    [(top_side, true), (bottom_side, false)]
        .into_iter()
        .flat_map(|(side, is_top)| side_sections(game, side, is_top, &mut next))
        .collect()
}

fn side_sections<'a>(
    game: &'a Value,
    side: &str,
    top_side: bool,
    next_card: &mut usize,
) -> Vec<BoardSection<'a>> {
    let mut sections = Vec::new();
    if let Some(identity) = identity_board_card(game, side, next_card) {
        sections.push(BoardSection {
            label: format!("{} identity", side_name(side)),
            empty: "identity missing".to_string(),
            cards: vec![identity],
        });
    }

    match side {
        "corp" => {
            sections.extend(corp_sections(game, top_side, next_card));
        }
        "runner" => {
            sections.extend(runner_sections(game, top_side, next_card));
        }
        _ => {
            sections.extend(
                side_card_groups(game, side, top_side, next_card)
                    .into_iter()
                    .map(section_from_group),
            );
        }
    }

    sections
}

fn corp_sections<'a>(
    game: &'a Value,
    top_side: bool,
    next_card: &mut usize,
) -> Vec<BoardSection<'a>> {
    let CorpBoardSections { servers, scored } = corp_board_sections(game, top_side, next_card);
    let scored_section = section_from_group(scored);
    let mut sections = Vec::new();
    if top_side {
        sections.push(scored_section);
        sections.extend(servers.into_iter().map(section_from_server_column));
    } else {
        sections.extend(servers.into_iter().map(section_from_server_column));
        sections.push(scored_section);
    }
    sections
}

fn runner_sections<'a>(
    game: &'a Value,
    top_side: bool,
    next_card: &mut usize,
) -> Vec<BoardSection<'a>> {
    let RunnerBoardSections {
        scored,
        archives,
        grip,
        rows,
    } = runner_board_sections(game, top_side, next_card);
    let mut sections = vec![
        section_from_group(scored),
        section_from_group(archives),
        section_from_group(grip),
    ];
    sections.extend(rows.into_iter().map(section_from_group));
    sections
}

fn section_from_group<'a>(group: CardGroup<'a>) -> BoardSection<'a> {
    BoardSection {
        label: group.label,
        empty: group.empty,
        cards: group.cards,
    }
}

fn section_from_server_column<'a>(column: ServerColumn<'a>) -> BoardSection<'a> {
    BoardSection {
        label: column.label,
        empty: "[empty]".to_string(),
        cards: column
            .groups
            .into_iter()
            .flat_map(|group| group.cards)
            .collect(),
    }
}

fn identity_board_card<'a>(
    game: &'a Value,
    side: &str,
    next_card: &mut usize,
) -> Option<BoardCard<'a>> {
    field(game, &[side, "identity"])
        .map(|identity| board_card(side, "identity", identity, next_card))
}

fn side_card_groups<'a>(
    game: &'a Value,
    side: &str,
    top_side: bool,
    next_card: &mut usize,
) -> Vec<CardGroup<'a>> {
    let mut groups = Vec::new();

    match side {
        "corp" => {
            push_corp_groups(&mut groups, game, top_side, next_card);
        }
        "runner" => {
            let RunnerBoardSections {
                scored,
                archives,
                grip,
                rows,
            } = runner_board_sections(game, top_side, next_card);
            groups.push(scored);
            groups.push(archives);
            groups.push(grip);
            groups.extend(rows);
        }
        _ => {}
    }

    groups
}

fn runner_board_sections<'a>(
    game: &'a Value,
    _top_side: bool,
    next_card: &mut usize,
) -> RunnerBoardSections<'a> {
    let archives = runner_zone_card_group(
        game,
        "Archives",
        "empty",
        &["runner", "discard"],
        CardLayout::List,
        next_card,
    );
    let grip = runner_grip_group(game, next_card);
    let scored = runner_zone_card_group(
        game,
        &format!("Scored ({})", array_len(Some(game), &["runner", "scored"])),
        "none scored",
        &["runner", "scored"],
        CardLayout::List,
        next_card,
    );
    let mut rows = vec![
        runner_zone_card_group(
            game,
            "Programs",
            "none",
            &["runner", "rig", "program"],
            CardLayout::Grid,
            next_card,
        ),
        runner_zone_card_group(
            game,
            "Hardware",
            "none",
            &["runner", "rig", "hardware"],
            CardLayout::Grid,
            next_card,
        ),
        runner_zone_card_group(
            game,
            "Resources",
            "none",
            &["runner", "rig", "resource"],
            CardLayout::Grid,
            next_card,
        ),
    ];

    let facedown = runner_zone_card_group(
        game,
        "Facedown",
        "none",
        &["runner", "rig", "facedown"],
        CardLayout::Grid,
        next_card,
    );
    if !facedown.cards.is_empty() {
        rows.push(facedown);
    }

    RunnerBoardSections {
        scored,
        archives,
        grip,
        rows,
    }
}

fn runner_grip_group<'a>(game: &'a Value, next_card: &mut usize) -> CardGroup<'a> {
    let grip_count = zone_count(game, "runner", "hand", "hand-count");
    let mut cards = Vec::new();
    if let Some(grip) = field(game, &["runner", "hand"]).and_then(Value::as_array) {
        for card in grip {
            cards.push(board_card("runner", "Grip", card, next_card));
        }
    }

    CardGroup {
        label: format!("Grip ({grip_count})"),
        empty: format!("{grip_count} hidden"),
        hidden_count: grip_count.saturating_sub(cards.len()),
        cards,
        layout: CardLayout::List,
        visibility: CardGroupVisibility::Always,
    }
}

fn runner_zone_card_group<'a>(
    game: &'a Value,
    label: &str,
    empty: &str,
    path: &[&str],
    layout: CardLayout,
    next_card: &mut usize,
) -> CardGroup<'a> {
    let cards = field(game, path)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    card_group(
        label,
        empty,
        "runner",
        label,
        cards.iter(),
        next_card,
        layout,
    )
}

fn push_corp_groups<'a>(
    groups: &mut Vec<CardGroup<'a>>,
    game: &'a Value,
    top_side: bool,
    next_card: &mut usize,
) {
    let CorpBoardSections { servers, scored } = corp_board_sections(game, top_side, next_card);
    if top_side {
        groups.push(scored);
        groups.extend(servers.into_iter().flat_map(|column| column.groups));
    } else {
        groups.extend(servers.into_iter().flat_map(|column| column.groups));
        groups.push(scored);
    }
}

fn corp_board_sections<'a>(
    game: &'a Value,
    top_side: bool,
    next_card: &mut usize,
) -> CorpBoardSections<'a> {
    let scored_label = format!("Scored ({})", array_len(Some(game), &["corp", "scored"]));
    if top_side {
        let scored = corp_scored_group(game, &scored_label, next_card);
        let servers = corp_server_columns(game, next_card);
        CorpBoardSections { servers, scored }
    } else {
        let servers = corp_server_columns(game, next_card);
        let scored = corp_scored_group(game, &scored_label, next_card);
        CorpBoardSections { servers, scored }
    }
}

fn corp_scored_group<'a>(game: &'a Value, label: &str, next_card: &mut usize) -> CardGroup<'a> {
    let cards = field(game, &["corp", "scored"])
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    card_group(
        label,
        "none scored",
        "corp",
        "Scored",
        cards.iter(),
        next_card,
        CardLayout::List,
    )
}

fn corp_server_columns<'a>(game: &'a Value, next_card: &mut usize) -> Vec<ServerColumn<'a>> {
    let servers = field(game, &["corp", "servers"]).and_then(Value::as_object);
    let mut columns = ["archives", "rd", "hq"]
        .into_iter()
        .map(|name| {
            server_column(
                central_server_label(game, name),
                central_server_name(name),
                servers.and_then(|servers| servers.get(name)),
                central_extra_cards(game, name),
                central_root_empty_text(game, name),
                next_card,
            )
        })
        .collect::<Vec<_>>();

    let mut remotes = servers
        .map(|servers| {
            servers
                .iter()
                .filter(|(name, _)| name.starts_with("remote"))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    remotes.sort_by_key(|(name, _)| remote_number(name));

    if remotes.is_empty() {
        columns.push(ServerColumn {
            label: "Servers".to_string(),
            groups: Vec::new(),
        });
    } else {
        for (name, server) in remotes {
            let label = remote_name(name);
            columns.push(server_column(
                label.clone(),
                &label,
                Some(server),
                None,
                "[empty]",
                next_card,
            ));
        }
    }

    columns
}

fn server_column<'a>(
    label: String,
    zone_label: &str,
    server: Option<&'a Value>,
    extra_cards: Option<&'a Vec<Value>>,
    root_empty: &str,
    next_card: &mut usize,
) -> ServerColumn<'a> {
    let mut groups = Vec::new();

    let root_cards = server
        .and_then(|server| server.get("content"))
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    if !root_cards.is_empty() || !root_empty.is_empty() {
        groups.push(card_group(
            "",
            root_empty,
            "corp",
            &format!("{zone_label} root"),
            root_cards.iter(),
            next_card,
            CardLayout::Grid,
        ));
    }

    let mut ice_cards = Vec::new();
    if let Some(ices) = server
        .and_then(|server| server.get("ices"))
        .and_then(Value::as_array)
    {
        for ice in ices {
            ice_cards.push(board_card(
                "corp",
                &format!("{zone_label} ICE"),
                ice,
                next_card,
            ));
        }
    }
    groups.push(CardGroup {
        label: String::new(),
        empty: "[open]".to_string(),
        cards: ice_cards,
        hidden_count: 0,
        layout: CardLayout::Stack,
        visibility: CardGroupVisibility::Always,
    });

    if let Some(extra_cards) = extra_cards
        && !extra_cards.is_empty()
    {
        let group = if zone_label == "Archives" {
            collapsed_card_group(
                "",
                "hidden",
                "corp",
                zone_label,
                extra_cards.iter(),
                next_card,
                CardLayout::Grid,
            )
        } else {
            card_group(
                "",
                "hidden",
                "corp",
                zone_label,
                extra_cards.iter(),
                next_card,
                CardLayout::Grid,
            )
        };
        groups.push(group);
    }

    ServerColumn { label, groups }
}

fn collapsed_card_group<'a, I>(
    label: &str,
    empty: &str,
    side: &str,
    zone: &str,
    cards: I,
    next_card: &mut usize,
    layout: CardLayout,
) -> CardGroup<'a>
where
    I: IntoIterator<Item = &'a Value>,
{
    CardGroup {
        visibility: CardGroupVisibility::WhenSelected,
        ..card_group(label, empty, side, zone, cards, next_card, layout)
    }
}

fn card_group<'a, I>(
    label: &str,
    empty: &str,
    side: &str,
    zone: &str,
    cards: I,
    next_card: &mut usize,
    layout: CardLayout,
) -> CardGroup<'a>
where
    I: IntoIterator<Item = &'a Value>,
{
    CardGroup {
        label: label.to_string(),
        empty: empty.to_string(),
        cards: cards
            .into_iter()
            .map(|card| board_card(side, zone, card, next_card))
            .collect(),
        hidden_count: 0,
        layout,
        visibility: CardGroupVisibility::Always,
    }
}

fn board_card<'a>(side: &str, zone: &str, card: &'a Value, next_card: &mut usize) -> BoardCard<'a> {
    let index = *next_card;
    *next_card += 1;
    BoardCard {
        index,
        side: side.to_string(),
        zone: zone.to_string(),
        card,
    }
}

fn visible_hand(game: &Value) -> (String, Option<&Vec<Value>>, usize) {
    match viewer_side(game) {
        "corp" => (
            "HQ".to_string(),
            field(game, &["corp", "hand"]).and_then(Value::as_array),
            zone_count(game, "corp", "hand", "hand-count"),
        ),
        "runner" => (
            "Grip".to_string(),
            field(game, &["runner", "hand"]).and_then(Value::as_array),
            zone_count(game, "runner", "hand", "hand-count"),
        ),
        _ => {
            if let Some(cards) = field(game, &["runner", "hand"]).and_then(Value::as_array) {
                ("Runner Grip".to_string(), Some(cards), cards.len())
            } else if let Some(cards) = field(game, &["corp", "hand"]).and_then(Value::as_array) {
                ("Corp HQ".to_string(), Some(cards), cards.len())
            } else {
                ("Hand".to_string(), None, 0)
            }
        }
    }
}

fn hand_lines(game: &Value, width: u16, max_lines: usize) -> Vec<Line<'static>> {
    let (_, cards, count) = visible_hand(game);
    let Some(cards) = cards else {
        if count > 0 {
            return vec![Line::from(format!("{count} cards hidden"))];
        }
        return vec![Line::from("No visible hand")];
    };

    if cards.is_empty() {
        return vec![Line::from("No cards")];
    }
    card_grid_lines(cards, width as usize, max_lines)
}

const MINI_CARD_MAX_WIDTH: usize = 16;
const MINI_CARD_HEIGHT: usize = 5;
const SERVER_COLUMN_WIDTH: u16 = MINI_CARD_MAX_WIDTH as u16 + 2;
const RUNNER_LIST_COLUMN_WIDTH: u16 = MINI_CARD_MAX_WIDTH as u16 + 2;
const DECK_ITEM_HEIGHT: usize = 2;

fn card_grid_lines(cards: &[Value], width: usize, max_lines: usize) -> Vec<Line<'static>> {
    if max_lines < MINI_CARD_HEIGHT || width < 16 {
        return vec![Line::from(marquee_text(
            &compact_card_list(Some(cards), 3),
            width,
        ))];
    }

    let card_width = mini_card_width(width);
    let per_row = cards_per_row(width);
    let max_rows = (max_lines / MINI_CARD_HEIGHT).max(1);
    let capacity = (per_row * max_rows).min(cards.len());
    let mut lines = Vec::new();

    for chunk in cards[..capacity].chunks(per_row) {
        let cards = chunk
            .iter()
            .map(|card| mini_card(card, card_width, false))
            .collect::<Vec<_>>();
        for line_idx in 0..MINI_CARD_HEIGHT {
            lines.push(Line::from(
                cards
                    .iter()
                    .map(|card| card[line_idx].clone())
                    .collect::<Vec<_>>()
                    .join(" "),
            ));
        }
    }

    if cards.len() > capacity && lines.len() < max_lines {
        lines.push(Line::from(format!(
            "+ {} more cards",
            cards.len() - capacity
        )));
    }
    lines
}

fn card_tile_grid_lines(
    cards: &[BoardCard<'_>],
    width: usize,
    max_lines: usize,
    selected_card: usize,
    empty: &str,
) -> Vec<Line<'static>> {
    if cards.is_empty() {
        return vec![Line::from(empty.to_string())];
    }
    if max_lines < MINI_CARD_HEIGHT || width < 16 {
        let visible = 4.min(cards.len()).min(width.div_ceil(4).max(1));
        let item_width = compact_card_item_width(width, visible);
        let start = scroll_start(
            cards.len(),
            visible,
            selected_position(cards, selected_card),
        );
        return vec![Line::from(
            cards
                .iter()
                .skip(start)
                .take(visible)
                .map(|card| compact_board_card_label(card, item_width, card.index == selected_card))
                .collect::<Vec<_>>()
                .join(" | "),
        )];
    }

    let card_width = mini_card_width(width);
    let per_row = cards_per_row(width);
    let max_rows = (max_lines / MINI_CARD_HEIGHT).max(1);
    let capacity = (per_row * max_rows).min(cards.len());
    let start = grid_start_index(
        cards.len(),
        per_row,
        max_rows,
        selected_position(cards, selected_card),
    );
    let end = (start + capacity).min(cards.len());
    let mut lines = Vec::new();

    for chunk in cards[start..end].chunks(per_row) {
        let rendered = chunk
            .iter()
            .map(|card| mini_card(card.card, card_width, card.index == selected_card))
            .collect::<Vec<_>>();
        for line_idx in 0..MINI_CARD_HEIGHT {
            lines.push(Line::from(
                rendered
                    .iter()
                    .map(|card| card[line_idx].clone())
                    .collect::<Vec<_>>()
                    .join(" "),
            ));
        }
    }

    if (start > 0 || cards.len() > end) && lines.len() < max_lines {
        lines.push(Line::from(format!(
            "+ {} more cards",
            start + cards.len().saturating_sub(end)
        )));
    }
    lines
}

fn card_tile_list_lines(
    cards: &[BoardCard<'_>],
    hidden_count: usize,
    width: usize,
    max_lines: usize,
    selected_card: usize,
    empty: &str,
) -> Vec<Line<'static>> {
    if cards.is_empty() {
        if hidden_count > 0 {
            let visible = hidden_count.min(max_lines);
            let mut lines = (0..visible)
                .map(|_| {
                    Line::from(format!(
                        "  {}",
                        truncate_text("[hidden]", width.saturating_sub(2))
                    ))
                })
                .collect::<Vec<_>>();
            if hidden_count > visible && lines.len() < max_lines {
                lines.push(Line::from(format!("+ {} more", hidden_count - visible)));
            }
            return lines;
        }
        return vec![Line::from(empty.to_string())];
    }

    let visible = if cards.len() > max_lines && max_lines > 1 {
        max_lines - 1
    } else {
        max_lines
    };
    let start = scroll_start(
        cards.len(),
        visible,
        selected_position(cards, selected_card),
    );
    let item_width = width.saturating_sub(2).max(1);
    let mut lines = cards
        .iter()
        .skip(start)
        .take(visible)
        .map(|card| {
            let selected = card.index == selected_card;
            let marker = if selected { "> " } else { "  " };
            let style = if selected {
                Style::default().add_modifier(Modifier::REVERSED)
            } else {
                Style::default()
            };
            Line::from(vec![
                Span::raw(marker),
                Span::styled(marquee_card_label(card.card, item_width), style),
            ])
        })
        .collect::<Vec<_>>();

    let end = start + lines.len();
    if (start > 0 || cards.len() > end) && lines.len() < max_lines {
        lines.push(Line::from(format!(
            "+ {} more",
            start + cards.len().saturating_sub(end)
        )));
    }
    lines
}

fn compact_card_item_width(width: usize, items: usize) -> usize {
    let separators = items.saturating_sub(1) * 3;
    width
        .saturating_sub(separators)
        .checked_div(items)
        .unwrap_or(0)
        .max(1)
}

fn compact_board_card_label(card: &BoardCard<'_>, width: usize, selected: bool) -> String {
    let marker = if selected { "> " } else { "" };
    let marker_width = marker.chars().count();
    if width <= marker_width {
        return truncate_text(marker, width);
    }

    format!(
        "{marker}{}",
        marquee_card_label(card.card, width - marker_width)
    )
}

fn marquee_card_label(card: &Value, width: usize) -> String {
    marquee_text(&card_label_full(card), width)
}

fn card_tile_stack_lines(
    cards: &[BoardCard<'_>],
    width: usize,
    max_lines: usize,
    selected_card: usize,
    empty: &str,
) -> Vec<Line<'static>> {
    if cards.is_empty() {
        return vec![Line::from(empty.to_string())];
    }
    if max_lines < MINI_CARD_HEIGHT || width < 16 {
        let label_width = width.saturating_sub(2).max(1);
        return cards
            .iter()
            .take(max_lines.max(1))
            .map(|card| {
                Line::from(compact_board_card_label(
                    card,
                    label_width,
                    card.index == selected_card,
                ))
            })
            .collect();
    }

    let card_width = mini_card_width(width);
    let visible = (max_lines / MINI_CARD_HEIGHT).max(1).min(cards.len());
    let start = scroll_start(
        cards.len(),
        visible,
        selected_position(cards, selected_card),
    );
    let mut lines = Vec::new();
    let mut rendered_count = 0;
    for card in cards.iter().skip(start) {
        if lines.len() + MINI_CARD_HEIGHT > max_lines {
            break;
        }
        for line in mini_card(card.card, card_width, card.index == selected_card) {
            lines.push(Line::from(line));
        }
        rendered_count += 1;
    }

    let end = start + rendered_count;
    if (start > 0 || cards.len() > end) && lines.len() < max_lines {
        lines.push(Line::from(format!(
            "+ {} more ICE",
            start + cards.len().saturating_sub(end)
        )));
    }
    lines
}

fn selected_position(cards: &[BoardCard<'_>], selected_card: usize) -> Option<usize> {
    cards.iter().position(|card| card.index == selected_card)
}

fn scroll_start(len: usize, visible: usize, selected: Option<usize>) -> usize {
    if len <= visible || visible == 0 {
        return 0;
    }
    let Some(selected) = selected else {
        return 0;
    };
    selected.saturating_sub(visible.saturating_sub(1))
}

fn grid_start_index(len: usize, per_row: usize, max_rows: usize, selected: Option<usize>) -> usize {
    let capacity = per_row * max_rows;
    if len <= capacity || capacity == 0 {
        return 0;
    }
    let Some(selected) = selected else {
        return 0;
    };
    let selected_row = selected / per_row;
    let start_row = selected_row.saturating_sub(max_rows.saturating_sub(1));
    let max_start_row =
        (len.saturating_sub(1) / per_row).saturating_sub(max_rows.saturating_sub(1));
    start_row.min(max_start_row) * per_row
}

fn mini_card_width(width: usize) -> usize {
    width.min(MINI_CARD_MAX_WIDTH)
}

fn cards_per_row(width: usize) -> usize {
    let card_width = mini_card_width(width);
    ((width + 1) / (card_width + 1)).max(1)
}

fn mini_card(card: &Value, width: usize, selected: bool) -> Vec<String> {
    let inner = width.saturating_sub(2);
    let title = card_label_title(card);
    let type_line = card_type_line(card);
    let stats = mini_card_stats(card);
    let (top_left, top_right, bottom_left, bottom_right, horizontal, vertical) = if selected {
        ("╔", "╗", "╚", "╝", "═", "║")
    } else {
        ("┌", "┐", "└", "┘", "─", "│")
    };
    vec![
        format!("{top_left}{}{top_right}", horizontal.repeat(inner)),
        format!("{vertical}{}{vertical}", fit_title_cell(&title, inner)),
        format!("{vertical}{}{vertical}", fit_cell(&type_line, inner)),
        format!("{vertical}{}{vertical}", fit_cell(&stats, inner)),
        format!("{bottom_left}{}{bottom_right}", horizontal.repeat(inner)),
    ]
}

fn fit_title_cell(value: &str, width: usize) -> String {
    if value == "[hidden]" {
        fit_centered_cell(value, width)
    } else {
        fit_cell(&marquee_text(value, width), width)
    }
}

fn fit_centered_cell(value: &str, width: usize) -> String {
    let value = truncate_text(value, width);
    let len = value.chars().count();
    if len >= width {
        return value;
    }

    let extra = width - len;
    let left = extra / 2;
    let right = extra - left;
    format!("{}{}{}", " ".repeat(left), value, " ".repeat(right))
}

fn card_label_title(card: &Value) -> String {
    if card
        .get("facedown")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        "[facedown]".to_string()
    } else if card_title_is_hidden(card) {
        "[hidden]".to_string()
    } else {
        card_title(card)
    }
}

fn card_title_is_hidden(card: &Value) -> bool {
    field_str(Some(card), &["title"])
        .or_else(|| field_str(Some(card), &["printed-title"]))
        .or_else(|| field_str(Some(card), &["name"]))
        .is_none()
}

fn card_type_line(card: &Value) -> String {
    let card_type = field_str(Some(card), &["type"]).unwrap_or("");
    let subtype = field_str(Some(card), &["subtype"]).unwrap_or("");
    if card_type.is_empty() {
        subtype.to_string()
    } else if subtype.is_empty() {
        card_type.to_string()
    } else {
        format!("{card_type} - {subtype}")
    }
}

fn mini_card_stats(card: &Value) -> String {
    let mut stats = Vec::new();
    if let Some(cost) = field_i64(Some(card), &["cost"]) {
        stats.push(format!("cost {cost}"));
    }
    if let Some(strength) = field_i64(Some(card), &["current-strength"])
        .or_else(|| field_i64(Some(card), &["strength"]))
    {
        stats.push(format!("str {strength}"));
    }
    if let Some(memory) = field_i64(Some(card), &["memoryunits"]) {
        stats.push(format!("mu {memory}"));
    }
    if let Some(trash) = field_i64(Some(card), &["trash"]) {
        stats.push(format!("trash {trash}"));
    }
    if let Some(advancement) = field_i64(Some(card), &["advancementcost"]) {
        stats.push(format!("adv {advancement}"));
    }
    if stats.is_empty() {
        field_str(Some(card), &["faction"])
            .unwrap_or("")
            .to_string()
    } else {
        stats.join("  ")
    }
}

fn fit_cell(value: &str, width: usize) -> String {
    let value = truncate_text(value, width);
    let len = value.chars().count();
    if len >= width {
        value
    } else {
        format!("{value}{}", " ".repeat(width - len))
    }
}

fn selected_detail_lines(
    section: Option<&BoardSection<'_>>,
    selected: Option<&BoardCard<'_>>,
    model: &Model,
) -> Vec<Line<'static>> {
    if let Some(selected) = selected {
        return selected_card_lines(Some(selected), model);
    }

    let Some(section) = section else {
        return vec![Line::from("No section selected")];
    };

    vec![
        Line::from(Span::styled(
            section.label.clone(),
            Style::default().add_modifier(Modifier::REVERSED),
        )),
        Line::from(section.empty.clone()),
    ]
}

fn selected_card_lines(selected: Option<&BoardCard<'_>>, model: &Model) -> Vec<Line<'static>> {
    let Some(selected) = selected else {
        return vec![Line::from("No visible card selected")];
    };
    let card = selected.card;
    let definition = model.card_definition_for(card);
    let mut lines = vec![
        Line::from(Span::styled(
            card_label_title(card),
            Style::default().add_modifier(Modifier::REVERSED),
        )),
        Line::from(format!("{}  {}", side_name(&selected.side), selected.zone)),
    ];

    let type_line = card_type_line(card);
    if !type_line.is_empty() {
        lines.push(Line::from(type_line));
    }

    let stats = mini_card_stats(card);
    if !stats.is_empty() {
        lines.push(Line::from(stats));
    }

    let badges = card_badges(card);
    if !badges.is_empty() {
        lines.push(Line::from(badges.join("  ")));
    }

    if let Some(text) = card_text(card, definition) {
        lines.push(Line::from(""));
        for line in text.lines().take(12) {
            lines.push(Line::from(line.to_string()));
        }
    }

    let abilities = card_ability_labels(card);
    if !abilities.is_empty() {
        lines.push(Line::from(""));
        for ability in abilities.into_iter().take(5) {
            lines.push(Line::from(format!("- {ability}")));
        }
    }

    lines
}

fn side_name(side: &str) -> &'static str {
    match side {
        "corp" => "Corp",
        "runner" => "Runner",
        _ => "Side",
    }
}

fn card_text(card: &Value, definition: Option<&Value>) -> Option<String> {
    [
        "text",
        "printed-text",
        "stripped-text",
        "formatted-text",
        "oracle-text",
        "rules-text",
    ]
    .into_iter()
    .find_map(|key| {
        field_str(Some(card), &[key])
            .or_else(|| definition.and_then(|definition| field_str(Some(definition), &[key])))
    })
    .map(clean_card_text)
    .filter(|text| !text.is_empty())
}

fn clean_card_text(text: &str) -> String {
    let text = text
        .replace("<br />", "\n")
        .replace("<br/>", "\n")
        .replace("<br>", "\n")
        .replace("\\n", "\n");
    let mut out = String::new();
    let mut in_tag = false;
    for ch in text.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            '\r' if !in_tag => {}
            ch if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn card_ability_labels(card: &Value) -> Vec<String> {
    let mut labels = Vec::new();
    for key in ["abilities", "events"] {
        let Some(abilities) = card.get(key).and_then(Value::as_array) else {
            continue;
        };
        for ability in abilities {
            if let Some(label) = field_str(Some(ability), &["label"])
                .or_else(|| field_str(Some(ability), &["msg"]))
                .or_else(|| field_str(Some(ability), &["prompt"]))
                .or_else(|| field_str(Some(ability), &["text"]))
            {
                labels.push(clean_card_text(label));
            }
        }
    }
    labels.retain(|label| !label.is_empty());
    labels
}

fn render_prompt_log_panel(frame: &mut Frame, area: Rect, model: &Model, game: &Value) {
    let prompts = prompt_lines(game);
    if area.height < 8 {
        let mut lines = prompts;
        lines.extend(log_lines(game, 5));
        lines.push(input_line(model, area.width.saturating_sub(2) as usize));
        frame.render_widget(
            Paragraph::new(lines)
                .block(
                    Block::default()
                        .title("Prompt / Log / Input")
                        .borders(Borders::ALL),
                )
                .wrap(Wrap { trim: false }),
            area,
        );
        return;
    }

    let chunks = Layout::vertical([Constraint::Min(4), Constraint::Length(3)]).split(area);
    let prompt_log_area = chunks[0];
    render_input_panel(frame, chunks[1], model);

    let prompt_height = ((prompt_lines(game).len() as u16) + 2)
        .clamp(4, prompt_log_area.height.saturating_sub(4).max(4));
    let chunks = Layout::vertical([Constraint::Length(prompt_height), Constraint::Min(4)])
        .split(prompt_log_area);

    frame.render_widget(
        Paragraph::new(prompt_lines(game))
            .block(
                Block::default()
                    .title(Span::styled(
                        "Prompt",
                        Style::default().add_modifier(Modifier::REVERSED),
                    ))
                    .borders(Borders::ALL),
            )
            .wrap(Wrap { trim: false }),
        chunks[0],
    );
    frame.render_widget(
        Paragraph::new(log_lines(game, chunks[1].height as usize)).wrap(Wrap { trim: false }),
        chunks[1],
    );
}

fn render_input_panel(frame: &mut Frame, area: Rect, model: &Model) {
    if area.height == 0 || area.width == 0 {
        return;
    }

    let style = if model.input_active {
        Style::default().add_modifier(Modifier::REVERSED)
    } else {
        Style::default()
    };
    frame.render_widget(
        Paragraph::new(input_line(model, area.width.saturating_sub(2) as usize))
            .block(
                Block::default()
                    .title(Span::styled("Input", style))
                    .borders(Borders::ALL),
            )
            .wrap(Wrap { trim: false }),
        area,
    );
}

fn input_line(model: &Model, width: usize) -> Line<'static> {
    let prefix = if model.input_active { "> " } else { "  " };
    let text = if model.chat_input.is_empty() {
        String::new()
    } else {
        model.chat_input.clone()
    };
    let available = width.saturating_sub(prefix.chars().count());
    let visible = tail_text(&text, available);
    Line::from(vec![Span::raw(prefix.to_string()), Span::raw(visible)])
}

fn tail_text(value: &str, max: usize) -> String {
    if value.chars().count() <= max {
        return value.to_string();
    }
    value
        .chars()
        .rev()
        .take(max)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect()
}

fn prompt_lines(game: &Value) -> Vec<Line<'static>> {
    let side = viewer_side(game);
    let Some(prompt) = current_prompt(game, side) else {
        return vec![Line::from("No prompt")];
    };

    let mut lines = Vec::new();
    let msg = field_str(Some(prompt), &["msg"])
        .or_else(|| field_str(Some(prompt), &["prompt"]))
        .unwrap_or("");
    if msg.is_empty() {
        lines.push(Line::from("Waiting"));
    } else {
        lines.push(Line::from(msg.to_string()));
    }

    if let Some(choices) = prompt.get("choices").and_then(Value::as_array) {
        for (idx, choice) in choices.iter().take(9).enumerate() {
            lines.push(Line::from(format!(
                "{}. {}",
                idx + 1,
                prompt_choice_label(choice)
            )));
        }
    } else if let Some(number) = field_i64(Some(prompt), &["choices", "number"]) {
        lines.push(Line::from(format!("choose a number up to {number}")));
    } else if let Some(choices) = prompt.get("choices") {
        lines.push(Line::from(compact_value(choices)));
    }

    lines
}

fn current_prompt<'a>(game: &'a Value, side: &str) -> Option<&'a Value> {
    field(game, &[side, "prompt-state"]).or_else(|| {
        field(game, &[side, "prompt"])
            .and_then(Value::as_array)
            .and_then(|prompts| prompts.first())
    })
}

fn prompt_choice_label(choice: &Value) -> String {
    field_str(Some(choice), &["value"])
        .map(ToString::to_string)
        .or_else(|| choice.get("value").map(compact_value))
        .or_else(|| field_str(Some(choice), &["label"]).map(ToString::to_string))
        .unwrap_or_else(|| compact_value(choice))
}

fn log_lines(game: &Value, max: usize) -> Vec<Line<'static>> {
    let Some(log) = game.get("log").and_then(Value::as_array) else {
        return vec![Line::from("No log entries")];
    };
    let mut lines = Vec::new();
    for entry in log.iter().rev().take(max).rev() {
        let text = field_str(Some(entry), &["text"]).unwrap_or("");
        if text.is_empty() {
            continue;
        }
        lines.push(Line::from(log_entry_text(entry, "")));
    }
    if lines.is_empty() {
        lines.push(Line::from("No log entries"));
    }
    lines
}

fn identity_title(game: &Value, side: &str) -> String {
    field_str(Some(game), &[side, "identity", "title"])
        .or_else(|| field_str(Some(game), &[side, "identity", "name"]))
        .or_else(|| field_str(Some(game), &[side, "user", "username"]))
        .unwrap_or(side)
        .to_string()
}

fn run_summary(game: &Value) -> Option<String> {
    let run = game.get("run")?;
    if run.is_null() || run == &Value::Bool(false) {
        return None;
    }
    let server = run
        .get("server")
        .map(compact_value)
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "server".to_string());
    let phase = field_str(Some(run), &["phase"]).unwrap_or("run");
    let position = field_i64(Some(run), &["position"])
        .map(|position| format!(" at ice {position}"))
        .unwrap_or_default();
    Some(format!("running {server}, {phase}{position}"))
}

fn zone_count(game: &Value, side: &str, zone: &str, count_key: &str) -> usize {
    field_i64(Some(game), &[side, count_key])
        .map(|count| count.max(0) as usize)
        .unwrap_or_else(|| array_len(Some(game), &[side, zone]))
}

fn central_server_name(name: &str) -> &'static str {
    match name {
        "hq" => "HQ",
        "rd" => "R&D",
        "archives" => "Archives",
        _ => "Server",
    }
}

fn central_server_label(game: &Value, name: &str) -> String {
    let count = central_server_card_count(game, name);
    format!("{} ({count})", central_server_name(name))
}

fn central_root_empty_text(game: &Value, name: &str) -> &'static str {
    if central_server_card_count(game, name) == 0 {
        "[empty]"
    } else {
        ""
    }
}

fn central_server_card_count(game: &Value, name: &str) -> usize {
    match name {
        "archives" => array_len(Some(game), &["corp", "discard"]),
        "rd" => zone_count(game, "corp", "deck", "deck-count"),
        "hq" => zone_count(game, "corp", "hand", "hand-count"),
        _ => 0,
    }
}

fn central_extra_cards<'a>(game: &'a Value, name: &str) -> Option<&'a Vec<Value>> {
    match name {
        "hq" => field(game, &["corp", "hand"]).and_then(Value::as_array),
        "archives" => field(game, &["corp", "discard"]).and_then(Value::as_array),
        _ => None,
    }
}

fn remote_number(name: &str) -> usize {
    name.trim_start_matches("remote")
        .parse::<usize>()
        .unwrap_or(usize::MAX)
}

fn remote_name(name: &str) -> String {
    match remote_number(name) {
        usize::MAX => name.to_string(),
        number => format!("Server {number}"),
    }
}

fn compact_card_list(cards: Option<&[Value]>, max: usize) -> String {
    let Some(cards) = cards else {
        return "hidden".to_string();
    };
    if cards.is_empty() {
        return "none".to_string();
    }

    let mut labels = cards.iter().take(max).map(card_label).collect::<Vec<_>>();
    if cards.len() > max {
        labels.push(format!("+{}", cards.len() - max));
    }
    labels.join(" | ")
}

fn card_label(card: &Value) -> String {
    truncate_text(&card_label_full(card), 42)
}

fn card_label_full(card: &Value) -> String {
    let facedown = card
        .get("facedown")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let title = if facedown {
        "[facedown]".to_string()
    } else {
        card_title(card)
    };

    let badges = card_badges(card);
    if badges.is_empty() {
        title
    } else {
        format!("{title} ({})", badges.join(", "))
    }
}

fn card_badges(card: &Value) -> Vec<String> {
    let mut badges = Vec::new();
    if card
        .get("rezzed")
        .and_then(Value::as_bool)
        .is_some_and(|rezzed| !rezzed)
    {
        badges.push("unrezzed".to_string());
    }
    if let Some(count) = field_i64(Some(card), &["advance-counter"]).filter(|count| *count > 0) {
        badges.push(format!("adv {count}"));
    }
    if let Some(strength) = field_i64(Some(card), &["current-strength"])
        .or_else(|| field_i64(Some(card), &["strength"]))
    {
        badges.push(format!("str {strength}"));
    }
    if let Some(counters) = card.get("counter").and_then(Value::as_object) {
        for (name, value) in counters.iter().take(2) {
            if let Some(count) = value.as_i64().filter(|count| *count > 0) {
                badges.push(format!("{name} {count}"));
            }
        }
    }
    let hosted = array_len(Some(card), &["hosted"]);
    if hosted > 0 {
        badges.push(format!("host {hosted}"));
    }
    badges
}

fn truncate_text(value: &str, max: usize) -> String {
    if max == 0 {
        return String::new();
    }
    if value.chars().count() <= max {
        return value.to_string();
    }
    if max <= 3 {
        return value.chars().take(max).collect();
    }
    let mut out = value
        .chars()
        .take(max.saturating_sub(3))
        .collect::<String>();
    out.push_str("...");
    out
}

fn marquee_text(value: &str, max: usize) -> String {
    if max == 0 {
        return String::new();
    }

    let chars = value.chars().collect::<Vec<_>>();
    if chars.len() <= max {
        return value.to_string();
    }

    let offset = current_marquee_step() % (chars.len() - max + 1);
    chars.iter().skip(offset).take(max).collect()
}

fn current_marquee_step() -> usize {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as usize
}

fn render_pending_lobby(
    frame: &mut Frame,
    area: Rect,
    model: &Model,
    lobby: &Value,
    block: Block<'static>,
) {
    let title = field_str(Some(lobby), &["title"]).unwrap_or("Selected lobby");
    let format = field_str(Some(lobby), &["format"]).unwrap_or("?");
    let room = field_str(Some(lobby), &["room"]).unwrap_or("?");
    let status = lobby
        .get("started")
        .and_then(Value::as_bool)
        .map(|started| if started { "running" } else { "open" })
        .unwrap_or("open");

    let mut lines = vec![
        Line::from(Span::styled(
            title.to_string(),
            Style::default().add_modifier(Modifier::REVERSED),
        )),
        Line::from(format!("{format} / {room} / {status}")),
    ];
    if status == "running" {
        lines.push(Line::from("waiting for game state..."));
    }

    if let Some(players) = lobby.get("players").and_then(Value::as_array) {
        lines.push(Line::from(""));
        lines.push(Line::from("players:"));
        if players.is_empty() {
            lines.push(Line::from("  none"));
        } else {
            for player in players {
                lines.push(Line::from(format!("  {}", lobby_player_summary(player))));
            }
        }
    }

    if let Some(spectators) = lobby.get("spectators").and_then(Value::as_array) {
        lines.push(Line::from(""));
        lines.push(Line::from(format!(
            "spectators: {}",
            spectators
                .iter()
                .filter_map(|spectator| field_str(Some(spectator), &["user", "username"]))
                .collect::<Vec<_>>()
                .join(", ")
        )));
    }

    if let Some(messages) = lobby.get("messages").and_then(Value::as_array) {
        lines.push(Line::from(""));
        lines.push(Line::from("lobby log:"));
        for entry in messages.iter().rev().take(6).rev() {
            let text = field_str(Some(entry), &["text"]).unwrap_or("");
            if !text.is_empty() {
                lines.push(Line::from(log_entry_text(entry, "  ")));
            }
        }
    }

    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.height >= 6 {
        let chunks = Layout::vertical([Constraint::Min(3), Constraint::Length(3)]).split(inner);
        frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), chunks[0]);
        render_input_panel(frame, chunks[1], model);
    } else {
        frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
    }
}

fn log_entry_text(entry: &Value, indent: &str) -> String {
    let text = field_str(Some(entry), &["text"]).unwrap_or("");
    match log_entry_user(entry) {
        Some(user) => format!("{indent}{user}: {text}"),
        None => format!("{indent}{text}"),
    }
}

fn log_entry_user(entry: &Value) -> Option<&str> {
    match entry.get("user") {
        Some(Value::String(user)) if user == "__system__" || user == "system" => None,
        Some(Value::String(user)) => Some(user.as_str()),
        Some(Value::Object(user)) => user
            .get("username")
            .and_then(Value::as_str)
            .or(Some("user")),
        _ => None,
    }
}

fn lobby_player_summary(player: &Value) -> String {
    let side = field_str(Some(player), &["side"]).unwrap_or("?");
    let username = field_str(Some(player), &["user", "username"]).unwrap_or("anonymous");
    let deck = field_str(Some(player), &["deck", "name"])
        .map(|deck| format!(" - {deck}"))
        .unwrap_or_else(|| " - no deck".to_string());
    format!("{side}: {username}{deck}")
}

fn render_deck_side(frame: &mut Frame, area: Rect, model: &Model) {
    if area.height < 8 {
        render_decks(frame, area, model);
        return;
    }

    let deck_list_height = (DECK_ITEM_HEIGHT as u16 * 6 + 2).min(area.height.saturating_sub(4));
    let chunks =
        Layout::vertical([Constraint::Length(deck_list_height), Constraint::Min(4)]).split(area);
    render_decks(frame, chunks[0], model);
    render_deck_detail(frame, chunks[1], model);
}

fn render_decks(frame: &mut Frame, area: Rect, model: &Model) {
    let block = titled_block("Decks", model.focus == Focus::Decks);
    if model.decks.is_empty() {
        frame.render_widget(
            List::new(vec![ListItem::new("No decks loaded.")]).block(block),
            area,
        );
        return;
    }

    let selected_deck = model.selected_deck.min(model.decks.len().saturating_sub(1));
    let visible_count = deck_visible_count(area, model.decks.len());
    let start = scroll_start(model.decks.len(), visible_count, Some(selected_deck));
    let items = model
        .decks
        .iter()
        .enumerate()
        .skip(start)
        .take(visible_count)
        .map(|(idx, deck)| {
            let selected = idx == selected_deck && model.focus == Focus::Decks;
            let prefix = if selected { "> " } else { "  " };
            let name = field_str(Some(deck), &["name"]).unwrap_or("[unnamed]");
            let side = field_str(Some(deck), &["identity", "side"]).unwrap_or("?");
            let identity = field_str(Some(deck), &["identity", "title"]).unwrap_or("?");
            let format_status = deck_format_status(deck)
                .map(|status| format!(" / {status}"))
                .unwrap_or_default();
            ListItem::new(vec![
                Line::from(vec![Span::raw(prefix), Span::raw(name.to_string())]),
                Line::from(format!("   {side}: {identity}{format_status}")),
            ])
        })
        .collect::<Vec<_>>();

    frame.render_widget(List::new(items).block(block), area);
}

fn render_deck_detail(frame: &mut Frame, area: Rect, model: &Model) {
    let editing = model
        .deck_editor
        .as_ref()
        .is_some_and(|editor| editor.active);
    let style = if editing {
        Style::default().add_modifier(Modifier::REVERSED)
    } else {
        Style::default()
    };
    let block = Block::default()
        .title(Span::styled("Deck", style))
        .borders(Borders::ALL)
        .border_style(style);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if inner.height == 0 || inner.width == 0 {
        return;
    }

    if let Some(editor) = model
        .deck_editor
        .as_ref()
        .filter(|editor| editor.active || editor.picker.is_some())
    {
        render_deck_editor(frame, inner, model, editor);
    } else if let Some(deck) = model.decks.get(model.selected_deck) {
        frame.render_widget(
            Paragraph::new(deck_detail_lines(deck, inner.height as usize))
                .wrap(Wrap { trim: false }),
            inner,
        );
    } else {
        let line = Rect {
            y: inner.y + inner.height / 2,
            height: 1,
            ..inner
        };
        frame.render_widget(Paragraph::new("[none]").alignment(Alignment::Center), line);
    }
}

fn render_deck_editor(frame: &mut Frame, area: Rect, model: &Model, editor: &DeckEditor) {
    if let Some(kind) = editor.picker {
        render_deck_picker(frame, area, model, editor, kind);
        return;
    }

    let visible_count = area.height as usize;
    let cursor_line = deck_editor_cursor_line(editor);
    let line_count = editor_text_lines(editor).len();
    let start = scroll_start(line_count, visible_count, Some(cursor_line));
    let lines = deck_editor_lines(editor, start, visible_count);
    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), area);
}

fn deck_editor_lines(
    editor: &DeckEditor,
    start: usize,
    visible_count: usize,
) -> Vec<Line<'static>> {
    let cursor_line = deck_editor_cursor_line(editor);
    let lines = editor_text_lines(editor);
    let mut lines = lines
        .iter()
        .enumerate()
        .skip(start)
        .take(visible_count)
        .map(|(idx, line)| {
            let prefix = if editor.active && idx == cursor_line {
                "> "
            } else {
                "  "
            };
            if editor.active && idx == cursor_line {
                editor_cursor_line_spans(prefix, line, deck_editor_cursor_column(editor))
            } else {
                Line::from(vec![Span::raw(prefix.to_string()), Span::raw(line.clone())])
            }
        })
        .collect::<Vec<_>>();
    if lines.is_empty() {
        lines.push(Line::from(vec![
            Span::raw(if editor.active { "> " } else { "  " }),
            Span::styled(" ", Style::default().add_modifier(Modifier::REVERSED)),
        ]));
    }
    lines
}

fn render_deck_picker(
    frame: &mut Frame,
    area: Rect,
    model: &Model,
    editor: &DeckEditor,
    kind: DeckPickerKind,
) {
    let options = deck_picker_options(model, editor, kind);
    let selected = editor.picker_index.min(options.len().saturating_sub(1));
    let visible_count = area.height.saturating_sub(1) as usize;
    let start = scroll_start(options.len(), visible_count, Some(selected));
    let title = match kind {
        DeckPickerKind::Identity => format!("Identity ({})", editor.side),
        DeckPickerKind::Format => "Format".to_string(),
        DeckPickerKind::Card => "Card".to_string(),
    };
    let mut lines = vec![Line::from(Span::styled(
        title,
        Style::default().add_modifier(Modifier::REVERSED),
    ))];
    lines.extend(
        options
            .iter()
            .enumerate()
            .skip(start)
            .take(visible_count)
            .map(|(idx, option)| {
                let selected = idx == selected;
                let prefix = if selected { "> " } else { "  " };
                let style = if selected {
                    Style::default().add_modifier(Modifier::REVERSED)
                } else {
                    Style::default()
                };
                Line::from(vec![
                    Span::raw(prefix.to_string()),
                    Span::styled(deck_picker_label(kind, option), style),
                ])
            }),
    );
    if options.is_empty() {
        lines.push(Line::from("[none]"));
    }
    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), area);
}

fn deck_picker_options(model: &Model, editor: &DeckEditor, kind: DeckPickerKind) -> Vec<String> {
    match kind {
        DeckPickerKind::Identity => {
            let mut options = model
                .card_definitions
                .iter()
                .filter(|card| card_is_identity_for_side(card, &editor.side))
                .map(card_title)
                .filter(|title| title != "[hidden]")
                .collect::<Vec<_>>();
            options.sort();
            options.dedup();
            options
        }
        DeckPickerKind::Format => ["reboot", "jumpstart", "everything"]
            .into_iter()
            .map(ToString::to_string)
            .collect(),
        DeckPickerKind::Card => {
            let query = current_card_query(editor).to_ascii_lowercase();
            let mut options = model
                .card_definitions
                .iter()
                .filter(|card| card_is_deck_card_for_side(card, &editor.side))
                .map(card_title)
                .filter(|title| {
                    title != "[hidden]"
                        && (query.is_empty() || title.to_ascii_lowercase().contains(query.as_str()))
                })
                .collect::<Vec<_>>();
            options.sort();
            options.dedup();
            options
        }
    }
}

fn deck_picker_label(kind: DeckPickerKind, value: &str) -> String {
    match kind {
        DeckPickerKind::Identity | DeckPickerKind::Card => value.to_string(),
        DeckPickerKind::Format => match value {
            "reboot" => "Reboot".to_string(),
            "jumpstart" => "Jumpstart".to_string(),
            "everything" => "Everything".to_string(),
            _ => value.to_string(),
        },
    }
}

fn current_card_query(editor: &DeckEditor) -> String {
    let line = deck_editor_cursor_line(editor);
    card_query_from_line(
        &editor_text_lines(editor)
            .get(line)
            .cloned()
            .unwrap_or_default(),
    )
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

fn card_is_identity_for_side(card: &Value, side: &str) -> bool {
    field_str(Some(card), &["type"])
        .or_else(|| field_str(Some(card), &["type_code"]))
        .is_some_and(|card_type| card_type.eq_ignore_ascii_case("Identity"))
        && field_str(Some(card), &["side"])
            .or_else(|| field_str(Some(card), &["side_code"]))
            .is_some_and(|card_side| card_side.eq_ignore_ascii_case(side))
}

fn card_is_deck_card_for_side(card: &Value, side: &str) -> bool {
    let is_identity = field_str(Some(card), &["type"])
        .or_else(|| field_str(Some(card), &["type_code"]))
        .is_some_and(|card_type| card_type.eq_ignore_ascii_case("Identity"));
    if is_identity {
        return false;
    }
    field_str(Some(card), &["side"])
        .or_else(|| field_str(Some(card), &["side_code"]))
        .is_none_or(|card_side| {
            card_side.eq_ignore_ascii_case(side) || card_side.eq_ignore_ascii_case("Neutral")
        })
}

fn editor_text_lines(editor: &DeckEditor) -> Vec<String> {
    editor.text.split('\n').map(ToString::to_string).collect()
}

fn editor_cursor_line_spans(prefix: &str, line: &str, cursor_column: usize) -> Line<'static> {
    let mut chars = line.chars().collect::<Vec<_>>();
    let cursor = cursor_column.min(chars.len());
    let tail = if cursor < chars.len() {
        chars.split_off(cursor + 1).into_iter().collect::<String>()
    } else {
        String::new()
    };
    let cursor_cell = if cursor < chars.len() {
        chars.pop().unwrap_or(' ').to_string()
    } else {
        " ".to_string()
    };
    let head = chars.into_iter().collect::<String>();
    Line::from(vec![
        Span::raw(prefix.to_string()),
        Span::raw(head),
        Span::styled(
            cursor_cell,
            Style::default().add_modifier(Modifier::REVERSED),
        ),
        Span::raw(tail),
    ])
}

fn deck_editor_cursor_line(editor: &DeckEditor) -> usize {
    editor
        .text
        .chars()
        .take(editor.cursor)
        .filter(|ch| *ch == '\n')
        .count()
}

fn deck_editor_cursor_column(editor: &DeckEditor) -> usize {
    let mut column = 0;
    for ch in editor.text.chars().take(editor.cursor) {
        if ch == '\n' {
            column = 0;
        } else {
            column += 1;
        }
    }
    column
}

fn deck_detail_lines(deck: &Value, max_lines: usize) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    let name = field_str(Some(deck), &["name"]).unwrap_or("[unnamed]");
    lines.push(deck_detail_line_styled(
        format!("Name: {name}"),
        Style::default().add_modifier(Modifier::REVERSED),
    ));
    if let Some(identity) = field_str(Some(deck), &["identity", "title"])
        .or_else(|| field_str(Some(deck), &["identity", "name"]))
        .or_else(|| field_str(Some(deck), &["identity"]))
    {
        lines.push(deck_detail_line(format!("Identity: {identity}")));
    }
    if let Some(format) = field_str(Some(deck), &["format"]) {
        let legality = deck_legality(deck)
            .map(|legality| format!(" {legality}"))
            .unwrap_or_default();
        lines.push(deck_detail_line(format!("Format: {format}{legality}")));
    }

    if let Some(cards) = deck.get("cards").and_then(Value::as_array) {
        for card in cards.iter().take(max_lines.saturating_sub(lines.len())) {
            lines.push(deck_detail_line(deck_card_line(card)));
        }
    }
    if lines.len() <= 3 {
        lines.push(deck_detail_line("[empty]"));
    }
    lines
}

fn deck_detail_line(text: impl Into<String>) -> Line<'static> {
    Line::from(vec![Span::raw("  "), Span::raw(text.into())])
}

fn deck_detail_line_styled(text: impl Into<String>, style: Style) -> Line<'static> {
    Line::from(vec![Span::raw("  "), Span::styled(text.into(), style)])
}

fn deck_card_line(card: &Value) -> String {
    let qty = field_i64(Some(card), &["qty"]).unwrap_or(1);
    let title = field_str(Some(card), &["card", "title"])
        .or_else(|| field_str(Some(card), &["card"]))
        .or_else(|| field_str(Some(card), &["title"]))
        .unwrap_or("[unknown]");
    format!("{qty} {title}")
}

fn deck_format_status(deck: &Value) -> Option<String> {
    let format = field_str(Some(deck), &["format"])?;
    deck_legality(deck)
        .map(|legality| format!("{format} {legality}"))
        .or_else(|| Some(format.to_string()))
}

fn deck_legality(deck: &Value) -> Option<&'static str> {
    let format = field_str(Some(deck), &["format"])?;
    let legal = deck
        .get("status")
        .and_then(|status| status.get(format))
        .and_then(|format_status| format_status.get("legal"))
        .and_then(Value::as_bool)?;
    Some(if legal { "legal" } else { "illegal" })
}

fn deck_visible_count(area: Rect, deck_count: usize) -> usize {
    let inner_height = area.height.saturating_sub(2) as usize;
    (inner_height / DECK_ITEM_HEIGHT)
        .clamp(1, 6)
        .min(deck_count)
}

fn titled_block(title: &'static str, focused: bool) -> Block<'static> {
    let style = if focused {
        Style::default().add_modifier(Modifier::REVERSED)
    } else {
        Style::default()
    };
    Block::default()
        .title(Span::styled(title, style))
        .borders(Borders::ALL)
        .border_style(style)
}

fn compact_value(value: &Value) -> String {
    match value {
        Value::String(value) => value.clone(),
        Value::Number(value) => value.to_string(),
        Value::Bool(value) => value.to_string(),
        Value::Null => "nil".to_string(),
        Value::Object(map) => map
            .get("title")
            .and_then(Value::as_str)
            .or_else(|| map.get("printed-title").and_then(Value::as_str))
            .or_else(|| map.get("msg").and_then(Value::as_str))
            .unwrap_or("[object]")
            .to_string(),
        Value::Array(values) => format!("[{} values]", values.len()),
    }
}

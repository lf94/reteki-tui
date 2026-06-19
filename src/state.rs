use crate::protocol::differ;
use crate::protocol::edn::{Edn, json_to_edn};
use serde_json::Value;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Focus {
    Lobby,
    Game,
    Decks,
}

impl Focus {
    pub fn next(self) -> Self {
        match self {
            Self::Lobby => Self::Game,
            Self::Game => Self::Decks,
            Self::Decks => Self::Lobby,
        }
    }

    pub fn previous(self) -> Self {
        match self {
            Self::Lobby => Self::Decks,
            Self::Game => Self::Lobby,
            Self::Decks => Self::Game,
        }
    }
}

#[derive(Debug, Clone)]
pub struct DeckEditor {
    pub deck_id: Option<String>,
    pub is_new: bool,
    pub side: String,
    pub text: String,
    pub cursor: usize,
    pub active: bool,
    pub picker: Option<DeckPickerKind>,
    pub picker_index: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DeckPickerKind {
    Identity,
    Format,
    Card,
}

#[derive(Debug)]
pub struct Model {
    pub status: String,
    pub input_active: bool,
    pub typing_sent: bool,
    pub manual_action_active: bool,
    pub chat_input: String,
    pub user: Option<Value>,
    pub card_definitions: Vec<Value>,
    pub decks: Vec<Value>,
    pub lobbies: Vec<Value>,
    pub selected_lobby: usize,
    pub selected_deck: usize,
    pub pending_delete_deck_id: Option<String>,
    pub deck_editor: Option<DeckEditor>,
    pub pending_lobby_gameid: Option<String>,
    pub current_lobby: Option<Value>,
    pub game: Option<Value>,
    pub last_diff: Option<Value>,
    pub selected_section: usize,
    pub selected_card: usize,
    pub selected_cards_by_section: Vec<usize>,
    pub help_scroll: usize,
    pub log_scroll: usize,
    pub focus: Focus,
    pub connected: bool,
}

impl Model {
    pub fn new(_server: String) -> Self {
        Self {
            status: "starting".to_string(),
            input_active: false,
            typing_sent: false,
            manual_action_active: false,
            chat_input: String::new(),
            user: None,
            card_definitions: Vec::new(),
            decks: Vec::new(),
            lobbies: Vec::new(),
            selected_lobby: 0,
            selected_deck: 0,
            pending_delete_deck_id: None,
            deck_editor: None,
            pending_lobby_gameid: None,
            current_lobby: None,
            game: None,
            last_diff: None,
            selected_section: 0,
            selected_card: 0,
            selected_cards_by_section: Vec::new(),
            help_scroll: 0,
            log_scroll: 0,
            focus: Focus::Lobby,
            connected: false,
        }
    }

    pub fn user_name(&self) -> &str {
        field_str(self.user.as_ref(), &["username"]).unwrap_or("anonymous")
    }

    pub fn card_definition_for(&self, card: &Value) -> Option<&Value> {
        let code = field_str(Some(card), &["code"]);
        let title = field_str(Some(card), &["title"])
            .or_else(|| field_str(Some(card), &["printed-title"]))
            .or_else(|| field_str(Some(card), &["name"]));
        let normalized = field_str(Some(card), &["normalizedtitle"]);

        self.card_definitions.iter().find(|definition| {
            code.is_some_and(|code| field_str(Some(definition), &["code"]) == Some(code))
                || title.is_some_and(|title| {
                    field_str(Some(definition), &["title"]) == Some(title)
                        || field_str(Some(definition), &["printed-title"]) == Some(title)
                        || field_str(Some(definition), &["name"]) == Some(title)
                })
                || normalized.is_some_and(|normalized| {
                    field_str(Some(definition), &["normalizedtitle"]) == Some(normalized)
                })
        })
    }

    pub fn current_gameid(&self) -> Option<String> {
        self.game
            .as_ref()
            .and_then(|game| field_str(Some(game), &["gameid"]))
            .or_else(|| {
                self.current_lobby
                    .as_ref()
                    .and_then(|lobby| field_str(Some(lobby), &["gameid"]))
            })
            .map(ToString::to_string)
    }

    pub fn selected_lobby(&self) -> Option<&Value> {
        self.lobbies.get(self.selected_lobby)
    }

    pub fn selected_lobby_gameid(&self) -> Option<&str> {
        self.selected_lobby()
            .and_then(|lobby| field_str(Some(lobby), &["gameid"]))
    }

    pub fn selected_deck_id(&self) -> Option<&str> {
        self.decks
            .get(self.selected_deck)
            .and_then(|deck| field_str(Some(deck), &["_id"]))
    }

    pub fn current_lobby_player_side(&self) -> Option<&str> {
        let user_id = self
            .user
            .as_ref()
            .and_then(|user| field_str(Some(user), &["_id"]));
        let username = self
            .user
            .as_ref()
            .and_then(|user| field_str(Some(user), &["username"]));
        let players = self
            .current_lobby
            .as_ref()
            .and_then(|lobby| lobby.get("players"))
            .and_then(Value::as_array)?;

        players
            .iter()
            .find(|player| player_matches_user(player, user_id, username))
            .and_then(|player| field_str(Some(player), &["side"]))
    }

    pub fn current_lobby_user_can_swap(&self) -> bool {
        let user_id = self
            .user
            .as_ref()
            .and_then(|user| field_str(Some(user), &["_id"]));
        let username = self
            .user
            .as_ref()
            .and_then(|user| field_str(Some(user), &["username"]));

        self.current_lobby
            .as_ref()
            .and_then(|lobby| lobby.get("players"))
            .and_then(Value::as_array)
            .and_then(|players| players.first())
            .is_some_and(|player| player_matches_user(player, user_id, username))
    }

    pub fn selected_lobby_started(&self) -> bool {
        self.selected_lobby()
            .and_then(|lobby| lobby.get("started"))
            .and_then(Value::as_bool)
            .unwrap_or(false)
    }

    pub fn selected_lobby_rejoinable(&self) -> bool {
        let Some(user_id) = self
            .user
            .as_ref()
            .and_then(|user| field_str(Some(user), &["_id"]))
        else {
            return false;
        };
        let Some(lobby) = self.selected_lobby() else {
            return false;
        };
        let Some(players) = lobby.get("original-players").and_then(Value::as_array) else {
            return false;
        };

        self.selected_lobby_started()
            && players
                .iter()
                .any(|player| field_str(Some(player), &["user", "_id"]) == Some(user_id))
    }

    pub fn active_game_selected(&self) -> bool {
        self.game.is_some()
            || self
                .current_lobby
                .as_ref()
                .and_then(|lobby| lobby.get("started"))
                .and_then(Value::as_bool)
                .unwrap_or(false)
    }

    pub fn clamp_selected_card(&mut self) {
        let len = self.visible_card_count();
        if len == 0 {
            self.selected_card = 0;
        } else if self.selected_card >= len {
            self.selected_card = len - 1;
        }
    }

    fn visible_card_count(&self) -> usize {
        self.game.as_ref().map(count_visible_cards).unwrap_or(0)
    }

    pub fn move_selection(&mut self, delta: isize) {
        let len = match self.focus {
            Focus::Lobby => self.lobbies.len(),
            Focus::Game => 0,
            Focus::Decks => self.decks.len(),
        };
        if len == 0 {
            return;
        }

        let selected = match self.focus {
            Focus::Lobby => &mut self.selected_lobby,
            Focus::Decks => &mut self.selected_deck,
            Focus::Game => return,
        };

        let next = (*selected as isize + delta).rem_euclid(len as isize) as usize;
        *selected = next;
        if self.focus == Focus::Decks {
            self.pending_delete_deck_id = None;
        }
    }

    pub fn apply_lobby_list(&mut self, data: Edn) {
        self.lobbies = data.to_json().as_array().cloned().unwrap_or_default();
        if self.selected_lobby >= self.lobbies.len() {
            self.selected_lobby = self.lobbies.len().saturating_sub(1);
        }
        self.refresh_current_lobby();
    }

    pub fn apply_lobby_diff(&mut self, data: Option<Edn>) {
        let Some(data) = data else {
            return;
        };
        let json = data.to_json();
        let diff = json.get("diff").unwrap_or(&json);
        for key in ["create", "update"] {
            if let Some(entries) = diff.get(key).and_then(Value::as_object) {
                for (gameid, lobby) in entries {
                    self.upsert_lobby(gameid, lobby.clone());
                }
            }
        }
        if let Some(entries) = diff.get("delete").and_then(Value::as_object) {
            for gameid in entries.keys() {
                self.lobbies
                    .retain(|lobby| field_str(Some(lobby), &["gameid"]) != Some(gameid));
            }
        }
        if self.selected_lobby >= self.lobbies.len() {
            self.selected_lobby = self.lobbies.len().saturating_sub(1);
        }
        self.refresh_current_lobby();
    }

    pub fn clear_current_lobby(&mut self) {
        self.current_lobby = None;
        self.pending_lobby_gameid = None;
        self.game = None;
        self.selected_section = 0;
        self.selected_card = 0;
        self.selected_cards_by_section.clear();
    }

    pub fn apply_lobby_select(&mut self, data: Option<Edn>) -> anyhow::Result<()> {
        let Some(data) = data else {
            self.clear_current_lobby();
            return Ok(());
        };
        let data = data.to_json();
        let mut lobby = data
            .get("gameid")
            .and_then(Value::as_str)
            .and_then(|gameid| self.lobby_by_gameid(gameid).cloned())
            .unwrap_or_else(|| data.clone());
        overlay_object(&mut lobby, &data);

        self.current_lobby = Some(lobby.clone());
        self.pending_lobby_gameid = None;
        if let Some(raw_state) = lobby.get("state").and_then(Value::as_str) {
            self.set_game_from_json(raw_state)?;
        } else {
            self.game = None;
        }
        Ok(())
    }

    pub fn apply_full_game_state(&mut self, data: Option<Edn>) -> anyhow::Result<()> {
        let Some(data) = data else {
            return Ok(());
        };
        let Some(raw) = data.as_string_like() else {
            return Ok(());
        };
        self.set_game_from_json(raw)?;
        Ok(())
    }

    pub fn apply_diff(&mut self, data: Option<Edn>) -> anyhow::Result<bool> {
        let Some(data) = data else {
            return Ok(false);
        };
        let Some(raw) = data.as_string_like() else {
            return Ok(false);
        };
        let parsed: Value = serde_json::from_str(raw)?;
        self.last_diff = Some(parsed.clone());
        let diff = parsed.get("diff").unwrap_or(&parsed);
        let Some(game) = self.game.as_mut() else {
            return Ok(false);
        };
        differ::apply_patch(game, diff)?;
        self.ensure_game_identity();
        self.clamp_selected_card();
        Ok(true)
    }

    fn upsert_lobby(&mut self, gameid: &str, mut lobby: Value) {
        if let Value::Object(values) = &mut lobby {
            values
                .entry("gameid")
                .or_insert_with(|| Value::String(gameid.to_string()));
        }
        if let Some(existing) = self
            .lobbies
            .iter_mut()
            .find(|lobby| field_str(Some(lobby), &["gameid"]) == Some(gameid))
        {
            *existing = lobby;
        } else {
            self.lobbies.push(lobby);
        }
    }

    fn refresh_current_lobby(&mut self) {
        let Some(gameid) = self
            .current_lobby
            .as_ref()
            .and_then(|lobby| field_str(Some(lobby), &["gameid"]))
            .map(ToString::to_string)
        else {
            return;
        };

        if let Some(lobby) = self.lobby_by_gameid(&gameid) {
            let mut lobby = lobby.clone();
            if let Some(state) = self
                .current_lobby
                .as_ref()
                .and_then(|current| current.get("state"))
                .cloned()
                && let Value::Object(values) = &mut lobby
            {
                values.insert("state".to_string(), state);
            }
            self.current_lobby = Some(lobby);
        }
    }

    fn lobby_by_gameid(&self, gameid: &str) -> Option<&Value> {
        self.lobbies
            .iter()
            .find(|lobby| field_str(Some(lobby), &["gameid"]) == Some(gameid))
    }

    fn set_game_from_json(&mut self, raw: &str) -> anyhow::Result<()> {
        let parsed: Value = serde_json::from_str(raw)?;
        let mut game = if let Some(state) = parsed.get("state") {
            let mut state = state.clone();
            if let Some(gameid) = parsed.get("gameid").and_then(Value::as_str) {
                insert_string(&mut state, "gameid", gameid);
            }
            state
        } else {
            parsed
        };

        if let Some(gameid) = self
            .current_lobby
            .as_ref()
            .and_then(|lobby| field_str(Some(lobby), &["gameid"]))
            .map(ToString::to_string)
            && field_str(Some(&game), &["gameid"]).is_none()
        {
            insert_string(&mut game, "gameid", &gameid);
        }

        self.game = Some(game);
        self.ensure_game_identity();
        self.clamp_selected_card();
        Ok(())
    }

    fn ensure_game_identity(&mut self) {
        let user_id = self
            .user
            .as_ref()
            .and_then(|user| field_str(Some(user), &["_id"]))
            .map(ToString::to_string);
        let Some(game) = self.game.as_mut() else {
            return;
        };
        if field_str(Some(game), &["side"]).is_none() {
            let side = infer_side(game, user_id.as_deref());
            insert_string(game, "side", side);
        }
        if field_str(Some(game), &["gameid"]).is_none()
            && let Some(gameid) = self
                .current_lobby
                .as_ref()
                .and_then(|lobby| field_str(Some(lobby), &["gameid"]))
                .map(ToString::to_string)
        {
            insert_string(game, "gameid", &gameid);
        }
    }
}

pub fn default_lobby_payload(title: String) -> Edn {
    Edn::map([
        (Edn::keyword("allow-spectator"), Edn::Bool(true)),
        (Edn::keyword("format"), Edn::string("reboot")),
        (Edn::keyword("include-presents"), Edn::Bool(false)),
        (Edn::keyword("options"), Edn::Map(Vec::new())),
        (Edn::keyword("password"), Edn::string("")),
        (Edn::keyword("room"), Edn::string("casual")),
        (Edn::keyword("side"), Edn::string("Corp")),
        (Edn::keyword("spectatorhands"), Edn::Bool(false)),
        (Edn::keyword("title"), Edn::string(title)),
    ])
}

pub fn game_action_payload(gameid: &str, command: &str, args: Option<Edn>) -> Edn {
    Edn::map([
        (Edn::keyword("gameid-str"), Edn::string(gameid)),
        (Edn::keyword("command"), Edn::string(command)),
        (Edn::keyword("args"), args.unwrap_or(Edn::Nil)),
    ])
}

pub fn gameid_str_payload(gameid: &str) -> Edn {
    Edn::map([(Edn::keyword("gameid-str"), Edn::string(gameid))])
}

pub fn game_say_payload(gameid: &str, msg: &str) -> Edn {
    Edn::map([
        (Edn::keyword("gameid-str"), Edn::string(gameid)),
        (Edn::keyword("msg"), Edn::string(msg)),
    ])
}

pub fn lobby_say_payload(gameid: &str, msg: &str) -> Edn {
    Edn::map([
        (Edn::keyword("gameid"), Edn::uuid(gameid)),
        (Edn::keyword("msg"), Edn::string(msg)),
    ])
}

pub fn lobby_join_payload(gameid: &str) -> Edn {
    Edn::map([
        (Edn::keyword("gameid"), Edn::uuid(gameid)),
        (Edn::keyword("password"), Edn::string("")),
        (Edn::keyword("options"), Edn::Map(Vec::new())),
    ])
}

pub fn deck_payload(deck_id: &str) -> Edn {
    Edn::string(deck_id)
}

pub fn prompt_choice_payload(game: &Value, index: usize) -> Option<Edn> {
    let side = field_str(Some(game), &["side"])?;
    let side = side_key(side);
    let prompt = current_prompt(game, side)?;
    let eid = field(prompt, &["eid"])?;
    let choice = field(prompt, &["choices"])?.as_array()?.get(index)?;
    let uuid = field_str(Some(choice), &["uuid"])
        .or_else(|| field_str(Some(choice), &["value", "uuid"]))?;

    Some(Edn::map([
        (Edn::keyword("eid"), json_to_edn(eid)),
        (
            Edn::keyword("choice"),
            Edn::map([(Edn::keyword("uuid"), Edn::string(uuid))]),
        ),
    ]))
}

fn side_key(side: &str) -> &str {
    if side.eq_ignore_ascii_case("corp") {
        "corp"
    } else if side.eq_ignore_ascii_case("runner") {
        "runner"
    } else {
        side
    }
}

fn current_prompt<'a>(game: &'a Value, side: &str) -> Option<&'a Value> {
    field(game, &[side, "prompt-state"]).or_else(|| {
        field(game, &[side, "prompt"])
            .and_then(Value::as_array)
            .and_then(|prompts| prompts.first())
    })
}

fn insert_string(value: &mut Value, key: &str, entry: &str) {
    if let Value::Object(map) = value {
        map.insert(key.to_string(), Value::String(entry.to_string()));
    }
}

fn overlay_object(target: &mut Value, source: &Value) {
    let (Value::Object(target), Value::Object(source)) = (target, source) else {
        return;
    };
    for (key, value) in source {
        target.insert(key.clone(), value.clone());
    }
}

fn infer_side(game: &Value, user_id: Option<&str>) -> &'static str {
    let Some(user_id) = user_id else {
        return "spectator";
    };
    if field_str(Some(game), &["runner", "user", "_id"]) == Some(user_id) {
        "runner"
    } else if field_str(Some(game), &["corp", "user", "_id"]) == Some(user_id) {
        "corp"
    } else {
        "spectator"
    }
}

fn player_matches_user(player: &Value, user_id: Option<&str>, username: Option<&str>) -> bool {
    user_id.is_some_and(|user_id| field_str(Some(player), &["user", "_id"]) == Some(user_id))
        || username.is_some_and(|username| {
            field_str(Some(player), &["user", "username"]) == Some(username)
        })
}

pub fn field_str<'a>(value: Option<&'a Value>, path: &[&str]) -> Option<&'a str> {
    field(value?, path)?.as_str()
}

pub fn field_i64(value: Option<&Value>, path: &[&str]) -> Option<i64> {
    field(value?, path)?.as_i64()
}

pub fn field<'a>(mut value: &'a Value, path: &[&str]) -> Option<&'a Value> {
    for key in path {
        value = value.get(*key)?;
    }
    Some(value)
}

pub fn array_len(value: Option<&Value>, path: &[&str]) -> usize {
    value
        .and_then(|value| field(value, path))
        .and_then(Value::as_array)
        .map(Vec::len)
        .unwrap_or(0)
}

pub fn card_title(card: &Value) -> String {
    field_str(Some(card), &["title"])
        .or_else(|| field_str(Some(card), &["printed-title"]))
        .or_else(|| field_str(Some(card), &["name"]))
        .unwrap_or("[hidden]")
        .to_string()
}

fn count_visible_cards(game: &Value) -> usize {
    let mut count = 0;
    count += usize::from(field(game, &["corp", "identity"]).is_some());
    count += usize::from(field(game, &["runner", "identity"]).is_some());

    count += array_len(Some(game), &["corp", "hand"]);
    count += array_len(Some(game), &["corp", "discard"]);
    count += array_len(Some(game), &["runner", "hand"]);
    count += array_len(Some(game), &["corp", "scored"]);
    count += array_len(Some(game), &["runner", "scored"]);

    if let Some(servers) = field(game, &["corp", "servers"]).and_then(Value::as_object) {
        for server in servers.values() {
            count += server
                .get("ices")
                .and_then(Value::as_array)
                .map(Vec::len)
                .unwrap_or(0);
            count += server
                .get("content")
                .and_then(Value::as_array)
                .map(Vec::len)
                .unwrap_or(0);
        }
    }

    if let Some(rig) = field(game, &["runner", "rig"]).and_then(Value::as_object) {
        for name in ["program", "hardware", "resource", "facedown"] {
            count += rig
                .get(name)
                .and_then(Value::as_array)
                .map(Vec::len)
                .unwrap_or(0);
        }
    }

    count
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lobby_select_hydrates_uuid_only_payload_from_lobby_list() {
        let mut model = Model::new("https://reteki.fun".to_string());
        model.lobbies = vec![serde_json::json!({
            "gameid": "00000000-0000-0000-0000-000000000000",
            "title": "Hydrated lobby",
            "format": "reboot",
            "players": [
                {"side": "Corp", "user": {"username": "alice"}}
            ]
        })];

        model
            .apply_lobby_select(Some(Edn::map([(
                Edn::keyword("gameid"),
                Edn::uuid("00000000-0000-0000-0000-000000000000"),
            )])))
            .unwrap();

        let lobby = model.current_lobby.as_ref().unwrap();
        assert_eq!(field_str(Some(lobby), &["title"]), Some("Hydrated lobby"));
        assert_eq!(array_len(Some(lobby), &["players"]), 1);
        assert!(model.game.is_none());
    }

    #[test]
    fn running_lobby_is_rejoinable_for_original_player() {
        let mut model = Model::new("https://reteki.fun".to_string());
        model.user = Some(serde_json::json!({"_id": "user-1"}));
        model.lobbies = vec![serde_json::json!({
            "gameid": "00000000-0000-0000-0000-000000000000",
            "started": true,
            "original-players": [
                {"user": {"_id": "user-1"}}
            ]
        })];

        assert!(model.selected_lobby_started());
        assert!(model.selected_lobby_rejoinable());
    }

    #[test]
    fn clearing_lobby_returns_to_inactive_state() {
        let mut model = Model::new("https://reteki.fun".to_string());
        model.current_lobby = Some(serde_json::json!({
            "gameid": "00000000-0000-0000-0000-000000000000"
        }));
        model.pending_lobby_gameid = Some("00000000-0000-0000-0000-000000000000".to_string());
        model.game = Some(serde_json::json!({"gameid": "00000000-0000-0000-0000-000000000000"}));
        model.selected_section = 3;
        model.selected_card = 4;

        model.clear_current_lobby();

        assert!(model.current_lobby.is_none());
        assert!(model.pending_lobby_gameid.is_none());
        assert!(model.game.is_none());
        assert_eq!(model.selected_section, 0);
        assert_eq!(model.selected_card, 0);
        assert!(!model.active_game_selected());
    }

    #[test]
    fn running_lobby_is_not_rejoinable_for_spectator() {
        let mut model = Model::new("https://reteki.fun".to_string());
        model.user = Some(serde_json::json!({"_id": "user-2"}));
        model.lobbies = vec![serde_json::json!({
            "gameid": "00000000-0000-0000-0000-000000000000",
            "started": true,
            "original-players": [
                {"user": {"_id": "user-1"}}
            ]
        })];

        assert!(model.selected_lobby_started());
        assert!(!model.selected_lobby_rejoinable());
    }

    #[test]
    fn current_lobby_side_uses_local_user() {
        let mut model = Model::new("https://reteki.fun".to_string());
        model.user = Some(serde_json::json!({"_id": "user-2", "username": "bob"}));
        model.current_lobby = Some(serde_json::json!({
            "players": [
                {"side": "Corp", "user": {"_id": "user-1", "username": "alice"}},
                {"side": "Runner", "user": {"_id": "user-2", "username": "bob"}}
            ]
        }));

        assert_eq!(model.current_lobby_player_side(), Some("Runner"));
        assert!(!model.current_lobby_user_can_swap());
    }

    #[test]
    fn first_lobby_player_can_swap_sides() {
        let mut model = Model::new("https://reteki.fun".to_string());
        model.user = Some(serde_json::json!({"_id": "user-1", "username": "alice"}));
        model.current_lobby = Some(serde_json::json!({
            "players": [
                {"side": "Corp", "user": {"_id": "user-1", "username": "alice"}},
                {"side": "Runner", "user": {"_id": "user-2", "username": "bob"}}
            ]
        }));

        assert_eq!(model.current_lobby_player_side(), Some("Corp"));
        assert!(model.current_lobby_user_can_swap());
    }
}

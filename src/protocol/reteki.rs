use anyhow::{Context, Result, anyhow};
use reqwest::{
    Client, Response,
    header::{COOKIE, HeaderMap, HeaderValue, SET_COOKIE, USER_AGENT},
};
use serde_json::Value;
use std::{collections::BTreeMap, env, fs, path::PathBuf};
use url::Url;

#[derive(Clone, Debug)]
pub struct Bootstrap {
    pub user: Option<Value>,
}

#[derive(Clone, Debug, Default)]
struct CookieJar {
    values: BTreeMap<String, String>,
}

impl CookieJar {
    fn absorb(&mut self, headers: &HeaderMap) {
        for raw in headers.get_all(SET_COOKIE) {
            let Ok(raw) = raw.to_str() else {
                continue;
            };
            let Some((name, rest)) = raw.split_once('=') else {
                continue;
            };
            let Some((value, _attrs)) = rest.split_once(';') else {
                self.values
                    .insert(name.trim().to_string(), rest.to_string());
                continue;
            };
            self.values
                .insert(name.trim().to_string(), value.trim().to_string());
        }
    }

    fn header_value(&self) -> Option<String> {
        if self.values.is_empty() {
            return None;
        }

        Some(
            self.values
                .iter()
                .map(|(key, value)| format!("{key}={value}"))
                .collect::<Vec<_>>()
                .join("; "),
        )
    }
}

#[derive(Debug)]
pub struct RetekiHttp {
    base_url: Url,
    client: Client,
    cookies: CookieJar,
}

impl RetekiHttp {
    pub fn new(base_url: &str) -> Result<Self> {
        let base_url = Url::parse(base_url).context("invalid --server URL")?;
        let client = Client::builder()
            .user_agent("reteki-tui/0.1")
            .build()
            .context("failed to build HTTP client")?;

        Ok(Self {
            base_url,
            client,
            cookies: CookieJar::default(),
        })
    }

    pub fn cookie_header(&self) -> Option<String> {
        self.cookies.header_value()
    }

    pub fn websocket_url(&self, path: &str) -> Result<Url> {
        let mut url = self.url(path)?;
        let scheme = match url.scheme() {
            "https" => "wss",
            "http" => "ws",
            scheme => {
                return Err(anyhow!(
                    "unsupported websocket scheme derived from {scheme}"
                ));
            }
        };
        url.set_scheme(scheme)
            .map_err(|_| anyhow!("failed to set websocket scheme"))?;
        Ok(url)
    }

    pub async fn bootstrap(&mut self) -> Result<Bootstrap> {
        let response = self.get_text("/").await?;
        let user = extract_user_json(&response);
        Ok(Bootstrap { user })
    }

    pub async fn login(&mut self, username: &str, password: &str) -> Result<Option<Value>> {
        let url = self.url("/login")?;
        let mut request = self
            .client
            .post(url)
            .form(&[("username", username), ("password", password)]);
        request = self.with_common_headers(request);

        let response = request.send().await.context("login request failed")?;
        self.cookies.absorb(response.headers());
        let status = response.status();
        let body = response.text().await.unwrap_or_default();
        if !status.is_success() {
            return Err(anyhow!("login failed with HTTP {status}: {body}"));
        }

        let bootstrap = self.bootstrap().await?;
        Ok(bootstrap.user)
    }

    pub async fn fetch_decks(&mut self) -> Result<Vec<Value>> {
        let response = self.get_text("/data/decks").await?;
        let json: Value = serde_json::from_str(&response).context("failed to parse /data/decks")?;
        let mut decks = json.as_array().cloned().unwrap_or_default();
        sort_decks_by_recency(&mut decks);
        Ok(decks)
    }

    pub async fn create_deck(&mut self, deck: &Value) -> Result<Vec<Value>> {
        let request =
            self.with_common_headers(self.client.post(self.url("/data/decks")?).json(deck));
        let response = request.send().await?;
        self.response_text(response).await?;
        self.fetch_decks().await
    }

    pub async fn update_deck(&mut self, deck: &Value) -> Result<Vec<Value>> {
        let request =
            self.with_common_headers(self.client.put(self.url("/data/decks")?).json(deck));
        let response = request.send().await?;
        self.response_text(response).await?;
        self.fetch_decks().await
    }

    pub async fn delete_deck(&mut self, deck_id: &str) -> Result<Vec<Value>> {
        let request = self.with_common_headers(
            self.client
                .delete(self.url(&format!("/data/decks/{deck_id}"))?),
        );
        let response = request.send().await?;
        self.response_text(response).await?;
        self.fetch_decks().await
    }

    pub async fn fetch_cards(&mut self) -> Result<Vec<Value>> {
        let response = self.get_text("/data/cards").await?;
        let json: Value = serde_json::from_str(&response).context("failed to parse /data/cards")?;
        Ok(json.as_array().cloned().unwrap_or_default())
    }

    pub async fn fetch_cards_cached(&mut self) -> Result<Vec<Value>> {
        if let Ok(cards) = Self::load_cached_cards()
            && !cards.is_empty()
        {
            return Ok(cards);
        }
        self.refresh_cards_cache().await
    }

    pub async fn refresh_cards_cache(&mut self) -> Result<Vec<Value>> {
        let cards = self.fetch_cards().await?;
        let _ = save_cards_cache(&cards);
        Ok(cards)
    }

    pub fn load_cached_cards() -> Result<Vec<Value>> {
        let text = fs::read_to_string(cards_cache_path()).context("failed to read card cache")?;
        let json: Value = serde_json::from_str(&text).context("failed to parse card cache")?;
        Ok(json.as_array().cloned().unwrap_or_default())
    }

    async fn get_text(&mut self, path: &str) -> Result<String> {
        let request = self.with_common_headers(self.client.get(self.url(path)?));
        let response = request.send().await?;
        self.response_text(response).await
    }

    async fn response_text(&mut self, response: Response) -> Result<String> {
        self.cookies.absorb(response.headers());
        let status = response.status();
        let text = response.text().await?;
        if !status.is_success() {
            return Err(anyhow!("HTTP {status}: {text}"));
        }
        Ok(text)
    }

    fn with_common_headers(&self, mut request: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        request = request.header(USER_AGENT, HeaderValue::from_static("reteki-tui/0.1"));
        if let Some(cookie) = self.cookies.header_value() {
            request = request.header(COOKIE, cookie);
        }
        request
    }

    fn url(&self, path: &str) -> Result<Url> {
        self.base_url
            .join(path)
            .with_context(|| format!("failed to join URL path {path}"))
    }
}

fn save_cards_cache(cards: &[Value]) -> Result<()> {
    let path = cards_cache_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).context("failed to create card cache directory")?;
    }
    fs::write(path, serde_json::to_vec(cards)?).context("failed to write card cache")?;
    Ok(())
}

fn cards_cache_path() -> PathBuf {
    let root = env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".cache")))
        .unwrap_or_else(env::temp_dir);
    root.join("reteki-tui").join("cards.json")
}

fn sort_decks_by_recency(decks: &mut [Value]) {
    decks.sort_by(|left, right| {
        deck_recency_key(right)
            .cmp(&deck_recency_key(left))
            .then_with(|| deck_name(left).cmp(deck_name(right)))
    });
}

fn deck_recency_key(deck: &Value) -> String {
    for key in [
        "updated_at",
        "updated-at",
        "last_updated",
        "last-updated",
        "modified",
        "date",
        "created_at",
        "created-at",
        "created",
    ] {
        if let Some(value) = deck.get(key).and_then(deck_timestamp_value) {
            return value;
        }
    }
    String::new()
}

fn deck_timestamp_value(value: &Value) -> Option<String> {
    match value {
        Value::Number(number) => number
            .as_i64()
            .map(|value| epoch_millis_to_iso(value as i128)),
        Value::String(value) => Some(value.clone()),
        _ => None,
    }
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

fn deck_name(deck: &Value) -> &str {
    deck.get("name").and_then(Value::as_str).unwrap_or("")
}

fn extract_user_json(html: &str) -> Option<Value> {
    let start = html.find("var user=")? + "var user=".len();
    let rest = &html[start..];
    let end = rest.find(";</script>").or_else(|| rest.find(';'))?;
    serde_json::from_str(&rest[..end]).ok()
}

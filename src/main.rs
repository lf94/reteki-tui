mod app;
mod protocol;
mod state;
mod ui;

use anyhow::{Context, Result};
use clap::Parser;
use protocol::reteki::RetekiHttp;
use protocol::sente::SenteClient;
use state::Model;

#[derive(Debug, Parser)]
#[command(version, about = "Terminal client for Reteki")]
struct Args {
    #[arg(long, default_value = "https://reteki.fun")]
    server: String,

    #[arg(long)]
    username: Option<String>,

    #[arg(long)]
    password: Option<String>,

    #[arg(long, help = "Start the TUI without connecting to a server")]
    offline: bool,

    #[arg(long, help = "Use notify-send when a new open game appears")]
    notify_new_game: bool,

    #[arg(
        long,
        default_value = "notify-send",
        help = "Program to run for new-game notifications"
    )]
    notify_program: String,
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = Args::parse();

    let mut model = Model::new(args.server.clone());
    let mut sente = None;
    let mut http_session = None;

    if args.offline {
        model.card_definitions = RetekiHttp::load_cached_cards().unwrap_or_default();
        model.status = "offline mode; no server connection".to_string();
    } else {
        let mut http = RetekiHttp::new(&args.server)?;
        let bootstrap = http
            .bootstrap()
            .await
            .with_context(|| format!("failed to bootstrap {}", args.server))?;

        model.user = bootstrap.user;
        model.card_definitions = http.fetch_cards_cached().await.unwrap_or_default();
        model.status = "bootstrapped server session".to_string();

        match (&args.username, &args.password) {
            (Some(username), Some(password)) => {
                let user = http
                    .login(username, password)
                    .await
                    .with_context(|| format!("login failed for {username}"))?;
                model.user = user;
                model.decks = http.fetch_decks().await.unwrap_or_default();
                model.status = format!("logged in as {username}");
            }
            (None, None) => {
                model.status =
                    "connected anonymously; pass --username and --password to play".to_string();
            }
            _ => {
                anyhow::bail!("--username and --password must be supplied together");
            }
        }

        let client = SenteClient::connect(http.websocket_url("/ws")?, http.cookie_header())
            .await
            .context("failed to connect Sente websocket")?;
        model.status = format!("websocket opened with client-id {}", client.0.client_id());

        sente = Some(client);
        http_session = Some(http);
    }

    app::run(
        model,
        sente,
        http_session,
        args.notify_new_game,
        args.notify_program,
    )
    .await
}

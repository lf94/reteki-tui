use crate::protocol::edn::{Edn, event, pack_legacy, unpack};
use anyhow::{Context, Result, anyhow};
use futures_util::{SinkExt, StreamExt};
use tokio::sync::mpsc;
use tokio_tungstenite::{
    connect_async,
    tungstenite::{
        Message,
        client::IntoClientRequest,
        http::header::{COOKIE, USER_AGENT},
    },
};
use url::Url;
use uuid::Uuid;

#[derive(Clone, Debug)]
pub struct ServerEvent {
    pub id: String,
    pub data: Option<Edn>,
}

#[derive(Clone, Debug)]
pub enum SenteEvent {
    Event(ServerEvent),
    Callback { value: Edn },
    Disconnected(String),
}

#[derive(Clone)]
pub struct SenteClient {
    client_id: String,
    tx: mpsc::Sender<Outbound>,
}

#[derive(Debug)]
enum Outbound {
    Packet {
        value: Edn,
        callback_id: Option<String>,
    },
    Raw(Message),
}

impl SenteClient {
    pub async fn connect(
        mut url: Url,
        cookie_header: Option<String>,
    ) -> Result<(Self, mpsc::Receiver<SenteEvent>)> {
        let client_id = Uuid::new_v4().to_string();
        {
            let mut query = url.query_pairs_mut();
            query.append_pair("client-id", &client_id);
        }

        let mut request = url
            .as_str()
            .into_client_request()
            .context("failed to build websocket request")?;
        request
            .headers_mut()
            .insert(USER_AGENT, "reteki-tui/0.1".parse()?);
        if let Some(cookie_header) = cookie_header {
            request.headers_mut().insert(COOKIE, cookie_header.parse()?);
        }

        let (stream, _) = connect_async(request)
            .await
            .with_context(|| format!("websocket connect failed: {url}"))?;
        let (mut write, mut read) = stream.split();
        let (out_tx, mut out_rx) = mpsc::channel::<Outbound>(128);
        let (event_tx, event_rx) = mpsc::channel::<SenteEvent>(512);

        tokio::spawn(async move {
            while let Some(outbound) = out_rx.recv().await {
                let result = match outbound {
                    Outbound::Packet { value, callback_id } => {
                        let packet = pack_legacy(value, callback_id.as_deref());
                        write.send(Message::Text(packet.into())).await
                    }
                    Outbound::Raw(message) => write.send(message).await,
                };

                if result.is_err() {
                    break;
                }
            }
        });

        let read_out_tx = out_tx.clone();
        tokio::spawn(async move {
            while let Some(message) = read.next().await {
                match message {
                    Ok(Message::Text(text)) => {
                        if let Err(err) = handle_text_packet(&text, &event_tx, &read_out_tx).await {
                            let _ = event_tx
                                .send(SenteEvent::Disconnected(format!(
                                    "failed to decode Sente packet: {err}"
                                )))
                                .await;
                            break;
                        }
                    }
                    Ok(Message::Ping(payload)) => {
                        let _ = read_out_tx
                            .send(Outbound::Raw(Message::Pong(payload)))
                            .await;
                    }
                    Ok(Message::Close(frame)) => {
                        let reason = frame
                            .map(|frame| frame.reason.to_string())
                            .unwrap_or_else(|| "websocket closed".to_string());
                        let _ = event_tx.send(SenteEvent::Disconnected(reason)).await;
                        break;
                    }
                    Ok(_) => {}
                    Err(err) => {
                        let _ = event_tx
                            .send(SenteEvent::Disconnected(err.to_string()))
                            .await;
                        break;
                    }
                }
            }
        });

        Ok((
            Self {
                client_id,
                tx: out_tx,
            },
            event_rx,
        ))
    }

    pub fn client_id(&self) -> &str {
        &self.client_id
    }

    pub async fn send(&self, id: &str, data: Option<Edn>) -> Result<()> {
        self.tx
            .send(Outbound::Packet {
                value: event(id, data),
                callback_id: None,
            })
            .await
            .map_err(|_| anyhow!("Sente writer task has stopped"))
    }

    pub async fn send_with_callback(&self, id: &str, data: Option<Edn>) -> Result<String> {
        let callback_id = Uuid::new_v4().to_string();
        self.tx
            .send(Outbound::Packet {
                value: event(id, data),
                callback_id: Some(callback_id.clone()),
            })
            .await
            .map_err(|_| anyhow!("Sente writer task has stopped"))?;
        Ok(callback_id)
    }
}

async fn handle_text_packet(
    text: &str,
    event_tx: &mpsc::Sender<SenteEvent>,
    out_tx: &mpsc::Sender<Outbound>,
) -> Result<()> {
    let (value, callback_id) = unpack(text)?;

    if callback_id.is_some() {
        event_tx.send(SenteEvent::Callback { value }).await.ok();
        return Ok(());
    }

    if value == Edn::Keyword("chsk/ws-ping".to_string()) {
        out_tx
            .send(Outbound::Packet {
                value: event("chsk/ws-pong", None),
                callback_id: None,
            })
            .await
            .ok();
        event_tx
            .send(SenteEvent::Event(ServerEvent {
                id: "chsk/ws-ping".to_string(),
                data: None,
            }))
            .await
            .ok();
        return Ok(());
    }

    if let Some(event) = decode_event(&value) {
        event_tx.send(SenteEvent::Event(event)).await.ok();
        return Ok(());
    }

    let events = value
        .as_vector()
        .ok_or_else(|| anyhow!("expected Sente event or event buffer"))?;
    for event_value in events {
        let event = decode_event(event_value)
            .ok_or_else(|| anyhow!("buffer contained non-event value: {event_value:?}"))?;
        event_tx.send(SenteEvent::Event(event)).await.ok();
    }

    Ok(())
}

fn decode_event(value: &Edn) -> Option<ServerEvent> {
    let values = value.as_vector()?;
    let id = values.first()?.as_keyword()?.to_string();
    let data = values.get(1).cloned();
    if id == "chsk/recv" {
        return data.as_ref().and_then(decode_event);
    }
    Some(ServerEvent { id, data })
}

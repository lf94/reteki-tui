# reteki-tui

A terminal client for Reteki.

This client is intentionally protocol-compatible with the existing server rather than
introducing a separate game API. It speaks the same Sente channel socket protocol
used by the browser client and sends the same lobby/game events.

## Scope

- HTTP bootstrap, login, and deck fetches.
- Sente websocket connection to Reteki `/ws`.
- EDN packing/unpacking for Sente envelopes.
- Lobby list/diff events via `:games/list` and `:games/diff`.
- Full game state via `:netrunner/start` and `:netrunner/state`.
- Basic game commands: gain credit, draw, continue, end turn, start turn,
  concede, and prompt choices by number.
- A Ratatui shell for lobby/game/deck panes.

Reteki has no resync handler, so `:netrunner/diff` payloads are applied locally
with the `differ.core` patch format.

## Running

```sh
cargo run -- --username USER --password PASS
```

The default server is `https://reteki.fun`. Use `--server` to point at another
Reteki instance.

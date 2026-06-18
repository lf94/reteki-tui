# Reteki Interop Notes

These notes capture the Reteki protocol surface this client follows. They are
based on `https://bitbucket.org/karl0erik/reteki/src/main/` and a live probe of
`https://reteki.fun`.

## Server Boundary

- HTTP index: `GET /`
- Login: `POST /login`
- Decks: `GET /data/decks`
- Sente websocket endpoint: `/ws`

The index page exposes the logged-in user as:

```html
<script>var user=...;</script>
```

Reteki does not expose or require a Sente CSRF token.

## Sente

Reteki uses `com.taoensso/sente "1.11.0"`:

```clojure
(sente/make-channel-socket! adapter
  {:user-id-fn (fn [ring-req] (:client-id ring-req))})
```

The browser constructs:

```clojure
(sente/make-channel-socket! "/ws" {:type :ws})
```

For websocket mode, the TUI opens:

```text
ws[s]://host/ws?client-id=<uuid>
```

Reteki uses Sente's legacy EDN wire prefixes:

- `-<edn>` for unwrapped packets.
- `+<edn-vector>` for packets carrying callback ids.

Examples:

```edn
-[:chsk/handshake ["tui-probe" nil]]
-[[:games/list [...]]]
```

## Lobby Events

Server to client:

- `[:games/list lobbies]`
- `[:games/diff {:diff {:create {...} :update {...} :delete {...}}}]`
- `[:lobby/select {:gameid id :started boolean? :state json-string?}]`
- `[:lobby/notification "ting"]`
- `[:lobby/timeout {:gameid id}]`

Client to server:

- `[:lobby/create {...}]`
- `[:lobby/join {:gameid #uuid "..." :password "" :options {}}]`
- `[:lobby/watch {:gameid #uuid "..." :password "" :options {}}]`
- `[:lobby/deck deck-id]`
- `[:lobby/leave]`
- `[:lobby/swap gameid]`

The TUI currently creates a default reboot casual lobby with side `Corp`.

## Game Events

Client to server:

- `[:netrunner/start gameid]`
- `[:netrunner/action {:gameid-str id :command command :args args}]`
- `[:netrunner/leave {:gameid-str id}]`
- `[:netrunner/concede {:gameid-str id}]`

Server to client:

- `[:netrunner/start json-string]`
- `[:netrunner/state json-string]`
- `[:netrunner/diff json-string]`
- `[:netrunner/timeout json-string]`

Full game payloads are JSON strings shaped like:

```json
{"gameid":"...","state":{...}}
```

The TUI normalizes this into the state object used by the UI, preserving
`gameid` and inferring `side` from the logged-in user's `_id`.

Diff payloads use `differ.core` format:

```clojure
[alterations removals]
```

Reteki has no game resync event, so the TUI applies these patches locally.

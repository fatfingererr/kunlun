# kunlun-chan

Kunlun-chan (昆仑酱) is an AI trading partner: one window with the trading App's chart, order forms and tables
around a character who watches the market with you, talks about it, draws on the chart, explains what she said one
sentence at a time, and trades the same account with the model you connect. The interface is in Simplified Chinese
only.

Like the rest of Kunlun she trades in the simulation only, and nothing she says is investment advice
([DISCLAIMER.md](../../DISCLAIMER.md)).

```text
window (egui) ── kunlun-trading-app (library): chart, order forms, tables, login ── kunlun-client ──► kunlun-gateway
      │
      └─ brain (a thread of its own) ──► an agent over the Agent Client Protocol (its tools through a local server)
                                    └──► or an OpenAI-compatible API with your own key
```

- **Trading** goes through the trading App's own order path and its checks; she has no other way to send an order.
- **What decides, parses or schedules** (`src/chan/`, `src/brain/`) touches neither egui nor the network and takes the
  time as an argument; only `src/app.rs`, `src/layout.rs` and `src/ui/` draw. `tests/guard.rs` holds the code to it.
- **What leaves the computer** for a model passes one filter (`src/brain/redact.rs`) that hides the account, the
  gateway's address, the password, the keys and local paths.

## Run it

It is run from source; there is no package and no online update. It connects like the trading App, from
`connection.env` and the CA certificate next to its executable
([development.md §2.3](../../docs/development.md#23-running-the-apps-from-source)):

```powershell
.\scripts\dev\run-client.ps1 -Chan -Profile dev            # stages the connection, then cargo run -p kunlun-chan
cargo run -p kunlun-chan                                   # with a connection staged before
```

```bash
scripts/dev/run-client.sh --chan --profile dev
```

The art is not in git (`characters/kunlun-chan/README.md`). Without it the window draws a placeholder portrait;
placeholder animations are made with

```text
python -I apps/kunlun-chan/tools/make_placeholder_clips.py apps/kunlun-chan/characters/kunlun-chan
```

`kunlun-chan --check-character [folder]` checks a character folder and says what is wrong with it. `KUNLUN_CHAN_DEBUG=1`
turns a development menu on.

## Connect a model

`设置` in the top bar picks the agent or the API. Agents come from the Agent Client Protocol registry (a snapshot ships in
`assets/`), are started through `npx` or from a downloaded executable whose checksum is verified, or are a command of your
own. Keys are never written to the settings: a value names an environment variable as `${env:NAME}`.

## Files

Everything is kept next to the executable (`target\debug\` for a build from source):

| Path | What it holds |
|---|---|
| `connection.env`, `certs/ca.pem`, `.env` | The connection and the personal settings, shared with the trading App in the same folder |
| `config/chan.toml` | Her name, the folder of the accounts, rounds a day, sounds, the speed and effort of explanations (`src/config.rs` lists the keys) |
| `config/ai.toml`, `config/ai.env` | Which agent or API she thinks with and the limits of a turn; the keys it names |
| `accounts/<account>/kunlun-chan/` | One account's working folder: watch list, trades, drawings, explanations, journal, chat sessions, memory, and `persona/` for the player's own rules |
| `cache/`, `logs/` | Caches and the log of each run, as the trading App has them |

To move an installation, copy these next to the new executable while the App is closed.

## Source

| Folder | What it holds |
|---|---|
| `src/chan/` | What she knows and decides: the account's view, triggers, rounds, decisions, drawings, explanations |
| `src/brain/` | The link to the model: the agent protocol, the direct API, tools, memory, the filter |
| `src/character/` | Animations, faces, gaze and the pointing hand |
| `src/ui/`, `src/app.rs`, `src/layout.rs` | The window |
| `characters/kunlun-chan/` | The character: manifest, persona texts, and the art (not in git) |
| `tools/` | Scripts that make the placeholder art, the sounds and the icon |

```text
cargo test -p kunlun-chan
```

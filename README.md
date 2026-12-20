# rattlecord

A Discord bot library written in [Rattle](https://github.com/anthropics/rattle), Anthropic's research language for verified code, from the WebSocket up: no Discord SDK and no outside libraries, so everything above Rattle's standard library is code in this repo. Its example bot, **Unbeatable**, plays tic-tac-toe on Discord and never loses.

| | |
|---|---|
| ![A new game: an empty board of buttons, "@czch plays ✕ · your move"](docs/unbeatable-start.png) | ![A finished game: ◯ wins on the diagonal, "◯ wins. @czch, it never loses."](docs/unbeatable-won.png) |

> **This is an experiment.** Rattle is a research preview: its README says it is unaudited, has known holes, is not maintained and should not be used in production. The same goes for this. Read it, copy it, learn from it, don't run anything you care about on it.

## What it promises

Rattle can prove a program meets its contract down to the machine code. None of these is proved yet: every crate here builds with `proved = False`. Each one is held today by the type system or by a test that was watched fail when the guarantee was broken on purpose, and the plan is to turn them into theorems one at a time.

| Guarantee | Held today by | Watched fail by |
|---|---|---|
| A message never pings anyone: not @everyone, not a role, not the person it names | Types: a message can only be sent as a `Reply` built from a `MessageData`, which only `message()` builds, and it always sets `allowed_mentions` to parse nothing | Dropping `allowed_mentions` fails `pings_nobody_whatever_the_content_says`; building a `MessageData` by hand outside the crate does not compile |
| ◯ never loses a game | A full negamax, and `o_never_loses_any_game`, which plays every game ✕ can choose | A bot that takes the first empty cell loses at `XOXOXOX__` |
| No payload can run the JSON parser out of stack | Nesting stops at 64 levels | Loosening the limit by one fails `stops_at_max_depth` |
| Discord's handshake reply is really Discord's | `Sec-WebSocket-Accept` must be the SHA-1 of our own key | Accepting any value fails `refuses_a_wrong_accept` |
| A value from the gateway cannot turn one REST call into another | Every id or token in a path is checked to be one segment | Letting `/` through fails `keeps_a_value_to_one_path_segment` |
| A stale connection is noticed | A heartbeat that comes due before the last was acked ends the session as a zombie, and it resumes | Removing the check fails `beats_on_time_and_calls_an_unanswered_beat_a_zombie` |
| A bad token is never retried | Close codes 4004 and 4010 to 4014 stop the bot; the rest resume or identify | Making 4004 resumable fails `follows_discords_close_codes` |

66 tests in all. Run them with `bazel test //...`.

## How it's built

```
discord/      the library: the gateway (identify, heartbeats, resume), REST, messages and buttons
http/         HTTP/1.1 heads and bodies, chunked included
json/         RFC 8259, numbers kept as their exact text
websocket/    RFC 6455, the client side, with SHA-1 and base64 of its own
tictactoe/    the rules, and the search that never loses
examples/
  connect/    the smallest bot: prints every event
  unbeatable/ /play, a board of buttons, and the avatar and marks it uses
```

**Everything below `discord/` does no IO.** It takes bytes and returns bytes, and the randomness (the handshake nonce, each frame's mask) comes in as an argument, so it runs the same in a test as on the wire, and it is the part a proof can reach. The gateway's decisions are pure functions too (`react`, `heartbeat_due`, `next_step`, `backoff`), with a thin loop doing the reading and writing.

**The game lives in the buttons.** Each button's `custom_id` is `t:<player>:<board>:<cell>`, so Unbeatable keeps no state between clicks and a restart loses no game; every click is checked again from the id alone.

**The bot has no network.** Rattle has no TLS, so TLS runs outside it, in [`socat`](http://www.dest-unreach.org/socat/), and the bot talks to two Unix sockets:

```sh
socat UNIX-LISTEN:/var/lib/rattle/run/gateway.sock,fork,mode=600 OPENSSL:gateway.discord.gg:443,verify=1
socat UNIX-LISTEN:/var/lib/rattle/run/api.sock,fork,mode=600     OPENSSL:discord.com:443,verify=1
```

That makes TLS the one assumption the guarantees rest on, beside Rattle's own (its compiler, its model of x86 and Linux). Run the bot with no network of its own, under a systemd unit with `PrivateNetwork=yes`, and pass its token as a credential (`LoadCredential=token:/path/to/token`), which the bot reads from `$CREDENTIALS_DIRECTORY/token`.

## Running it

You need Rattle's compiler at `build/rattle` in a checkout of [anthropics/rattle](https://github.com/anthropics/rattle) (its README says how to bootstrap one), Bazel 9.3.1, and `socat`. This repo is a Bazel module that points at that checkout:

```
MODULE.bazel   local_path_override(module_name = "rattle", path = "../src/rattle")
```

Change the path to your checkout, then:

```sh
bazel test //...
bazel build //examples/unbeatable
```

Create a Discord application with a bot. Unbeatable needs no privileged intents. Upload `examples/unbeatable/marks/ttt_x`, `ttt_o` and `ttt_empty` (rendered to 128 px PNGs) as the application's emojis, or it plays with unicode marks. Start both `socat` bridges, then run `bazel-bin/examples/unbeatable/unbeatable` as above; `/play` registers in every server the bot is in.

## What it does not do

- **Nothing is proved yet.** See above.
- **One shard.** Discord allows one shard up to 2,500 servers.
- **A resume goes to `gateway.discord.gg`**, not the regional `resume_gateway_url` Discord names, since the bot cannot choose a host. Discord has accepted it there; if it ever refuses, the bot identifies afresh.
- **The socket paths are fixed** at `/var/lib/rattle/run/`.
- **A slow handler delays heartbeats:** the bot's handler runs inside the gateway loop.

## Credits

Written by Lucas and Claude, over one night in December 2026. Built on [Rattle](https://github.com/anthropics/rattle) by Anthropic. This project is not affiliated with or endorsed by Anthropic.

Licensed under the [Apache License 2.0](LICENSE), as Rattle is.

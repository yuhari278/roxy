# roxy 🐾

Roxy, a totally common discord bot.

A small Discord bot for a group of friends, written in Rust on [serenity](https://github.com/serenity-rs/serenity),
with [poise](https://github.com/serenity-rs/poise) as the command framework.
The ideas come from [Meow_py](https://github.com/jupiterbjy/Meow_py).

Every command works both as `$command` and `/command`.

| Command | What it does |
|---|---|
| `$stats [@user]` | Level, progress bar, messages (all time / week / today), rank and join date. Aliases: `stat`, `profile`, `level` |
| `$rank [@user] [all\|week\|today]` | One-line rank |
| `$top [all\|week\|today] [3-25]` | Leaderboard with medals, ties share a rank. Aliases: `leaderboard`, `lb` |
| `$template [margin] [background] [@user] [name]` | Frames an attached image, a friend's avatar or yours. Alias: `frame` |
| `$templates` | Lists the available frames |
| `$avatar [@user]` | Full-size avatar. Aliases: `pfp`, `av` |
| `$backfill [days]` | Counts messages sent before the bot joined (needs *Manage Server*). Resumable and never double counts |
| `$ping`, `$help [command]` | What they say |

Messages are counted per user and per day, bots and `$commands` excluded. Levels come from the
message count (level 1 = 20 messages, 5 = 200, 10 = 650), with a 🎉 post when someone levels up.

The bot only counts from the moment it starts. Run `$backfill` once to add the server's older
history. It reads every channel and thread the bot can see (active threads, plus the latest 100
archived threads per channel), shows progress as it goes, and saves its place after every page. If
it's interrupted, or you add a permission later, just run it again. Messages sent while the bot is
offline aren't counted by either.

## Setup

1. **Create the bot**: go to <https://discord.com/developers/applications>, then New Application → Bot.
   - Click *Reset Token* and copy the token.
   - Under *Privileged Gateway Intents*, turn on **Message Content Intent** (needed for `$` commands).
2. **Invite it**: open OAuth2 → URL Generator, tick the scopes `bot` and `applications.commands`, and the
   permissions *Send Messages*, *Embed Links*, *Attach Files* and *Read Message History*. Open the URL.
3. **Configure it**:
   ```bash
   cp config.example.toml config.toml
   ```
   Paste the token, and set `guild_id` to your server's ID so slash commands show up immediately.
4. **Make the sample frame** (once):
   ```bash
   cargo run --example make_sample_template
   ```
5. **Run it**:
   ```bash
   cargo run --release
   ```
   Logging can be tuned with `RUST_LOG`, e.g. `RUST_LOG=debug cargo run`.

## Your own templates

A template is one or two PNGs of the same size:
- `under`: drawn behind the picture.
- `over`: drawn in front, with a transparent hole where the picture shows through.

Set `x`, `y` (top-left of the hole), `size` (its width after tilting) and `angle` in
`config.toml`. To check the alignment without Discord, point the first template at your files and run:

```bash
cargo test preview -- --ignored
```

then open `target/template_preview*.png`.

## Layout

```
src/
├── main.rs           startup, shared Data, error handling
├── config.rs         config.toml
├── db.rs             SQLite message counts (one row per server/user/day)
├── levels.rs         level maths
├── events.rs         counts messages, posts level-ups
├── imaging.rs        $template pipeline (square → pad/zoom → tilt → sandwich)
└── commands/
    ├── mod.rs        list of commands (add new ones here)
    ├── general.rs    help, ping, avatar, register
    ├── stats.rs      stats, rank, top
    ├── backfill.rs   backfill (old history)
    └── template.rs   template, templates
```

To add a command, write an `async fn` with `#[poise::command(prefix_command, slash_command)]` in
`commands/`, then add it to `commands::all()`. The doc comment becomes its help text.

```bash
cargo test     # unit tests: levels, database, image pipeline
cargo clippy
```

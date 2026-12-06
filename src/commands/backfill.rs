//! `$backfill`: counts messages sent before the bot started counting.
//!
//! How it avoids double counting:
//! - Live counting remembers the first message it saw in each server (`tracking_since`).
//!   Backfill only reads messages *older* than that, so the two never overlap.
//! - Each page of 100 messages is saved together with the channel's resume point in one
//!   transaction. Stopping, crashing or running it again picks up exactly where it left off.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use poise::serenity_prelude as serenity;
use tracing::{info, warn};

use super::fmt_num;
use crate::events::should_count;
use crate::{Context, Error};

/// How often the progress message is edited.
const PROGRESS_EVERY: Duration = Duration::from_secs(4);

/// Count the server's older messages (needs Manage Server)
///
/// Reads the history of every channel and thread I can see and adds messages sent before I started
/// counting. Running it again is safe: it carries on where it stopped and never counts a message twice.
/// • days: only go this many days back (default: all history). Run again with more days to go further.
/// I need the Read Message History permission in the channels you want counted.
#[poise::command(
    prefix_command,
    slash_command,
    guild_only,
    required_permissions = "MANAGE_GUILD",
    category = "Stats"
)]
pub async fn backfill(
    ctx: Context<'_>,
    #[description = "Only go this many days back (default: all history)"]
    #[min = 1]
    days: Option<u32>,
) -> Result<(), Error> {
    let guild = ctx.guild_id().expect("guild_only").get();
    let Some(_running) = RunGuard::start(&ctx.data().backfilling, guild) else {
        ctx.say("A backfill is already running in this server. ⏳").await?;
        return Ok(());
    };
    run(ctx, guild, days).await
}

/// Only one backfill per server at a time; the slot is freed even if the command fails.
struct RunGuard<'a> {
    set: &'a Mutex<HashSet<u64>>,
    guild: u64,
}

impl<'a> RunGuard<'a> {
    fn start(set: &'a Mutex<HashSet<u64>>, guild: u64) -> Option<Self> {
        set.lock().unwrap_or_else(|e| e.into_inner()).insert(guild).then_some(Self { set, guild })
    }
}

impl Drop for RunGuard<'_> {
    fn drop(&mut self) {
        self.set.lock().unwrap_or_else(|e| e.into_inner()).remove(&self.guild);
    }
}

#[derive(Default)]
struct Totals {
    messages: u64,
    channels_done: usize,
    already_done: usize,
    /// Channels that still have older history (stopped by the `days` limit).
    limited: usize,
    skipped: Vec<String>,
}

async fn run(ctx: Context<'_>, guild: u64, days: Option<u32>) -> Result<(), Error> {
    let data = ctx.data();
    let prefix = data.config.prefix.as_str();
    // Everything from this message on is (or will be) counted live.
    let cutoff = data.db.tracking_since(guild, ctx.id())?;
    let oldest_allowed = days.map(|d| chrono::Utc::now().timestamp() - i64::from(d) * 86_400);

    let channels = readable_channels(ctx, serenity::GuildId::new(guild)).await?;
    let reach = days.map_or("all history".to_string(), |d| format!("the last {d} days"));
    let status = ctx
        .say(format!(
            "⏳ Reading {} channels and threads ({reach}). This can take a few minutes…",
            channels.len()
        ))
        .await?;
    info!("Backfill started in {guild}: {} channels, cutoff {cutoff}", channels.len());

    let mut totals = Totals::default();
    let mut last_update = Instant::now();

    for (i, (channel, name)) in channels.iter().enumerate() {
        let state = data.db.backfill_state(guild, channel.get())?;
        if let Some((_, true)) = state {
            totals.already_done += 1;
            continue;
        }
        let mut before = state.map_or(cutoff, |(oldest, _)| oldest);

        loop {
            let page = match channel
                .messages(
                    ctx,
                    serenity::GetMessages::new().before(serenity::MessageId::new(before)).limit(100),
                )
                .await
            {
                Ok(page) => page,
                Err(e) => {
                    // Usually "Missing Access": the bot can't see this channel's history.
                    warn!("Backfill skipping #{name}: {e}");
                    totals.skipped.push(name.clone());
                    break;
                }
            };

            // Newest first. Count until the end of the page or the `days` limit.
            let mut counts: HashMap<(u64, String), u64> = HashMap::new();
            let mut hit_limit = false;
            let mut oldest = before;
            for msg in &page {
                let sent = msg.timestamp.unix_timestamp();
                if oldest_allowed.is_some_and(|limit| sent < limit) {
                    hit_limit = true;
                    break;
                }
                oldest = msg.id.get();
                if should_count(msg, prefix) {
                    *counts.entry((msg.author.id.get(), data.day_of(sent))).or_default() += 1;
                }
            }
            let reached_start = !hit_limit && page.len() < 100;
            let counted: u64 = counts.values().sum();
            let counts: Vec<_> = counts.into_iter().collect();
            data.db.apply_backfill_page(guild, channel.get(), &counts, oldest, reached_start)?;
            totals.messages += counted;

            if last_update.elapsed() >= PROGRESS_EVERY {
                last_update = Instant::now();
                let text = format!(
                    "⏳ Channel {}/{} (#{name}): **{}** messages counted so far…",
                    i + 1,
                    channels.len(),
                    fmt_num(totals.messages)
                );
                let _ = status.edit(ctx, poise::CreateReply::default().content(text)).await;
            }

            if reached_start {
                totals.channels_done += 1;
                break;
            }
            if hit_limit {
                totals.limited += 1;
                break;
            }
            before = oldest;
        }
    }

    info!("Backfill finished in {guild}: {} messages", totals.messages);
    status.edit(ctx, poise::CreateReply::default().content("").embed(summary(&totals, prefix))).await?;
    Ok(())
}

fn summary(t: &Totals, prefix: &str) -> serenity::CreateEmbed {
    let mut lines = vec![format!("Counted **{}** older messages.", fmt_num(t.messages))];
    if t.channels_done > 0 {
        lines.push(format!("📜 Read all of the history in {} channel(s).", t.channels_done));
    }
    if t.already_done > 0 {
        lines.push(format!("✅ {} channel(s) were already done in an earlier run.", t.already_done));
    }
    if t.limited > 0 {
        lines.push(format!(
            "⏸️ {} channel(s) have older messages past the day limit. Run `{prefix}backfill` with more days to go further.",
            t.limited
        ));
    }
    if !t.skipped.is_empty() {
        let mut names: Vec<String> = t.skipped.iter().take(15).map(|n| format!("#{n}")).collect();
        if t.skipped.len() > 15 {
            names.push(format!("and {} more", t.skipped.len() - 15));
        }
        lines.push(format!(
            "🔒 Skipped (no Read Message History permission?): {}\nFix the permission and run it again to include them.",
            names.join(", ")
        ));
    }
    lines.push(format!("\nTry `{prefix}top` to see the new leaderboard!"));
    serenity::CreateEmbed::new().colour(0x57F287).title("📚 Backfill done").description(lines.join("\n"))
}

/// Text, announcement, voice and stage chats, plus active threads and the most recent
/// archived public threads (up to 100 per channel).
async fn readable_channels(
    ctx: Context<'_>,
    guild: serenity::GuildId,
) -> Result<Vec<(serenity::ChannelId, String)>, Error> {
    use serenity::ChannelType as Kind;

    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut push = |c: &serenity::GuildChannel| {
        if seen.insert(c.id) {
            out.push((c.id, c.name.clone()));
        }
    };

    let mut channels: Vec<_> = guild.channels(ctx).await?.into_values().collect();
    channels.sort_by_key(|c| c.position);
    for c in &channels {
        if matches!(c.kind, Kind::Text | Kind::News | Kind::Voice | Kind::Stage) {
            push(c);
        }
        if matches!(c.kind, Kind::Text | Kind::News | Kind::Forum)
            && let Ok(archived) = c.id.get_archived_public_threads(ctx.http(), None, Some(100)).await
        {
            archived.threads.iter().for_each(&mut push);
        }
    }
    if let Ok(active) = guild.get_active_threads(ctx.http()).await {
        active.threads.iter().for_each(&mut push);
    }
    Ok(out)
}

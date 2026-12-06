use poise::serenity_prelude as serenity;

use super::fmt_num;
use crate::levels::Progress;
use crate::{Context, Data, Error};

#[derive(Debug, Clone, Copy, Default, PartialEq, poise::ChoiceParameter)]
pub enum Period {
    #[default]
    #[name = "all"]
    All,
    #[name = "week"]
    Week,
    #[name = "today"]
    Today,
}

impl Period {
    /// First day included, or `None` for all time.
    fn since(self, data: &Data) -> Option<String> {
        match self {
            Period::All => None,
            Period::Week => Some(data.day_key(6)),
            Period::Today => Some(data.day_key(0)),
        }
    }

    fn label(self) -> &'static str {
        match self {
            Period::All => "all time",
            Period::Week => "last 7 days",
            Period::Today => "today",
        }
    }
}

const MEDALS: [&str; 3] = ["🥇", "🥈", "🥉"];

fn rank_badge(rank: u64) -> String {
    MEDALS.get(rank as usize - 1).map(|m| m.to_string()).unwrap_or_else(|| format!("`#{rank}`"))
}

/// Message stats, level and rank for you or a friend
#[poise::command(
    prefix_command,
    slash_command,
    guild_only,
    aliases("stat", "profile", "level"),
    category = "Stats"
)]
pub async fn stats(
    ctx: Context<'_>,
    #[description = "Whose stats (default: you)"] user: Option<serenity::User>,
) -> Result<(), Error> {
    let guild_id = ctx.guild_id().expect("guild_only");
    let user = user.as_ref().unwrap_or_else(|| ctx.author());
    let data = ctx.data();
    let (g, u) = (guild_id.get(), user.id.get());

    let total = data.db.user_count(g, u, None)?;
    let week = data.db.user_count(g, u, Period::Week.since(data).as_deref())?;
    let today = data.db.user_count(g, u, Period::Today.since(data).as_deref())?;
    let rank = data.db.rank(g, u, None)?;
    let progress = Progress::of(total);

    let member = guild_id.member(ctx, user.id).await.ok();
    let name =
        member.as_ref().map_or_else(|| user.display_name().to_string(), |m| m.display_name().to_string());
    let colour = member
        .as_ref()
        .and_then(|m| m.colour(ctx.cache()))
        .filter(|c| c.0 != 0)
        .unwrap_or(serenity::Colour::new(0x9B7BFF));

    let level_text = format!(
        "**Level {}**\n{} {:.0}%\n{} / {} messages to level {}",
        progress.level,
        progress.bar(12),
        progress.fraction() * 100.0,
        fmt_num(progress.into_level),
        fmt_num(progress.level_span),
        progress.level + 1
    );
    let rank_text = match rank {
        Some((r, of)) => format!("{} of {of}", rank_badge(r)),
        None => "unranked".into(),
    };

    let mut embed = serenity::CreateEmbed::new()
        .colour(colour)
        .author(serenity::CreateEmbedAuthor::new(&name).icon_url(user.face()))
        .thumbnail(user.face())
        .field("Progress", level_text, false)
        .field(
            "Messages",
            format!("**{}** all time\n{} this week\n{} today", fmt_num(total), fmt_num(week), fmt_num(today)),
            true,
        )
        .field("Rank", rank_text, true);
    if let Some(joined) = member.as_ref().and_then(|m| m.joined_at) {
        embed = embed.field("Joined", format!("<t:{}:R>", joined.unix_timestamp()), true);
    }
    ctx.send(poise::CreateReply::default().embed(embed)).await?;
    Ok(())
}

/// Your place on the leaderboard
#[poise::command(prefix_command, slash_command, guild_only, category = "Stats")]
pub async fn rank(
    ctx: Context<'_>,
    #[description = "Whose rank (default: you)"] user: Option<serenity::User>,
    #[description = "all, week or today"] period: Option<Period>,
) -> Result<(), Error> {
    let guild_id = ctx.guild_id().expect("guild_only").get();
    let user = user.as_ref().unwrap_or_else(|| ctx.author());
    let period = period.unwrap_or_default();
    let data = ctx.data();
    let since = period.since(data);

    let you = if user.id == ctx.author().id {
        "You're".to_string()
    } else {
        format!("**{}** is", user.display_name())
    };
    let msg = match data.db.rank(guild_id, user.id.get(), since.as_deref())? {
        Some((r, of)) => {
            let count = data.db.user_count(guild_id, user.id.get(), since.as_deref())?;
            format!(
                "{} {you} **#{r}** of {of} with **{}** messages ({})",
                rank_badge(r),
                fmt_num(count),
                period.label()
            )
        }
        None => format!("{you} not on the board yet ({}). Say hi! 👋", period.label()),
    };
    ctx.say(msg).await?;
    Ok(())
}

/// Leaderboard of the chattiest members
#[poise::command(prefix_command, slash_command, guild_only, aliases("leaderboard", "lb"), category = "Stats")]
pub async fn top(
    ctx: Context<'_>,
    #[description = "all, week or today"] period: Option<Period>,
    #[description = "How many people to show (3-25)"]
    #[min = 3]
    #[max = 25]
    count: Option<u32>,
) -> Result<(), Error> {
    let guild_id = ctx.guild_id().expect("guild_only").get();
    let period = period.unwrap_or_default();
    let limit = count.unwrap_or(10).clamp(3, 25);
    let data = ctx.data();
    let since = period.since(data);

    let rows = data.db.top(guild_id, since.as_deref(), limit)?;
    if rows.is_empty() {
        ctx.say(format!("Nobody has said anything {} yet. 🦗", period.label())).await?;
        return Ok(());
    }

    // Mentions inside embeds show as names but never ping anyone.
    let mut lines = Vec::with_capacity(rows.len());
    let mut prev: Option<(u64, u64)> = None; // (count, rank) so ties share a rank
    for (i, (user_id, count)) in rows.iter().enumerate() {
        let rank = match prev {
            Some((c, r)) if c == *count => r,
            _ => i as u64 + 1,
        };
        prev = Some((*count, rank));
        let level = if period == Period::All {
            format!(" · Lv {}", crate::levels::level_for(*count))
        } else {
            String::new()
        };
        lines.push(format!("{} <@{user_id}> — **{}**{level}", rank_badge(rank), fmt_num(*count)));
    }

    let mut embed = serenity::CreateEmbed::new()
        .colour(0xF5C542)
        .title(format!("🏆 Leaderboard — {}", period.label()))
        .description(lines.join("\n"))
        .footer(serenity::CreateEmbedFooter::new(format!(
            "Server total: {} messages",
            fmt_num(data.db.server_count(guild_id, since.as_deref())?)
        )));

    let me = ctx.author().id.get();
    if !rows.iter().any(|(u, _)| *u == me)
        && let Some((r, _)) = data.db.rank(guild_id, me, since.as_deref())?
    {
        let mine = data.db.user_count(guild_id, me, since.as_deref())?;
        embed = embed.field("You", format!("`#{r}` with **{}**", fmt_num(mine)), false);
    }
    ctx.send(poise::CreateReply::default().embed(embed)).await?;
    Ok(())
}

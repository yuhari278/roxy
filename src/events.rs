//! Non-command events: counting messages and announcing level-ups.

use poise::serenity_prelude as serenity;
use tracing::warn;

use crate::levels::level_for;
use crate::{Data, Error};

pub async fn handle(
    framework: poise::FrameworkContext<'_, Data, Error>,
    event: &serenity::FullEvent,
) -> Result<(), Error> {
    if let serenity::FullEvent::Message { new_message } = event {
        count_message(framework.serenity_context, framework.user_data, new_message).await?;
    }
    Ok(())
}

/// Shared by live counting and `$backfill`, so both count the same things:
/// real people's normal messages and replies, but not bots, webhooks, join notices or `$commands`
/// (so nobody can farm levels with `$stats` spam).
pub fn should_count(msg: &serenity::Message, prefix: &str) -> bool {
    !msg.author.bot
        && msg.webhook_id.is_none()
        && matches!(msg.kind, serenity::MessageType::Regular | serenity::MessageType::InlineReply)
        && !msg.content.starts_with(prefix)
}

async fn count_message(ctx: &serenity::Context, data: &Data, msg: &serenity::Message) -> Result<(), Error> {
    let Some(guild_id) = msg.guild_id else { return Ok(()) }; // ignore DMs
    if !should_count(msg, &data.config.prefix) {
        return Ok(());
    }

    // The first live-counted message marks where `$backfill` has to stop.
    data.db.tracking_since(guild_id.get(), msg.id.get())?;
    let day = data.day_key(0);
    let total = data.db.record_message(guild_id.get(), msg.author.id.get(), &day)?;

    let level = level_for(total);
    if data.config.levels.announce && level > level_for(total - 1) {
        let channel = match data.config.levels.channel_id {
            0 => msg.channel_id,
            id => serenity::ChannelId::new(id),
        };
        let embed = serenity::CreateEmbed::new()
            .colour(0xF5C542)
            .thumbnail(msg.author.face())
            .description(format!("🎉 <@{}> just reached **level {level}**!", msg.author.id))
            .footer(serenity::CreateEmbedFooter::new(format!("{total} messages and counting")));
        if let Err(e) = channel.send_message(ctx, serenity::CreateMessage::new().embed(embed)).await {
            warn!("Couldn't post level-up in {channel}: {e}");
        }
    }
    Ok(())
}

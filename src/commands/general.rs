use std::time::Instant;

use poise::serenity_prelude as serenity;

use crate::{Context, Error};

/// Show what I can do
#[poise::command(prefix_command, slash_command, aliases("commands"))]
pub async fn help(
    ctx: Context<'_>,
    #[description = "Command to explain"] command: Option<String>,
) -> Result<(), Error> {
    let prefix = &ctx.data().config.prefix;
    let commands = &ctx.framework().options().commands;
    let usage = |cmd: &poise::Command<_, _>| {
        let args: Vec<String> = cmd
            .parameters
            .iter()
            .map(|p| if p.required { format!("<{}>", p.name) } else { format!("[{}]", p.name) })
            .collect();
        format!("`{prefix}{} {}`", cmd.name, args.join(" ")).replace(" `", "`")
    };

    let embed = if let Some(name) = command {
        let name = name.trim_start_matches(prefix.as_str()).trim_start_matches('/').to_lowercase();
        let Some(cmd) = commands.iter().find(|c| c.name == name || c.aliases.iter().any(|a| *a == name))
        else {
            ctx.say(format!("No command called `{name}`. Try `{prefix}help`.")).await?;
            return Ok(());
        };
        let mut embed = serenity::CreateEmbed::new()
            .colour(0x9B7BFF)
            .title(format!("{prefix}{}", cmd.name))
            .description(cmd.description.as_deref().unwrap_or(""))
            .field("Usage", usage(cmd), false);
        if let Some(more) = &cmd.help_text {
            embed = embed.field("Details", more.as_ref(), false);
        }
        if !cmd.aliases.is_empty() {
            let aliases: Vec<String> = cmd.aliases.iter().map(|a| format!("`{prefix}{a}`")).collect();
            embed = embed.field("Also works as", aliases.join(", "), false);
        }
        embed
    } else {
        // Group by category, in the order categories first appear in `commands::all()`.
        let mut sections: Vec<(&str, Vec<String>)> = Vec::new();
        for c in commands.iter().filter(|c| !c.hide_in_help && !c.owners_only) {
            let category = c.category.as_deref().unwrap_or("General");
            let line = format!("{} — {}", usage(c), c.description.as_deref().unwrap_or(""));
            match sections.iter_mut().find(|(name, _)| *name == category) {
                Some((_, lines)) => lines.push(line),
                None => sections.push((category, vec![line])),
            }
        }
        let text: Vec<String> =
            sections.iter().map(|(name, lines)| format!("**{name}**\n{}", lines.join("\n"))).collect();
        serenity::CreateEmbed::new()
            .colour(0x9B7BFF)
            .title("🐾 Meow! Here's what I can do")
            .description(text.join("\n\n"))
            .footer(serenity::CreateEmbedFooter::new(format!(
                "Every command also works as a /slash command · {prefix}help <command> for details"
            )))
    };
    ctx.send(poise::CreateReply::default().embed(embed)).await?;
    Ok(())
}

/// Check if I'm awake
#[poise::command(prefix_command, slash_command)]
pub async fn ping(ctx: Context<'_>) -> Result<(), Error> {
    let started = Instant::now();
    let reply = ctx.say("🏓 Pong!").await?;
    let round_trip = started.elapsed().as_millis();
    let gateway = ctx.ping().await.as_millis();
    let gateway = if gateway == 0 { "warming up".to_string() } else { format!("{gateway} ms") };
    reply
        .edit(
            ctx,
            poise::CreateReply::default()
                .content(format!("🏓 Pong! Round trip **{round_trip} ms** · gateway {gateway}")),
        )
        .await?;
    Ok(())
}

/// Show someone's avatar in full size
#[poise::command(prefix_command, slash_command, aliases("pfp", "av"))]
pub async fn avatar(
    ctx: Context<'_>,
    #[description = "Whose avatar (default: you)"] user: Option<serenity::User>,
) -> Result<(), Error> {
    let user = user.as_ref().unwrap_or_else(|| ctx.author());
    let url = user.face().replace("size=1024", "size=4096");
    let embed = serenity::CreateEmbed::new()
        .colour(0x9B7BFF)
        .title(format!("{}'s avatar", user.display_name()))
        .url(&url)
        .image(&url);
    ctx.send(poise::CreateReply::default().embed(embed)).await?;
    Ok(())
}

/// Re-register slash commands (bot owner only)
#[poise::command(prefix_command, owners_only, hide_in_help)]
pub async fn register(ctx: Context<'_>) -> Result<(), Error> {
    poise::builtins::register_application_commands_buttons(ctx).await?;
    Ok(())
}

use std::sync::Arc;
use std::time::Instant;

use poise::serenity_prelude as serenity;

use crate::imaging::{MAX_MARGIN, MIN_MARGIN, Template};
use crate::{Context, Error};

/// Attachments bigger than this are refused before downloading.
const MAX_UPLOAD_BYTES: u32 = 20 * 1024 * 1024;

/// Put a picture (or someone's avatar) in a fancy frame
///
/// Attach an image, mention someone, or send nothing to frame your own avatar.
/// • margin: positive adds padding, negative zooms in (e.g. -20)
/// • background: false leaves out the template's backdrop
/// Examples: `$template`, `$template -20`, `$template 10 false @friend`, `$template sample`
#[poise::command(prefix_command, slash_command, aliases("frame"), category = "Fun")]
pub async fn template(
    ctx: Context<'_>,
    #[description = "Padding in percent, negative zooms in"]
    #[min = -90]
    #[max = 1000]
    margin: Option<f32>,
    #[description = "Show the template's background (default: yes)"] background: Option<bool>,
    #[description = "Frame this person's avatar"] user: Option<serenity::User>,
    #[description = "Which template (see /templates)"]
    #[autocomplete = "autocomplete_template"]
    name: Option<String>,
    #[description = "Image to frame"] image: Option<serenity::Attachment>,
) -> Result<(), Error> {
    let data = ctx.data();
    let prefix = &data.config.prefix;

    let Some(default) = data.templates.first() else {
        ctx.say("No templates are set up yet. Add one under `[[templates]]` in config.toml.").await?;
        return Ok(());
    };
    let template: Arc<Template> = match &name {
        None => default.clone(),
        Some(n) => match data.templates.iter().find(|t| t.name.eq_ignore_ascii_case(n)) {
            Some(t) => t.clone(),
            None => {
                ctx.say(format!("No template called `{n}`. See `{prefix}templates`.")).await?;
                return Ok(());
            }
        },
    };

    let margin = margin.unwrap_or(0.0);
    if !(MIN_MARGIN..=MAX_MARGIN).contains(&margin) {
        ctx.say(format!("Margin has to be between {MIN_MARGIN} and {MAX_MARGIN}.")).await?;
        return Ok(());
    }

    let bytes = if let Some(att) = &image {
        if !att.content_type.as_deref().is_some_and(|t| t.starts_with("image/")) {
            ctx.say("That attachment isn't an image. 🖼️").await?;
            return Ok(());
        }
        if att.size > MAX_UPLOAD_BYTES {
            ctx.say("That image is too big (20 MB max).").await?;
            return Ok(());
        }
        let _typing = ctx.defer_or_broadcast().await?;
        att.download().await?
    } else {
        let target = user.as_ref().unwrap_or_else(|| ctx.author());
        let _typing = ctx.defer_or_broadcast().await?;
        data.http.get(target.static_face()).send().await?.error_for_status()?.bytes().await?.to_vec()
    };

    let started = Instant::now();
    let render_template = template.clone();
    let background = background.unwrap_or(true);
    let rendered =
        tokio::task::spawn_blocking(move || render_template.render(&bytes, margin, background)).await?;
    let png = match rendered {
        Ok(png) => png,
        Err(e) => {
            ctx.say(format!("😿 Couldn't frame that: {e}")).await?;
            return Ok(());
        }
    };

    let embed = serenity::CreateEmbed::new().colour(0x9B7BFF).image("attachment://framed.png").footer(
        serenity::CreateEmbedFooter::new(format!(
            "{} · rendered in {} ms",
            template.name,
            started.elapsed().as_millis()
        )),
    );
    ctx.send(
        poise::CreateReply::default()
            .embed(embed)
            .attachment(serenity::CreateAttachment::bytes(png, "framed.png")),
    )
    .await?;
    Ok(())
}

async fn autocomplete_template(ctx: Context<'_>, partial: &str) -> serenity::CreateAutocompleteResponse {
    let partial = partial.to_lowercase();
    let choices = ctx
        .data()
        .templates
        .iter()
        .filter(|t| t.name.to_lowercase().contains(&partial))
        .take(25) // Discord's limit
        .map(|t| serenity::AutocompleteChoice::from(t.name.clone()))
        .collect();
    serenity::CreateAutocompleteResponse::new().set_choices(choices)
}

/// List the frames you can use with template
#[poise::command(prefix_command, slash_command, category = "Fun")]
pub async fn templates(ctx: Context<'_>) -> Result<(), Error> {
    let data = ctx.data();
    let text = if data.templates.is_empty() {
        "No templates are set up yet.".to_string()
    } else {
        data.templates
            .iter()
            .enumerate()
            .map(|(i, t)| {
                let default = if i == 0 { " *(default)*" } else { "" };
                let desc =
                    if t.description.is_empty() { String::new() } else { format!(" — {}", t.description) };
                format!("• `{}`{default}{desc}", t.name)
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    let embed = serenity::CreateEmbed::new().colour(0x9B7BFF).title("🖼️ Templates").description(text).footer(
        serenity::CreateEmbedFooter::new(format!(
            "Use: {}template [margin] [background] [@user] [name]",
            data.config.prefix
        )),
    );
    ctx.send(poise::CreateReply::default().embed(embed)).await?;
    Ok(())
}

//! meow_rs — a small, fun Discord bot for a group of friends.
//!
//! Built on serenity, with poise providing the command framework (prefix + slash commands).

mod commands;
mod config;
mod db;
mod events;
mod imaging;
mod levels;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use chrono::{Days, NaiveDate, Utc};
use poise::serenity_prelude as serenity;
use songbird::SerenityInit;
use tracing::{error, info, warn};
use tracing_subscriber::EnvFilter;

use crate::config::Config;
use crate::db::Db;
use crate::imaging::Template;

pub type Error = Box<dyn std::error::Error + Send + Sync>;
pub type Context<'a> = poise::Context<'a, Data, Error>;

/// Shared state every command and event handler can reach.
pub struct Data {
    pub config: Config,
    pub tz: chrono_tz::Tz,
    pub db: Db,
    pub templates: Vec<Arc<Template>>,
    pub http: reqwest::Client,
    /// Servers with a `$backfill` in progress.
    pub music: commands::music::MusicState,
    pub backfilling: std::sync::Mutex<std::collections::HashSet<u64>>,
}

impl Data {
    /// Today's date in the configured timezone.
    pub fn today(&self) -> NaiveDate {
        Utc::now().with_timezone(&self.tz).date_naive()
    }

    /// "YYYY-MM-DD" for `days_back` days before today, as stored in the database.
    pub fn day_key(&self, days_back: u64) -> String {
        (self.today() - Days::new(days_back)).format("%Y-%m-%d").to_string()
    }

    /// "YYYY-MM-DD" of a past moment (unix seconds), in the configured timezone.
    pub fn day_of(&self, unix_secs: i64) -> String {
        chrono::DateTime::from_timestamp(unix_secs, 0)
            .unwrap_or_default()
            .with_timezone(&self.tz)
            .format("%Y-%m-%d")
            .to_string()
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info,serenity=warn")),
        )
        .init();

    // `cargo run -- path/to/config.toml`, default `config.toml`.
    let config_path = std::env::args().nth(1).map(PathBuf::from).unwrap_or_else(|| "config.toml".into());
    let config = Config::load(&config_path)?;
    // Relative paths in the config are relative to the config file.
    let base_dir = config_path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));

    let tz = config.tz()?;
    let music = commands::music::MusicState::new(&config.music);
    let db = Db::open(&base_dir.join(&config.database))?;
    let templates = load_templates(&config, base_dir);

    let token = config.token.clone();
    let prefix = config.prefix.clone();
    let status = config.status.clone();
    let guild_id = config.guild_id;
    let data = Data {
        config,
        tz,
        db,
        templates,
        http: reqwest::Client::new(),
        backfilling: Default::default(),
        music,
    };

    let framework = poise::Framework::builder()
        .options(poise::FrameworkOptions {
            commands: commands::all(),
            prefix_options: poise::PrefixFrameworkOptions {
                prefix: Some(prefix.into()),
                mention_as_prefix: true,
                case_insensitive_commands: true,
                ..Default::default()
            },
            event_handler: |framework, event| Box::pin(events::handle(framework, event)),
            on_error: |error| Box::pin(on_error(error)),
            ..Default::default()
        })
        .setup(move |ctx, ready, framework| {
            Box::pin(async move {
                info!("Logged in as {} in {} server(s)", ready.user.name, ready.guilds.len());
                let commands = &framework.options().commands;
                if guild_id != 0 {
                    poise::builtins::register_in_guild(ctx, commands, serenity::GuildId::new(guild_id))
                        .await?;
                    info!("Slash commands registered in server {guild_id}");
                } else {
                    poise::builtins::register_globally(ctx, commands).await?;
                    info!("Slash commands registered globally (may take a while to appear)");
                }
                if !status.is_empty() {
                    ctx.set_activity(Some(serenity::ActivityData::playing(status)));
                }
                Ok(data)
            })
        })
        .build();

    // MESSAGE_CONTENT is a privileged intent: enable it in the Developer Portal so `$commands` work.
    // Voice states (for music) are part of the non-privileged set.
    let intents = serenity::GatewayIntents::non_privileged() | serenity::GatewayIntents::MESSAGE_CONTENT;
    let mut client =
        serenity::ClientBuilder::new(token, intents).framework(framework).register_songbird().await?;

    let shard_manager = client.shard_manager.clone();
    tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            info!("Shutting down");
            shard_manager.shutdown_all().await;
        }
    });

    client.start().await?;
    Ok(())
}

/// A broken template is logged and skipped rather than stopping the bot.
fn load_templates(config: &Config, base_dir: &Path) -> Vec<Arc<Template>> {
    config
        .templates
        .iter()
        .filter_map(|cfg| match Template::load(cfg, base_dir) {
            Ok(t) => {
                info!("Loaded template '{}'", t.name);
                Some(Arc::new(t))
            }
            Err(e) => {
                warn!("Skipping template '{}': {e:#}", cfg.name);
                None
            }
        })
        .collect()
}

async fn on_error(error: poise::FrameworkError<'_, Data, Error>) {
    match error {
        poise::FrameworkError::ArgumentParse { ctx, input, error, .. } => {
            let what = input.map(|i| format!(" `{i}`")).unwrap_or_default();
            let msg = format!(
                "🤔 I couldn't understand{what}: {error}\nTry `{}help {}`.",
                ctx.data().config.prefix,
                ctx.command().name
            );
            let _ = ctx.say(msg).await;
        }
        poise::FrameworkError::Command { ctx, error, .. } => {
            error!("/{} failed: {error}", ctx.command().qualified_name);
            let _ = ctx.say("😿 Something went wrong running that. It's been logged.").await;
        }
        other => {
            if let Err(e) = poise::builtins::on_error(other).await {
                error!("Error while handling error: {e}");
            }
        }
    }
}

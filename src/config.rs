//! Loads `config.toml`. Every field has a sensible default except the token.

use std::path::{Path, PathBuf};

use anyhow::{Context as _, bail};
use serde::Deserialize;

#[derive(Debug, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Bot token. The `DISCORD_TOKEN` environment variable overrides this.
    pub token: String,
    /// Prefix for text commands, e.g. `$stats`. Slash commands always work too.
    pub prefix: String,
    /// Your server's ID. Slash commands register there instantly.
    /// Leave at 0 to register globally (can take a while to show up).
    pub guild_id: u64,
    /// "Playing ..." status text. Empty = none.
    pub status: String,
    /// SQLite file for message counts.
    pub database: PathBuf,
    /// IANA timezone used to decide what "today" and "this week" mean, e.g. "Asia/Seoul".
    pub timezone: String,
    pub levels: LevelsConfig,
    pub music: MusicConfig,
    pub templates: Vec<TemplateConfig>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            token: String::new(),
            prefix: "$".into(),
            guild_id: 0,
            status: "Counting your messages".into(),
            database: "data/meow.sqlite".into(),
            timezone: "UTC".into(),
            levels: LevelsConfig::default(),
            music: MusicConfig::default(),
            templates: Vec::new(),
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(default)]
pub struct LevelsConfig {
    /// Post a message when someone levels up.
    pub announce: bool,
    /// Channel for level-up posts. 0 = the channel where it happened.
    pub channel_id: u64,
}

impl Default for LevelsConfig {
    fn default() -> Self {
        Self { announce: true, channel_id: 0 }
    }
}

#[derive(Debug, Deserialize)]
#[serde(default)]
pub struct MusicConfig {
    /// yt-dlp program name or full path.
    pub ytdlp: String,
    /// Starting volume in percent (0-200) for servers that haven't used `$volume`.
    pub default_volume: u8,
    /// Leave the voice channel after this many minutes with nothing queued.
    pub idle_leave_minutes: u32,
    /// Most tracks allowed in one server's queue.
    pub max_queue: usize,
    /// Most tracks taken from one playlist link.
    pub max_playlist: usize,
}

impl Default for MusicConfig {
    fn default() -> Self {
        Self {
            ytdlp: "yt-dlp".into(),
            default_volume: 60,
            idle_leave_minutes: 3,
            max_queue: 200,
            max_playlist: 50,
        }
    }
}

/// One frame for `$template`. Coordinates are in pixels of the template images.
#[derive(Debug, Clone, Deserialize)]
pub struct TemplateConfig {
    /// Name used in `$template <name>`. The first template is the default.
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// Layer drawn *below* the user's picture (optional if `over` is given).
    pub under: Option<PathBuf>,
    /// Layer drawn *above* the user's picture, usually with a transparent window.
    pub over: Option<PathBuf>,
    /// Top-left corner where the (rotated) picture is placed.
    pub x: i64,
    pub y: i64,
    /// Side length of the picture's square after rotation.
    pub size: u32,
    /// Counter-clockwise tilt in degrees.
    #[serde(default)]
    pub angle: f32,
}

impl Config {
    pub fn load(path: &Path) -> anyhow::Result<Self> {
        let text = std::fs::read_to_string(path).with_context(|| {
            format!("could not read {} (copy config.example.toml to config.toml first)", path.display())
        })?;
        let mut config: Config =
            toml::from_str(&text).with_context(|| format!("invalid {}", path.display()))?;

        if let Ok(token) = std::env::var("DISCORD_TOKEN") {
            config.token = token;
        }
        if config.token.trim().is_empty() {
            bail!("no bot token: set `token` in {} or the DISCORD_TOKEN env var", path.display());
        }
        Ok(config)
    }

    pub fn tz(&self) -> anyhow::Result<chrono_tz::Tz> {
        self.timezone.parse().map_err(|_| anyhow::anyhow!("unknown timezone '{}'", self.timezone))
    }
}

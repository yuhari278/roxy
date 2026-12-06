//! Music: plays audio from YouTube (or anything else yt-dlp supports) in voice channels.
//!
//! - songbird joins voice, decodes the audio, encodes it to Opus and streams it, with a queue per server.
//! - yt-dlp turns a link or search into a stream URL. It runs once when a song is queued (to get the
//!   title) and again when it starts (stream URLs expire, so they aren't fetched early).

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use poise::serenity_prelude as serenity;
use songbird::events::{Event, EventContext, EventHandler, TrackEvent};
use songbird::input::YoutubeDl;
use songbird::tracks::Track;
use songbird::{Call, Songbird};
use tokio::sync::Mutex as AsyncMutex;
use tracing::{info, warn};

use crate::config::MusicConfig;
use crate::{Context, Error};

/// How often the idle check runs.
const IDLE_TICK: Duration = Duration::from_secs(30);
/// Ticks to wait before leaving when nobody else is in the channel.
const ALONE_TICKS: u32 = 2;
const COLOUR: u32 = 0xFF5C8A;

/// Music settings and per-server state, kept in [`crate::Data`].
pub struct MusicState {
    /// yt-dlp program; leaked once at startup because songbird wants a `&'static str`.
    ytdlp: &'static str,
    default_volume: u8,
    idle_ticks: u32,
    max_queue: usize,
    max_playlist: usize,
    volumes: Mutex<HashMap<u64, u8>>,
}

impl MusicState {
    pub fn new(cfg: &MusicConfig) -> Self {
        Self {
            ytdlp: Box::leak(cfg.ytdlp.clone().into_boxed_str()),
            default_volume: cfg.default_volume.min(200),
            idle_ticks: (cfg.idle_leave_minutes * 60 / IDLE_TICK.as_secs() as u32).max(1),
            max_queue: cfg.max_queue.max(1),
            max_playlist: cfg.max_playlist.max(1),
            volumes: Mutex::new(HashMap::new()),
        }
    }

    fn volume(&self, guild: u64) -> u8 {
        let volumes = self.volumes.lock().unwrap_or_else(|e| e.into_inner());
        volumes.get(&guild).copied().unwrap_or(self.default_volume)
    }

    fn set_volume(&self, guild: u64, volume: u8) {
        self.volumes.lock().unwrap_or_else(|e| e.into_inner()).insert(guild, volume);
    }
}

/// Attached to every queued track.
struct TrackInfo {
    title: String,
    url: String,
    duration: Option<Duration>,
    thumbnail: Option<String>,
    requester: serenity::UserId,
    /// Where "Now playing" messages go: the channel `$play` was used in.
    text_channel: serenity::ChannelId,
}

// ---------------------------------------------------------------- commands

pub use play_command::play;

// poise parses a `#[rest] String` with a converter whose error type can never occur, and the
// generated `?` on it trips `unreachable_code`. The allow only covers this one command.
#[allow(unreachable_code)]
mod play_command {
    use super::*;

    /// Play a song from a YouTube link, playlist or search
    ///
    /// Joins your voice channel and adds the song to the queue.
    /// Examples: `$play never gonna give you up`, `$play https://youtu.be/...`, `$play <playlist link>`
    /// Links from SoundCloud, Bandcamp and other sites yt-dlp supports work too.
    #[poise::command(prefix_command, slash_command, guild_only, aliases("p"), category = "Music")]
    pub async fn play(
        ctx: Context<'_>,
        #[description = "Link, playlist link or search words"]
        #[rest]
        query: Option<String>,
    ) -> Result<(), Error> {
        // People often wrap links in <...> to stop Discord's preview.
        let query = query.unwrap_or_default();
        let query = query.trim().trim_start_matches('<').trim_end_matches('>').trim().to_string();
        if query.is_empty() {
            ctx.say(format!(
                "What should I play? Try `{}play <link or song name>`.",
                ctx.data().config.prefix
            ))
            .await?;
            return Ok(());
        }
        let _typing = ctx.defer_or_broadcast().await?;
        let Some(call) = ensure_call(ctx).await? else { return Ok(()) };

        let data = ctx.data();
        let music = &data.music;
        let guild = ctx.guild_id().expect("guild_only").get();
        let author = ctx.author().id;
        let channel = ctx.channel_id();

        let found = if is_url(&query) && is_playlist_link(&query) {
            fetch_playlist(music.ytdlp, &query, music.max_playlist).await
        } else {
            lookup(music.ytdlp, &data.http, &query).await.map(|t| vec![t])
        };
        let mut found = match found {
            Ok(found) if !found.is_empty() => found,
            Ok(_) => {
                ctx.say("🔍 Nothing found for that.").await?;
                return Ok(());
            }
            Err(e) => {
                ctx.say(format!("😿 Couldn't load that: {e}")).await?;
                return Ok(());
            }
        };

        let mut call = call.lock().await;
        let queued_before = call.queue().len();
        let space = music.max_queue.saturating_sub(queued_before);
        if space == 0 {
            ctx.say(format!("The queue is full ({} songs). Skip some first!", music.max_queue)).await?;
            return Ok(());
        }
        let dropped = found.len().saturating_sub(space);
        found.truncate(space);

        // Time until the first new song starts: rest of the current one plus everything queued.
        let wait = queue_remaining(&call).await;

        let volume = f32::from(music.volume(guild)) / 100.0;
        let first_title = found[0].title.clone();
        let first_url = found[0].url.clone();
        let count = found.len();
        for f in found {
            let input = YoutubeDl::new_ytdl_like(music.ytdlp, data.http.clone(), f.url.clone());
            let info = TrackInfo {
                title: f.title,
                url: f.url,
                duration: f.duration,
                thumbnail: f.thumbnail,
                requester: author,
                text_channel: channel,
            };
            call.enqueue(Track::new_with_data(input.into(), Arc::new(info)).volume(volume)).await;
        }
        drop(call);

        let mut msg = if count > 1 {
            format!("➕ Queued **{count}** songs, starting with [{}]({first_url})", escape(&first_title))
        } else if queued_before == 0 {
            format!("👍 Loading [{}]({first_url})…", escape(&first_title))
        } else {
            let eta = wait.map(|w| format!(", starts in ~{}", fmt_duration(w))).unwrap_or_default();
            format!("➕ Queued [{}]({first_url}) at **#{queued_before}**{eta}", escape(&first_title))
        };
        if dropped > 0 {
            msg.push_str(&format!(
                "\n({dropped} more didn't fit: the queue holds {} songs)",
                music.max_queue
            ));
        }
        ctx.send(
            poise::CreateReply::default().embed(serenity::CreateEmbed::new().colour(COLOUR).description(msg)),
        )
        .await?;
        Ok(())
    }
}

/// Skip the current song
#[poise::command(prefix_command, slash_command, guild_only, aliases("s", "next"), category = "Music")]
pub async fn skip(ctx: Context<'_>) -> Result<(), Error> {
    let Some(call) = current_call(ctx).await else { return nothing_playing(ctx).await };
    let call = call.lock().await;
    let Some(current) = call.queue().current() else { return nothing_playing(ctx).await };
    let _ = call.queue().skip();
    ctx.say(format!("⏭️ Skipped **{}**", escape(&current.data::<TrackInfo>().title))).await?;
    Ok(())
}

/// Pause the music
#[poise::command(prefix_command, slash_command, guild_only, category = "Music")]
pub async fn pause(ctx: Context<'_>) -> Result<(), Error> {
    let Some(call) = current_call(ctx).await else { return nothing_playing(ctx).await };
    if call.lock().await.queue().pause().is_err() {
        return nothing_playing(ctx).await;
    }
    ctx.say(format!("⏸️ Paused. `{}resume` to carry on.", ctx.data().config.prefix)).await?;
    Ok(())
}

/// Carry on after a pause
#[poise::command(prefix_command, slash_command, guild_only, aliases("unpause"), category = "Music")]
pub async fn resume(ctx: Context<'_>) -> Result<(), Error> {
    let Some(call) = current_call(ctx).await else { return nothing_playing(ctx).await };
    if call.lock().await.queue().resume().is_err() {
        return nothing_playing(ctx).await;
    }
    ctx.say("▶️ Resumed").await?;
    Ok(())
}

/// Stop the music and clear the queue
#[poise::command(prefix_command, slash_command, guild_only, aliases("clear"), category = "Music")]
pub async fn stop(ctx: Context<'_>) -> Result<(), Error> {
    let Some(call) = current_call(ctx).await else { return nothing_playing(ctx).await };
    call.lock().await.queue().stop();
    ctx.say("⏹️ Stopped and cleared the queue.").await?;
    Ok(())
}

/// Leave the voice channel
#[poise::command(prefix_command, slash_command, guild_only, aliases("dc", "disconnect"), category = "Music")]
pub async fn leave(ctx: Context<'_>) -> Result<(), Error> {
    let guild = ctx.guild_id().expect("guild_only");
    let manager = songbird(ctx).await;
    if manager.get(guild).is_none() {
        ctx.say("I'm not in a voice channel.").await?;
        return Ok(());
    }
    if let Some(call) = manager.get(guild) {
        call.lock().await.queue().stop();
    }
    manager.remove(guild).await?;
    ctx.say("👋 Bye!").await?;
    Ok(())
}

/// Show what's playing and what's next
#[poise::command(prefix_command, slash_command, guild_only, aliases("q"), category = "Music")]
pub async fn queue(ctx: Context<'_>) -> Result<(), Error> {
    let Some(call) = current_call(ctx).await else { return nothing_playing(ctx).await };
    let call = call.lock().await;
    let tracks = call.queue().current_queue();
    let Some((current, upcoming)) = tracks.split_first() else { return nothing_playing(ctx).await };

    let now = current.data::<TrackInfo>();
    let position = current.get_info().await.map(|s| s.position).unwrap_or_default();
    let mut lines = vec![format!(
        "**Now:** [{}]({}) `{} / {}`",
        escape(&now.title),
        now.url,
        fmt_duration(position),
        now.duration.map_or("live".into(), fmt_duration)
    )];
    if upcoming.is_empty() {
        lines.push("\nNothing else queued.".into());
    } else {
        lines.push(String::new());
    }
    for (i, t) in upcoming.iter().take(10).enumerate() {
        let info = t.data::<TrackInfo>();
        let length = info.duration.map(|d| format!(" `{}`", fmt_duration(d))).unwrap_or_default();
        lines.push(format!(
            "`{}.` [{}]({}){length} · <@{}>",
            i + 1,
            escape(&info.title),
            info.url,
            info.requester
        ));
    }
    if upcoming.len() > 10 {
        lines.push(format!("…and {} more", upcoming.len() - 10));
    }
    let total = queue_remaining(&call).await;
    let footer =
        format!("{} song(s) · {} left", tracks.len(), total.map_or("unknown time".into(), fmt_duration));
    drop(call);

    let embed = serenity::CreateEmbed::new()
        .colour(COLOUR)
        .title("🎶 Queue")
        .description(lines.join("\n"))
        .footer(serenity::CreateEmbedFooter::new(footer));
    ctx.send(poise::CreateReply::default().embed(embed)).await?;
    Ok(())
}

/// Show the song that's playing right now
#[poise::command(prefix_command, slash_command, guild_only, aliases("np", "playing"), category = "Music")]
pub async fn nowplaying(ctx: Context<'_>) -> Result<(), Error> {
    let Some(call) = current_call(ctx).await else { return nothing_playing(ctx).await };
    let Some(current) = call.lock().await.queue().current() else { return nothing_playing(ctx).await };
    let info = current.data::<TrackInfo>();
    let state = current.get_info().await.ok();
    let position = state.as_ref().map(|s| s.position).unwrap_or_default();
    let paused = state.is_some_and(|s| s.playing == songbird::tracks::PlayMode::Pause);

    let progress = match info.duration {
        Some(total) if !total.is_zero() => {
            let width = 16;
            let at = ((position.as_secs_f64() / total.as_secs_f64()) * width as f64) as usize;
            let at = at.min(width - 1);
            format!(
                "{}🔘{} `{} / {}`",
                "▬".repeat(at),
                "▬".repeat(width - 1 - at),
                fmt_duration(position),
                fmt_duration(total)
            )
        }
        _ => format!("🔴 live · `{}`", fmt_duration(position)),
    };
    let mut embed = now_playing_embed(&info, if paused { "⏸️ Paused" } else { "🎶 Now playing" })
        .field("Progress", progress, false);
    if let Some(thumb) = &info.thumbnail {
        embed = embed.thumbnail(thumb);
    }
    ctx.send(poise::CreateReply::default().embed(embed)).await?;
    Ok(())
}

/// Show or change the volume (0-200%)
#[poise::command(prefix_command, slash_command, guild_only, aliases("vol"), category = "Music")]
pub async fn volume(
    ctx: Context<'_>,
    #[description = "New volume in percent"]
    #[min = 0]
    #[max = 200]
    percent: Option<u8>,
) -> Result<(), Error> {
    let music = &ctx.data().music;
    let guild = ctx.guild_id().expect("guild_only").get();
    let Some(percent) = percent else {
        ctx.say(format!("🔊 Volume is **{}%**", music.volume(guild))).await?;
        return Ok(());
    };
    let percent = percent.min(200);
    music.set_volume(guild, percent);
    if let Some(call) = current_call(ctx).await {
        for track in call.lock().await.queue().current_queue() {
            let _ = track.set_volume(f32::from(percent) / 100.0);
        }
    }
    let icon = match percent {
        0 => "🔇",
        1..=50 => "🔈",
        51..=120 => "🔉",
        _ => "🔊",
    };
    ctx.say(format!("{icon} Volume set to **{percent}%**")).await?;
    Ok(())
}

/// Shuffle the upcoming songs
#[poise::command(prefix_command, slash_command, guild_only, category = "Music")]
pub async fn shuffle(ctx: Context<'_>) -> Result<(), Error> {
    let Some(call) = current_call(ctx).await else { return nothing_playing(ctx).await };
    let shuffled = call.lock().await.queue().modify_queue(|q| {
        // Keep the current song (index 0) where it is.
        let upcoming = q.len().saturating_sub(1);
        let mut rng = seed();
        for i in (1..upcoming).rev() {
            let j = (next_rand(&mut rng) % (i as u64 + 1)) as usize;
            q.swap(i + 1, j + 1);
        }
        upcoming
    });
    if shuffled < 2 {
        ctx.say("Not enough songs queued to shuffle.").await?;
    } else {
        ctx.say(format!("🔀 Shuffled {shuffled} songs")).await?;
    }
    Ok(())
}

/// Remove a song from the queue by its number
#[poise::command(prefix_command, slash_command, guild_only, aliases("rm"), category = "Music")]
pub async fn remove(
    ctx: Context<'_>,
    #[description = "Number shown in the queue"]
    #[min = 1]
    number: u32,
) -> Result<(), Error> {
    let Some(call) = current_call(ctx).await else { return nothing_playing(ctx).await };
    let removed = call.lock().await.queue().dequeue(number as usize);
    match removed {
        Some(track) => {
            let _ = track.stop();
            ctx.say(format!("🗑️ Removed **{}**", escape(&track.data::<TrackInfo>().title))).await?;
        }
        None => {
            ctx.say(format!("There's no song #{number} in the queue.")).await?;
        }
    }
    Ok(())
}

// ---------------------------------------------------------------- voice connection

async fn songbird(ctx: Context<'_>) -> Arc<Songbird> {
    songbird::get(ctx.serenity_context()).await.expect("songbird is registered in main")
}

async fn current_call(ctx: Context<'_>) -> Option<Arc<AsyncMutex<Call>>> {
    songbird(ctx).await.get(ctx.guild_id()?)
}

async fn nothing_playing(ctx: Context<'_>) -> Result<(), Error> {
    ctx.say("Nothing is playing. 🎧").await?;
    Ok(())
}

/// Joins the caller's voice channel, or reuses the call if the bot is already there.
/// Replies and returns `None` if that isn't possible.
async fn ensure_call(ctx: Context<'_>) -> Result<Option<Arc<AsyncMutex<Call>>>, Error> {
    let guild_id = ctx.guild_id().expect("guild_only");
    let user_channel =
        ctx.guild().and_then(|g| g.voice_states.get(&ctx.author().id).and_then(|v| v.channel_id));
    let Some(user_channel) = user_channel else {
        ctx.say("Join a voice channel first, then I'll come too. 🎧").await?;
        return Ok(None);
    };

    let manager = songbird(ctx).await;
    if let Some(call) = manager.get(guild_id) {
        let (current, busy) = {
            let call = call.lock().await;
            (call.current_channel(), !call.queue().is_empty())
        };
        if current == Some(user_channel.into()) {
            return Ok(Some(call));
        }
        if let (Some(other), true) = (current, busy) {
            ctx.say(format!("I'm already playing music in <#{}>. Come join! 🎶", other.0)).await?;
            return Ok(None);
        }
    }

    let call = manager.join(guild_id, user_channel).await?;
    {
        let mut c = call.lock().await;
        // The bot never listens, so don't receive audio at all.
        if let Err(e) = c.deafen(true).await {
            warn!("Couldn't self-deafen: {e}");
        }
        // Re-joining reuses the same Call, so clear the old handlers first.
        c.remove_all_global_events();
        let http = ctx.serenity_context().http.clone();
        c.add_global_event(Event::Track(TrackEvent::Play), NowPlaying { http: http.clone() });
        c.add_global_event(Event::Track(TrackEvent::Error), TrackFailed { http });
        c.add_global_event(
            Event::Periodic(IDLE_TICK, None),
            IdleCheck {
                guild: guild_id,
                cache: ctx.serenity_context().cache.clone(),
                manager: manager.clone(),
                limit: ctx.data().music.idle_ticks,
                idle: AtomicU32::new(0),
                alone: AtomicU32::new(0),
            },
        );
    }
    info!("Joined voice channel {user_channel} in {guild_id}");
    Ok(Some(call))
}

/// Remaining time of the current song plus everything queued, if all lengths are known.
async fn queue_remaining(call: &Call) -> Option<Duration> {
    let tracks = call.queue().current_queue();
    let mut total = Duration::ZERO;
    for (i, t) in tracks.iter().enumerate() {
        let length = t.data::<TrackInfo>().duration?;
        if i == 0 {
            let position = t.get_info().await.map(|s| s.position).unwrap_or_default();
            total += length.saturating_sub(position);
        } else {
            total += length;
        }
    }
    Some(total)
}

// ---------------------------------------------------------------- events

/// Posts "Now playing" in the channel the song was requested from.
struct NowPlaying {
    http: Arc<serenity::Http>,
}

#[async_trait]
impl EventHandler for NowPlaying {
    async fn act(&self, ctx: &EventContext<'_>) -> Option<Event> {
        if let EventContext::Track(tracks) = ctx {
            for (_, handle) in tracks.iter() {
                let info = handle.data::<TrackInfo>();
                let mut embed = now_playing_embed(&info, "🎶 Now playing");
                if let Some(d) = info.duration {
                    embed = embed.field("Length", fmt_duration(d), true);
                }
                if let Some(thumb) = &info.thumbnail {
                    embed = embed.thumbnail(thumb);
                }
                let msg = serenity::CreateMessage::new().embed(embed);
                if let Err(e) = info.text_channel.send_message(&self.http, msg).await {
                    warn!("Couldn't post now playing: {e}");
                }
            }
        }
        None
    }
}

/// Tells people when a song can't be played. The queue moves on by itself.
struct TrackFailed {
    http: Arc<serenity::Http>,
}

#[async_trait]
impl EventHandler for TrackFailed {
    async fn act(&self, ctx: &EventContext<'_>) -> Option<Event> {
        if let EventContext::Track(tracks) = ctx {
            for (state, handle) in tracks.iter() {
                let info = handle.data::<TrackInfo>();
                warn!("Track '{}' failed: {:?}", info.title, state.playing);
                let text = format!(
                    "😿 Couldn't play **{}**, skipping it. (If this keeps happening, update yt-dlp.)",
                    escape(&info.title)
                );
                let _ = info.text_channel.say(&self.http, text).await;
            }
        }
        None
    }
}

/// Leaves when nothing has been queued for a while, or when everyone else has left the channel.
struct IdleCheck {
    guild: serenity::GuildId,
    cache: Arc<serenity::Cache>,
    manager: Arc<Songbird>,
    /// Ticks allowed with an empty queue.
    limit: u32,
    idle: AtomicU32,
    alone: AtomicU32,
}

#[async_trait]
impl EventHandler for IdleCheck {
    async fn act(&self, _ctx: &EventContext<'_>) -> Option<Event> {
        let call = self.manager.get(self.guild)?;
        let (channel, empty) = {
            let call = call.lock().await;
            (call.current_channel(), call.queue().is_empty())
        };

        let listeners = channel.map_or(0, |channel| {
            let me = self.cache.current_user().id;
            self.cache.guild(self.guild).map_or(0, |g| {
                g.voice_states
                    .values()
                    .filter(|v| v.channel_id.is_some_and(|c| c.get() == channel.0.get()))
                    .filter(|v| v.user_id != me && !v.member.as_ref().is_some_and(|m| m.user.bot))
                    .count()
            })
        });

        let idle = bump_or_reset(&self.idle, empty);
        let alone = bump_or_reset(&self.alone, listeners == 0);

        if channel.is_none() || idle >= self.limit || alone >= ALONE_TICKS {
            let reason = if channel.is_none() {
                "disconnected"
            } else if alone >= ALONE_TICKS {
                "alone"
            } else {
                "idle"
            };
            info!("Leaving voice in {} ({reason})", self.guild);
            // Leave from a separate task: removing the call shuts down the driver running this handler.
            let (manager, guild) = (self.manager.clone(), self.guild);
            tokio::spawn(async move {
                if let Some(call) = manager.get(guild) {
                    call.lock().await.queue().stop();
                }
                let _ = manager.remove(guild).await;
            });
            return Some(Event::Cancel);
        }
        None
    }
}

/// Counts consecutive ticks where `condition` holds; returns the new count.
fn bump_or_reset(counter: &AtomicU32, condition: bool) -> u32 {
    if condition {
        counter.fetch_add(1, Ordering::Relaxed) + 1
    } else {
        counter.store(0, Ordering::Relaxed);
        0
    }
}

fn now_playing_embed(info: &TrackInfo, heading: &str) -> serenity::CreateEmbed {
    serenity::CreateEmbed::new()
        .colour(COLOUR)
        .author(serenity::CreateEmbedAuthor::new(heading))
        .title(truncate(&info.title, 250))
        .url(&info.url)
        .field("Requested by", format!("<@{}>", info.requester), true)
}

// ---------------------------------------------------------------- yt-dlp lookups

/// What we know about a song before it starts.
struct Found {
    title: String,
    url: String,
    duration: Option<Duration>,
    thumbnail: Option<String>,
}

fn is_url(s: &str) -> bool {
    s.starts_with("https://") || s.starts_with("http://")
}

/// Whole-playlist links. A `watch?v=…&list=…` link (e.g. a song opened from a mix) plays just that song.
fn is_playlist_link(url: &str) -> bool {
    let youtube_list = url.contains("list=") && !url.contains("v=") && !url.contains("youtu.be/");
    youtube_list || url.contains("soundcloud.com/") && url.contains("/sets/")
}

async fn lookup(ytdlp: &'static str, http: &reqwest::Client, query: &str) -> Result<Found, String> {
    let mut probe = if is_url(query) {
        YoutubeDl::new_ytdl_like(ytdlp, http.clone(), query.to_string())
    } else {
        YoutubeDl::new_search_ytdl_like(ytdlp, http.clone(), query.to_string())
    };
    let meta = probe
        .search(Some(1))
        .await
        .map_err(|e| friendly_ytdlp_error(&e.to_string()))?
        .next()
        .ok_or_else(|| "nothing found".to_string())?;
    let url = meta.source_url.clone().unwrap_or_else(|| query.to_string());
    Ok(Found {
        title: meta.title.or(meta.track).unwrap_or_else(|| url.clone()),
        url,
        duration: meta.duration,
        thumbnail: meta.thumbnail,
    })
}

/// Lists a playlist quickly (titles only, no stream URLs) with `--flat-playlist`.
async fn fetch_playlist(ytdlp: &'static str, url: &str, max: usize) -> Result<Vec<Found>, String> {
    let run = tokio::process::Command::new(ytdlp)
        .args(["--flat-playlist", "-J", "--playlist-end", &max.to_string(), url])
        .kill_on_drop(true)
        .output();
    let output = tokio::time::timeout(Duration::from_secs(60), run)
        .await
        .map_err(|_| "the playlist took too long to load".to_string())?
        .map_err(|e| friendly_ytdlp_error(&e.to_string()))?;
    if !output.status.success() {
        return Err(friendly_ytdlp_error(&String::from_utf8_lossy(&output.stderr)));
    }
    let json: serde_json::Value =
        serde_json::from_slice(&output.stdout).map_err(|_| "yt-dlp returned something odd".to_string())?;
    Ok(parse_playlist(&json, max))
}

fn parse_playlist(json: &serde_json::Value, max: usize) -> Vec<Found> {
    let Some(entries) = json["entries"].as_array() else { return Vec::new() };
    entries
        .iter()
        .filter_map(|e| {
            let url = e["url"]
                .as_str()
                .or_else(|| e["webpage_url"].as_str())
                .map(str::to_string)
                .or_else(|| e["id"].as_str().map(|id| format!("https://www.youtube.com/watch?v={id}")))?;
            // Deleted/private videos show up with placeholder titles.
            let title = e["title"].as_str().unwrap_or("Unknown title").to_string();
            if title == "[Deleted video]" || title == "[Private video]" {
                return None;
            }
            let thumbnail = e["thumbnails"]
                .as_array()
                .and_then(|t| t.last())
                .and_then(|t| t["url"].as_str())
                .map(str::to_string);
            Some(Found {
                title,
                url,
                duration: e["duration"].as_f64().filter(|d| *d > 0.0).map(Duration::from_secs_f64),
                thumbnail,
            })
        })
        .take(max)
        .collect()
}

/// yt-dlp errors are long; keep the useful part.
fn friendly_ytdlp_error(raw: &str) -> String {
    if raw.contains("could not find executable") || raw.contains("No such file or directory") {
        return "yt-dlp isn't installed on the bot's computer".into();
    }
    if raw.contains("Sign in to confirm") {
        return "YouTube is asking the bot to sign in (it thinks it's a bot). Try again later or update yt-dlp".into();
    }
    let line = raw.lines().rev().find(|l| l.contains("ERROR")).unwrap_or(raw.lines().last().unwrap_or(raw));
    let line = line.trim().trim_start_matches("ERROR:").trim();
    truncate(line, 200)
}

// ---------------------------------------------------------------- small helpers

/// 75s -> "1:15", 3725s -> "1:02:05"
fn fmt_duration(d: Duration) -> String {
    let s = d.as_secs();
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max { s.to_string() } else { s.chars().take(max - 1).collect::<String>() + "…" }
}

/// Stops song titles from breaking markdown links.
fn escape(s: &str) -> String {
    truncate(s, 100).replace('[', "⟦").replace(']', "⟧").replace('*', "∗")
}

fn seed() -> u64 {
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    (t.as_nanos() as u64) | 1
}

/// xorshift64: plenty random for shuffling a queue.
fn next_rand(state: &mut u64) -> u64 {
    *state ^= *state << 13;
    *state ^= *state >> 7;
    *state ^= *state << 17;
    *state
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations() {
        assert_eq!(fmt_duration(Duration::from_secs(0)), "0:00");
        assert_eq!(fmt_duration(Duration::from_secs(75)), "1:15");
        assert_eq!(fmt_duration(Duration::from_secs(3725)), "1:02:05");
    }

    #[test]
    fn playlist_detection() {
        assert!(is_playlist_link("https://www.youtube.com/playlist?list=PL123"));
        assert!(
            !is_playlist_link("https://www.youtube.com/watch?v=abc&list=RDabc"),
            "song opened from a mix"
        );
        assert!(!is_playlist_link("https://youtu.be/abc?list=PL1"));
        assert!(is_playlist_link("https://soundcloud.com/someone/sets/chill"));
        assert!(!is_playlist_link("https://soundcloud.com/someone/a-song"));
    }

    #[test]
    fn parses_flat_playlist() {
        let json = serde_json::json!({
            "entries": [
                {"url": "https://www.youtube.com/watch?v=a", "title": "Song A", "duration": 200.0},
                {"id": "b", "title": "Song B", "duration": null},
                {"url": "https://www.youtube.com/watch?v=c", "title": "[Deleted video]"},
                {"url": "https://www.youtube.com/watch?v=d", "title": "Song D"}
            ]
        });
        let found = parse_playlist(&json, 2);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].title, "Song A");
        assert_eq!(found[0].duration, Some(Duration::from_secs(200)));
        assert_eq!(found[1].url, "https://www.youtube.com/watch?v=b");
        assert_eq!(found[1].duration, None);
    }

    #[test]
    fn ytdlp_errors_are_short() {
        let raw = "WARNING: something\nERROR: [youtube] abc: Video unavailable";
        assert_eq!(friendly_ytdlp_error(raw), "[youtube] abc: Video unavailable");
        assert!(
            friendly_ytdlp_error("could not find executable 'yt-dlp' on path").contains("isn't installed")
        );
    }

    #[test]
    fn shuffle_rng_varies() {
        let mut s = 42;
        let a = next_rand(&mut s);
        let b = next_rand(&mut s);
        assert_ne!(a, b);
    }
}

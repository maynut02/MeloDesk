use crate::cache::{LookupCache, LOOKUP_TTL_MS};
use crate::error::{AppError, AppResult};
use serde::{Deserialize, Serialize};

const MAX_OEMBED_BYTES: usize = 512 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum VideoMeta {
    Found {
        title: String,
        author: String,
        #[serde(rename = "artTrack")]
        art_track: bool,
    },
    Restricted,
    Missing,
}

#[derive(Deserialize)]
struct OEmbedResponse {
    title: String,
    author_name: String,
}

pub async fn fetch_video_meta(
    http: &reqwest::Client,
    cache: &LookupCache,
    video_id: &str,
) -> AppResult<VideoMeta> {
    let key = format!("meta:{video_id}");
    cache
        .cached(
            &key,
            || load_video_meta(http, video_id),
            |_| LOOKUP_TTL_MS,
        )
        .await
}

async fn load_video_meta(http: &reqwest::Client, video_id: &str) -> AppResult<VideoMeta> {
    let watch_url = format!("https://www.youtube.com/watch?v={video_id}");
    let url = format!(
        "https://www.youtube.com/oembed?format=json&url={}",
        url::form_urlencoded::byte_serialize(watch_url.as_bytes()).collect::<String>()
    );
    let resp = http.get(&url).send().await?;
    let status = resp.status().as_u16();
    if status == 400 || status == 404 {
        return Ok(VideoMeta::Missing);
    }
    if status == 401 || status == 403 {
        return Ok(VideoMeta::Restricted);
    }
    if !resp.status().is_success() {
        return Err(AppError::internal(format!(
            "YouTube oEmbed request failed: {status}"
        )));
    }
    let bytes = crate::read_bounded_bytes(resp, MAX_OEMBED_BYTES)
        .await
        .map_err(AppError::internal)?;
    let data: OEmbedResponse = serde_json::from_slice(&bytes)?;
    let (author, art_track) = match data.author_name.strip_suffix(" - Topic") {
        Some(stripped) => (stripped.to_string(), true),
        None => (data.author_name, false),
    };
    Ok(VideoMeta::Found {
        title: data.title,
        author,
        art_track,
    })
}

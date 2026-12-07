#[cfg(windows)]
use crate::account::{dpapi_protect, dpapi_unprotect};
use crate::account::zeroize_bytes;
use crate::error::{AppError, AppResult};
use reqwest::header::{HeaderMap, HeaderValue, AUTHORIZATION, CONTENT_TYPE};
use reqwest::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;
use tokio::sync::oneshot;
use url::Url;

const AI_KEYS_FILE: &str = "ai_keys.dat";
const AI_KEYS_TMP_FILE: &str = "ai_keys.dat.tmp";
const AI_BLOB_MAGIC: &[u8; 4] = b"MDKA";

const OPENAI_DEFAULT_BASE_URL: &str = "https://api.openai.com/v1";
const ANTHROPIC_DEFAULT_BASE_URL: &str = "https://api.anthropic.com/v1";
const GEMINI_DEFAULT_BASE_URL: &str = "https://generativelanguage.googleapis.com/v1beta";
const ANTHROPIC_API_VERSION: &str = "2023-06-01";

const MAX_API_KEY_CHARS: usize = 512;
const MAX_BASE_URL_CHARS: usize = 512;
const MAX_MODEL_ID_CHARS: usize = 160;
const MAX_REQUEST_ID_CHARS: usize = 128;
const MAX_TITLE_CHARS: usize = 300;
const MAX_LYRIC_LINES: usize = 600;
const TRANSLATE_CHUNK_LINES: usize = 50;
const MAX_LINE_CHARS: usize = 1_000;
const MAX_TRANSLATION_CHARS: usize = 1_000;
const MAX_FETCHED_MODELS: usize = 120;
const MAX_RESPONSE_BYTES: usize = 2 * 1024 * 1024;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const TEST_TIMEOUT: Duration = Duration::from_secs(20);
const TRANSLATE_TIMEOUT: Duration = Duration::from_secs(90);

const SYSTEM_PROMPT: &str = "\
You are a professional song lyric translator specializing in natural, poetic Korean (한국어) translations.\n\
Translate the provided song lyrics line-by-line into natural Korean that preserves the song's emotion, nuance, and flow.\n\
Rules:\n\
1. Translate ONLY into natural Korean (한국어).\n\
2. Return ONLY a valid JSON object with the exact structure: {\"translations\":[{\"i\":1,\"t\":\"...\"}, ...]}.\n\
3. Include every input index `i` from 1 to N exactly once, in ascending order.\n\
4. Keep each translation concise and natural as a single subtitle line with no newline characters.\n\
5. If a line is already written purely in Korean, or is purely a non-lexical vocalization/interjection (e.g. \"Oh\", \"Ooh\", \"Yeah\", \"La la la\", \"Na na\", \"Hmm\") with no meaningful phrase to translate, set \"t\" to \"\".\n\
6. Translate repeated chorus lines consistently throughout the song.\n\
7. Output ONLY the JSON object without markdown fences, notes, or explanations.";

const REPAIR_SYSTEM_PROMPT: &str = "\
You are a professional song lyric translator translating missing lyric lines into natural Korean (한국어).\n\
Return ONLY a valid JSON object: {\"translations\":[{\"i\":<index>,\"t\":\"...\"}, ...]}.\n\
Use the exact index `i` from each input item. Keep each translation a single natural Korean line.\n\
If a line is already purely Korean or purely a non-lexical vocalization (e.g. \"Oh\", \"Yeah\", \"La la la\"), set \"t\" to \"\".";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AiProvider {
    Openai,
    Anthropic,
    Gemini,
    Custom,
}

impl AiProvider {
    pub const ALL: [Self; 4] = [Self::Openai, Self::Anthropic, Self::Gemini, Self::Custom];

    pub fn parse_str(raw: &str) -> Option<Self> {
        match raw {
            "openai" => Some(Self::Openai),
            "anthropic" => Some(Self::Anthropic),
            "gemini" => Some(Self::Gemini),
            "custom" => Some(Self::Custom),
            _ => None,
        }
    }

    pub fn curated_models(self) -> Vec<AiModelOption> {
        match self {
            Self::Openai => vec![
                AiModelOption::recommended("gpt-4.1-mini", "GPT-4.1 mini"),
                AiModelOption::standard("gpt-4.1", "GPT-4.1"),
                AiModelOption::standard("gpt-5-mini", "GPT-5 mini"),
                AiModelOption::standard("gpt-4o-mini", "GPT-4o mini"),
            ],
            Self::Anthropic => vec![
                AiModelOption::recommended("claude-sonnet-4-5", "Claude Sonnet 4.5"),
                AiModelOption::standard("claude-haiku-4-5", "Claude Haiku 4.5"),
                AiModelOption::standard("claude-opus-4-5", "Claude Opus 4.5"),
            ],
            Self::Gemini => vec![
                AiModelOption::recommended("gemini-2.5-flash", "Gemini 2.5 Flash"),
                AiModelOption::standard("gemini-2.5-pro", "Gemini 2.5 Pro"),
                AiModelOption::standard("gemini-2.5-flash-lite", "Gemini 2.5 Flash-Lite"),
            ],
            Self::Custom => Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiModelOption {
    pub id: String,
    pub label: String,
    #[serde(skip_serializing_if = "is_false", default)]
    pub recommended: bool,
}

fn is_false(v: &bool) -> bool {
    !*v
}

impl AiModelOption {
    fn recommended(id: &str, label: &str) -> Self {
        Self {
            id: id.to_string(),
            label: label.to_string(),
            recommended: true,
        }
    }

    fn standard(id: &str, label: &str) -> Self {
        Self {
            id: id.to_string(),
            label: label.to_string(),
            recommended: false,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredProviderConfig {
    #[serde(default)]
    api_key: String,
    #[serde(default)]
    base_url: Option<String>,
    #[serde(default)]
    custom_model: Option<String>,
    #[serde(default)]
    fetched_models: Vec<String>,
}

impl StoredProviderConfig {
    fn is_configured(&self, provider: AiProvider) -> bool {
        match provider {
            AiProvider::Custom => self
                .base_url
                .as_deref()
                .is_some_and(|u| !u.trim().is_empty()),
            AiProvider::Openai | AiProvider::Anthropic | AiProvider::Gemini => {
                !self.api_key.trim().is_empty()
            }
        }
    }

    fn is_empty(&self) -> bool {
        self.api_key.trim().is_empty()
            && self
                .base_url
                .as_deref()
                .is_none_or(|s| s.trim().is_empty())
            && self
                .custom_model
                .as_deref()
                .is_none_or(|s| s.trim().is_empty())
            && self.fetched_models.is_empty()
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PersistedAiConfig {
    #[serde(default)]
    providers: BTreeMap<AiProvider, StoredProviderConfig>,
    #[serde(default)]
    selected_provider: Option<AiProvider>,
    #[serde(default)]
    selected_model: Option<String>,
}

impl PersistedAiConfig {
    fn is_empty(&self) -> bool {
        self.selected_provider.is_none()
            && self.selected_model.is_none()
            && self.providers.values().all(StoredProviderConfig::is_empty)
    }

    fn prune_empty(&mut self) {
        self.providers.retain(|_, entry| !entry.is_empty());
        if let Some(sel) = self.selected_provider {
            let configured = self
                .providers
                .get(&sel)
                .is_some_and(|entry| entry.is_configured(sel));
            if !configured {
                self.selected_provider = None;
                self.selected_model = None;
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AiProviderSummary {
    pub provider: AiProvider,
    pub configured: bool,
    pub has_api_key: bool,
    pub key_hint: Option<String>,
    pub base_url: Option<String>,
    pub custom_model: Option<String>,
    pub curated_models: Vec<AiModelOption>,
    pub fetched_models: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AiConfigSummary {
    pub providers: Vec<AiProviderSummary>,
    pub selected_provider: Option<AiProvider>,
    pub selected_model: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveAiProviderInput {
    pub provider: AiProvider,
    /// `None` = keep existing API key; `Some("")` = clear API key; `Some(new)` = replace API key.
    #[serde(default)]
    pub api_key: Option<String>,
    /// Only used by `AiProvider::Custom`. `None` = keep existing; `Some("")` = clear; `Some(url)` = replace.
    #[serde(default)]
    pub base_url: Option<String>,
    /// Optional manually entered model ID for this provider. `None` = keep existing; `Some("")` = clear.
    #[serde(default)]
    pub custom_model: Option<String>,
    /// If true, also makes this provider (and `active_model` if provided) the selected default.
    #[serde(default)]
    pub select_as_default: bool,
    #[serde(default)]
    pub active_model: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TestAiProviderInput {
    pub provider: AiProvider,
    /// Optional unsaved draft API key to test before saving.
    #[serde(default)]
    pub api_key: Option<String>,
    /// Optional unsaved draft Base URL (for `custom`) to test before saving.
    #[serde(default)]
    pub base_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TestAiProviderResult {
    pub ok: bool,
    pub model_count: usize,
    pub models: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TranslateLyricsInput {
    pub provider: AiProvider,
    pub model: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub artist: String,
    pub lines: Vec<String>,
    #[serde(default)]
    pub request_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TranslateLyricsResult {
    pub translations: Vec<String>,
    pub provider: AiProvider,
    pub model: String,
}

#[derive(Clone)]
pub struct AiTranslateManager {
    data_dir: PathBuf,
    http: reqwest::Client,
    config: Arc<RwLock<PersistedAiConfig>>,
    persist_lock: Arc<Mutex<()>>,
    in_flight: Arc<Mutex<HashMap<String, oneshot::Sender<()>>>>,
    #[cfg(test)]
    base_url_overrides: Arc<RwLock<HashMap<AiProvider, String>>>,
}

impl AiTranslateManager {
    pub fn new(data_dir: PathBuf) -> AppResult<Self> {
        let http = build_ai_http_client()?;
        let loaded = load_persisted_ai_config(&data_dir).unwrap_or_default();
        Ok(Self {
            data_dir,
            http,
            config: Arc::new(RwLock::new(loaded)),
            persist_lock: Arc::new(Mutex::new(())),
            in_flight: Arc::new(Mutex::new(HashMap::new())),
            #[cfg(test)]
            base_url_overrides: Arc::new(RwLock::new(HashMap::new())),
        })
    }

    #[cfg(test)]
    fn with_base_url_override(self, provider: AiProvider, base_url: String) -> Self {
        let mut guard = self
            .base_url_overrides
            .write()
            .unwrap_or_else(|e| e.into_inner());
        guard.insert(provider, base_url);
        drop(guard);
        self
    }

    pub fn summary(&self) -> AiConfigSummary {
        let guard = self.config.read().unwrap_or_else(|e| e.into_inner());
        build_summary(&guard)
    }

    pub fn save_provider(&self, input: SaveAiProviderInput) -> AppResult<AiConfigSummary> {
        let validated_key = match input.api_key {
            None => None,
            Some(raw) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    Some(String::new())
                } else {
                    validate_api_key(trimmed)?;
                    Some(trimmed.to_string())
                }
            }
        };

        let validated_base_url = match (input.provider, input.base_url) {
            (AiProvider::Custom, Some(raw)) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    Some(None)
                } else {
                    Some(Some(validate_custom_base_url(trimmed)?))
                }
            }
            (AiProvider::Custom, None) => None,
            (_, _) => None,
        };

        let validated_custom_model = match input.custom_model {
            None => None,
            Some(raw) => {
                let trimmed = normalize_model_id(input.provider, raw.trim());
                if trimmed.is_empty() {
                    Some(None)
                } else {
                    validate_model_id(&trimmed)?;
                    Some(Some(trimmed))
                }
            }
        };

        let validated_active_model = match input.active_model {
            None => None,
            Some(raw) => {
                let trimmed = normalize_model_id(input.provider, raw.trim());
                if trimmed.is_empty() {
                    None
                } else {
                    validate_model_id(&trimmed)?;
                    Some(trimmed)
                }
            }
        };

        let _persist_guard = self.persist_lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut next = self
            .config
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();

        let entry = next.providers.entry(input.provider).or_default();
        let mut credentials_changed = false;
        if let Some(new_key) = validated_key {
            if entry.api_key != new_key {
                entry.api_key = new_key;
                credentials_changed = true;
            }
        }
        if let Some(new_base_url) = validated_base_url {
            if entry.base_url != new_base_url {
                entry.base_url = new_base_url;
                credentials_changed = true;
            }
        }
        if let Some(new_custom_model) = validated_custom_model {
            entry.custom_model = new_custom_model;
        }
        if credentials_changed && !entry.is_configured(input.provider) {
            entry.fetched_models.clear();
        }

        let entry_configured = entry.is_configured(input.provider);
        let entry_fallback_model = validated_active_model
            .or_else(|| entry.custom_model.clone())
            .or_else(|| {
                input
                    .provider
                    .curated_models()
                    .into_iter()
                    .next()
                    .map(|m| m.id)
            })
            .or_else(|| entry.fetched_models.first().cloned());

        if entry_configured && (input.select_as_default || next.selected_provider.is_none()) {
            next.selected_provider = Some(input.provider);
            if let Some(model) = entry_fallback_model {
                next.selected_model = Some(model);
            }
        } else if entry_configured
            && next.selected_provider == Some(input.provider)
            && entry_fallback_model.is_some()
            && next
                .selected_model
                .as_deref()
                .is_none_or(|m| m.trim().is_empty())
        {
            next.selected_model = entry_fallback_model;
        }

        next.prune_empty();
        save_persisted_ai_config_locked(&self.data_dir, &next)?;
        let summary = build_summary(&next);
        *self.config.write().unwrap_or_else(|e| e.into_inner()) = next;
        Ok(summary)
    }

    pub fn set_selection(
        &self,
        provider: AiProvider,
        model: &str,
    ) -> AppResult<AiConfigSummary> {
        let normalized = normalize_model_id(provider, model.trim());
        validate_model_id(&normalized)?;

        let _persist_guard = self.persist_lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut next = self
            .config
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();

        let configured = next
            .providers
            .get(&provider)
            .is_some_and(|entry| entry.is_configured(provider));
        if !configured {
            return Err(AppError::user(
                "먼저 해당 AI 프로바이더의 API 키를 설정해 주세요.",
            ));
        }

        next.selected_provider = Some(provider);
        next.selected_model = Some(normalized);
        save_persisted_ai_config_locked(&self.data_dir, &next)?;
        let summary = build_summary(&next);
        *self.config.write().unwrap_or_else(|e| e.into_inner()) = next;
        Ok(summary)
    }

    pub async fn list_models(&self, provider: AiProvider) -> AppResult<AiConfigSummary> {
        let (api_key, base_url) = self.resolve_credentials(provider, None, None)?;
        let models = fetch_models_remote(&self.http, provider, &base_url, &api_key).await?;

        let _persist_guard = self.persist_lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut next = self
            .config
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(entry) = next.providers.get_mut(&provider) {
            entry.fetched_models = models;
            if next.selected_provider == Some(provider)
                && next
                    .selected_model
                    .as_deref()
                    .is_none_or(|m| m.trim().is_empty())
            {
                next.selected_model = entry.fetched_models.first().cloned();
            }
            save_persisted_ai_config_locked(&self.data_dir, &next)?;
        }
        let summary = build_summary(&next);
        *self.config.write().unwrap_or_else(|e| e.into_inner()) = next;
        Ok(summary)
    }

    pub async fn test_provider(
        &self,
        input: TestAiProviderInput,
    ) -> AppResult<TestAiProviderResult> {
        let draft_key = input.api_key.as_deref().map(str::trim).filter(|s| !s.is_empty());
        let draft_url = input.base_url.as_deref().map(str::trim).filter(|s| !s.is_empty());
        let used_draft = draft_key.is_some() || draft_url.is_some();

        let (api_key, base_url) = self.resolve_credentials(input.provider, draft_key, draft_url)?;
        let models = fetch_models_remote(&self.http, input.provider, &base_url, &api_key).await?;

        if !used_draft {
            let _persist_guard = self.persist_lock.lock().unwrap_or_else(|e| e.into_inner());
            let mut next = self
                .config
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            if let Some(entry) = next.providers.get_mut(&input.provider) {
                entry.fetched_models = models.clone();
                let _ = save_persisted_ai_config_locked(&self.data_dir, &next);
                *self.config.write().unwrap_or_else(|e| e.into_inner()) = next;
            }
        }

        Ok(TestAiProviderResult {
            ok: true,
            model_count: models.len(),
            models,
        })
    }

    pub fn cancel_translation(&self, request_id: &str) -> bool {
        let trimmed = request_id.trim();
        if trimmed.is_empty() {
            return false;
        }
        let sender = {
            let mut guard = self.in_flight.lock().unwrap_or_else(|e| e.into_inner());
            guard.remove(trimmed)
        };
        if let Some(tx) = sender {
            let _ = tx.send(());
            true
        } else {
            false
        }
    }

    pub async fn translate_lyrics(
        &self,
        input: TranslateLyricsInput,
    ) -> AppResult<TranslateLyricsResult> {
        if input.lines.is_empty() {
            return Err(AppError::user("번역할 가사가 없습니다."));
        }
        if input.lines.len() > MAX_LYRIC_LINES {
            return Err(AppError::user(format!(
                "한 번에 최대 {MAX_LYRIC_LINES}줄까지 번역할 수 있습니다."
            )));
        }

        let model = normalize_model_id(input.provider, input.model.trim());
        validate_model_id(&model)?;

        let title = clamp_chars(input.title.trim(), MAX_TITLE_CHARS);
        let artist = clamp_chars(input.artist.trim(), MAX_TITLE_CHARS);
        let lines: Vec<String> = input
            .lines
            .iter()
            .map(|l| clamp_chars(l.trim(), MAX_LINE_CHARS))
            .collect();

        let (api_key, base_url) = self.resolve_credentials(input.provider, None, None)?;

        let req_id = input
            .request_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && s.chars().count() <= MAX_REQUEST_ID_CHARS)
            .map(str::to_string);

        let (cancel_rx, _cancel_guard) = if let Some(id) = req_id {
            let (tx, rx) = oneshot::channel();
            {
                let mut guard = self.in_flight.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(prev) = guard.insert(id.clone(), tx) {
                    let _ = prev.send(());
                }
            }
            (
                Some(rx),
                Some(InFlightGuard {
                    map: Arc::clone(&self.in_flight),
                    id,
                }),
            )
        } else {
            (None, None)
        };

        let endpoint = AiEndpoint {
            http: &self.http,
            provider: input.provider,
            base_url: &base_url,
            api_key: &api_key,
            model: &model,
        };
        let work = translate_full_song(&endpoint, &title, &artist, &lines);

        let translations = match cancel_rx {
            Some(rx) => {
                tokio::select! {
                    res = work => res?,
                    _ = rx => return Err(AppError::user("번역이 취소되었습니다.")),
                }
            }
            None => work.await?,
        };

        Ok(TranslateLyricsResult {
            translations,
            provider: input.provider,
            model,
        })
    }

    fn resolve_credentials(
        &self,
        provider: AiProvider,
        draft_key: Option<&str>,
        draft_base_url: Option<&str>,
    ) -> AppResult<(String, String)> {
        if let Some(k) = draft_key {
            validate_api_key(k)?;
        }

        let stored = {
            let guard = self.config.read().unwrap_or_else(|e| e.into_inner());
            guard.providers.get(&provider).cloned().unwrap_or_default()
        };

        let api_key = draft_key
            .map(str::to_string)
            .unwrap_or_else(|| stored.api_key.clone());

        #[cfg(test)]
        if let Some(overridden) = self
            .base_url_overrides
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(&provider)
            .cloned()
        {
            if provider != AiProvider::Custom && api_key.trim().is_empty() {
                return Err(AppError::user(
                    "API 키가 설정되어 있지 않습니다. AI 번역 설정에서 키를 입력해 주세요.",
                ));
            }
            return Ok((api_key, overridden));
        }

        let base_url = match provider {
            AiProvider::Openai => OPENAI_DEFAULT_BASE_URL.to_string(),
            AiProvider::Anthropic => ANTHROPIC_DEFAULT_BASE_URL.to_string(),
            AiProvider::Gemini => GEMINI_DEFAULT_BASE_URL.to_string(),
            AiProvider::Custom => {
                let raw = draft_base_url
                    .or(stored.base_url.as_deref())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        AppError::user(
                            "커스텀 API 주소(Base URL)를 먼저 입력해 주세요.",
                        )
                    })?;
                validate_custom_base_url(raw)?
            }
        };

        if provider != AiProvider::Custom && api_key.trim().is_empty() {
            return Err(AppError::user(
                "API 키가 설정되어 있지 않습니다. AI 번역 설정에서 키를 입력해 주세요.",
            ));
        }

        Ok((api_key, base_url))
    }
}

struct InFlightGuard {
    map: Arc<Mutex<HashMap<String, oneshot::Sender<()>>>>,
    id: String,
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        let mut guard = self.map.lock().unwrap_or_else(|e| e.into_inner());
        guard.remove(&self.id);
    }
}

fn build_ai_http_client() -> AppResult<reqwest::Client> {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(CONNECT_TIMEOUT)
        .user_agent(concat!("MeloDesk/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|err| AppError::internal(format!("Failed to build AI HTTP client: {err}")))
}

fn build_summary(config: &PersistedAiConfig) -> AiConfigSummary {
    let providers = AiProvider::ALL
        .iter()
        .map(|&provider| {
            let entry = config.providers.get(&provider);
            let has_api_key = entry.is_some_and(|e| !e.api_key.trim().is_empty());
            let configured = entry.is_some_and(|e| e.is_configured(provider));
            let key_hint = entry.and_then(|e| mask_api_key(&e.api_key));
            let base_url = if provider == AiProvider::Custom {
                entry.and_then(|e| e.base_url.clone())
            } else {
                None
            };
            let custom_model = entry.and_then(|e| e.custom_model.clone());
            let fetched_models = entry.map(|e| e.fetched_models.clone()).unwrap_or_default();
            AiProviderSummary {
                provider,
                configured,
                has_api_key,
                key_hint,
                base_url,
                custom_model,
                curated_models: provider.curated_models(),
                fetched_models,
            }
        })
        .collect();

    AiConfigSummary {
        providers,
        selected_provider: config.selected_provider,
        selected_model: config.selected_model.clone(),
    }
}

pub(crate) fn mask_api_key(key: &str) -> Option<String> {
    let trimmed = key.trim();
    if trimmed.is_empty() {
        return None;
    }
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() <= 8 {
        return Some("••••".to_string());
    }
    let prefix: String = chars.iter().take(3).collect();
    let suffix: String = chars[chars.len() - 4..].iter().collect();
    Some(format!("{prefix}…{suffix}"))
}

fn validate_api_key(key: &str) -> AppResult<()> {
    let len = key.chars().count();
    if len == 0 || len > MAX_API_KEY_CHARS {
        return Err(AppError::user("API 키 형식이 올바르지 않습니다."));
    }
    if key.chars().any(|c| c.is_control() || c == '\n' || c == '\r') {
        return Err(AppError::user(
            "API 키에 허용되지 않는 문자가 포함되어 있습니다.",
        ));
    }
    Ok(())
}

pub(crate) fn validate_model_id(model: &str) -> AppResult<()> {
    let len = model.chars().count();
    if len == 0 || len > MAX_MODEL_ID_CHARS {
        return Err(AppError::user("모델 이름이 올바르지 않습니다."));
    }
    if model.contains("..")
        || model.starts_with('/')
        || model.ends_with('/')
        || model.chars().any(|c| {
            c.is_control()
                || c.is_whitespace()
                || matches!(c, '?' | '#' | '\\' | '%' | '"')
        })
    {
        return Err(AppError::user("모델 이름에 허용되지 않는 문자가 있습니다."));
    }
    Ok(())
}

fn normalize_model_id(provider: AiProvider, raw: &str) -> String {
    if provider == AiProvider::Gemini {
        raw.strip_prefix("models/").unwrap_or(raw).to_string()
    } else {
        raw.to_string()
    }
}

fn is_loopback_host(url: &Url) -> bool {
    match url.host() {
        Some(url::Host::Domain(d)) => {
            let lower = d.trim_end_matches('.').to_ascii_lowercase();
            lower == "localhost" || lower.ends_with(".localhost")
        }
        Some(url::Host::Ipv4(v4)) => v4.is_loopback(),
        Some(url::Host::Ipv6(v6)) => v6.is_loopback(),
        None => false,
    }
}

fn is_disallowed_custom_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_disallowed_custom_v4(v4),
        IpAddr::V6(v6) => is_disallowed_custom_v6(v6),
    }
}

fn is_disallowed_custom_v4(v4: Ipv4Addr) -> bool {
    v4.is_unspecified()
        || v4.is_link_local()
        || v4.is_broadcast()
        || v4.is_multicast()
        || v4.octets()[0] == 0
}

fn is_disallowed_custom_v6(v6: Ipv6Addr) -> bool {
    if let Some(v4) = v6.to_ipv4_mapped() {
        return is_disallowed_custom_v4(v4);
    }
    let segs = v6.segments();
    v6.is_unspecified()
        || v6.is_multicast()
        || (segs[0] & 0xffc0) == 0xfe80 // link-local fe80::/10
}

pub(crate) fn validate_custom_base_url(raw: &str) -> AppResult<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.chars().count() > MAX_BASE_URL_CHARS
        || trimmed.chars().any(char::is_control)
    {
        return Err(AppError::user("API 주소(Base URL) 형식이 올바르지 않습니다."));
    }
    let parsed = Url::parse(trimmed)
        .map_err(|_| AppError::user("API 주소(Base URL) 형식이 올바르지 않습니다."))?;

    if !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return Err(AppError::user(
            "API 주소에는 인증 정보나 쿼리 문자열을 포함할 수 없습니다.",
        ));
    }

    let scheme = parsed.scheme();
    if scheme == "http" {
        if !is_loopback_host(&parsed) {
            return Err(AppError::user(
                "원격 API 주소는 https://만 지원합니다. 로컬 서버(localhost, 127.0.0.1)만 http://를 사용할 수 있습니다.",
            ));
        }
    } else if scheme != "https" {
        return Err(AppError::user(
            "API 주소는 https:// 또는 로컬 http:// 주소여야 합니다.",
        ));
    }

    match parsed.host() {
        None => {
            return Err(AppError::user("API 주소(Base URL) 형식이 올바르지 않습니다."));
        }
        Some(url::Host::Ipv4(v4)) if is_disallowed_custom_v4(v4) => {
            return Err(AppError::user("허용되지 않는 호스트 주소입니다."));
        }
        Some(url::Host::Ipv6(v6)) if is_disallowed_custom_v6(v6) => {
            return Err(AppError::user("허용되지 않는 호스트 주소입니다."));
        }
        Some(url::Host::Domain(domain)) => {
            let norm = domain.trim_end_matches('.').to_ascii_lowercase();
            if norm.is_empty() || norm.starts_with('.') || norm.contains("..") {
                return Err(AppError::user("API 주소(Base URL) 형식이 올바르지 않습니다."));
            }
            if let Ok(ip) = norm.parse::<IpAddr>() {
                if is_disallowed_custom_ip(ip) {
                    return Err(AppError::user("허용되지 않는 호스트 주소입니다."));
                }
            }
        }
        Some(_) => {}
    }

    Ok(parsed.as_str().trim_end_matches('/').to_string())
}

fn clamp_chars(text: &str, max_chars: usize) -> String {
    match text.char_indices().nth(max_chars) {
        Some((byte_idx, _)) => text[..byte_idx].to_string(),
        None => text.to_string(),
    }
}

fn sanitize_translation_line(raw: &str) -> String {
    let single_line: String = raw
        .chars()
        .map(|c| if c == '\r' || c == '\n' || c == '\t' { ' ' } else { c })
        .collect();
    let trimmed = single_line.trim();
    clamp_chars(trimmed, MAX_TRANSLATION_CHARS)
}

fn supports_temperature(provider: AiProvider, model: &str) -> bool {
    let lower = model.to_ascii_lowercase();
    let base = lower.rsplit('/').next().unwrap_or(&lower);
    match provider {
        AiProvider::Openai | AiProvider::Custom => {
            !(base.starts_with("o1")
                || base.starts_with("o3")
                || base.starts_with("o4")
                || base.starts_with("gpt-5"))
        }
        AiProvider::Gemini => !base.starts_with("gemini-3"),
        AiProvider::Anthropic => true,
    }
}

fn anthropic_max_tokens(line_count: usize) -> u32 {
    let estimated = (line_count as u32).saturating_mul(55).saturating_add(512);
    estimated.clamp(2048, 8192)
}

fn is_purely_korean_or_blank(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return true;
    }
    let mut has_hangul = false;
    for ch in trimmed.chars() {
        if is_hangul_char(ch) {
            has_hangul = true;
        } else if ch.is_alphabetic() {
            return false;
        }
    }
    has_hangul
}

fn is_hangul_char(ch: char) -> bool {
    matches!(
        ch as u32,
        0x1100..=0x11FF | 0x3130..=0x318F | 0xA960..=0xA97F | 0xAC00..=0xD7A3 | 0xD7B0..=0xD7FF
    )
}

fn build_user_prompt(title: &str, artist: &str, items: &[(usize, &str)]) -> String {
    let payload: Vec<Value> = items
        .iter()
        .map(|&(idx, text)| json!({ "i": idx, "text": text }))
        .collect();
    let serialized = serde_json::to_string(&payload).unwrap_or_else(|_| "[]".to_string());
    let mut prompt = String::with_capacity(serialized.len() + 160);
    if !title.is_empty() {
        prompt.push_str("Song Title: ");
        prompt.push_str(title);
        prompt.push('\n');
    }
    if !artist.is_empty() {
        prompt.push_str("Artist: ");
        prompt.push_str(artist);
        prompt.push('\n');
    }
    prompt.push_str("Target Language: Korean (한국어)\n");
    prompt.push_str(&format!("Lines ({} items):\n", items.len()));
    prompt.push_str(&serialized);
    prompt
}

async fn read_bounded_body(resp: reqwest::Response) -> AppResult<(StatusCode, String)> {
    let status = resp.status();
    let mut resp = resp;
    let mut buf = Vec::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|_| AppError::user("AI 응답을 읽는 중 오류가 발생했습니다."))?
    {
        if buf.len().saturating_add(chunk.len()) > MAX_RESPONSE_BYTES {
            return Err(AppError::user("AI 응답 크기가 허용 범위를 초과했습니다."));
        }
        buf.extend_from_slice(&chunk);
    }
    let text = String::from_utf8_lossy(&buf).into_owned();
    Ok((status, text))
}

fn map_http_status_error(status: StatusCode, body: &str) -> AppError {
    match status {
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
            AppError::user("API 키가 올바르지 않거나 권한이 없습니다.")
        }
        StatusCode::NOT_FOUND => {
            AppError::user("선택한 모델 또는 API 주소를 찾을 수 없습니다.")
        }
        StatusCode::TOO_MANY_REQUESTS => {
            AppError::user("API 요청 한도 또는 크레딧을 확인해 주세요.")
        }
        s if s.is_server_error() => {
            AppError::user("AI 서비스에 일시적인 오류가 발생했습니다. 잠시 후 다시 시도해 주세요.")
        }
        _ => {
            let detail = extract_provider_error_message(body);
            if let Some(msg) = detail {
                AppError::user(format!("AI 요청 실패 ({}): {}", status.as_u16(), msg))
            } else {
                AppError::user(format!(
                    "AI 요청이 거절되었습니다 (HTTP {}).",
                    status.as_u16()
                ))
            }
        }
    }
}

fn extract_provider_error_message(body: &str) -> Option<String> {
    let val: Value = serde_json::from_str(body).ok()?;
    let msg = val
        .get("error")
        .and_then(|e| {
            e.get("message")
                .and_then(Value::as_str)
                .or_else(|| e.as_str())
        })
        .or_else(|| val.get("message").and_then(Value::as_str))?;
    let clean = sanitize_translation_line(msg);
    if clean.is_empty() {
        None
    } else {
        Some(clamp_chars(&clean, 180))
    }
}

fn map_reqwest_error(err: &reqwest::Error) -> AppError {
    if err.is_timeout() {
        AppError::user("AI 응답 시간이 초과되었습니다. 잠시 후 다시 시도해 주세요.")
    } else if err.is_connect() {
        AppError::user("AI 서버에 연결할 수 없습니다. 네트워크 또는 API 주소를 확인해 주세요.")
    } else {
        AppError::user("AI 서버와 통신하지 못했습니다. 잠시 후 다시 시도해 주세요.")
    }
}

fn bearer_headers(api_key: &str) -> AppResult<HeaderMap> {
    let mut headers = HeaderMap::new();
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    if !api_key.trim().is_empty() {
        let value = HeaderValue::from_str(&format!("Bearer {}", api_key.trim()))
            .map_err(|_| AppError::user("API 키에 허용되지 않는 문자가 포함되어 있습니다."))?;
        headers.insert(AUTHORIZATION, value);
    }
    Ok(headers)
}

fn anthropic_headers(api_key: &str) -> AppResult<HeaderMap> {
    let mut headers = HeaderMap::new();
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    let value = HeaderValue::from_str(api_key.trim())
        .map_err(|_| AppError::user("API 키에 허용되지 않는 문자가 포함되어 있습니다."))?;
    headers.insert("x-api-key", value);
    headers.insert(
        "anthropic-version",
        HeaderValue::from_static(ANTHROPIC_API_VERSION),
    );
    Ok(headers)
}

fn gemini_headers(api_key: &str) -> AppResult<HeaderMap> {
    let mut headers = HeaderMap::new();
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    let value = HeaderValue::from_str(api_key.trim())
        .map_err(|_| AppError::user("API 키에 허용되지 않는 문자가 포함되어 있습니다."))?;
    headers.insert("x-goog-api-key", value);
    Ok(headers)
}

async fn fetch_models_remote(
    http: &reqwest::Client,
    provider: AiProvider,
    base_url: &str,
    api_key: &str,
) -> AppResult<Vec<String>> {
    let (url, headers) = match provider {
        AiProvider::Openai | AiProvider::Custom => {
            (format!("{base_url}/models"), bearer_headers(api_key)?)
        }
        AiProvider::Anthropic => (
            format!("{base_url}/models?limit=100"),
            anthropic_headers(api_key)?,
        ),
        AiProvider::Gemini => (
            format!("{base_url}/models?pageSize=100"),
            gemini_headers(api_key)?,
        ),
    };

    let resp = http
        .get(&url)
        .headers(headers)
        .timeout(TEST_TIMEOUT)
        .send()
        .await
        .map_err(|err| map_reqwest_error(&err))?;

    let (status, body) = read_bounded_body(resp).await?;
    if !status.is_success() {
        return Err(map_http_status_error(status, &body));
    }

    let parsed: Value = serde_json::from_str(&body)
        .map_err(|_| AppError::user("모델 목록 응답을 해석하지 못했습니다."))?;

    let mut models = match provider {
        AiProvider::Openai => extract_openai_models(&parsed, true),
        AiProvider::Custom => extract_openai_models(&parsed, false),
        AiProvider::Anthropic => extract_anthropic_models(&parsed),
        AiProvider::Gemini => extract_gemini_models(&parsed),
    };

    models.truncate(MAX_FETCHED_MODELS);
    Ok(models)
}

pub(crate) fn is_openai_chat_model(id: &str) -> bool {
    let lower = id.to_ascii_lowercase();
    let excluded = [
        "whisper",
        "tts-",
        "-tts",
        "dall-e",
        "embedding",
        "moderation",
        "babbage",
        "davinci",
        "sora",
        "gpt-image",
        "chatgpt-image",
        "realtime",
        "transcribe",
        "audio",
        "codex",
        "search-preview",
        "deep-research",
    ];
    if excluded.iter().any(|pat| lower.contains(pat)) {
        return false;
    }
    lower.starts_with("gpt-")
        || lower.starts_with("o1")
        || lower.starts_with("o3")
        || lower.starts_with("o4")
        || lower.starts_with("chatgpt-")
}

fn extract_openai_models(val: &Value, filter_openai: bool) -> Vec<String> {
    let Some(arr) = val.get("data").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in arr {
        let Some(id) = item.get("id").and_then(Value::as_str).map(str::trim) else {
            continue;
        };
        if id.is_empty() || validate_model_id(id).is_err() {
            continue;
        }
        if filter_openai && !is_openai_chat_model(id) {
            continue;
        }
        if seen.insert(id.to_string()) {
            out.push(id.to_string());
        }
    }
    out.sort();
    out
}

fn extract_anthropic_models(val: &Value) -> Vec<String> {
    let Some(arr) = val.get("data").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in arr {
        let Some(id) = item.get("id").and_then(Value::as_str).map(str::trim) else {
            continue;
        };
        if id.is_empty() || validate_model_id(id).is_err() {
            continue;
        }
        if seen.insert(id.to_string()) {
            out.push(id.to_string());
        }
    }
    out
}

fn extract_gemini_models(val: &Value) -> Vec<String> {
    let Some(arr) = val.get("models").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in arr {
        let supports_generate = item
            .get("supportedGenerationMethods")
            .and_then(Value::as_array)
            .is_some_and(|methods| {
                methods
                    .iter()
                    .any(|m| m.as_str() == Some("generateContent"))
            });
        if !supports_generate {
            continue;
        }
        let Some(raw_name) = item.get("name").and_then(Value::as_str).map(str::trim) else {
            continue;
        };
        let id = raw_name.strip_prefix("models/").unwrap_or(raw_name);
        let lower = id.to_ascii_lowercase();
        if !lower.starts_with("gemini-")
            || lower.contains("embedding")
            || lower.contains("imagen")
            || lower.contains("veo")
            || lower.contains("tts")
            || lower.contains("image")
            || lower.contains("robotics")
            || lower.contains("computer-use")
        {
            continue;
        }
        if validate_model_id(id).is_ok() && seen.insert(id.to_string()) {
            out.push(id.to_string());
        }
    }
    out.sort();
    out
}

struct AiEndpoint<'a> {
    http: &'a reqwest::Client,
    provider: AiProvider,
    base_url: &'a str,
    api_key: &'a str,
    model: &'a str,
}

async fn translate_full_song(
    endpoint: &AiEndpoint<'_>,
    title: &str,
    artist: &str,
    lines: &[String],
) -> AppResult<Vec<String>> {
    let mut mapped: Vec<Option<String>> = vec![None; lines.len()];

    // Split long songs into 50-line chunks to avoid MAX_TOKENS truncation and Gemini RECITATION cutoffs.
    for (chunk_idx, chunk) in lines.chunks(TRANSLATE_CHUNK_LINES).enumerate() {
        let base_idx = chunk_idx * TRANSLATE_CHUNK_LINES;
        let indexed: Vec<(usize, &str)> = chunk
            .iter()
            .enumerate()
            .map(|(offset, text)| (base_idx + offset + 1, text.as_str()))
            .collect();

        let chunk_map = translate_chunk_with_retry(
            endpoint,
            title,
            artist,
            &indexed,
            base_idx + 1,
            base_idx + chunk.len(),
        )
        .await?;

        for (idx, text) in chunk_map {
            if (1..=lines.len()).contains(&idx) {
                mapped[idx - 1] = Some(text);
            }
        }
    }

    // Identify any non-empty, non-purely-Korean lines omitted or cut off in initial chunks.
    let missing_indices: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter_map(|(idx, line)| {
            if mapped[idx].is_none() && !is_purely_korean_or_blank(line) {
                Some(idx)
            } else {
                None
            }
        })
        .collect();

    if !missing_indices.is_empty() {
        for repair_chunk in missing_indices.chunks(TRANSLATE_CHUNK_LINES) {
            let repair_items: Vec<(usize, &str)> = repair_chunk
                .iter()
                .map(|&idx| (idx + 1, lines[idx].as_str()))
                .collect();
            let repair_prompt = build_user_prompt(title, artist, &repair_items);
            if let Ok(repair_raw) = call_model_text(
                endpoint,
                REPAIR_SYSTEM_PROMPT,
                &repair_prompt,
                repair_items.len(),
            )
            .await
            {
                if let Ok(repaired) = parse_indexed_translations_in_range(
                    &repair_raw,
                    1,
                    lines.len(),
                    Some(&repair_items),
                ) {
                    for &idx in repair_chunk {
                        if let Some(text) = repaired.get(&(idx + 1)) {
                            mapped[idx] = Some(text.clone());
                        }
                    }
                }
            }
        }
    }

    let final_lines: Vec<String> = lines
        .iter()
        .enumerate()
        .map(|(idx, src)| {
            if src.trim().is_empty() {
                String::new()
            } else {
                mapped[idx].clone().unwrap_or_default()
            }
        })
        .collect();

    Ok(final_lines)
}

async fn translate_chunk_with_retry(
    endpoint: &AiEndpoint<'_>,
    title: &str,
    artist: &str,
    items: &[(usize, &str)],
    min_index: usize,
    max_index: usize,
) -> AppResult<HashMap<usize, String>> {
    let user_prompt = build_user_prompt(title, artist, items);
    let mut last_err = None;

    for attempt in 0..2 {
        let prompt = if attempt == 0 {
            user_prompt.clone()
        } else {
            format!(
                "{user_prompt}\n\nIMPORTANT: Return ONLY valid JSON like {{\"translations\":[{{\"i\":{min_index},\"t\":\"한국어 번역\"}}]}} with no markdown or commentary."
            )
        };
        let raw_text = call_model_text(endpoint, SYSTEM_PROMPT, &prompt, items.len()).await?;
        match parse_indexed_translations_in_range(&raw_text, min_index, max_index, Some(items)) {
            Ok(map) if !map.is_empty() => return Ok(map),
            Ok(_) => {
                log::warn!(
                    "AI translation returned 0 mapped entries (provider={:?}, model={}, attempt={}, snippet={:?})",
                    endpoint.provider,
                    endpoint.model,
                    attempt + 1,
                    clamp_chars(&sanitize_translation_line(&raw_text), 160),
                );
                last_err = Some(AppError::user(
                    "AI 응답에서 유효한 번역을 추출하지 못했습니다. 다른 모델로 다시 시도해 주세요.",
                ));
            }
            Err(err) => {
                log::warn!(
                    "AI translation parse failed (provider={:?}, model={}, attempt={}, snippet={:?})",
                    endpoint.provider,
                    endpoint.model,
                    attempt + 1,
                    clamp_chars(&sanitize_translation_line(&raw_text), 160),
                );
                last_err = Some(err);
            }
        }
    }

    Err(last_err.unwrap_or_else(|| {
        AppError::user("AI 응답 형식이 올바르지 않습니다. 다시 시도해 주세요.")
    }))
}

async fn call_model_text(
    endpoint: &AiEndpoint<'_>,
    system_prompt: &str,
    user_prompt: &str,
    line_count: usize,
) -> AppResult<String> {
    match endpoint.provider {
        AiProvider::Openai | AiProvider::Custom => {
            call_openai_compat(endpoint, system_prompt, user_prompt).await
        }
        AiProvider::Anthropic => {
            call_anthropic(endpoint, system_prompt, user_prompt, line_count).await
        }
        AiProvider::Gemini => call_gemini(endpoint, system_prompt, user_prompt).await,
    }
}

async fn call_openai_compat(
    endpoint: &AiEndpoint<'_>,
    system_prompt: &str,
    user_prompt: &str,
) -> AppResult<String> {
    let url = format!("{}/chat/completions", endpoint.base_url);
    let headers = bearer_headers(endpoint.api_key)?;
    let use_temp = supports_temperature(endpoint.provider, endpoint.model);

    let build_body = |with_response_format: bool| -> Value {
        let mut obj = serde_json::Map::new();
        obj.insert("model".to_string(), json!(endpoint.model));
        obj.insert(
            "messages".to_string(),
            json!([
                { "role": "system", "content": system_prompt },
                { "role": "user", "content": user_prompt },
            ]),
        );
        if use_temp {
            obj.insert("temperature".to_string(), json!(0.3));
        }
        if with_response_format {
            obj.insert("response_format".to_string(), json!({ "type": "json_object" }));
        }
        Value::Object(obj)
    };

    let resp = endpoint
        .http
        .post(&url)
        .headers(headers.clone())
        .json(&build_body(true))
        .timeout(TRANSLATE_TIMEOUT)
        .send()
        .await
        .map_err(|err| map_reqwest_error(&err))?;

    let (status, body) = read_bounded_body(resp).await?;

    // Some OpenAI-compatible servers reject `response_format: { type: "json_object" }` with 400.
    let body = if !status.is_success()
        && status == StatusCode::BAD_REQUEST
        && endpoint.provider == AiProvider::Custom
    {
        let retry = endpoint
            .http
            .post(&url)
            .headers(headers)
            .json(&build_body(false))
            .timeout(TRANSLATE_TIMEOUT)
            .send()
            .await
            .map_err(|err| map_reqwest_error(&err))?;
        let (retry_status, retry_body) = read_bounded_body(retry).await?;
        if !retry_status.is_success() {
            return Err(map_http_status_error(retry_status, &retry_body));
        }
        retry_body
    } else if !status.is_success() {
        return Err(map_http_status_error(status, &body));
    } else {
        body
    };

    let parsed: Value = serde_json::from_str(&body)
        .map_err(|_| AppError::user("AI 응답을 해석하지 못했습니다."))?;

    extract_openai_text(&parsed)
        .ok_or_else(|| AppError::user("AI 응답에서 번역 텍스트를 찾을 수 없습니다."))
}

fn extract_openai_text(val: &Value) -> Option<String> {
    let content = val
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|arr| arr.first())
        .and_then(|choice| choice.get("message"))
        .and_then(|msg| msg.get("content"))?;

    if let Some(s) = content.as_str() {
        return Some(s.to_string());
    }
    if let Some(parts) = content.as_array() {
        let mut out = String::new();
        for part in parts {
            if let Some(text) = part.get("text").and_then(Value::as_str) {
                out.push_str(text);
            }
        }
        if !out.is_empty() {
            return Some(out);
        }
    }
    None
}

async fn call_anthropic(
    endpoint: &AiEndpoint<'_>,
    system_prompt: &str,
    user_prompt: &str,
    line_count: usize,
) -> AppResult<String> {
    let url = format!("{}/messages", endpoint.base_url);
    let headers = anthropic_headers(endpoint.api_key)?;
    let body = json!({
        "model": endpoint.model,
        "max_tokens": anthropic_max_tokens(line_count),
        "temperature": 0.3,
        "system": system_prompt,
        "messages": [
            { "role": "user", "content": user_prompt }
        ]
    });

    let resp = endpoint
        .http
        .post(&url)
        .headers(headers)
        .json(&body)
        .timeout(TRANSLATE_TIMEOUT)
        .send()
        .await
        .map_err(|err| map_reqwest_error(&err))?;

    let (status, resp_body) = read_bounded_body(resp).await?;
    if !status.is_success() {
        return Err(map_http_status_error(status, &resp_body));
    }

    let parsed: Value = serde_json::from_str(&resp_body)
        .map_err(|_| AppError::user("AI 응답을 해석하지 못했습니다."))?;

    extract_anthropic_text(&parsed)
        .ok_or_else(|| AppError::user("AI 응답에서 번역 텍스트를 찾을 수 없습니다."))
}

fn extract_anthropic_text(val: &Value) -> Option<String> {
    let blocks = val.get("content").and_then(Value::as_array)?;
    let mut out = String::new();
    for block in blocks {
        if block.get("type").and_then(Value::as_str) == Some("text") {
            if let Some(text) = block.get("text").and_then(Value::as_str) {
                out.push_str(text);
            }
        }
    }
    (!out.is_empty()).then_some(out)
}

fn gemini_response_schema() -> Value {
    json!({
        "type": "OBJECT",
        "properties": {
            "translations": {
                "type": "ARRAY",
                "items": {
                    "type": "OBJECT",
                    "properties": {
                        "i": { "type": "INTEGER" },
                        "t": { "type": "STRING" }
                    },
                    "required": ["i", "t"]
                }
            }
        },
        "required": ["translations"]
    })
}

async fn call_gemini(
    endpoint: &AiEndpoint<'_>,
    system_prompt: &str,
    user_prompt: &str,
) -> AppResult<String> {
    let url = format!("{}/models/{}:generateContent", endpoint.base_url, endpoint.model);
    let headers = gemini_headers(endpoint.api_key)?;
    let use_temp = supports_temperature(AiProvider::Gemini, endpoint.model);

    let build_body = |with_schema: bool| -> Value {
        let mut gen_cfg = serde_json::Map::new();
        if use_temp {
            gen_cfg.insert("temperature".to_string(), json!(0.3));
        }
        gen_cfg.insert("maxOutputTokens".to_string(), json!(8192));
        gen_cfg.insert("responseMimeType".to_string(), json!("application/json"));
        if with_schema {
            gen_cfg.insert("responseSchema".to_string(), gemini_response_schema());
        }
        json!({
            "systemInstruction": {
                "parts": [{ "text": system_prompt }]
            },
            "contents": [
                {
                    "role": "user",
                    "parts": [{ "text": user_prompt }]
                }
            ],
            "generationConfig": Value::Object(gen_cfg)
        })
    };

    let resp = endpoint
        .http
        .post(&url)
        .headers(headers.clone())
        .json(&build_body(true))
        .timeout(TRANSLATE_TIMEOUT)
        .send()
        .await
        .map_err(|err| map_reqwest_error(&err))?;

    let (status, resp_body) = read_bounded_body(resp).await?;

    // Fallback once without `responseSchema` if an experimental/older Gemini model rejects it with 400.
    let resp_body = if status == StatusCode::BAD_REQUEST {
        let retry = endpoint
            .http
            .post(&url)
            .headers(headers)
            .json(&build_body(false))
            .timeout(TRANSLATE_TIMEOUT)
            .send()
            .await
            .map_err(|err| map_reqwest_error(&err))?;
        let (retry_status, retry_body) = read_bounded_body(retry).await?;
        if !retry_status.is_success() {
            return Err(map_http_status_error(retry_status, &retry_body));
        }
        retry_body
    } else if !status.is_success() {
        return Err(map_http_status_error(status, &resp_body));
    } else {
        resp_body
    };

    let parsed: Value = serde_json::from_str(&resp_body)
        .map_err(|_| AppError::user("AI 응답을 해석하지 못했습니다."))?;

    if let Some(text) = extract_gemini_text(&parsed) {
        return Ok(text);
    }

    Err(gemini_empty_response_error(&parsed))
}

fn gemini_empty_response_error(val: &Value) -> AppError {
    let block_reason = val
        .get("promptFeedback")
        .and_then(|pf| pf.get("blockReason"))
        .and_then(Value::as_str);
    let finish_reason = val
        .get("candidates")
        .and_then(Value::as_array)
        .and_then(|arr| arr.first())
        .and_then(|cand| cand.get("finishReason"))
        .and_then(Value::as_str);

    match finish_reason.or(block_reason) {
        Some("RECITATION") => AppError::user(
            "저작권(Recitation) 필터로 번역이 중단되었습니다. 다른 모델을 선택해 주세요.",
        ),
        Some("SAFETY" | "PROHIBITED_CONTENT" | "BLOCKLIST" | "SPII") => AppError::user(
            "AI 안전 정책으로 인해 이 가사를 번역할 수 없습니다. 다른 모델을 선택해 주세요.",
        ),
        Some("MAX_TOKENS") => AppError::user(
            "AI 응답이 길이 제한에 도달했습니다. 다시 시도하거나 다른 모델을 선택해 주세요.",
        ),
        _ => AppError::user("AI 응답에서 번역 텍스트를 찾을 수 없습니다."),
    }
}

fn extract_gemini_text(val: &Value) -> Option<String> {
    let parts = val
        .get("candidates")
        .and_then(Value::as_array)
        .and_then(|arr| arr.first())
        .and_then(|cand| cand.get("content"))
        .and_then(|content| content.get("parts"))
        .and_then(Value::as_array)?;

    let mut out = String::new();
    for part in parts {
        if part.get("thought").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        if let Some(text) = part.get("text").and_then(Value::as_str) {
            out.push_str(text);
        }
    }
    (!out.is_empty()).then_some(out)
}

fn escape_control_chars_in_json_strings(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut in_string = false;
    let mut escaped = false;
    for ch in input.chars() {
        if in_string {
            if escaped {
                out.push(ch);
                escaped = false;
            } else if ch == '\\' {
                out.push(ch);
                escaped = true;
            } else if ch == '"' {
                out.push(ch);
                in_string = false;
            } else if ch == '\n' {
                out.push_str("\\n");
            } else if ch == '\r' {
                out.push_str("\\r");
            } else if ch == '\t' {
                out.push_str("\\t");
            } else if (ch as u32) < 0x20 {
                out.push(' ');
            } else {
                out.push(ch);
            }
        } else {
            if ch == '"' {
                in_string = true;
            }
            out.push(ch);
        }
    }
    out
}

fn strip_trailing_commas(input: &str) -> String {
    let chars: Vec<char> = input.chars().collect();
    let mut out = String::with_capacity(input.len());
    let mut in_string = false;
    let mut escaped = false;
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        if in_string {
            out.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            i += 1;
            continue;
        }
        if ch == '"' {
            in_string = true;
            out.push(ch);
            i += 1;
            continue;
        }
        if ch == ',' {
            let mut j = i + 1;
            while j < chars.len() && chars[j].is_whitespace() {
                j += 1;
            }
            if j < chars.len() && matches!(chars[j], ']' | '}') {
                i += 1;
                continue;
            }
        }
        out.push(ch);
        i += 1;
    }
    out
}

fn try_parse_json_variants(raw: &str) -> Option<Value> {
    let trimmed = raw.trim().trim_start_matches('\u{feff}').trim();
    if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
        return Some(val);
    }

    let cleaned = strip_trailing_commas(&escape_control_chars_in_json_strings(trimmed));
    if let Ok(val) = serde_json::from_str::<Value>(&cleaned) {
        return Some(val);
    }

    // Strip markdown code fences such as ```json ... ```
    for candidate in [trimmed, cleaned.as_str()] {
        if let Some(fence_start) = candidate.find("```") {
            let after = &candidate[fence_start + 3..];
            let body_start = after.find('\n').map(|n| n + 1).unwrap_or(0);
            let rest = &after[body_start..];
            let inner = match rest.find("```") {
                Some(fence_end) => rest[..fence_end].trim(),
                None => rest.trim(),
            };
            if let Ok(val) = serde_json::from_str::<Value>(inner) {
                return Some(val);
            }
        }
    }

    // Fallback: locate outermost JSON object or array
    for candidate in [trimmed, cleaned.as_str()] {
        if let (Some(start), Some(end)) = (candidate.find('{'), candidate.rfind('}')) {
            if start < end {
                if let Ok(val) = serde_json::from_str::<Value>(&candidate[start..=end]) {
                    return Some(val);
                }
            }
        }
        if let (Some(start), Some(end)) = (candidate.find('['), candidate.rfind(']')) {
            if start < end {
                if let Ok(val) = serde_json::from_str::<Value>(&candidate[start..=end]) {
                    return Some(val);
                }
            }
        }
    }

    None
}

pub(crate) fn extract_json_payload(raw: &str) -> Option<Value> {
    let val = try_parse_json_variants(raw)?;
    if let Value::String(inner) = val {
        return try_parse_json_variants(&inner);
    }
    Some(val)
}

fn extract_object_entry(obj: &serde_json::Map<String, Value>) -> Option<(usize, String)> {
    let idx = obj
        .get("i")
        .or_else(|| obj.get("index"))
        .or_else(|| obj.get("id"))
        .or_else(|| obj.get("line"))
        .and_then(|v| {
            v.as_u64()
                .or_else(|| v.as_str().and_then(|s| s.trim().parse::<u64>().ok()))
        })
        .and_then(|n| usize::try_from(n).ok())?;
    let text = obj
        .get("t")
        .or_else(|| obj.get("translation"))
        .or_else(|| obj.get("text"))
        .or_else(|| obj.get("korean"))
        .or_else(|| obj.get("ko"))
        .and_then(Value::as_str)?;
    Some((idx, sanitize_translation_line(text)))
}

fn extract_string_keyed_map(
    map: &serde_json::Map<String, Value>,
    min_index: usize,
    max_index: usize,
) -> HashMap<usize, String> {
    let mut out = HashMap::new();
    for (k, v) in map {
        let Some(idx) = k.trim().parse::<usize>().ok() else {
            continue;
        };
        if !(min_index..=max_index).contains(&idx) {
            continue;
        }
        if let Some(s) = v.as_str() {
            out.insert(idx, sanitize_translation_line(s));
        }
    }
    out
}

/// Salvages complete `{"i": ..., "t": ...}` objects out of truncated or partially malformed JSON.
fn salvage_indexed_objects(
    raw: &str,
    min_index: usize,
    max_index: usize,
) -> HashMap<usize, String> {
    let cleaned = strip_trailing_commas(&escape_control_chars_in_json_strings(raw));
    let mut out = HashMap::new();
    let mut in_string = false;
    let mut escaped = false;

    for (byte_idx, ch) in cleaned.char_indices() {
        if in_string {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        if ch == '"' {
            in_string = true;
            continue;
        }
        if ch == '{' {
            let slice = &cleaned[byte_idx..];
            let mut stream = serde_json::Deserializer::from_str(slice).into_iter::<Value>();
            if let Some(Ok(Value::Object(obj))) = stream.next() {
                if let Some((idx, text)) = extract_object_entry(&obj) {
                    if (min_index..=max_index).contains(&idx) {
                        out.insert(idx, text);
                    }
                }
            }
        }
    }
    out
}

/// Last-resort fallback for models that ignore JSON formatting and emit numbered lines (`1. 번역`, `[1] 번역`).
fn salvage_numbered_lines(
    raw: &str,
    min_index: usize,
    max_index: usize,
) -> HashMap<usize, String> {
    let mut out = HashMap::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('{') || trimmed.starts_with('[') || trimmed.starts_with("```") {
            continue;
        }
        let rest = trimmed.strip_prefix('[').unwrap_or(trimmed);
        let digit_len = rest.bytes().take_while(u8::is_ascii_digit).count();
        if digit_len == 0 {
            continue;
        }
        let Ok(idx) = rest[..digit_len].parse::<usize>() else {
            continue;
        };
        if !(min_index..=max_index).contains(&idx) {
            continue;
        }
        let after_num = &rest[digit_len..];
        let body = after_num
            .strip_prefix("].")
            .or_else(|| after_num.strip_prefix("]:"))
            .or_else(|| after_num.strip_prefix(']'))
            .or_else(|| after_num.strip_prefix('.'))
            .or_else(|| after_num.strip_prefix(')'))
            .or_else(|| after_num.strip_prefix(':'));
        let Some(text) = body else {
            continue;
        };
        out.insert(idx, sanitize_translation_line(text));
    }
    out
}

fn parse_indexed_translations_in_range(
    raw: &str,
    min_index: usize,
    max_index: usize,
    items: Option<&[(usize, &str)]>,
) -> AppResult<HashMap<usize, String>> {
    if let Some(val) = extract_json_payload(raw) {
        let arr_opt = match &val {
            Value::Object(map) => map
                .get("translations")
                .or_else(|| map.get("lines"))
                .or_else(|| map.get("items"))
                .or_else(|| map.get("results"))
                .or_else(|| map.get("data"))
                .and_then(Value::as_array),
            Value::Array(arr) => Some(arr),
            _ => None,
        };

        if let Some(arr) = arr_opt {
            let expected_count = items.map(|s| s.len()).unwrap_or(max_index - min_index + 1);
            let mut out = HashMap::with_capacity(arr.len());
            for (pos, item) in arr.iter().enumerate() {
                match item {
                    Value::Object(obj) => {
                        if let Some((idx, text)) = extract_object_entry(obj) {
                            if (min_index..=max_index).contains(&idx) {
                                out.insert(idx, text);
                            }
                        }
                    }
                    Value::String(s) if arr.len() == expected_count => {
                        let mapped_idx = items
                            .and_then(|slice| slice.get(pos).map(|&(i, _)| i))
                            .unwrap_or(min_index + pos);
                        if (min_index..=max_index).contains(&mapped_idx) {
                            out.insert(mapped_idx, sanitize_translation_line(s));
                        }
                    }
                    _ => {}
                }
            }
            return Ok(out);
        }

        if let Value::Object(map) = &val {
            if let Some(Value::Object(inner)) = map.get("translations").or_else(|| map.get("lines"))
            {
                let from_inner = extract_string_keyed_map(inner, min_index, max_index);
                if !from_inner.is_empty() {
                    return Ok(from_inner);
                }
            }
            let from_root = extract_string_keyed_map(map, min_index, max_index);
            if !from_root.is_empty() {
                return Ok(from_root);
            }
            return Err(AppError::user(
                "AI 응답에 번역 목록이 없습니다. 다시 시도해 주세요.",
            ));
        }
    }

    // Streaming salvage for truncated / partially malformed JSON (e.g. MAX_TOKENS cutoff).
    let salvaged = salvage_indexed_objects(raw, min_index, max_index);
    if !salvaged.is_empty() {
        return Ok(salvaged);
    }

    // Last-resort numbered plain-text fallback when a model ignores JSON formatting entirely.
    let expected_count = items.map(|s| s.len()).unwrap_or(max_index - min_index + 1);
    let numbered = salvage_numbered_lines(raw, min_index, max_index);
    if !numbered.is_empty() && numbered.len() * 2 >= expected_count.max(1) {
        return Ok(numbered);
    }

    Err(AppError::user(
        "AI 응답 형식이 올바르지 않습니다. 다시 시도해 주세요.",
    ))
}

#[cfg(test)]
pub(crate) fn parse_translation_response(
    raw: &str,
    expected_len: usize,
) -> AppResult<Vec<Option<String>>> {
    let map = parse_indexed_translations_in_range(raw, 1, expected_len.max(1), None)?;
    if map.is_empty() && expected_len > 0 {
        return Err(AppError::user(
            "AI 응답에서 유효한 번역을 추출하지 못했습니다. 다른 모델로 다시 시도해 주세요.",
        ));
    }
    let mut out = vec![None; expected_len];
    for (idx, text) in map {
        if (1..=expected_len).contains(&idx) {
            out[idx - 1] = Some(text);
        }
    }
    Ok(out)
}

#[cfg(windows)]
fn encode_persisted_ai_config_with<F>(
    config: &PersistedAiConfig,
    protect: F,
) -> AppResult<Vec<u8>>
where
    F: FnOnce(&[u8]) -> Option<Vec<u8>>,
{
    let mut json = serde_json::to_vec(config)?;
    let protected = protect(&json);
    zeroize_bytes(&mut json);
    let Some(cipher) = protected else {
        return Err(AppError::internal(
            "DPAPI encryption failed; refusing to write plaintext AI API keys",
        ));
    };
    let mut out = Vec::with_capacity(AI_BLOB_MAGIC.len() + cipher.len());
    out.extend_from_slice(AI_BLOB_MAGIC);
    out.extend_from_slice(&cipher);
    Ok(out)
}

fn save_persisted_ai_config_locked(data_dir: &Path, config: &PersistedAiConfig) -> AppResult<()> {
    std::fs::create_dir_all(data_dir)?;
    let path = data_dir.join(AI_KEYS_FILE);
    let tmp = data_dir.join(AI_KEYS_TMP_FILE);
    if config.is_empty() {
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(&tmp);
        return Ok(());
    }

    #[cfg(windows)]
    let bytes = encode_persisted_ai_config_with(config, dpapi_protect)?;
    #[cfg(not(windows))]
    let bytes = serde_json::to_vec(config)?;

    if let Err(err) = std::fs::write(&tmp, &bytes) {
        let _ = std::fs::remove_file(&tmp);
        return Err(err.into());
    }
    if let Err(err) = std::fs::rename(&tmp, &path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(err.into());
    }
    Ok(())
}

fn load_persisted_ai_config(data_dir: &Path) -> Option<PersistedAiConfig> {
    let path = data_dir.join(AI_KEYS_FILE);
    let mut raw = std::fs::read(&path).ok()?;
    #[cfg(windows)]
    {
        let cipher = raw.strip_prefix(AI_BLOB_MAGIC)?;
        let mut plain = dpapi_unprotect(cipher)?;
        let parsed = serde_json::from_slice::<PersistedAiConfig>(&plain).ok();
        zeroize_bytes(&mut plain);
        zeroize_bytes(&mut raw);
        parsed
    }
    #[cfg(not(windows))]
    {
        let parsed = serde_json::from_slice::<PersistedAiConfig>(&raw).ok();
        zeroize_bytes(&mut raw);
        parsed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "melodesk-ai-test-{tag}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    async fn spawn_mock_http_server<F>(handler: F) -> (String, tokio::task::JoinHandle<()>)
    where
        F: Fn(String, String) -> (u16, String) + Send + Sync + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handler = Arc::new(handler);
        let task = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let handler = Arc::clone(&handler);
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut tmp = [0u8; 4096];
                    let mut header_end = None;
                    let mut content_length = 0usize;
                    loop {
                        let n = match stream.read(&mut tmp).await {
                            Ok(0) | Err(_) => break,
                            Ok(n) => n,
                        };
                        buf.extend_from_slice(&tmp[..n]);
                        if header_end.is_none() {
                            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                                header_end = Some(pos + 4);
                                let head = String::from_utf8_lossy(&buf[..pos]);
                                for line in head.lines() {
                                    if let Some((k, v)) = line.split_once(':') {
                                        if k.eq_ignore_ascii_case("content-length") {
                                            content_length = v.trim().parse().unwrap_or(0);
                                        }
                                    }
                                }
                            }
                        }
                        if let Some(h_end) = header_end {
                            if buf.len() >= h_end + content_length {
                                break;
                            }
                        }
                    }
                    let Some(h_end) = header_end else {
                        return;
                    };
                    let head = String::from_utf8_lossy(&buf[..h_end]).into_owned();
                    let body = String::from_utf8_lossy(
                        &buf[h_end..buf.len().min(h_end + content_length)],
                    )
                    .into_owned();
                    let (code, resp_body) = handler(head, body);
                    let reason = match code {
                        200 => "OK",
                        400 => "Bad Request",
                        401 => "Unauthorized",
                        429 => "Too Many Requests",
                        _ => "Error",
                    };
                    let resp = format!(
                        "HTTP/1.1 {code} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{resp_body}",
                        resp_body.len()
                    );
                    let _ = stream.write_all(resp.as_bytes()).await;
                    let _ = stream.shutdown().await;
                });
            }
        });
        (format!("http://127.0.0.1:{}", addr.port()), task)
    }

    #[test]
    fn key_masking_never_exposes_middle_or_short_keys() {
        assert_eq!(mask_api_key(""), None);
        assert_eq!(mask_api_key("   "), None);
        assert_eq!(mask_api_key("short"), Some("••••".to_string()));
        assert_eq!(mask_api_key("12345678"), Some("••••".to_string()));
        assert_eq!(
            mask_api_key("sk-proj-secretmiddle9876"),
            Some("sk-…9876".to_string())
        );
    }

    #[test]
    fn custom_base_url_validation_enforces_https_and_loopback_policy() {
        assert_eq!(
            validate_custom_base_url("https://openrouter.ai/api/v1/").unwrap(),
            "https://openrouter.ai/api/v1"
        );
        assert_eq!(
            validate_custom_base_url("http://localhost:11434/v1/").unwrap(),
            "http://localhost:11434/v1"
        );
        assert_eq!(
            validate_custom_base_url("http://127.0.0.1:1234/v1").unwrap(),
            "http://127.0.0.1:1234/v1"
        );
        assert_eq!(
            validate_custom_base_url("http://[::1]:11434/v1").unwrap(),
            "http://[::1]:11434/v1"
        );
        // Remote HTTP must be rejected
        assert!(validate_custom_base_url("http://api.example.com/v1").is_err());
        assert!(validate_custom_base_url("http://192.168.1.50:11434/v1").is_err());
        // Link-local metadata & unspecified blocked
        assert!(validate_custom_base_url("https://169.254.169.254/latest").is_err());
        assert!(validate_custom_base_url("https://0.0.0.0/v1").is_err());
        // Credentials, query, non-http schemes blocked
        assert!(validate_custom_base_url("https://user:pass@api.example.com/v1").is_err());
        assert!(validate_custom_base_url("https://api.example.com/v1?key=abc").is_err());
        assert!(validate_custom_base_url("file:///C:/Windows/win.ini").is_err());
    }

    #[test]
    fn model_id_validation_rejects_path_traversal_and_query_injection() {
        assert!(validate_model_id("gpt-4.1-mini").is_ok());
        assert!(validate_model_id("anthropic/claude-sonnet-4.5").is_ok());
        assert!(validate_model_id("qwen2.5:14b").is_ok());
        assert!(validate_model_id("").is_err());
        assert!(validate_model_id("../admin").is_err());
        assert!(validate_model_id("gemini-2.5-flash?key=bad").is_err());
        assert!(validate_model_id("model with spaces").is_err());
    }

    #[test]
    fn dpapi_round_trip_and_fail_closed_behavior() {
        let dir = temp_dir("dpapi");
        let mgr = AiTranslateManager::new(dir.clone()).unwrap();
        assert!(mgr.summary().selected_provider.is_none());

        let summary = mgr
            .save_provider(SaveAiProviderInput {
                provider: AiProvider::Openai,
                api_key: Some("sk-test-super-secret-abcd".to_string()),
                base_url: None,
                custom_model: Some("gpt-4.1-mini".to_string()),
                select_as_default: true,
                active_model: Some("gpt-4.1-mini".to_string()),
            })
            .unwrap();

        let openai = summary
            .providers
            .iter()
            .find(|p| p.provider == AiProvider::Openai)
            .unwrap();
        assert!(openai.configured);
        assert!(openai.has_api_key);
        assert_eq!(openai.key_hint.as_deref(), Some("sk-…abcd"));

        // Verify disk file is NOT plaintext on Windows and begins with MDKA magic
        let disk_bytes = std::fs::read(dir.join(AI_KEYS_FILE)).unwrap();
        #[cfg(windows)]
        {
            assert!(disk_bytes.starts_with(AI_BLOB_MAGIC));
            let disk_str = String::from_utf8_lossy(&disk_bytes);
            assert!(!disk_str.contains("super-secret"));
            // Fail-closed test: protect returning None must return Err
            let fail = encode_persisted_ai_config_with(&PersistedAiConfig::default(), |_| None);
            assert!(fail.is_err());
        }

        // Reload in a fresh manager instance
        let reloaded = AiTranslateManager::new(dir.clone()).unwrap();
        let reloaded_summary = reloaded.summary();
        assert_eq!(reloaded_summary.selected_provider, Some(AiProvider::Openai));
        assert_eq!(
            reloaded_summary.selected_model.as_deref(),
            Some("gpt-4.1-mini")
        );
        let reloaded_openai = reloaded_summary
            .providers
            .iter()
            .find(|p| p.provider == AiProvider::Openai)
            .unwrap();
        assert_eq!(reloaded_openai.key_hint.as_deref(), Some("sk-…abcd"));

        // Clearing key removes file and resets selection
        let cleared = reloaded
            .save_provider(SaveAiProviderInput {
                provider: AiProvider::Openai,
                api_key: Some(String::new()),
                base_url: None,
                custom_model: Some(String::new()),
                select_as_default: false,
                active_model: None,
            })
            .unwrap();
        assert!(cleared.selected_provider.is_none());
        assert!(!dir.join(AI_KEYS_FILE).exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn translation_json_parser_handles_fences_aliases_and_sanitization() {
        let fenced = "Here is the translation:\n```json\n{\"translations\":[{\"i\":1,\"t\":\"안녕\\n세상\"},{\"i\":2,\"translation\":\"\"},{\"i\":3,\"text\":\"사랑해\"}]}\n```";
        let parsed = parse_translation_response(fenced, 3).unwrap();
        assert_eq!(
            parsed,
            vec![
                Some("안녕 세상".to_string()),
                Some(String::new()),
                Some("사랑해".to_string()),
            ]
        );

        // Bare string array of exact length
        let bare = r#"["첫째 줄", "둘째 줄"]"#;
        assert_eq!(
            parse_translation_response(bare, 2).unwrap(),
            vec![Some("첫째 줄".to_string()), Some("둘째 줄".to_string())]
        );

        // Pure Korean detector
        assert!(is_purely_korean_or_blank("사랑해 너를"));
        assert!(is_purely_korean_or_blank("   "));
        assert!(!is_purely_korean_or_blank("사랑해 baby"));
        assert!(!is_purely_korean_or_blank("Hello world"));
    }

    #[tokio::test]
    async fn openai_and_custom_wire_protocols_repair_and_fallback() {
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_c = Arc::clone(&calls);
        let (base_url, server) = spawn_mock_http_server(move |head, body| {
            if head.starts_with("GET /models") {
                return (
                    200,
                    json!({
                        "data": [
                            { "id": "gpt-4.1-mini" },
                            { "id": "whisper-1" },
                            { "id": "text-embedding-3-small" },
                            { "id": "gpt-5-mini" }
                        ]
                    })
                    .to_string(),
                );
            }
            if head.starts_with("POST /chat/completions") {
                let n = calls_c.fetch_add(1, Ordering::SeqCst);
                let parsed: Value = serde_json::from_str(&body).unwrap();
                // Custom fallback test: reject response_format on call 2
                if parsed.get("model").and_then(Value::as_str) == Some("local-llama")
                    && parsed.get("response_format").is_some()
                {
                    return (
                        400,
                        json!({"error": {"message": "response_format unsupported"}}).to_string(),
                    );
                }
                if parsed.get("model").and_then(Value::as_str) == Some("local-llama") {
                    return (
                        200,
                        json!({
                            "choices": [{
                                "message": {
                                    "content": "{\"translations\":[{\"i\":1,\"t\":\"로컬 번역\"}]}"
                                }
                            }]
                        })
                        .to_string(),
                    );
                }
                // First OpenAI call omits line 2 to exercise automatic repair!
                if n == 0 {
                    return (
                        200,
                        json!({
                            "choices": [{
                                "message": {
                                    "content": "{\"translations\":[{\"i\":1,\"t\":\"첫 번째 줄\"}]}"
                                }
                            }]
                        })
                        .to_string(),
                    );
                }
                // Second call repairs missing line 2
                return (
                    200,
                    json!({
                        "choices": [{
                            "message": {
                                "content": "{\"translations\":[{\"i\":2,\"t\":\"두 번째 줄\"}]}"
                            }
                        }]
                    })
                    .to_string(),
                );
            }
            (404, "{}".to_string())
        })
        .await;

        let dir = temp_dir("openai");
        let mgr = AiTranslateManager::new(dir.clone())
            .unwrap()
            .with_base_url_override(AiProvider::Openai, base_url.clone());

        mgr.save_provider(SaveAiProviderInput {
            provider: AiProvider::Openai,
            api_key: Some("sk-openai-mock-key-1234".to_string()),
            base_url: None,
            custom_model: None,
            select_as_default: true,
            active_model: Some("gpt-4.1-mini".to_string()),
        })
        .unwrap();

        // Test model list filtering (whisper-1 and text-embedding-3-small excluded)
        let test_res = mgr
            .test_provider(TestAiProviderInput {
                provider: AiProvider::Openai,
                api_key: None,
                base_url: None,
            })
            .await
            .unwrap();
        assert_eq!(test_res.models, vec!["gpt-4.1-mini", "gpt-5-mini"]);

        // Test full-song translation + missing-line repair + blank line preservation
        let tr = mgr
            .translate_lyrics(TranslateLyricsInput {
                provider: AiProvider::Openai,
                model: "gpt-4.1-mini".to_string(),
                title: "Test Song".to_string(),
                artist: "Test Artist".to_string(),
                lines: vec![
                    "First line".to_string(),
                    "Second line".to_string(),
                    "".to_string(),
                ],
                request_id: Some("req-openai-1".to_string()),
            })
            .await
            .unwrap();
        assert_eq!(tr.translations, vec!["첫 번째 줄", "두 번째 줄", ""]);

        // Test Custom provider loopback URL with no API key + 400 response_format fallback
        mgr.save_provider(SaveAiProviderInput {
            provider: AiProvider::Custom,
            api_key: None,
            base_url: Some(base_url),
            custom_model: Some("local-llama".to_string()),
            select_as_default: false,
            active_model: None,
        })
        .unwrap();
        let custom_tr = mgr
            .translate_lyrics(TranslateLyricsInput {
                provider: AiProvider::Custom,
                model: "local-llama".to_string(),
                title: "Local".to_string(),
                artist: "Artist".to_string(),
                lines: vec!["Hello".to_string()],
                request_id: None,
            })
            .await
            .unwrap();
        assert_eq!(custom_tr.translations, vec!["로컬 번역"]);

        server.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn anthropic_and_gemini_wire_protocols_verify_headers_and_thought_filtering() {
        let (base_url, server) = spawn_mock_http_server(move |head, _body| {
            let lower = head.to_ascii_lowercase();
            if head.starts_with("POST /messages") {
                if !lower.contains("x-api-key: sk-ant-mock-9999")
                    || !lower.contains("anthropic-version: 2023-06-01")
                {
                    return (401, json!({"error":{"message":"missing header"}}).to_string());
                }
                return (
                    200,
                    json!({
                        "content": [{
                            "type": "text",
                            "text": "```json\n{\"translations\":[{\"i\":1,\"t\":\"클로드 번역\"}]}\n```"
                        }]
                    })
                    .to_string(),
                );
            }
            if head.starts_with("POST /models/gemini-2.5-flash:generateContent") {
                if !lower.contains("x-goog-api-key: aiza-mock-8888") {
                    return (401, json!({"error":{"message":"missing goog key"}}).to_string());
                }
                return (
                    200,
                    json!({
                        "candidates": [{
                            "content": {
                                "parts": [
                                    { "thought": true, "text": "internal chain of thought" },
                                    { "text": "{\"translations\":[{\"i\":1,\"t\":\"제미나이 번역\"}]}" }
                                ]
                            }
                        }]
                    })
                    .to_string(),
                );
            }
            if head.starts_with("GET /models?pageSize=100") {
                return (
                    200,
                    json!({
                        "models": [
                            { "name": "models/gemini-2.5-flash", "supportedGenerationMethods": ["generateContent"] },
                            { "name": "models/text-embedding-004", "supportedGenerationMethods": ["embedContent"] },
                            { "name": "models/gemini-2.5-flash-tts", "supportedGenerationMethods": ["generateContent"] }
                        ]
                    })
                    .to_string(),
                );
            }
            (404, "{}".to_string())
        })
        .await;

        let dir = temp_dir("ant-gem");
        let mgr = AiTranslateManager::new(dir.clone())
            .unwrap()
            .with_base_url_override(AiProvider::Anthropic, base_url.clone())
            .with_base_url_override(AiProvider::Gemini, base_url);

        mgr.save_provider(SaveAiProviderInput {
            provider: AiProvider::Anthropic,
            api_key: Some("sk-ant-mock-9999".to_string()),
            base_url: None,
            custom_model: None,
            select_as_default: false,
            active_model: None,
        })
        .unwrap();
        mgr.save_provider(SaveAiProviderInput {
            provider: AiProvider::Gemini,
            api_key: Some("AIza-mock-8888".to_string()),
            base_url: None,
            custom_model: None,
            select_as_default: false,
            active_model: None,
        })
        .unwrap();

        let ant = mgr
            .translate_lyrics(TranslateLyricsInput {
                provider: AiProvider::Anthropic,
                model: "claude-sonnet-4-5".to_string(),
                title: "Song".to_string(),
                artist: "Artist".to_string(),
                lines: vec!["Shine bright".to_string()],
                request_id: None,
            })
            .await
            .unwrap();
        assert_eq!(ant.translations, vec!["클로드 번역"]);

        let gem_models = mgr
            .test_provider(TestAiProviderInput {
                provider: AiProvider::Gemini,
                api_key: None,
                base_url: None,
            })
            .await
            .unwrap();
        assert_eq!(gem_models.models, vec!["gemini-2.5-flash"]);

        let gem = mgr
            .translate_lyrics(TranslateLyricsInput {
                provider: AiProvider::Gemini,
                model: "models/gemini-2.5-flash".to_string(),
                title: "Song".to_string(),
                artist: "Artist".to_string(),
                lines: vec!["Shine bright".to_string()],
                request_id: None,
            })
            .await
            .unwrap();
        assert_eq!(gem.translations, vec!["제미나이 번역"]);

        server.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn cancellation_aborts_in_flight_translation() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            if let Ok((_stream, _)) = listener.accept().await {
                tokio::time::sleep(Duration::from_secs(30)).await;
            }
        });

        let dir = temp_dir("cancel");
        let mgr = AiTranslateManager::new(dir.clone())
            .unwrap()
            .with_base_url_override(AiProvider::Openai, format!("http://127.0.0.1:{port}"));
        mgr.save_provider(SaveAiProviderInput {
            provider: AiProvider::Openai,
            api_key: Some("sk-cancel-test-1234".to_string()),
            base_url: None,
            custom_model: None,
            select_as_default: true,
            active_model: Some("gpt-4.1-mini".to_string()),
        })
        .unwrap();

        let mgr_c = mgr.clone();
        let cancel_task = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(60)).await;
            assert!(mgr_c.cancel_translation("req-cancel-1"));
        });

        let err = mgr
            .translate_lyrics(TranslateLyricsInput {
                provider: AiProvider::Openai,
                model: "gpt-4.1-mini".to_string(),
                title: "Slow".to_string(),
                artist: "Artist".to_string(),
                lines: vec!["Hold on".to_string()],
                request_id: Some("req-cancel-1".to_string()),
            })
            .await
            .unwrap_err();
        assert_eq!(err.user_message(), "번역이 취소되었습니다.");

        cancel_task.await.unwrap();
        server.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn resilient_parser_handles_malformed_truncated_map_double_encoded_and_numbered_outputs() {
        // 1. Raw unescaped newline inside JSON string + trailing comma
        let raw_nl = "{\"translations\":[{\"i\":1,\"t\":\"안녕\n세상\"},{\"i\":2,\"t\":\"반가워\",},]}";
        assert_eq!(
            parse_translation_response(raw_nl, 2).unwrap(),
            vec![Some("안녕 세상".to_string()), Some("반가워".to_string())]
        );

        // 2. Map-keyed {"1": "...", "2": "..."}
        let map_json = r#"{"1": "첫째 줄", "2": "둘째 줄"}"#;
        assert_eq!(
            parse_translation_response(map_json, 2).unwrap(),
            vec![Some("첫째 줄".to_string()), Some("둘째 줄".to_string())]
        );

        // 3. Double-encoded JSON string
        let double_encoded = r#""{\"translations\":[{\"i\":1,\"t\":\"이중 인코딩\"}]}""#;
        assert_eq!(
            parse_translation_response(double_encoded, 1).unwrap(),
            vec![Some("이중 인코딩".to_string())]
        );

        // 4. Truncated MAX_TOKENS JSON salvaged cleanly (line 1-2 recovered, line 3 left None for repair)
        let truncated = "{\"translations\":[{\"i\":1,\"t\":\"첫 줄\"},{\"i\":2,\"t\":\"둘째 줄\"},{\"i\":3,\"t\":\"잘린";
        assert_eq!(
            parse_translation_response(truncated, 3).unwrap(),
            vec![Some("첫 줄".to_string()), Some("둘째 줄".to_string()), None]
        );

        // 5. Plain numbered lines fallback
        let numbered = "1. 밤하늘에 녹아드는 목소리\n2. 맑고 무색투명하게\n";
        assert_eq!(
            parse_translation_response(numbered, 2).unwrap(),
            vec![
                Some("밤하늘에 녹아드는 목소리".to_string()),
                Some("맑고 무색투명하게".to_string()),
            ]
        );

        // 6. Gemini empty-candidate finishReason diagnostics
        let recit = gemini_empty_response_error(&json!({
            "candidates": [{ "finishReason": "RECITATION" }]
        }));
        assert!(recit.user_message().contains("Recitation"));
        let safety = gemini_empty_response_error(&json!({
            "promptFeedback": { "blockReason": "SAFETY" }
        }));
        assert!(safety.user_message().contains("안전 정책"));
    }

    #[tokio::test]
    async fn gemini_3_sends_response_schema_omits_temperature_and_recovers_truncated_chunks() {
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_c = Arc::clone(&calls);
        let (base_url, server) = spawn_mock_http_server(move |head, body| {
            if head.starts_with("POST /models/gemini-3.5-flash-lite:generateContent") {
                let parsed: Value = serde_json::from_str(&body).unwrap();
                let gen_cfg = parsed.get("generationConfig").unwrap();
                // Gemini 3.x must omit temperature and include responseSchema on first attempt
                assert!(
                    gen_cfg.get("temperature").is_none(),
                    "gemini-3 model must not send temperature"
                );
                let n = calls_c.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    assert!(gen_cfg.get("responseSchema").is_some());
                    // Simulate schema 400 fallback on first call
                    return (
                        400,
                        json!({"error":{"message":"responseSchema not supported"}}).to_string(),
                    );
                }
                if n == 1 {
                    assert!(gen_cfg.get("responseSchema").is_none());
                    // Simulate truncated MAX_TOKENS JSON missing line 2!
                    return (
                        200,
                        json!({
                            "candidates": [{
                                "finishReason": "MAX_TOKENS",
                                "content": {
                                    "parts": [{
                                        "text": "{\"translations\":[{\"i\":1,\"t\":\"맑고 투명하게\"},{\"i\":2,\"t\":\"잘림"
                                    }]
                                }
                            }]
                        })
                        .to_string(),
                    );
                }
                // Repair call fills line 2 cleanly
                return (
                    200,
                    json!({
                        "candidates": [{
                            "finishReason": "STOP",
                            "content": {
                                "parts": [{
                                    "text": "{\"translations\":[{\"i\":2,\"t\":\"조용히 울려 퍼져\"}]}"
                                }]
                            }
                        }]
                    })
                    .to_string(),
                );
            }
            (404, "{}".to_string())
        })
        .await;

        let dir = temp_dir("gemini3");
        let mgr = AiTranslateManager::new(dir.clone())
            .unwrap()
            .with_base_url_override(AiProvider::Gemini, base_url);
        mgr.save_provider(SaveAiProviderInput {
            provider: AiProvider::Gemini,
            api_key: Some("AIza-gemini3-mock-9999".to_string()),
            base_url: None,
            custom_model: Some("gemini-3.5-flash-lite".to_string()),
            select_as_default: true,
            active_model: Some("gemini-3.5-flash-lite".to_string()),
        })
        .unwrap();

        let tr = mgr
            .translate_lyrics(TranslateLyricsInput {
                provider: AiProvider::Gemini,
                model: "gemini-3.5-flash-lite".to_string(),
                title: "Amagaras".to_string(),
                artist: "Artist".to_string(),
                lines: vec![
                    "澄んだ 無色透明で".to_string(),
                    "静かに響く".to_string(),
                ],
                request_id: None,
            })
            .await
            .unwrap();

        assert_eq!(tr.translations, vec!["맑고 투명하게", "조용히 울려 퍼져"]);
        server.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn long_song_is_chunked_into_50_line_batches() {
        let batch_count = Arc::new(AtomicUsize::new(0));
        let batch_count_c = Arc::clone(&batch_count);
        let (base_url, server) = spawn_mock_http_server(move |head, body| {
            if head.starts_with("POST /models/gemini-2.5-flash:generateContent") {
                batch_count_c.fetch_add(1, Ordering::SeqCst);
                let parsed: Value = serde_json::from_str(&body).unwrap();
                let user_text = parsed["contents"][0]["parts"][0]["text"].as_str().unwrap();
                let json_start = user_text.find('[').unwrap();
                let items: Vec<Value> = serde_json::from_str(&user_text[json_start..]).unwrap();
                let translations: Vec<Value> = items
                    .iter()
                    .map(|it| {
                        let idx = it["i"].as_u64().unwrap();
                        json!({ "i": idx, "t": format!("한국어 {idx}") })
                    })
                    .collect();
                return (
                    200,
                    json!({
                        "candidates": [{
                            "content": {
                                "parts": [{ "text": json!({ "translations": translations }).to_string() }]
                            }
                        }]
                    })
                    .to_string(),
                );
            }
            (404, "{}".to_string())
        })
        .await;

        let dir = temp_dir("chunking");
        let mgr = AiTranslateManager::new(dir.clone())
            .unwrap()
            .with_base_url_override(AiProvider::Gemini, base_url);
        mgr.save_provider(SaveAiProviderInput {
            provider: AiProvider::Gemini,
            api_key: Some("AIza-chunk-mock-1234".to_string()),
            base_url: None,
            custom_model: None,
            select_as_default: true,
            active_model: Some("gemini-2.5-flash".to_string()),
        })
        .unwrap();

        let lines: Vec<String> = (1..=65).map(|i| format!("English line {i}")).collect();
        let tr = mgr
            .translate_lyrics(TranslateLyricsInput {
                provider: AiProvider::Gemini,
                model: "gemini-2.5-flash".to_string(),
                title: "Long Song".to_string(),
                artist: "Artist".to_string(),
                lines,
                request_id: None,
            })
            .await
            .unwrap();

        assert_eq!(batch_count.load(Ordering::SeqCst), 2);
        assert_eq!(tr.translations.len(), 65);
        assert_eq!(tr.translations[0], "한국어 1");
        assert_eq!(tr.translations[49], "한국어 50");
        assert_eq!(tr.translations[64], "한국어 65");

        server.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }
}

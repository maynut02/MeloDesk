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
const TRANSLATE_CHUNK_LINES: usize = 80;
const CONTEXT_TAIL_LINES: usize = 4;
const MAX_GLOSSARY_ENTRIES: usize = 12;
const REPAIR_CONTEXT_RADIUS: usize = 2;
const MAX_REPAIR_BATCH_LINES: usize = 30;
const MAX_LINE_CHARS: usize = 1_000;
const MAX_TRANSLATION_CHARS: usize = 1_000;
const MAX_TONE_CHARS: usize = 200;
const MAX_FETCHED_MODELS: usize = 120;
const MAX_RESPONSE_BYTES: usize = 2 * 1024 * 1024;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const TEST_TIMEOUT: Duration = Duration::from_secs(20);
const TRANSLATE_TIMEOUT: Duration = Duration::from_secs(90);

fn style_instruction(style: TranslationStyle) -> &'static str {
    match style {
        TranslationStyle::Natural => {
            "Translation Style (자연스러운 의역): Craft lyrical, natural, emotionally resonant Korean phrasing that captures subtext and rhythm instead of stiff literal translation, while staying true to the original meaning and imagery."
        }
        TranslationStyle::Faithful => {
            "Translation Style (원문 충실): Stay close to the original wording, imagery, and nuance with minimal embellishment or omission, while keeping the Korean natural and grammatical."
        }
    }
}

fn speech_level_instruction(speech_level: SpeechLevel) -> &'static str {
    match speech_level {
        SpeechLevel::Auto => {
            "Speech Level (자동 · 한 곡 한 말투 엄수): Before translating line 1, commit to STRICTLY ONE Korean speech level—either 반말(해체: ~해, ~어, ~아, ~야, ~거야, ~지) OR 해요체(~해요, ~어요, ~아요, ~예요, ~거예요)—and state it explicitly in \"tone\" (must include \"반말\" or \"해요체\").\n\
- For Japanese lyrics: match the original register! If the Japanese lyrics use plain/casual form (だ, んだ, たい, ない, だよ, ぜ, ねぇ, じゃん) without polite です/ます, you MUST use consistent 반말 throughout (translate 〜んだ/〜のだ as ~거야/~어/~았어, NEVER ~거예요/~었어요). Use 해요체 ONLY when the Japanese lyrics themselves use polite です/ます or clearly address the listener politely.\n\
- For English or other lyrics: default to consistent 반말 for pop/rock/indie/intimate lyrics unless the song is clearly polite/formal.\n\
- CRITICAL: NEVER mix 반말 endings (~어, ~아, ~해, ~야, ~지, ~거야) and 해요체 endings (~요, ~거예요, ~었어요) across non-quoted lines in the same song!"
        }
        SpeechLevel::Casual => {
            "Speech Level (반말 고정): Consistently use natural casual Korean (반말: ~해, ~어, ~아, ~야, ~지, ~거야) across the ENTIRE song. NEVER use 해요체 (~요, ~거예요, ~었어요) or 합니다체 (~습니다/ㅂ니다) on non-quoted lines."
        }
        SpeechLevel::Polite => {
            "Speech Level (해요체 고정): Consistently use natural polite Korean (해요체: ~해요, ~어요, ~아요, ~예요, ~거예요, ~죠) across the ENTIRE song. NEVER use 반말 endings (~해, ~어, ~아, ~야, ~지, ~거야) on non-quoted lines."
        }
    }
}

fn build_system_prompt(options: AiTranslationOptions) -> String {
    format!(
        "\
You are a professional song lyric translator specializing in natural, poetic Korean (한국어) subtitle translations.\n\
Translate the provided song lyrics line-by-line into natural Korean that preserves the song's emotion, nuance, vocal layers, and flow.\n\
{style}\n\
{speech}\n\
Rules:\n\
1. Translate ONLY into natural Korean (한국어). NEVER copy original Japanese, Chinese, or English lyric phrases verbatim as the translation—even short lines (e.g. \"それでいい\" -> \"그걸로 됐어\", \"Somewhere in the noise\" -> \"소음 속 어딘가에서\") must be translated into Korean.\n\
2. Return ONLY a valid JSON object with the exact structure: {{\"tone\":\"<short Korean note on voice, mood, and speech level>\",\"translations\":[{{\"i\":1,\"t\":\"...\"}}, ...]}}. Decide \"tone\" FIRST before translating line 1.\n\
3. Include every requested input index `i` from the target Lines list exactly once, in ascending order. NEVER output read-only context or glossary lines.\n\
4. Keep each translation concise and natural as a single subtitle line with no newline characters.\n\
5. Parentheses & Backing Vocals (CRITICAL): Preserve parentheses/brackets ((...), [...], 「...」, 『...』) and ALWAYS translate meaningful phrases inside them.\n\
   - Whole-line parenthetical: \"(Starts right now)\" -> \"(바로 지금 시작돼)\"\n\
   - Main + backing/counter vocal on one line: \"As I'd like them to be (Last time)\" -> \"내가 바라는 대로 (마지막으로)\"\n\
   - Cross-line parenthetical counter-melody:\n\
     \"Just as startings and endings (Meeting you for the)\" -> \"시작과 끝이 그렇듯 (너를 만나는)\"\n\
     \"Never quite complete (First time)\" -> \"결코 완전히 채워지지 않아 (처음으로)\"\n\
   - ONLY omit a parenthetical if its ENTIRE inner text is a pure non-lexical vocalization (e.g. \"(Ooh)\", \"(Yeah)\", \"(Ah-ah)\"). Any meaningful phrase (e.g. \"(Last time)\", \"(First time)\", \"(Yeah I know now)\", \"(Where I'll go now)\", \"(I-I'm)\") MUST be translated inside matching parentheses.\n\
6. Enjambment (Cross-Line Sentences): Read surrounding lines together before translating. When one sentence or parenthetical phrase spans multiple lines, translate the full thought naturally and map each clause cleanly to its corresponding line—do not prematurely cut off meaning or duplicate clauses across lines.\n\
7. Intentional Repetition: Preserve deliberate lyric repetitions (e.g. \"Imply, imply, imply (Where I'll go now)\" -> \"뜻하는 대로, 뜻하는 대로, 뜻하는 대로 (이제 어디로 갈지)\") instead of dropping repeated words.\n\
8. Pure Korean / Non-Lexical Lines: If an ENTIRE line is already purely Korean, a structural section tag (e.g. \"[Chorus]\", \"[Verse 1]\"), or purely a non-lexical vocalization (e.g. \"Oh\", \"Ooh\", \"Ah-ah\", \"Yeah\", \"La la la\", \"Hmm\") with no meaningful phrase, set \"t\" to \"\".\n\
9. Translate repeated chorus and hook lines identically throughout the song (and follow any recurring-line glossary if provided).\n\
10. Output ONLY the raw JSON object without markdown fences, notes, or explanations.",
        style = style_instruction(options.style),
        speech = speech_level_instruction(options.speech_level),
    )
}

fn build_repair_system_prompt(options: AiTranslationOptions) -> String {
    format!(
        "\
You are a professional song lyric translator fixing specific missing or defective Korean (한국어) lyric translations.\n\
{style}\n\
{speech}\n\
Rules:\n\
1. Return ONLY a valid JSON object: {{\"translations\":[{{\"i\":<index>,\"t\":\"...\"}}, ...]}}.\n\
2. Include ONLY the exact target indices `i` listed in `Targets`. Use `Context` lines strictly for surrounding meaning, enjambment, and tone—do NOT include context-only indices in the output.\n\
3. Pay close attention to each item's `issue`:\n\
   - `dropped_parenthetical`: The source has a meaningful parenthetical backing vocal/response (e.g. `main (Last time)`). Translate BOTH the main line AND the phrase inside parentheses, keeping the matching parentheses.\n\
   - `untranslated`: The previous output left foreign lyrics untranslated. Translate the line completely into natural Korean (containing Hangul); NEVER copy the source text verbatim (e.g. \"それでいい\" -> \"그걸로 됐어\", \"Somewhere in the noise\" -> \"소음 속 어딘가에서\").\n\
   - `speech_level_casual`: Rewrite ONLY the ending/register of `previous` into natural casual Korean 반말 (~어, ~아, ~해, ~야, ~거야, ~지) while preserving the meaning and any parentheses. NEVER end with ~요 or ~니다.\n\
   - `speech_level_polite`: Rewrite ONLY the ending/register of `previous` into natural polite Korean 해요체 (~어요, ~아요, ~해요, ~예요, ~거예요, ~죠) while preserving the meaning and any parentheses.\n\
   - `empty` or `missing`: Provide a complete, natural single-line Korean translation (set \"\" ONLY if the entire line is already purely Korean, a section tag, or a pure non-lexical vocalization like \"Ah-ah\").\n\
4. Keep each translation a single natural Korean subtitle line with no newline characters, matching the song's established tone.\n\
5. Output ONLY raw JSON without markdown fences or commentary.",
        style = style_instruction(options.style),
        speech = speech_level_instruction(options.speech_level),
    )
}

fn build_polish_system_prompt(options: AiTranslationOptions) -> String {
    format!(
        "\
You are a senior Korean (한국어) song lyric editor performing a Stage-2 polish pass on draft lyric translations.\n\
You will receive each line's original lyric (`src`) and its Stage-1 Korean translation (`draft`).\n\
{style}\n\
{speech}\n\
Editing Priorities:\n\
1. Refine stiff, awkward, or overly literal Korean into smooth, natural, emotionally resonant lyrics while preserving the exact meaning of `src`.\n\
2. Unify speaker voice and speech level consistently across all lines—eliminate any accidental mixing of 반말 and 해요체.\n\
3. Smooth cross-line enjambment so multi-line sentences and counter-vocals flow naturally from one line to the next.\n\
4. STRICTLY preserve every meaningful parenthetical backing vocal/response (`(...)`, `[...]`, `「...」`) and intentional repetition from `src`. Never strip outer parentheses or omit meaningful parenthetical phrases.\n\
5. Ensure repeated chorus/hook lines use the exact same polished Korean wording.\n\
6. Keep pure Korean lines, section tags, and pure non-lexical vocalizations as \"\".\n\
7. Return ONLY a valid JSON object: {{\"tone\":\"<refined tone note>\",\"translations\":[{{\"i\":<index>,\"t\":\"...\"}}, ...]}} containing every requested index `i` in ascending order, with no newline characters, markdown fences, or explanations.",
        style = style_instruction(options.style),
        speech = speech_level_instruction(options.speech_level),
    )
}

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

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TranslationStyle {
    #[default]
    Natural,
    Faithful,
}

impl TranslationStyle {
    fn primary_temperature(self) -> f64 {
        match self {
            Self::Natural => 0.35,
            Self::Faithful => 0.25,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SpeechLevel {
    #[default]
    Auto,
    Casual,
    Polite,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiTranslationOptions {
    #[serde(default)]
    pub style: TranslationStyle,
    #[serde(default)]
    pub speech_level: SpeechLevel,
    #[serde(default)]
    pub polish: bool,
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
    #[serde(default)]
    options: AiTranslationOptions,
}

impl PersistedAiConfig {
    fn is_empty(&self) -> bool {
        self.selected_provider.is_none()
            && self.selected_model.is_none()
            && self.options == AiTranslationOptions::default()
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
    pub fetched_models: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AiConfigSummary {
    pub providers: Vec<AiProviderSummary>,
    pub selected_provider: Option<AiProvider>,
    pub selected_model: Option<String>,
    pub options: AiTranslationOptions,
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
    /// Optional model list fetched during connection test before saving.
    #[serde(default)]
    pub fetched_models: Option<Vec<String>>,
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
    #[serde(default)]
    pub options: Option<AiTranslationOptions>,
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

        let validated_fetched_models = input.fetched_models.map(|models| {
            let mut seen = HashSet::new();
            let mut out = Vec::new();
            for raw in models {
                let normalized = normalize_model_id(input.provider, raw.trim());
                if normalized.is_empty() || validate_model_id(&normalized).is_err() {
                    continue;
                }
                if seen.insert(normalized.clone()) {
                    out.push(normalized);
                    if out.len() >= MAX_FETCHED_MODELS {
                        break;
                    }
                }
            }
            out
        });

        let _persist_guard = self.persist_lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut next = self
            .config
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();

        let entry = next.providers.entry(input.provider).or_default();
        let mut credentials_changed = false;
        let mut base_url_changed = false;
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
                base_url_changed = true;
            }
        }
        if let Some(new_custom_model) = validated_custom_model {
            entry.custom_model = new_custom_model;
        }

        let entry_configured = entry.is_configured(input.provider);
        if credentials_changed && !entry_configured {
            entry.fetched_models.clear();
        } else if let Some(models) = validated_fetched_models {
            if entry_configured {
                entry.fetched_models = models;
            }
        } else if base_url_changed {
            entry.fetched_models.clear();
        }

        let entry_fallback_model = validated_active_model
            .or_else(|| entry.custom_model.clone())
            .or_else(|| entry.fetched_models.first().cloned());

        if entry_configured && (input.select_as_default || next.selected_provider.is_none()) {
            let switching_provider = next.selected_provider != Some(input.provider);
            next.selected_provider = Some(input.provider);
            if let Some(model) = entry_fallback_model {
                next.selected_model = Some(model);
            } else if switching_provider {
                next.selected_model = None;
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

    pub fn set_options(&self, options: AiTranslationOptions) -> AppResult<AiConfigSummary> {
        let _persist_guard = self.persist_lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut next = self
            .config
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        next.options = options;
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
                if next.selected_provider == Some(input.provider)
                    && next
                        .selected_model
                        .as_deref()
                        .is_none_or(|m| m.trim().is_empty())
                {
                    next.selected_model = entry.fetched_models.first().cloned();
                }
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

        let options = input.options.unwrap_or_else(|| {
            self.config
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .options
        });

        let endpoint = AiEndpoint {
            http: &self.http,
            provider: input.provider,
            base_url: &base_url,
            api_key: &api_key,
            model: &model,
        };
        let work = translate_full_song(&endpoint, &title, &artist, &lines, options);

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
                fetched_models,
            }
        })
        .collect();

    AiConfigSummary {
        providers,
        selected_provider: config.selected_provider,
        selected_model: config.selected_model.clone(),
        options: config.options,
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
    let estimated = (line_count as u32).saturating_mul(65).saturating_add(768);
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

fn is_cjk_or_kana_char(ch: char) -> bool {
    matches!(
        ch as u32,
        0x3040..=0x30FF | 0x31F0..=0x31FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF
    )
}

fn bracket_close_for(open: char) -> Option<char> {
    match open {
        '(' => Some(')'),
        '（' => Some('）'),
        '[' => Some(']'),
        '「' => Some('」'),
        '『' => Some('』'),
        _ => None,
    }
}

fn is_structural_tag(inner: &str) -> bool {
    let norm: String = inner
        .trim()
        .to_ascii_lowercase()
        .chars()
        .map(|c| if c == '-' || c == '_' || c == ':' { ' ' } else { c })
        .collect();
    let trimmed = norm.trim();
    if trimmed.is_empty() {
        return true;
    }
    if matches!(
        trimmed,
        "x2" | "x3" | "x4" | "2x" | "3x" | "4x" | "간주" | "전주" | "후주"
    ) {
        return true;
    }
    let keywords = [
        "verse",
        "chorus",
        "pre chorus",
        "post chorus",
        "bridge",
        "intro",
        "outro",
        "hook",
        "interlude",
        "instrumental",
        "solo",
        "guitar solo",
        "piano solo",
        "refrain",
        "coda",
        "break",
        "breakdown",
        "drop",
        "rap",
        "spoken",
    ];
    for kw in keywords {
        if let Some(rest) = trimmed.strip_prefix(kw) {
            let tail = rest.trim();
            if tail.is_empty()
                || tail
                    .chars()
                    .all(|c| c.is_ascii_digit() || c.is_whitespace() || c == '#' || c == 'x')
            {
                return true;
            }
        }
    }
    false
}

fn is_pure_non_lexical_vocalization(text: &str) -> bool {
    let mut tokens = Vec::new();
    let mut current = String::new();
    for ch in text.chars() {
        if ch.is_alphabetic() || ch == '\'' || ch == 'ー' {
            for lc in ch.to_lowercase() {
                current.push(lc);
            }
        } else if !current.is_empty() {
            tokens.push(std::mem::take(&mut current));
        }
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    if tokens.is_empty() {
        return false;
    }
    tokens.iter().all(|tok| {
        matches!(
            tok.as_str(),
            "o" | "oh"
                | "ooh"
                | "oooh"
                | "ooo"
                | "ohh"
                | "ah"
                | "aah"
                | "aaah"
                | "ahh"
                | "ha"
                | "hah"
                | "haha"
                | "hahaha"
                | "he"
                | "hey"
                | "eh"
                | "uh"
                | "uhh"
                | "um"
                | "mm"
                | "mmm"
                | "hm"
                | "hmm"
                | "hmmm"
                | "yeah"
                | "yea"
                | "ya"
                | "yah"
                | "yeh"
                | "yo"
                | "woah"
                | "whoa"
                | "wo"
                | "woo"
                | "wooo"
                | "la"
                | "lala"
                | "lalala"
                | "na"
                | "nana"
                | "nanana"
                | "da"
                | "dada"
                | "dadada"
                | "du"
                | "ba"
                | "pa"
                | "ra"
                | "sha"
                | "do"
                | "doo"
                | "ay"
                | "ayy"
                | "ayyy"
                | "ee"
                | "ow"
                | "aw"
                | "aww"
                | "hu"
                | "huh"
                | "おー"
                | "あー"
                | "らら"
                | "ららら"
                | "ララ"
                | "ラララ"
                | "なー"
                | "うー"
                | "ふー"
                | "えー"
        )
    })
}

fn matching_outer_bracket(text: &str) -> Option<(char, char)> {
    let trimmed = text.trim();
    let mut chars = trimmed.char_indices();
    let (_, first) = chars.next()?;
    let close = bracket_close_for(first)?;
    let last = trimmed.chars().last()?;
    if last != close {
        return None;
    }
    let mut depth = 0usize;
    let total_bytes = trimmed.len();
    for (byte_idx, ch) in trimmed.char_indices() {
        if ch == first {
            depth += 1;
        } else if ch == close {
            depth = depth.saturating_sub(1);
            let at_end = byte_idx + ch.len_utf8() == total_bytes;
            if depth == 0 && !at_end {
                return None;
            }
        }
    }
    if depth != 0 {
        return None;
    }
    let inner = &trimmed[first.len_utf8()..trimmed.len() - close.len_utf8()];
    if is_structural_tag(inner) {
        return None;
    }
    Some((first, close))
}

fn is_non_translatable_line(text: &str) -> bool {
    let trimmed = text.trim();
    if is_purely_korean_or_blank(trimmed) {
        return true;
    }
    if !trimmed.chars().any(char::is_alphabetic) {
        return true;
    }
    if is_pure_non_lexical_vocalization(trimmed) {
        return true;
    }
    if let Some(first) = trimmed.chars().next() {
        if let Some(close) = bracket_close_for(first) {
            if trimmed.ends_with(close) && trimmed.len() > first.len_utf8() + close.len_utf8() {
                let inner = &trimmed[first.len_utf8()..trimmed.len() - close.len_utf8()];
                if is_structural_tag(inner) {
                    return true;
                }
            }
        }
    }
    false
}

fn restore_outer_brackets(source: &str, translation: &str) -> String {
    let trimmed = translation.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let Some((open, close)) = matching_outer_bracket(source) else {
        return trimmed.to_string();
    };
    if matching_outer_bracket(trimmed).is_some() {
        return trimmed.to_string();
    }
    let inner = trimmed
        .strip_prefix(open)
        .unwrap_or(trimmed)
        .strip_suffix(close)
        .unwrap_or(trimmed)
        .trim();
    if inner.is_empty() {
        return String::new();
    }
    clamp_chars(&format!("{open}{inner}{close}"), MAX_TRANSLATION_CHARS)
}

fn extract_bracketed_segments(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut current_pair: Option<(char, char, usize, usize)> = None;
    for (byte_idx, ch) in text.char_indices() {
        if let Some((open, close, start_inner, mut depth)) = current_pair {
            if ch == open {
                depth += 1;
                current_pair = Some((open, close, start_inner, depth));
            } else if ch == close {
                depth -= 1;
                if depth == 0 {
                    out.push(&text[start_inner..byte_idx]);
                    current_pair = None;
                } else {
                    current_pair = Some((open, close, start_inner, depth));
                }
            }
        } else if let Some(close) = bracket_close_for(ch) {
            if matches!(ch, '(' | '（' | '[') {
                current_pair = Some((ch, close, byte_idx + ch.len_utf8(), 1));
            }
        }
    }
    out
}

fn has_meaningful_parenthetical(source: &str) -> bool {
    if matching_outer_bracket(source).is_some() {
        return false;
    }
    extract_bracketed_segments(source)
        .into_iter()
        .any(|seg| !is_structural_tag(seg) && !is_non_translatable_line(seg))
}

fn contains_any_bracket(text: &str) -> bool {
    text.chars()
        .any(|c| matches!(c, '(' | ')' | '（' | '）' | '[' | ']' | '「' | '」' | '『' | '』'))
}

fn is_untranslated_foreign_line(source: &str, translation: &str) -> bool {
    let tr = translation.trim();
    if tr.is_empty() || tr.chars().any(is_hangul_char) || is_non_translatable_line(source) {
        return false;
    }
    let mut cjk_kana = 0usize;
    let mut other_alpha = 0usize;
    for ch in source.chars() {
        if is_hangul_char(ch) {
            continue;
        }
        if is_cjk_or_kana_char(ch) {
            cjk_kana += 1;
        } else if ch.is_alphabetic() {
            other_alpha += 1;
        }
    }
    if cjk_kana >= 2 {
        return true;
    }
    other_alpha >= 12 && source.split_whitespace().count() >= 3
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DetectedSpeechLevel {
    Casual,
    Polite,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RepairReason {
    Missing,
    Empty,
    DroppedParenthetical,
    Untranslated,
    SpeechLevelMismatch(DetectedSpeechLevel),
}

impl RepairReason {
    fn tag(self) -> &'static str {
        match self {
            Self::Missing => "missing",
            Self::Empty => "empty",
            Self::DroppedParenthetical => "dropped_parenthetical",
            Self::Untranslated => "untranslated",
            Self::SpeechLevelMismatch(DetectedSpeechLevel::Casual) => "speech_level_casual",
            Self::SpeechLevelMismatch(DetectedSpeechLevel::Polite) => "speech_level_polite",
        }
    }
}

fn hangul_jongseong(ch: char) -> Option<u32> {
    let cp = ch as u32;
    if (0xAC00..=0xD7A3).contains(&cp) {
        Some((cp - 0xAC00) % 28)
    } else {
        None
    }
}

fn strip_trailing_parenthetical(text: &str) -> &str {
    let trimmed = text.trim();
    for (open, close) in [('(', ')'), ('（', '）'), ('[', ']')] {
        if let Some(without_close) = trimmed.strip_suffix(close) {
            if let Some(open_pos) = without_close.rfind(open) {
                let prefix = without_close[..open_pos].trim();
                if !prefix.is_empty() {
                    return prefix;
                }
            }
        }
    }
    trimmed
}

fn detect_korean_speech_level(translation: &str) -> Option<DetectedSpeechLevel> {
    let main = strip_trailing_parenthetical(translation);
    // Skip lines that are quoted dialogue ("..." / 「...」), which may legitimately differ in register.
    let trimmed = main.trim();
    if trimmed.starts_with('"')
        || trimmed.starts_with('“')
        || trimmed.starts_with('「')
        || trimmed.starts_with('『')
        || trimmed.contains("\"라며")
        || trimmed.contains("”라며")
        || trimmed.contains("」라며")
    {
        return None;
    }

    let cleaned = trimmed.trim_end_matches(|c: char| {
        c.is_whitespace()
            || matches!(
                c,
                '.' | ',' | '!' | '?' | '…' | '~' | '·' | '"' | '\'' | '”' | '’' | ')' | '）' | ']' | '」' | '』'
            )
    });
    let last_word = cleaned.split_whitespace().last()?;
    let chars: Vec<char> = last_word.chars().collect();
    if chars.len() < 2 {
        return None;
    }

    // 1. Polite / deferential endings (해요체 · 합쇼체)
    if last_word.ends_with("습니다") || last_word.ends_with("습니까") {
        return Some(DetectedSpeechLevel::Polite);
    }
    if (last_word.ends_with("니다") || last_word.ends_with("니까")) && chars.len() >= 3 {
        let stem_ch = chars[chars.len() - 3];
        if hangul_jongseong(stem_ch) == Some(17) {
            // ㅂ-batchim + 니다/니까 (합니다, 입니다, 됩니다, 갑니다, ...)
            return Some(DetectedSpeechLevel::Polite);
        }
    }
    let polite_suffixes = [
        "어요", "아요", "여요", "해요", "예요", "에요", "네요", "군요", "세요", "셔요", "죠",
        "나요", "까요", "래요", "대요", "게요", "데요", "걸요", "고요", "구요", "지요", "마요",
        "줘요", "봐요", "와요", "돼요", "워요", "려요", "져요", "쳐요", "펴요", "켜요", "며요",
        "어가요", "아가요", "나가요", "돌아가요", "지나가요", "보여요", "들려요", "울려요",
        "잖아요", "거든요", "니까요", "서요",
    ];
    if polite_suffixes.iter().any(|s| last_word.ends_with(s)) {
        return Some(DetectedSpeechLevel::Polite);
    }

    // 2. Unambiguous casual endings (반말/해체)
    if let Some(&last_ch) = chars.last() {
        let prev_ch = chars[chars.len() - 2];
        // Past/future/있-stem with ㅆ batchim (jongseong == 20) + 반말 어미 (어, 지, 네, 니, 구나)
        if hangul_jongseong(prev_ch) == Some(20)
            && matches!(last_ch, '어' | '지' | '네' | '니')
        {
            return Some(DetectedSpeechLevel::Casual);
        }
        // ㄹ batchim (jongseong == 8) + 게/래/까 (할게, 갈래, 될까, 걸까)
        if hangul_jongseong(prev_ch) == Some(8) && matches!(last_ch, '게' | '래' | '까') {
            return Some(DetectedSpeechLevel::Casual);
        }
    }
    let casual_suffixes = [
        "거야", "이야", "뿐이야", "잖아", "거든", "싶어", "같아", "있어", "없어", "몰라", "알아",
        "좋아", "싫어", "않아", "못해", "안돼", "줄게", "할게", "갈게", "볼게", "올게", "없지",
        "않지", "구나", "는걸", "은걸", "던걸", "러워", "스러워", "그리워", "아쉬워", "외로워",
        "무서워", "어지러워", "어가", "아가", "어와", "아와", "어줘", "아줘", "해줘", "어봐",
        "아봐", "해봐", "어져", "아져", "해져", "어내", "아내", "해내", "할래", "갈래", "올래",
        "볼래", "을래", "거니", "하니", "되니", "있니", "없니",
    ];
    if casual_suffixes.iter().any(|s| last_word.ends_with(s)) {
        return Some(DetectedSpeechLevel::Casual);
    }

    None
}

fn japanese_source_is_pure_plain(lines: &[String]) -> bool {
    let mut kana_count = 0usize;
    let polite_markers = [
        "です",
        "ます",
        "でした",
        "ました",
        "ません",
        "ましょう",
        "でしょう",
        "ください",
        "下さい",
    ];
    for line in lines {
        for ch in line.chars() {
            if matches!(ch as u32, 0x3040..=0x30FF | 0x31F0..=0x31FF) {
                kana_count += 1;
            }
        }
        if polite_markers.iter().any(|m| line.contains(m)) {
            return false;
        }
    }
    kana_count >= 10
}

fn resolve_target_speech_level(
    speech_level: SpeechLevel,
    lines: &[String],
    mapped: &[Option<String>],
) -> Option<DetectedSpeechLevel> {
    match speech_level {
        SpeechLevel::Casual => Some(DetectedSpeechLevel::Casual),
        SpeechLevel::Polite => Some(DetectedSpeechLevel::Polite),
        SpeechLevel::Auto => {
            let mut casual = 0usize;
            let mut polite = 0usize;
            for tr in mapped.iter().flatten() {
                match detect_korean_speech_level(tr) {
                    Some(DetectedSpeechLevel::Casual) => casual += 1,
                    Some(DetectedSpeechLevel::Polite) => polite += 1,
                    None => {}
                }
            }
            if casual > 0 && polite > 0 {
                if japanese_source_is_pure_plain(lines) {
                    Some(DetectedSpeechLevel::Casual)
                } else if polite > casual {
                    Some(DetectedSpeechLevel::Polite)
                } else {
                    Some(DetectedSpeechLevel::Casual)
                }
            } else {
                None
            }
        }
    }
}

fn detect_repair_reason(source: &str, translation: Option<&str>) -> Option<RepairReason> {
    match translation {
        None => {
            if is_purely_korean_or_blank(source) {
                None
            } else {
                Some(RepairReason::Missing)
            }
        }
        Some(tr) => {
            let trimmed = tr.trim();
            if trimmed.is_empty() {
                if is_non_translatable_line(source) {
                    None
                } else {
                    Some(RepairReason::Empty)
                }
            } else if has_meaningful_parenthetical(source) && !contains_any_bracket(trimmed) {
                Some(RepairReason::DroppedParenthetical)
            } else if is_untranslated_foreign_line(source, trimmed) {
                Some(RepairReason::Untranslated)
            } else {
                None
            }
        }
    }
}

#[derive(Default)]
struct ChunkCarryover {
    tone: Option<String>,
    tail: Vec<(usize, String, String)>,
    glossary: Vec<(String, String)>,
}

fn build_user_prompt(
    title: &str,
    artist: &str,
    items: &[(usize, &str)],
    carryover: Option<&ChunkCarryover>,
) -> String {
    let payload: Vec<Value> = items
        .iter()
        .map(|&(idx, text)| json!({ "i": idx, "text": text }))
        .collect();
    let serialized = serde_json::to_string(&payload).unwrap_or_else(|_| "[]".to_string());
    let mut prompt = String::with_capacity(serialized.len() + 320);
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
    if let Some(ctx) = carryover {
        if let Some(tone) = ctx.tone.as_deref().filter(|s| !s.is_empty()) {
            prompt.push_str("Established Tone (keep strictly consistent): ");
            prompt.push_str(tone);
            prompt.push('\n');
        }
        if !ctx.glossary.is_empty() {
            let gloss: Vec<Value> = ctx
                .glossary
                .iter()
                .map(|(src, ko)| json!({ "src": src, "ko": ko }))
                .collect();
            if let Ok(s) = serde_json::to_string(&gloss) {
                prompt.push_str("Recurring Lines Already Translated (reuse identically):\n");
                prompt.push_str(&s);
                prompt.push('\n');
            }
        }
        if !ctx.tail.is_empty() {
            let prev: Vec<Value> = ctx
                .tail
                .iter()
                .map(|(idx, src, ko)| json!({ "i": idx, "src": src, "ko": ko }))
                .collect();
            if let Ok(s) = serde_json::to_string(&prev) {
                prompt.push_str("Previous Lines (READ-ONLY context for continuity; DO NOT output these indices):\n");
                prompt.push_str(&s);
                prompt.push('\n');
            }
        }
    }
    prompt.push_str(&format!("Lines ({} items):\n", items.len()));
    prompt.push_str(&serialized);
    prompt
}

fn build_repair_prompt(
    title: &str,
    artist: &str,
    lines: &[String],
    mapped: &[Option<String>],
    tone: Option<&str>,
    targets: &[(usize, RepairReason)],
) -> String {
    let mut context_indices: BTreeMap<usize, ()> = BTreeMap::new();
    let target_set: HashSet<usize> = targets.iter().map(|&(idx, _)| idx).collect();
    for &(idx, _) in targets {
        let start = idx.saturating_sub(REPAIR_CONTEXT_RADIUS);
        let end = (idx + REPAIR_CONTEXT_RADIUS).min(lines.len().saturating_sub(1));
        for (offset, line) in lines[start..=end].iter().enumerate() {
            let c = start + offset;
            if !target_set.contains(&c) && !line.trim().is_empty() {
                context_indices.insert(c, ());
            }
        }
    }

    let mut prompt = String::with_capacity(512);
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
    if let Some(t) = tone.filter(|s| !s.is_empty()) {
        prompt.push_str("Established Tone: ");
        prompt.push_str(t);
        prompt.push('\n');
    }
    if !context_indices.is_empty() {
        let ctx_payload: Vec<Value> = context_indices
            .keys()
            .map(|&c| {
                json!({
                    "i": c + 1,
                    "src": lines[c],
                    "ko": mapped[c].as_deref().unwrap_or("")
                })
            })
            .collect();
        if let Ok(s) = serde_json::to_string(&ctx_payload) {
            prompt.push_str("Context (READ-ONLY surrounding lines; DO NOT include in output):\n");
            prompt.push_str(&s);
            prompt.push('\n');
        }
    }
    let target_payload: Vec<Value> = targets
        .iter()
        .map(|&(idx, reason)| {
            let previous = match reason {
                RepairReason::Untranslated => "",
                _ => mapped[idx].as_deref().unwrap_or(""),
            };
            json!({
                "i": idx + 1,
                "text": lines[idx],
                "issue": reason.tag(),
                "previous": previous
            })
        })
        .collect();
    let serialized = serde_json::to_string(&target_payload).unwrap_or_else(|_| "[]".to_string());
    prompt.push_str(&format!("Targets ({} items):\n", targets.len()));
    prompt.push_str(&serialized);
    prompt
}

fn build_polish_prompt(
    title: &str,
    artist: &str,
    items: &[(usize, &str, &str)],
    carryover: Option<&ChunkCarryover>,
) -> String {
    let payload: Vec<Value> = items
        .iter()
        .map(|&(idx, src, draft)| json!({ "i": idx, "src": src, "draft": draft }))
        .collect();
    let serialized = serde_json::to_string(&payload).unwrap_or_else(|_| "[]".to_string());
    let mut prompt = String::with_capacity(serialized.len() + 320);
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
    if let Some(ctx) = carryover {
        if let Some(tone) = ctx.tone.as_deref().filter(|s| !s.is_empty()) {
            prompt.push_str("Established Tone: ");
            prompt.push_str(tone);
            prompt.push('\n');
        }
        if !ctx.glossary.is_empty() {
            let gloss: Vec<Value> = ctx
                .glossary
                .iter()
                .map(|(src, ko)| json!({ "src": src, "ko": ko }))
                .collect();
            if let Ok(s) = serde_json::to_string(&gloss) {
                prompt.push_str("Recurring Lines Already Polished (keep identical):\n");
                prompt.push_str(&s);
                prompt.push('\n');
            }
        }
        if !ctx.tail.is_empty() {
            let prev: Vec<Value> = ctx
                .tail
                .iter()
                .map(|(idx, src, ko)| json!({ "i": idx, "src": src, "ko": ko }))
                .collect();
            if let Ok(s) = serde_json::to_string(&prev) {
                prompt.push_str("Previous Polished Lines (READ-ONLY context; DO NOT output these indices):\n");
                prompt.push_str(&s);
                prompt.push('\n');
            }
        }
    }
    prompt.push_str(&format!("Lines to polish ({} items):\n", items.len()));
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

fn build_carryover(
    lines: &[String],
    mapped: &[Option<String>],
    tone: Option<&str>,
    prev_end: usize,
    next_chunk: &[String],
) -> Option<ChunkCarryover> {
    if prev_end == 0 && tone.is_none() {
        return None;
    }

    let mut tail = Vec::new();
    for idx in (0..prev_end).rev() {
        let src = lines[idx].trim();
        if src.is_empty() {
            continue;
        }
        let ko = mapped[idx].as_deref().unwrap_or("").trim();
        tail.push((idx + 1, src.to_string(), ko.to_string()));
        if tail.len() >= CONTEXT_TAIL_LINES {
            break;
        }
    }
    tail.reverse();

    let next_set: HashSet<&str> = next_chunk
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect();
    let mut seen_src = HashSet::new();
    let mut glossary = Vec::new();
    for idx in 0..prev_end {
        let src = lines[idx].trim();
        if src.is_empty() || !next_set.contains(src) || !seen_src.insert(src) {
            continue;
        }
        let Some(ko) = mapped[idx].as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
            continue;
        };
        glossary.push((src.to_string(), ko.to_string()));
        if glossary.len() >= MAX_GLOSSARY_ENTRIES {
            break;
        }
    }

    let tone_opt = tone.map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
    if tone_opt.is_none() && tail.is_empty() && glossary.is_empty() {
        None
    } else {
        Some(ChunkCarryover {
            tone: tone_opt,
            tail,
            glossary,
        })
    }
}

fn should_accept_repair(
    source: &str,
    reason: RepairReason,
    candidate: &str,
) -> bool {
    let trimmed = candidate.trim();
    match reason {
        RepairReason::Missing => true,
        RepairReason::Empty => !trimmed.is_empty() || is_non_translatable_line(source),
        RepairReason::DroppedParenthetical => {
            !trimmed.is_empty() && contains_any_bracket(trimmed)
        }
        RepairReason::Untranslated => {
            !trimmed.is_empty() && !is_untranslated_foreign_line(source, trimmed)
        }
        RepairReason::SpeechLevelMismatch(target) => {
            !trimmed.is_empty()
                && detect_korean_speech_level(trimmed) != Some(opposite_speech(target))
                && (!has_meaningful_parenthetical(source) || contains_any_bracket(trimmed))
        }
    }
}

fn opposite_speech(level: DetectedSpeechLevel) -> DetectedSpeechLevel {
    match level {
        DetectedSpeechLevel::Casual => DetectedSpeechLevel::Polite,
        DetectedSpeechLevel::Polite => DetectedSpeechLevel::Casual,
    }
}

fn should_accept_polish(
    source: &str,
    draft: &str,
    polished: &str,
    enforced_speech: Option<DetectedSpeechLevel>,
) -> bool {
    let p = polished.trim();
    let d = draft.trim();
    if source.trim().is_empty() {
        return p.is_empty();
    }
    if p.is_empty() {
        return d.is_empty() || is_non_translatable_line(source);
    }
    if has_meaningful_parenthetical(source) && contains_any_bracket(d) && !contains_any_bracket(p) {
        return false;
    }
    if !is_untranslated_foreign_line(source, d) && is_untranslated_foreign_line(source, p) {
        return false;
    }
    if let Some(target) = enforced_speech {
        let opposite = opposite_speech(target);
        if detect_korean_speech_level(p) == Some(opposite)
            && detect_korean_speech_level(d) != Some(opposite)
        {
            return false;
        }
    }
    true
}

async fn translate_full_song(
    endpoint: &AiEndpoint<'_>,
    title: &str,
    artist: &str,
    lines: &[String],
    options: AiTranslationOptions,
) -> AppResult<Vec<String>> {
    let system_prompt = build_system_prompt(options);
    let primary_temp = options.style.primary_temperature();
    let mut mapped: Vec<Option<String>> = vec![None; lines.len()];
    let mut established_tone: Option<String> = None;

    // Stage 1: Translate in 80-line chunks with tone planning + cross-chunk context carryover.
    for (chunk_idx, chunk) in lines.chunks(TRANSLATE_CHUNK_LINES).enumerate() {
        let base_idx = chunk_idx * TRANSLATE_CHUNK_LINES;
        let indexed: Vec<(usize, &str)> = chunk
            .iter()
            .enumerate()
            .map(|(offset, text)| (base_idx + offset + 1, text.as_str()))
            .collect();
        let carryover = if chunk_idx > 0 {
            build_carryover(lines, &mapped, established_tone.as_deref(), base_idx, chunk)
        } else {
            None
        };

        let (chunk_tone, chunk_map) = translate_chunk_with_retry(
            endpoint,
            &system_prompt,
            title,
            artist,
            &indexed,
            carryover.as_ref(),
            base_idx + 1,
            base_idx + chunk.len(),
            primary_temp,
        )
        .await?;

        if established_tone.is_none() {
            if let Some(tone) = chunk_tone {
                if !tone.is_empty() {
                    established_tone = Some(tone);
                }
            }
        }

        for (idx, text) in chunk_map {
            if (1..=lines.len()).contains(&idx) {
                let restored = restore_outer_brackets(&lines[idx - 1], &text);
                mapped[idx - 1] = Some(restored);
            }
        }
    }

    // Stage 1.5: Smart contextual repair for missing, unexpectedly blank, dropped-parenthetical,
    // untranslated, or speech-level-mismatched lines.
    let target_speech = resolve_target_speech_level(options.speech_level, lines, &mapped);
    let flagged: Vec<(usize, RepairReason)> = lines
        .iter()
        .enumerate()
        .filter_map(|(idx, line)| {
            if let Some(reason) = detect_repair_reason(line, mapped[idx].as_deref()) {
                return Some((idx, reason));
            }
            if let (Some(target), Some(tr)) = (target_speech, mapped[idx].as_deref()) {
                if detect_korean_speech_level(tr) == Some(opposite_speech(target)) {
                    return Some((idx, RepairReason::SpeechLevelMismatch(target)));
                }
            }
            None
        })
        .collect();

    if !flagged.is_empty() {
        let effective_repair_options = match target_speech {
            Some(DetectedSpeechLevel::Casual) => AiTranslationOptions {
                speech_level: SpeechLevel::Casual,
                ..options
            },
            Some(DetectedSpeechLevel::Polite) => AiTranslationOptions {
                speech_level: SpeechLevel::Polite,
                ..options
            },
            None => options,
        };
        let repair_system_prompt = build_repair_system_prompt(effective_repair_options);
        for repair_batch in flagged.chunks(MAX_REPAIR_BATCH_LINES) {
            let repair_items: Vec<(usize, &str)> = repair_batch
                .iter()
                .map(|&(idx, _)| (idx + 1, lines[idx].as_str()))
                .collect();
            let repair_prompt = build_repair_prompt(
                title,
                artist,
                lines,
                &mapped,
                established_tone.as_deref(),
                repair_batch,
            );
            match call_model_text(
                endpoint,
                &repair_system_prompt,
                &repair_prompt,
                repair_items.len(),
                0.2,
                false,
            )
            .await
            {
                Ok(repair_raw) => {
                    match parse_indexed_translations_with_tone(
                        &repair_raw,
                        1,
                        lines.len(),
                        Some(&repair_items),
                    ) {
                        Ok((_, repaired)) => {
                            for &(idx, reason) in repair_batch {
                                if let Some(text) = repaired.get(&(idx + 1)) {
                                    let restored = restore_outer_brackets(&lines[idx], text);
                                    if should_accept_repair(&lines[idx], reason, &restored) {
                                        mapped[idx] = Some(restored);
                                    }
                                }
                            }
                        }
                        Err(err) => {
                            log::warn!(
                                "AI Stage-1.5 repair parse failed (provider={:?}, model={}, targets={}, err={})",
                                endpoint.provider,
                                endpoint.model,
                                repair_items.len(),
                                err.user_message(),
                            );
                        }
                    }
                }
                Err(err) => {
                    log::warn!(
                        "AI Stage-1.5 repair call failed (provider={:?}, model={}, targets={}, err={})",
                        endpoint.provider,
                        endpoint.model,
                        repair_items.len(),
                        err.user_message(),
                    );
                }
            }
        }
    }

    // Stage 2 (optional): Full-song editorial polish pass for tone unity, lyric flow, and nuance.
    if options.polish {
        let enforced_speech = resolve_target_speech_level(options.speech_level, lines, &mapped)
            .or(target_speech);
        let polish_options = match enforced_speech {
            Some(DetectedSpeechLevel::Casual) => AiTranslationOptions {
                speech_level: SpeechLevel::Casual,
                ..options
            },
            Some(DetectedSpeechLevel::Polite) => AiTranslationOptions {
                speech_level: SpeechLevel::Polite,
                ..options
            },
            None => options,
        };
        let polish_system_prompt = build_polish_system_prompt(polish_options);
        let mut polished: Vec<Option<String>> = mapped.clone();
        let mut polish_tone = established_tone.clone();

        for (chunk_idx, chunk) in lines.chunks(TRANSLATE_CHUNK_LINES).enumerate() {
            let base_idx = chunk_idx * TRANSLATE_CHUNK_LINES;
            let draft_items: Vec<(usize, &str, &str)> = chunk
                .iter()
                .enumerate()
                .map(|(offset, src)| {
                    let abs = base_idx + offset;
                    (abs + 1, src.as_str(), mapped[abs].as_deref().unwrap_or(""))
                })
                .collect();
            let index_items: Vec<(usize, &str)> = chunk
                .iter()
                .enumerate()
                .map(|(offset, src)| (base_idx + offset + 1, src.as_str()))
                .collect();
            let carryover = build_carryover(
                lines,
                &polished,
                polish_tone.as_deref(),
                base_idx,
                chunk,
            );
            let polish_prompt =
                build_polish_prompt(title, artist, &draft_items, carryover.as_ref());

            match call_model_text(
                endpoint,
                &polish_system_prompt,
                &polish_prompt,
                draft_items.len(),
                0.25,
                true,
            )
            .await
            {
                Ok(raw) => {
                    if let Ok((next_tone, map)) = parse_indexed_translations_with_tone(
                        &raw,
                        base_idx + 1,
                        base_idx + chunk.len(),
                        Some(&index_items),
                    ) {
                        if let Some(t) = next_tone.filter(|s| !s.is_empty()) {
                            polish_tone = Some(t);
                        }
                        for (idx, text) in map {
                            if (1..=lines.len()).contains(&idx) {
                                let abs = idx - 1;
                                let restored = restore_outer_brackets(&lines[abs], &text);
                                let draft = mapped[abs].as_deref().unwrap_or("");
                                if should_accept_polish(&lines[abs], draft, &restored, enforced_speech)
                                {
                                    polished[abs] = Some(restored);
                                }
                            }
                        }
                    } else {
                        log::warn!(
                            "AI Stage-2 polish parse failed for chunk {} (provider={:?}, model={}); keeping Stage-1 draft",
                            chunk_idx + 1,
                            endpoint.provider,
                            endpoint.model,
                        );
                    }
                }
                Err(err) => {
                    log::warn!(
                        "AI Stage-2 polish call failed for chunk {} (provider={:?}, model={}, err={}); keeping Stage-1 draft",
                        chunk_idx + 1,
                        endpoint.provider,
                        endpoint.model,
                        err.user_message(),
                    );
                }
            }
        }
        mapped = polished;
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

#[allow(clippy::too_many_arguments)]
async fn translate_chunk_with_retry(
    endpoint: &AiEndpoint<'_>,
    system_prompt: &str,
    title: &str,
    artist: &str,
    items: &[(usize, &str)],
    carryover: Option<&ChunkCarryover>,
    min_index: usize,
    max_index: usize,
    temperature: f64,
) -> AppResult<(Option<String>, HashMap<usize, String>)> {
    let user_prompt = build_user_prompt(title, artist, items, carryover);
    let mut last_err = None;

    for attempt in 0..2 {
        let prompt = if attempt == 0 {
            user_prompt.clone()
        } else {
            format!(
                "{user_prompt}\n\nIMPORTANT: Return ONLY valid JSON like {{\"tone\":\"일관된 말투\",\"translations\":[{{\"i\":{min_index},\"t\":\"한국어 번역\"}}]}} with no markdown or commentary."
            )
        };
        let raw_text = call_model_text(
            endpoint,
            system_prompt,
            &prompt,
            items.len(),
            temperature,
            true,
        )
        .await?;
        match parse_indexed_translations_with_tone(&raw_text, min_index, max_index, Some(items)) {
            Ok((tone, map)) if !map.is_empty() => return Ok((tone, map)),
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
    temperature: f64,
    include_tone_schema: bool,
) -> AppResult<String> {
    match endpoint.provider {
        AiProvider::Openai | AiProvider::Custom => {
            call_openai_compat(endpoint, system_prompt, user_prompt, temperature).await
        }
        AiProvider::Anthropic => {
            call_anthropic(endpoint, system_prompt, user_prompt, line_count, temperature).await
        }
        AiProvider::Gemini => {
            call_gemini(
                endpoint,
                system_prompt,
                user_prompt,
                temperature,
                include_tone_schema,
            )
            .await
        }
    }
}

async fn call_openai_compat(
    endpoint: &AiEndpoint<'_>,
    system_prompt: &str,
    user_prompt: &str,
    temperature: f64,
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
            obj.insert("temperature".to_string(), json!(temperature));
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
    temperature: f64,
) -> AppResult<String> {
    let url = format!("{}/messages", endpoint.base_url);
    let headers = anthropic_headers(endpoint.api_key)?;
    let body = json!({
        "model": endpoint.model,
        "max_tokens": anthropic_max_tokens(line_count),
        "temperature": temperature,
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

fn gemini_response_schema(include_tone: bool) -> Value {
    let translations_schema = json!({
        "type": "ARRAY",
        "items": {
            "type": "OBJECT",
            "properties": {
                "i": { "type": "INTEGER" },
                "t": { "type": "STRING" }
            },
            "required": ["i", "t"]
        }
    });
    if include_tone {
        json!({
            "type": "OBJECT",
            "properties": {
                "tone": { "type": "STRING" },
                "translations": translations_schema
            },
            "required": ["tone", "translations"]
        })
    } else {
        json!({
            "type": "OBJECT",
            "properties": {
                "translations": translations_schema
            },
            "required": ["translations"]
        })
    }
}

async fn call_gemini(
    endpoint: &AiEndpoint<'_>,
    system_prompt: &str,
    user_prompt: &str,
    temperature: f64,
    include_tone_schema: bool,
) -> AppResult<String> {
    let url = format!("{}/models/{}:generateContent", endpoint.base_url, endpoint.model);
    let headers = gemini_headers(endpoint.api_key)?;
    let use_temp = supports_temperature(AiProvider::Gemini, endpoint.model);

    let build_body = |with_schema: bool| -> Value {
        let mut gen_cfg = serde_json::Map::new();
        if use_temp {
            gen_cfg.insert("temperature".to_string(), json!(temperature));
        }
        gen_cfg.insert("maxOutputTokens".to_string(), json!(8192));
        gen_cfg.insert("responseMimeType".to_string(), json!("application/json"));
        if with_schema {
            gen_cfg.insert(
                "responseSchema".to_string(),
                gemini_response_schema(include_tone_schema),
            );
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

fn extract_tone_field(val: &Value) -> Option<String> {
    let raw = val
        .as_object()?
        .get("tone")
        .or_else(|| val.as_object()?.get("style"))
        .or_else(|| val.as_object()?.get("voice"))
        .and_then(Value::as_str)?;
    let clean = clamp_chars(&sanitize_translation_line(raw), MAX_TONE_CHARS);
    (!clean.is_empty()).then_some(clean)
}

fn parse_indexed_translations_with_tone(
    raw: &str,
    min_index: usize,
    max_index: usize,
    items: Option<&[(usize, &str)]>,
) -> AppResult<(Option<String>, HashMap<usize, String>)> {
    if let Some(val) = extract_json_payload(raw) {
        let tone = extract_tone_field(&val);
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
            return Ok((tone, out));
        }

        if let Value::Object(map) = &val {
            if let Some(Value::Object(inner)) = map.get("translations").or_else(|| map.get("lines"))
            {
                let from_inner = extract_string_keyed_map(inner, min_index, max_index);
                if !from_inner.is_empty() {
                    return Ok((tone, from_inner));
                }
            }
            let from_root = extract_string_keyed_map(map, min_index, max_index);
            if !from_root.is_empty() {
                return Ok((tone, from_root));
            }
            return Err(AppError::user(
                "AI 응답에 번역 목록이 없습니다. 다시 시도해 주세요.",
            ));
        }
    }

    // Streaming salvage for truncated / partially malformed JSON (e.g. MAX_TOKENS cutoff).
    let salvaged = salvage_indexed_objects(raw, min_index, max_index);
    if !salvaged.is_empty() {
        return Ok((None, salvaged));
    }

    // Last-resort numbered plain-text fallback when a model ignores JSON formatting entirely.
    let expected_count = items.map(|s| s.len()).unwrap_or(max_index - min_index + 1);
    let numbered = salvage_numbered_lines(raw, min_index, max_index);
    if !numbered.is_empty() && numbered.len() * 2 >= expected_count.max(1) {
        return Ok((None, numbered));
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
    let (_, map) = parse_indexed_translations_with_tone(raw, 1, expected_len.max(1), None)?;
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
                fetched_models: None,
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
                fetched_models: None,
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
            fetched_models: None,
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
                options: None,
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
            fetched_models: None,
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
                options: None,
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
            fetched_models: None,
        })
        .unwrap();
        mgr.save_provider(SaveAiProviderInput {
            provider: AiProvider::Gemini,
            api_key: Some("AIza-mock-8888".to_string()),
            base_url: None,
            custom_model: None,
            select_as_default: false,
            active_model: None,
            fetched_models: None,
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
                options: None,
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
                options: None,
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
            fetched_models: None,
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
                options: None,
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
            fetched_models: None,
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
                options: None,
            })
            .await
            .unwrap();

        assert_eq!(tr.translations, vec!["맑고 투명하게", "조용히 울려 퍼져"]);
        server.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn long_song_is_chunked_with_tone_and_chorus_carryover() {
        let batch_count = Arc::new(AtomicUsize::new(0));
        let batch_count_c = Arc::clone(&batch_count);
        let saw_carryover = Arc::new(AtomicUsize::new(0));
        let saw_carryover_c = Arc::clone(&saw_carryover);
        let (base_url, server) = spawn_mock_http_server(move |head, body| {
            if head.starts_with("POST /models/gemini-2.5-flash:generateContent") {
                let n = batch_count_c.fetch_add(1, Ordering::SeqCst);
                let parsed: Value = serde_json::from_str(&body).unwrap();
                let user_text = parsed["contents"][0]["parts"][0]["text"].as_str().unwrap();
                if n == 1 {
                    assert!(
                        user_text.contains("Established Tone (keep strictly consistent): 담백한 반말"),
                        "chunk 2 must carry established tone from chunk 1: {user_text}"
                    );
                    assert!(
                        user_text.contains("Previous Lines (READ-ONLY context"),
                        "chunk 2 must carry previous tail lines"
                    );
                    assert!(
                        user_text.contains("Recurring Lines Already Translated")
                            && user_text.contains("Hold my hand tonight"),
                        "chunk 2 must carry recurring chorus glossary"
                    );
                    saw_carryover_c.fetch_add(1, Ordering::SeqCst);
                }
                let marker = "Lines (";
                let lines_pos = user_text.rfind(marker).unwrap();
                let after = &user_text[lines_pos..];
                let json_start = after.find('[').unwrap();
                let items: Vec<Value> = serde_json::from_str(&after[json_start..]).unwrap();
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
                                "parts": [{ "text": json!({ "tone": "담백한 반말", "translations": translations }).to_string() }]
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
            fetched_models: None,
        })
        .unwrap();

        let total = TRANSLATE_CHUNK_LINES + 15;
        let lines: Vec<String> = (1..=total)
            .map(|i| {
                if i == 10 || i == TRANSLATE_CHUNK_LINES + 5 {
                    "Hold my hand tonight".to_string()
                } else {
                    format!("English line {i}")
                }
            })
            .collect();
        let tr = mgr
            .translate_lyrics(TranslateLyricsInput {
                provider: AiProvider::Gemini,
                model: "gemini-2.5-flash".to_string(),
                title: "Long Song".to_string(),
                artist: "Artist".to_string(),
                lines,
                request_id: None,
                options: None,
            })
            .await
            .unwrap();

        assert_eq!(batch_count.load(Ordering::SeqCst), 2);
        assert_eq!(saw_carryover.load(Ordering::SeqCst), 1);
        assert_eq!(tr.translations.len(), total);
        assert_eq!(tr.translations[0], "한국어 1");
        assert_eq!(
            tr.translations[TRANSLATE_CHUNK_LINES - 1],
            format!("한국어 {TRANSLATE_CHUNK_LINES}")
        );
        assert_eq!(tr.translations[total - 1], format!("한국어 {total}"));

        server.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parenthetical_and_defect_helpers_handle_backing_vocals_and_edge_cases() {
        // Whole-line parenthetical restoration
        assert_eq!(
            restore_outer_brackets("(Starts right now)", "바로 지금 시작돼"),
            "(바로 지금 시작돼)"
        );
        assert_eq!(
            restore_outer_brackets("(Starts right now)", "(바로 지금 시작돼)"),
            "(바로 지금 시작돼)"
        );
        assert_eq!(
            restore_outer_brackets("「夜が明ける」", "밤이 밝아와"),
            "「밤이 밝아와」"
        );
        // Multiple separate parentheticals are NOT treated as one outer wrapper
        assert_eq!(
            restore_outer_brackets("(First) and (Second)", "(처음) 그리고 (두 번째)"),
            "(처음) 그리고 (두 번째)"
        );
        assert!(matching_outer_bracket("(First) and (Second)").is_none());
        // Structural section tag is not treated as translatable lyric
        assert!(is_non_translatable_line("[Chorus]"));
        assert!(is_non_translatable_line("(Guitar solo)"));
        assert!(is_non_translatable_line("Ah-ah"));
        assert!(is_non_translatable_line("Ooh, yeah"));
        assert!(!is_non_translatable_line("(Starts right now)"));
        assert!(!is_non_translatable_line("Both leaving and arriving never feel (I-I'm)"));

        // Meaningful inline parenthetical detection
        assert!(has_meaningful_parenthetical("As I'd like them to be (Last time)"));
        assert!(has_meaningful_parenthetical("Just as startings and endings (Meeting you for the)"));
        assert!(has_meaningful_parenthetical("As their names imply (Yeah I know now)"));
        assert!(has_meaningful_parenthetical("Both leaving and arriving never feel (I-I'm)"));
        assert!(!has_meaningful_parenthetical("Hold me tight (Ooh, yeah)"));
        assert!(!has_meaningful_parenthetical("Sing along (x2)"));
        assert!(!has_meaningful_parenthetical("(Starts right now)"));

        // Defect detection
        assert_eq!(
            detect_repair_reason("As I'd like them to be (Last time)", Some("내가 바라는 만큼")),
            Some(RepairReason::DroppedParenthetical)
        );
        assert_eq!(
            detect_repair_reason("As I'd like them to be (Last time)", Some("내가 바라는 만큼 (마지막으로)")),
            None
        );
        assert_eq!(
            detect_repair_reason("Ah-ah", Some("")),
            None
        );
        assert_eq!(
            detect_repair_reason("Never quite complete", Some("")),
            Some(RepairReason::Empty)
        );
        assert_eq!(
            detect_repair_reason("This is just the start of something", Some("This is just the start of something")),
            Some(RepairReason::Untranslated)
        );
        assert_eq!(
            detect_repair_reason("Baby", Some("Baby")),
            None
        );
    }

    #[tokio::test]
    async fn smart_repair_fixes_dropped_parenthetical_empty_and_untranslated_lines_with_context() {
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_c = Arc::clone(&calls);
        let (base_url, server) = spawn_mock_http_server(move |head, body| {
            if head.starts_with("POST /chat/completions") {
                let n = calls_c.fetch_add(1, Ordering::SeqCst);
                let parsed: Value = serde_json::from_str(&body).unwrap();
                let user_text = parsed["messages"][1]["content"].as_str().unwrap();
                if n == 0 {
                    // Stage 1:
                    // - line 1: whole-line parens stripped -> restored deterministically (no repair needed)
                    // - line 2: inline backing vocal dropped -> triggers DroppedParenthetical repair
                    // - line 3: pure vocalization empty -> OK
                    // - line 4: copied verbatim English -> triggers Untranslated repair
                    // - line 5: meaningful line returned empty -> triggers Empty repair
                    return (
                        200,
                        json!({
                            "choices": [{
                                "message": {
                                    "content": json!({
                                        "tone": "차분한 반말",
                                        "translations": [
                                            {"i": 1, "t": "바로 지금 시작돼"},
                                            {"i": 2, "t": "내가 바라는 만큼"},
                                            {"i": 3, "t": ""},
                                            {"i": 4, "t": "Just as startings and endings go"},
                                            {"i": 5, "t": ""}
                                        ]
                                    }).to_string()
                                }
                            }]
                        })
                        .to_string(),
                    );
                }
                // Repair call must include tone, read-only Context, and issue tags for lines 2, 4, 5 only
                assert!(user_text.contains("Established Tone: 차분한 반말"));
                assert!(user_text.contains("Context (READ-ONLY"));
                assert!(user_text.contains("dropped_parenthetical"));
                assert!(user_text.contains("untranslated"));
                assert!(user_text.contains("\"issue\":\"empty\""));
                assert!(!user_text.contains("\"i\":1,\"text\""));
                assert!(!user_text.contains("\"i\":3,\"text\""));
                return (
                    200,
                    json!({
                        "choices": [{
                            "message": {
                                "content": json!({
                                    "translations": [
                                        {"i": 2, "t": "내가 바라는 만큼 (마지막으로)"},
                                        {"i": 4, "t": "시작과 끝이 흘러가듯"},
                                        {"i": 5, "t": "결코 완전히 채워지지 않아"}
                                    ]
                                }).to_string()
                            }
                        }]
                    })
                    .to_string(),
                );
            }
            (404, "{}".to_string())
        })
        .await;

        let dir = temp_dir("smart-repair");
        let mgr = AiTranslateManager::new(dir.clone())
            .unwrap()
            .with_base_url_override(AiProvider::Openai, base_url);
        mgr.save_provider(SaveAiProviderInput {
            provider: AiProvider::Openai,
            api_key: Some("sk-repair-test-1234".to_string()),
            base_url: None,
            custom_model: None,
            select_as_default: true,
            active_model: Some("gpt-4.1-mini".to_string()),
            fetched_models: None,
        })
        .unwrap();

        let tr = mgr
            .translate_lyrics(TranslateLyricsInput {
                provider: AiProvider::Openai,
                model: "gpt-4.1-mini".to_string(),
                title: "Youth Untold".to_string(),
                artist: "CHALKEY".to_string(),
                lines: vec![
                    "(Starts right now)".to_string(),
                    "As I'd like them to be (Last time)".to_string(),
                    "Ah-ah".to_string(),
                    "Just as startings and endings go".to_string(),
                    "Never quite complete".to_string(),
                ],
                request_id: None,
                options: None,
            })
            .await
            .unwrap();

        assert_eq!(calls.load(Ordering::SeqCst), 2);
        assert_eq!(
            tr.translations,
            vec![
                "(바로 지금 시작돼)",
                "내가 바라는 만큼 (마지막으로)",
                "",
                "시작과 끝이 흘러가듯",
                "결코 완전히 채워지지 않아",
            ]
        );

        server.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn two_stage_polish_refines_draft_guards_regressions_and_persists_options() {
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_c = Arc::clone(&calls);
        let (base_url, server) = spawn_mock_http_server(move |head, body| {
            if head.starts_with("POST /chat/completions") {
                let n = calls_c.fetch_add(1, Ordering::SeqCst);
                let parsed: Value = serde_json::from_str(&body).unwrap();
                let sys_text = parsed["messages"][0]["content"].as_str().unwrap();
                let temp = parsed["temperature"].as_f64().unwrap();
                if n == 0 {
                    // Faithful + Polite options must lower temperature to 0.25 and inject instructions
                    assert!((temp - 0.25).abs() < 1e-6);
                    assert!(sys_text.contains("원문 충실"));
                    assert!(sys_text.contains("해요체 고정"));
                    return (
                        200,
                        json!({
                            "choices": [{
                                "message": {
                                    "content": json!({
                                        "tone": "부드러운 해요체",
                                        "translations": [
                                            {"i": 1, "t": "이것은 시작이에요"},
                                            {"i": 2, "t": "내가 바라는 대로예요 (마지막으로)"}
                                        ]
                                    }).to_string()
                                }
                            }]
                        })
                        .to_string(),
                    );
                }
                // Stage 2 Polish pass: refines line 1 nicely, but simulates accidental paren drop on line 2!
                assert!((temp - 0.25).abs() < 1e-6);
                assert!(sys_text.contains("Stage-2 polish"));
                return (
                    200,
                    json!({
                        "choices": [{
                            "message": {
                                "content": json!({
                                    "tone": "부드러운 해요체",
                                    "translations": [
                                        {"i": 1, "t": "이제 막 시작이에요"},
                                        {"i": 2, "t": "내가 바라는 대로예요"}
                                    ]
                                }).to_string()
                            }
                        }]
                    })
                    .to_string(),
                );
            }
            (404, "{}".to_string())
        })
        .await;

        let dir = temp_dir("polish-opts");
        let mgr = AiTranslateManager::new(dir.clone())
            .unwrap()
            .with_base_url_override(AiProvider::Openai, base_url.clone());
        mgr.save_provider(SaveAiProviderInput {
            provider: AiProvider::Openai,
            api_key: Some("sk-polish-test-1234".to_string()),
            base_url: None,
            custom_model: None,
            select_as_default: true,
            active_model: Some("gpt-4.1-mini".to_string()),
            fetched_models: None,
        })
        .unwrap();

        let opts = AiTranslationOptions {
            style: TranslationStyle::Faithful,
            speech_level: SpeechLevel::Polite,
            polish: true,
        };
        let saved_summary = mgr.set_options(opts).unwrap();
        assert_eq!(saved_summary.options, opts);

        // Reload manager from disk to verify DPAPI round-trip preserves options
        let reloaded = AiTranslateManager::new(dir.clone())
            .unwrap()
            .with_base_url_override(AiProvider::Openai, base_url);
        assert_eq!(reloaded.summary().options, opts);

        let tr = reloaded
            .translate_lyrics(TranslateLyricsInput {
                provider: AiProvider::Openai,
                model: "gpt-4.1-mini".to_string(),
                title: "Song".to_string(),
                artist: "Artist".to_string(),
                lines: vec![
                    "This is the start".to_string(),
                    "As I'd like them to be (Last time)".to_string(),
                ],
                request_id: None,
                options: None,
            })
            .await
            .unwrap();

        assert_eq!(calls.load(Ordering::SeqCst), 2);
        // Line 1 got polished; line 2 rejected regression (kept Stage-1 with parenthetical intact!)
        assert_eq!(
            tr.translations,
            vec!["이제 막 시작이에요", "내가 바라는 대로예요 (마지막으로)"]
        );

        server.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn mixed_speech_level_on_plain_japanese_auto_repairs_to_consistent_casual() {
        // Unit checks on Hangul morphology classifier & Japanese plain detector
        assert_eq!(
            detect_korean_speech_level("네가 어른이 된 거예요"),
            Some(DetectedSpeechLevel::Polite)
        );
        assert_eq!(
            detect_korean_speech_level("나는 슬퍼졌어요"),
            Some(DetectedSpeechLevel::Polite)
        );
        assert_eq!(
            detect_korean_speech_level("내가 이상해진 걸까요?"),
            Some(DetectedSpeechLevel::Polite)
        );
        assert_eq!(
            detect_korean_speech_level("감사합니다"),
            Some(DetectedSpeechLevel::Polite)
        );
        assert_eq!(
            detect_korean_speech_level("달의 사막에서 계속 뛰어오르고 싶어"),
            Some(DetectedSpeechLevel::Casual)
        );
        assert_eq!(
            detect_korean_speech_level("잠시 스친 향기에 마법에 걸렸지"),
            Some(DetectedSpeechLevel::Casual)
        );
        assert_eq!(
            detect_korean_speech_level("입맞추는 모습, 마치 뮤턴트 같아"),
            Some(DetectedSpeechLevel::Casual)
        );
        assert_eq!(detect_korean_speech_level("\"그게 조금 샘이 나\"라며…"), None);
        assert_eq!(detect_korean_speech_level("꿈의 라스트 씬"), None);

        let calls = Arc::new(AtomicUsize::new(0));
        let calls_c = Arc::clone(&calls);
        let (base_url, server) = spawn_mock_http_server(move |head, body| {
            if head.starts_with("POST /chat/completions") {
                let n = calls_c.fetch_add(1, Ordering::SeqCst);
                let parsed: Value = serde_json::from_str(&body).unwrap();
                let user_text = parsed["messages"][1]["content"].as_str().unwrap();
                if n == 0 {
                    // Reproduce exact bug: plain Japanese lyrics with mixed 반말 + 해요체!
                    return (
                        200,
                        json!({
                            "choices": [{
                                "message": {
                                    "content": json!({
                                        "tone": "서정적 어조",
                                        "translations": [
                                            {"i": 1, "t": "달의 사막에서 계속 뛰어오르고 싶어"},
                                            {"i": 2, "t": "네가 어른이 된 거예요"},
                                            {"i": 3, "t": "입맞추는 모습, 마치 뮤턴트 같아"},
                                            {"i": 4, "t": "나는 슬퍼졌어요"}
                                        ]
                                    }).to_string()
                                }
                            }]
                        })
                        .to_string(),
                    );
                }
                // Repair call must flag lines 2 and 4 with `speech_level_casual`!
                assert!(user_text.contains("speech_level_casual"));
                assert!(!user_text.contains("\"i\":1,\"text\""));
                assert!(!user_text.contains("\"i\":3,\"text\""));
                return (
                    200,
                    json!({
                        "choices": [{
                            "message": {
                                "content": json!({
                                    "translations": [
                                        {"i": 2, "t": "네가 어른이 된 거야"},
                                        {"i": 4, "t": "나는 슬퍼졌어"}
                                    ]
                                }).to_string()
                            }
                        }]
                    })
                    .to_string(),
                );
            }
            (404, "{}".to_string())
        })
        .await;

        let dir = temp_dir("speech-level");
        let mgr = AiTranslateManager::new(dir.clone())
            .unwrap()
            .with_base_url_override(AiProvider::Openai, base_url);
        mgr.save_provider(SaveAiProviderInput {
            provider: AiProvider::Openai,
            api_key: Some("sk-speech-test-1234".to_string()),
            base_url: None,
            custom_model: None,
            select_as_default: true,
            active_model: Some("gpt-4.1-mini".to_string()),
            fetched_models: None,
        })
        .unwrap();

        let tr = mgr
            .translate_lyrics(TranslateLyricsInput {
                provider: AiProvider::Openai,
                model: "gpt-4.1-mini".to_string(),
                title: "きみが大人になったんだ".to_string(),
                artist: "RIM, Mao Sasagawa".to_string(),
                lines: vec![
                    "月の砂漠でずっとジャンプしたい".to_string(),
                    "きみが大人になったんだ".to_string(),
                    "口づける姿、まるでミュータント".to_string(),
                    "ぼくは悲しくなったんだ".to_string(),
                ],
                request_id: None,
                options: Some(AiTranslationOptions {
                    style: TranslationStyle::Natural,
                    speech_level: SpeechLevel::Auto,
                    polish: false,
                }),
            })
            .await
            .unwrap();

        assert_eq!(calls.load(Ordering::SeqCst), 2);
        assert_eq!(
            tr.translations,
            vec![
                "달의 사막에서 계속 뛰어오르고 싶어",
                "네가 어른이 된 거야",
                "입맞추는 모습, 마치 뮤턴트 같아",
                "나는 슬퍼졌어",
            ]
        );

        server.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn short_japanese_and_english_verbatim_copies_flagged_untranslated() {
        assert!(is_untranslated_foreign_line("それでいい", "それでいい"));
        assert!(is_untranslated_foreign_line("まだ", "まだ"));
        assert!(is_untranslated_foreign_line("好き", "好き"));
        assert!(is_untranslated_foreign_line(
            "Somewhere in the noise",
            "Somewhere in the noise"
        ));
        assert!(!is_untranslated_foreign_line("それでいい", "그걸로 됐어"));
        assert!(!is_untranslated_foreign_line("ららら", "ららら"));
        assert!(!is_untranslated_foreign_line("Noise, Noise", "Noise, Noise"));
    }

    #[test]
    fn save_provider_has_no_hardcoded_default_models_and_persists_fetched_models() {
        let dir = temp_dir("no-curated-defaults");
        let mgr = AiTranslateManager::new(dir.clone()).unwrap();

        // Saving a provider key without custom_model or fetched_models must NOT inject any hardcoded model.
        let initial = mgr
            .save_provider(SaveAiProviderInput {
                provider: AiProvider::Gemini,
                api_key: Some("AIza-no-default-1234".to_string()),
                base_url: None,
                custom_model: None,
                select_as_default: true,
                active_model: None,
                fetched_models: None,
            })
            .unwrap();
        assert_eq!(initial.selected_provider, Some(AiProvider::Gemini));
        assert_eq!(initial.selected_model, None);
        let gemini = initial
            .providers
            .iter()
            .find(|p| p.provider == AiProvider::Gemini)
            .unwrap();
        assert!(gemini.fetched_models.is_empty());

        // Saving with fetched_models normalizes, deduplicates, filters invalid IDs, and falls back to the first fetched model.
        let with_fetched = mgr
            .save_provider(SaveAiProviderInput {
                provider: AiProvider::Gemini,
                api_key: None,
                base_url: None,
                custom_model: None,
                select_as_default: true,
                active_model: None,
                fetched_models: Some(vec![
                    "models/gemini-3.5-flash-lite".to_string(),
                    "gemini-3.5-flash-lite".to_string(),
                    "../bad-model".to_string(),
                    "gemini-3.5-pro".to_string(),
                ]),
            })
            .unwrap();
        let gemini = with_fetched
            .providers
            .iter()
            .find(|p| p.provider == AiProvider::Gemini)
            .unwrap();
        assert_eq!(
            gemini.fetched_models,
            vec!["gemini-3.5-flash-lite", "gemini-3.5-pro"]
        );
        assert_eq!(
            with_fetched.selected_model.as_deref(),
            Some("gemini-3.5-flash-lite")
        );

        // Switching default to another provider with no models must clear selected_model instead of leaking Gemini's model.
        let switched = mgr
            .save_provider(SaveAiProviderInput {
                provider: AiProvider::Openai,
                api_key: Some("sk-switch-provider-5678".to_string()),
                base_url: None,
                custom_model: None,
                select_as_default: true,
                active_model: None,
                fetched_models: None,
            })
            .unwrap();
        assert_eq!(switched.selected_provider, Some(AiProvider::Openai));
        assert_eq!(switched.selected_model, None);

        let _ = std::fs::remove_dir_all(&dir);
    }
}

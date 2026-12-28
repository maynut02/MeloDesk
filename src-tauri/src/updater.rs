use crate::error::{AppError, AppResult};
use crate::ipc::AppState;
use crate::suspend::is_safe_external_url;
use reqwest::header::{ACCEPT, USER_AGENT};
use reqwest::StatusCode;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::cmp::Ordering;
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager};
use url::Url;

pub const REPO_URL: &str = "https://github.com/maynut02/MeloDesk";
pub const RELEASES_URL: &str = "https://github.com/maynut02/MeloDesk/releases";
pub const LATEST_API_URL: &str = "https://api.github.com/repos/maynut02/MeloDesk/releases/latest";
pub const DOWNLOAD_PREFIX: &str = "https://github.com/maynut02/MeloDesk/releases/download/";
pub const UPDATE_PROGRESS_EVENT: &str = "app:updateProgress";
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const RELEASE_ASSET_NAME: &str = "MeloDesk.exe";

const SHA256SUMS_FILENAME: &str = "SHA256SUMS.txt";
const GITHUB_API_VERSION_HEADER: &str = "X-GitHub-Api-Version";
const GITHUB_API_VERSION: &str = "2022-11-28";
const MAX_RELEASE_JSON_BYTES: usize = 512 * 1024;
const MAX_SHA256SUMS_BYTES: usize = 64 * 1024;
const MAX_ASSET_DOWNLOAD_BYTES: u64 = 64 * 1024 * 1024;
const MAX_RELEASE_NOTES_CHARS: usize = 4000;
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(300);
const PROGRESS_THROTTLE_INTERVAL: Duration = Duration::from_millis(100);
const PROGRESS_MIN_PERCENT_STEP: u8 = 2;
const EXIT_DELAY_MS: u64 = 150;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppInfo {
    pub version: String,
    pub repository_url: String,
    pub releases_url: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateCheckResult {
    pub current_version: String,
    pub latest_version: String,
    pub has_update: bool,
    pub published_at: Option<String>,
    pub release_notes: String,
    pub release_url: String,
    pub asset_name: Option<String>,
    pub asset_size: Option<u64>,
    pub can_install: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum UpdateStage {
    Downloading,
    Verifying,
    Installing,
    Error,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateProgress {
    pub stage: UpdateStage,
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
    pub percent: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

#[derive(Debug, Deserialize)]
struct GitHubRelease {
    tag_name: String,
    published_at: Option<String>,
    body: Option<String>,
    html_url: Option<String>,
    #[serde(default)]
    assets: Vec<GitHubAsset>,
}

#[derive(Debug, Deserialize)]
struct GitHubAsset {
    name: String,
    size: Option<u64>,
    browser_download_url: String,
}

#[derive(Clone, Debug)]
struct VerifiedCandidate {
    result: UpdateCheckResult,
    asset_url: Option<String>,
    sha256_url: Option<String>,
}

struct InstallFlagGuard {
    flag: Arc<AtomicBool>,
    armed: bool,
}

impl InstallFlagGuard {
    fn try_acquire(flag: &Arc<AtomicBool>) -> Option<Self> {
        if flag.swap(true, AtomicOrdering::SeqCst) {
            return None;
        }
        Some(Self {
            flag: Arc::clone(flag),
            armed: true,
        })
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for InstallFlagGuard {
    fn drop(&mut self) {
        if self.armed {
            self.flag.store(false, AtomicOrdering::SeqCst);
        }
    }
}

#[derive(Clone, Default)]
pub struct UpdateManager {
    installing: Arc<AtomicBool>,
}

impl UpdateManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub async fn check_update(&self, client: &reqwest::Client) -> AppResult<UpdateCheckResult> {
        let candidate = fetch_latest_candidate(client, CURRENT_VERSION).await?;
        Ok(candidate.result)
    }

    pub async fn install_update(
        &self,
        app: &AppHandle,
        state: &AppState,
        client: &reqwest::Client,
    ) -> AppResult<bool> {
        let Some(mut guard) = InstallFlagGuard::try_acquire(&self.installing) else {
            return Err(AppError::user("이미 업데이트를 설치하고 있습니다."));
        };
        let fail = |dl: u64, total: Option<u64>, msg: &str| -> AppError {
            emit_error_progress(app, dl, total, msg);
            AppError::user(msg)
        };

        // Always re-fetch and re-verify release metadata before downloading/installing.
        let candidate = match fetch_latest_candidate(client, CURRENT_VERSION).await {
            Ok(c) => c,
            Err(err) => {
                emit_error_progress(app, 0, None, err.user_message());
                return Err(err);
            }
        };

        if !candidate.result.has_update {
            return Err(AppError::user("이미 최신 버전을 사용하고 있습니다."));
        }

        let (Some(asset_name), Some(asset_url), Some(sha256_url)) = (
            candidate.result.asset_name.clone(),
            candidate.asset_url.clone(),
            candidate.sha256_url.clone(),
        ) else {
            return Err(fail(
                0,
                None,
                "자동 설치에 필요한 릴리스 파일이 준비되지 않았습니다. GitHub 릴리스 페이지에서 직접 다운로드해 주세요.",
            ));
        };

        let urls_match = match (
            parse_download_url_parts(&asset_url),
            parse_download_url_parts(&sha256_url),
        ) {
            (Some((asset_tag, url_asset)), Some((sha_tag, url_sha))) => {
                asset_tag == sha_tag
                    && url_asset == asset_name
                    && url_sha == SHA256SUMS_FILENAME
            }
            _ => false,
        };
        if !candidate.result.can_install || !is_valid_asset_filename(&asset_name) || !urls_match {
            return Err(fail(0, None, "업데이트 파일 경로 검증에 실패했습니다."));
        }

        // Verify exe directory writability before spending bandwidth.
        let current_exe = std::env::current_exe().map_err(|e| {
            log::error!("current_exe failed: {e}");
            fail(0, None, "현재 실행 파일 경로를 확인할 수 없습니다.")
        })?;
        let Some(exe_dir) = current_exe.parent() else {
            return Err(fail(0, None, "현재 실행 폴더를 확인할 수 없습니다."));
        };
        if let Err(err) = ensure_dir_writable(exe_dir) {
            log::warn!("exe directory is not writable: {err}");
            return Err(fail(
                0,
                None,
                "현재 폴더에 쓰기 권한이 없어 업데이트를 진행할 수 없습니다. 권한을 확인하거나 GitHub에서 직접 다운로드해 주세요.",
            ));
        }

        let Some(updates_dir) = resolve_updates_dir() else {
            return Err(fail(0, None, "업데이트 임시 폴더를 확인할 수 없습니다."));
        };
        if let Err(err) = fs::create_dir_all(&updates_dir) {
            log::error!("failed to create updates dir {}: {err}", updates_dir.display());
            return Err(fail(0, None, "업데이트 임시 폴더를 만들지 못했습니다."));
        }

        let expected_size = candidate
            .result
            .asset_size
            .filter(|&sz| sz > 0 && sz <= MAX_ASSET_DOWNLOAD_BYTES);

        emit_progress(
            app,
            UpdateProgress {
                stage: UpdateStage::Downloading,
                downloaded_bytes: 0,
                total_bytes: expected_size,
                percent: Some(0),
                message: None,
            },
        );

        // 1. Download and parse SHA256SUMS.txt (max 64 KiB).
        let expected_digest = match fetch_expected_sha256(client, &sha256_url, &asset_name).await {
            Ok(digest) => digest,
            Err(err) => {
                emit_error_progress(app, 0, expected_size, err.user_message());
                return Err(err);
            }
        };

        // 2. Stream-download the binary to <updates_dir>/<asset_name>.part while hashing on the fly.
        let part_path = updates_dir.join(format!("{asset_name}.part"));
        let final_path = updates_dir.join(&asset_name);

        let (downloaded_bytes, total_bytes, actual_digest) = match stream_download_and_hash(
            app,
            client,
            &asset_url,
            &part_path,
            expected_size,
        )
        .await
        {
            Ok(res) => res,
            Err(err) => {
                let _ = fs::remove_file(&part_path);
                emit_error_progress(app, 0, expected_size, err.user_message());
                return Err(err);
            }
        };

        // 3. Constant-time SHA-256 verification.
        emit_progress(
            app,
            UpdateProgress {
                stage: UpdateStage::Verifying,
                downloaded_bytes,
                total_bytes: total_bytes.or(Some(downloaded_bytes)),
                percent: Some(100),
                message: None,
            },
        );

        if !constant_time_eq_32(&actual_digest, &expected_digest) {
            let _ = fs::remove_file(&part_path);
            return Err(fail(
                downloaded_bytes,
                total_bytes,
                "다운로드한 파일의 무결성(SHA-256) 검증에 실패했습니다. 잠시 후 다시 시도해 주세요.",
            ));
        }

        // 4. Move verified .part file to final .exe inside updates dir.
        let _ = fs::remove_file(&final_path);
        if let Err(err) = fs::rename(&part_path, &final_path) {
            let _ = fs::remove_file(&part_path);
            log::error!("failed to rename verified update file: {err}");
            return Err(fail(
                downloaded_bytes,
                total_bytes,
                "업데이트 파일을 준비하는 중 오류가 발생했습니다.",
            ));
        }

        emit_progress(
            app,
            UpdateProgress {
                stage: UpdateStage::Installing,
                downloaded_bytes,
                total_bytes: total_bytes.or(Some(downloaded_bytes)),
                percent: Some(100),
                message: None,
            },
        );

        // 5. Replace current executable atomically and relaunch without invoking any shell.
        if let Err(err) = apply_self_update(&current_exe, &final_path) {
            emit_error_progress(app, downloaded_bytes, total_bytes, err.user_message());
            return Err(err);
        }

        // Keep single-flight guard locked while shutting down so no second install can start.
        guard.disarm();

        // Dispose audio & mark quitting cleanly, then delay exit slightly so IPC returns `true`.
        state.suspend.mark_quitting();
        state.background.save_on_quit(state.player.state());
        state.player.shutdown_airplay();
        state.player.dispose();

        let app_for_exit = app.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(Duration::from_millis(EXIT_DELAY_MS)).await;
            if let Some(st) = app_for_exit.try_state::<AppState>() {
                crate::teardown_aux_windows(&app_for_exit, &st.window_mode, &st.tray);
            }
            app_for_exit.exit(0);
        });

        Ok(true)
    }
}

pub fn app_info() -> AppInfo {
    AppInfo {
        version: CURRENT_VERSION.to_string(),
        repository_url: REPO_URL.to_string(),
        releases_url: RELEASES_URL.to_string(),
    }
}

/// Removes leftover `<current_exe>.old` and stale `.part`/`.exe` update downloads on startup.
pub fn cleanup_after_update() {
    if let Ok(exe) = std::env::current_exe() {
        cleanup_old_exe_for(&exe);
    }
    if let Some(updates_dir) = resolve_updates_dir() {
        cleanup_updates_dir_in(&updates_dir);
    }
}

fn old_exe_path(exe_path: &Path) -> PathBuf {
    let mut os = OsString::from(exe_path.as_os_str());
    os.push(".old");
    PathBuf::from(os)
}

fn cleanup_old_exe_for(exe_path: &Path) {
    let old = old_exe_path(exe_path);
    if old.is_file() {
        let _ = fs::remove_file(&old);
    }
}

fn cleanup_updates_dir_in(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let path = entry.path();
        let is_stale = path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("part") || ext.eq_ignore_ascii_case("exe"));
        if is_stale {
            let _ = fs::remove_file(&path);
        }
    }
}

fn resolve_updates_dir() -> Option<PathBuf> {
    crate::audio::app_local_data_dir().map(|dir| dir.join("updates"))
}

fn ensure_dir_writable(dir: &Path) -> std::io::Result<()> {
    let probe = dir.join(format!(".melodesk-update-probe-{}", std::process::id()));
    let mut file = File::create(&probe)?;
    file.write_all(b"ok")?;
    drop(file);
    let _ = fs::remove_file(&probe);
    Ok(())
}

fn rollback_exe(old_exe: &Path, current_exe: &Path, context: &str) {
    let _ = fs::remove_file(current_exe);
    if let Err(rb_err) = fs::rename(old_exe, current_exe) {
        log::error!("self-update rollback ({context}) failed: {rb_err}");
    }
}

fn apply_self_update(current_exe: &Path, verified_exe: &Path) -> AppResult<()> {
    let old_exe = old_exe_path(current_exe);
    let _ = fs::remove_file(&old_exe);

    fs::rename(current_exe, &old_exe).map_err(|err| {
        log::error!(
            "failed to rename current exe {} -> {}: {err}",
            current_exe.display(),
            old_exe.display()
        );
        AppError::user("기존 실행 파일을 백업하지 못했습니다. 폴더 권한을 확인해 주세요.")
    })?;

    // Try fast atomic rename first; fall back to copy across volumes (e.g., C: -> D:).
    let replace_result = match fs::rename(verified_exe, current_exe) {
        Ok(()) => Ok(()),
        Err(_) => fs::copy(verified_exe, current_exe).map(|_| {
            let _ = fs::remove_file(verified_exe);
        }),
    };

    if let Err(err) = replace_result {
        log::error!("failed to place updated exe: {err}");
        rollback_exe(&old_exe, current_exe, "replace");
        return Err(AppError::user(
            "새 실행 파일로 교체하지 못해 이전 버전으로 복원했습니다.",
        ));
    }

    let current_pid = std::process::id();
    if let Err(err) = Command::new(current_exe)
        .arg("--wait-pid")
        .arg(current_pid.to_string())
        .spawn()
    {
        log::error!("failed to launch updated exe: {err}");
        rollback_exe(&old_exe, current_exe, "spawn");
        return Err(AppError::user(
            "새 버전을 실행하지 못해 이전 버전으로 복원했습니다.",
        ));
    }

    Ok(())
}

fn user_agent() -> String {
    format!("MeloDesk/{CURRENT_VERSION}")
}

fn emit_progress(app: &AppHandle, progress: UpdateProgress) {
    let _ = app.emit_to("main", UPDATE_PROGRESS_EVENT, progress);
}

fn emit_error_progress(
    app: &AppHandle,
    downloaded_bytes: u64,
    total_bytes: Option<u64>,
    message: &str,
) {
    emit_progress(
        app,
        UpdateProgress {
            stage: UpdateStage::Error,
            downloaded_bytes,
            total_bytes,
            percent: None,
            message: Some(message.to_string()),
        },
    );
}

async fn fetch_latest_candidate(
    client: &reqwest::Client,
    current_version: &str,
) -> AppResult<VerifiedCandidate> {
    let resp = client
        .get(LATEST_API_URL)
        .header(USER_AGENT, user_agent())
        .header(ACCEPT, "application/vnd.github+json")
        .header(GITHUB_API_VERSION_HEADER, GITHUB_API_VERSION)
        .send()
        .await
        .map_err(|err| {
            log::warn!("GitHub release check network error: {err}");
            AppError::user(
                "업데이트 서버에 연결할 수 없습니다. 네트워크 연결을 확인한 뒤 다시 시도해 주세요.",
            )
        })?;

    let status = resp.status();
    if !status.is_success() {
        let rate_limited = status == StatusCode::TOO_MANY_REQUESTS
            || (status == StatusCode::FORBIDDEN
                && resp
                    .headers()
                    .get("x-ratelimit-remaining")
                    .and_then(|v| v.to_str().ok())
                    == Some("0"));
        if status == StatusCode::NOT_FOUND {
            return Err(AppError::user("아직 게시된 릴리스가 없습니다."));
        }
        if rate_limited || status == StatusCode::FORBIDDEN {
            return Err(AppError::user(
                "GitHub API 요청 한도를 초과했습니다. 잠시 후 다시 시도해 주세요.",
            ));
        }
        return Err(AppError::user(format!(
            "업데이트 정보를 불러오지 못했습니다 (HTTP {}). 잠시 후 다시 시도해 주세요.",
            status.as_u16()
        )));
    }

    let bytes = crate::read_bounded_bytes(resp, MAX_RELEASE_JSON_BYTES)
        .await
        .map_err(|err| {
            log::warn!("GitHub release JSON bounded read failed: {err}");
            AppError::user("업데이트 응답을 읽는 중 오류가 발생했습니다.")
        })?;

    let release: GitHubRelease = serde_json::from_slice(&bytes).map_err(|err| {
        log::warn!("GitHub release JSON parse failed: {err}");
        AppError::user("업데이트 정보를 해석할 수 없습니다.")
    })?;

    Ok(build_candidate_from_release(current_version, release))
}

fn build_candidate_from_release(
    current_version: &str,
    release: GitHubRelease,
) -> VerifiedCandidate {
    let latest_version = normalize_version_str(&release.tag_name);
    let has_update = is_newer_version(current_version, &latest_version);

    let published_at = release
        .published_at
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let release_notes = truncate_chars(
        release.body.as_deref().unwrap_or("").trim(),
        MAX_RELEASE_NOTES_CHARS,
    );

    let release_url = release
        .html_url
        .as_deref()
        .and_then(is_safe_external_url)
        .filter(|u| u.starts_with(REPO_URL))
        .unwrap_or_else(|| RELEASES_URL.to_string());

    let expected_tag = release.tag_name.trim();
    let matched_asset = select_release_asset(&release.assets, expected_tag);
    let sha256_asset = select_sha256_asset(&release.assets, expected_tag);

    let can_install = has_update && matched_asset.is_some() && sha256_asset.is_some();

    let (asset_name, asset_size, asset_url) = match matched_asset {
        Some(asset) => (
            Some(asset.name.clone()),
            asset.size,
            Some(asset.browser_download_url.clone()),
        ),
        None => (None, None, None),
    };
    let sha256_url = sha256_asset.map(|a| a.browser_download_url.clone());

    VerifiedCandidate {
        result: UpdateCheckResult {
            current_version: normalize_version_str(current_version),
            latest_version,
            has_update,
            published_at,
            release_notes,
            release_url,
            asset_name,
            asset_size,
            can_install,
        },
        asset_url,
        sha256_url,
    }
}

fn select_bound_asset<'a>(
    assets: &'a [GitHubAsset],
    expected_tag: &str,
    expected_name: &str,
) -> Option<&'a GitHubAsset> {
    if expected_tag.is_empty() || !is_valid_asset_filename(expected_name) {
        return None;
    }
    assets.iter().find(|a| {
        a.name == expected_name
            && parse_download_url_parts(&a.browser_download_url)
                == Some((expected_tag, expected_name))
    })
}

fn select_release_asset<'a>(
    assets: &'a [GitHubAsset],
    expected_tag: &str,
) -> Option<&'a GitHubAsset> {
    select_bound_asset(assets, expected_tag, RELEASE_ASSET_NAME)
}

fn select_sha256_asset<'a>(
    assets: &'a [GitHubAsset],
    expected_tag: &str,
) -> Option<&'a GitHubAsset> {
    select_bound_asset(assets, expected_tag, SHA256SUMS_FILENAME)
}

async fn fetch_expected_sha256(
    client: &reqwest::Client,
    sha256_url: &str,
    asset_name: &str,
) -> AppResult<[u8; 32]> {
    if !is_valid_download_url(sha256_url) || !is_valid_asset_filename(asset_name) {
        return Err(AppError::user("체크섬 파일 URL 검증에 실패했습니다."));
    }

    let resp = client
        .get(sha256_url)
        .header(USER_AGENT, user_agent())
        .send()
        .await
        .map_err(|err| {
            log::warn!("SHA256SUMS.txt fetch failed: {err}");
            AppError::user("무결성 검증 파일(SHA256SUMS.txt)을 다운로드하지 못했습니다.")
        })?;

    if !resp.status().is_success() {
        return Err(AppError::user(format!(
            "무결성 검증 파일을 불러오지 못했습니다 (HTTP {}).",
            resp.status().as_u16()
        )));
    }

    let bytes = crate::read_bounded_bytes(resp, MAX_SHA256SUMS_BYTES)
        .await
        .map_err(|err| {
            log::warn!("SHA256SUMS.txt bounded read failed: {err}");
            AppError::user("무결성 검증 파일의 크기가 허용 범위를 초과했습니다.")
        })?;

    let text = std::str::from_utf8(&bytes)
        .map_err(|_| AppError::user("무결성 검증 파일 형식이 올바르지 않습니다."))?;

    parse_sha256_sums(text, asset_name)
        .ok_or_else(|| AppError::user("무결성 검증 파일에서 실행 파일 해시를 찾을 수 없습니다."))
}

async fn stream_download_and_hash(
    app: &AppHandle,
    client: &reqwest::Client,
    asset_url: &str,
    part_path: &Path,
    expected_size: Option<u64>,
) -> AppResult<(u64, Option<u64>, [u8; 32])> {
    if !is_valid_download_url(asset_url) {
        return Err(AppError::user("다운로드 URL 검증에 실패했습니다."));
    }

    let mut resp = client
        .get(asset_url)
        .header(USER_AGENT, user_agent())
        .timeout(DOWNLOAD_TIMEOUT)
        .send()
        .await
        .map_err(|err| {
            log::warn!("update asset download failed to start: {err}");
            AppError::user("업데이트 파일을 다운로드하지 못했습니다. 네트워크를 확인해 주세요.")
        })?;

    if !resp.status().is_success() {
        return Err(AppError::user(format!(
            "업데이트 파일을 다운로드하지 못했습니다 (HTTP {}).",
            resp.status().as_u16()
        )));
    }

    if let Some(cl) = resp.content_length() {
        if cl > MAX_ASSET_DOWNLOAD_BYTES {
            return Err(AppError::user(
                "업데이트 파일 크기가 허용 한도(64 MiB)를 초과했습니다.",
            ));
        }
    }

    let total_bytes = resp
        .content_length()
        .filter(|&n| n > 0)
        .or(expected_size);

    let file = File::create(part_path).map_err(|err| {
        log::error!("failed to create {}: {err}", part_path.display());
        AppError::user("업데이트 임시 파일을 만들지 못했습니다.")
    })?;
    let mut writer = BufWriter::new(file);
    let mut hasher = Sha256::new();
    let mut downloaded: u64 = 0;
    let mut last_emit = Instant::now();
    let mut last_percent: Option<u8> = Some(0);

    while let Some(chunk) = resp.chunk().await.map_err(|err| {
        log::warn!("update download stream interrupted: {err}");
        AppError::user("업데이트 다운로드 중 연결이 끊어졌습니다. 다시 시도해 주세요.")
    })? {
        let next_downloaded = downloaded.saturating_add(chunk.len() as u64);
        if next_downloaded > MAX_ASSET_DOWNLOAD_BYTES {
            return Err(AppError::user(
                "업데이트 파일 크기가 허용 한도(64 MiB)를 초과했습니다.",
            ));
        }
        writer.write_all(&chunk).map_err(|err| {
            log::error!("failed to write update chunk: {err}");
            AppError::user("업데이트 파일을 디스크에 저장하는 중 오류가 발생했습니다.")
        })?;
        hasher.update(&chunk);
        downloaded = next_downloaded;

        let percent = compute_progress_percent(downloaded, total_bytes);
        let now = Instant::now();
        if should_emit_progress(last_emit, now, last_percent, percent) {
            emit_progress(
                app,
                UpdateProgress {
                    stage: UpdateStage::Downloading,
                    downloaded_bytes: downloaded,
                    total_bytes,
                    percent,
                    message: None,
                },
            );
            last_emit = now;
            last_percent = percent;
        }
    }

    if downloaded == 0 {
        return Err(AppError::user("다운로드한 업데이트 파일이 비어 있습니다."));
    }

    writer.flush().map_err(|err| {
        log::error!("failed to flush update file: {err}");
        AppError::user("업데이트 파일을 저장하는 중 오류가 발생했습니다.")
    })?;
    drop(writer);

    let digest: [u8; 32] = hasher.finalize().into();
    Ok((downloaded, total_bytes, digest))
}

fn compute_progress_percent(downloaded: u64, total_bytes: Option<u64>) -> Option<u8> {
    let total = total_bytes.filter(|&t| t > 0)?;
    Some(((downloaded.saturating_mul(100)) / total).min(100) as u8)
}

fn should_emit_progress(
    last_emit: Instant,
    now: Instant,
    last_percent: Option<u8>,
    current_percent: Option<u8>,
) -> bool {
    if now.duration_since(last_emit) >= PROGRESS_THROTTLE_INTERVAL {
        return true;
    }
    match (last_percent, current_percent) {
        (Some(prev), Some(curr)) => curr.saturating_sub(prev) >= PROGRESS_MIN_PERCENT_STEP,
        (None, Some(_)) => true,
        _ => false,
    }
}

pub(crate) fn is_valid_asset_filename(name: &str) -> bool {
    if name.is_empty() || name.len() > 128 {
        return false;
    }
    if name.starts_with('.') || name.starts_with('-') || name.contains("..") {
        return false;
    }
    name.bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// Parses and strictly validates `https://github.com/maynut02/MeloDesk/releases/download/<tag>/<filename>`,
/// rejecting raw backslashes, percent-encoding, traversal, and URL-normalization discrepancies (BE-10).
fn parse_download_url_parts(raw: &str) -> Option<(&str, &str)> {
    if !raw.starts_with(DOWNLOAD_PREFIX)
        || raw.bytes().any(|b| {
            b.is_ascii_control()
                || b.is_ascii_whitespace()
                || matches!(b, b'\\' | b'%' | b'?' | b'#')
        })
    {
        return None;
    }
    let rest = raw.strip_prefix(DOWNLOAD_PREFIX)?;
    let mut parts = rest.split('/');
    let (Some(tag), Some(filename), None) = (parts.next(), parts.next(), parts.next()) else {
        return None;
    };
    if tag.is_empty()
        || tag.len() > 128
        || tag == "."
        || tag == ".."
        || tag.contains("..")
        || !tag
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'+'))
        || !is_valid_asset_filename(filename)
    {
        return None;
    }
    let url = Url::parse(raw).ok()?;
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || url.host_str() != Some("github.com")
        || url.as_str() != raw
    {
        return None;
    }
    Some((tag, filename))
}

pub(crate) fn is_valid_download_url(raw: &str) -> bool {
    parse_download_url_parts(raw).is_some()
}

pub(crate) fn parse_sha256_sums(contents: &str, target_filename: &str) -> Option<[u8; 32]> {
    if !is_valid_asset_filename(target_filename) {
        return None;
    }
    let body = contents.strip_prefix('\u{feff}').unwrap_or(contents);
    let mut matched: Option<[u8; 32]> = None;

    for raw_line in body.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some(split_at) = line.find(|c: char| c.is_ascii_whitespace()) else {
            continue;
        };
        let (hash_part, rest) = line.split_at(split_at);
        let file_part = rest.trim_start();
        if file_part.is_empty() {
            continue;
        }
        let file_part = file_part.strip_prefix('*').unwrap_or(file_part);
        let file_part = file_part.strip_prefix("./").unwrap_or(file_part);
        let file_part = file_part.trim();

        if file_part != target_filename {
            continue;
        }
        if hash_part.len() != 64 || !hash_part.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let decoded = hex::decode(hash_part).ok()?;
        let digest: [u8; 32] = decoded.try_into().ok()?;
        if let Some(prev) = matched {
            if !constant_time_eq_32(&prev, &digest) {
                return None;
            }
        } else {
            matched = Some(digest);
        }
    }

    matched
}

pub(crate) fn constant_time_eq_32(a: &[u8; 32], b: &[u8; 32]) -> bool {
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    std::hint::black_box(diff) == 0
}

fn normalize_version_str(raw: &str) -> String {
    let trimmed = raw.trim();
    trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed)
        .to_string()
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    let mut iter = text.char_indices();
    match iter.nth(max_chars) {
        Some((byte_idx, _)) => text[..byte_idx].to_string(),
        None => text.to_string(),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum PrereleaseIdent {
    Numeric(u64),
    AlphaNumeric(String),
}

impl Ord for PrereleaseIdent {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Self::Numeric(a), Self::Numeric(b)) => a.cmp(b),
            (Self::Numeric(_), Self::AlphaNumeric(_)) => Ordering::Less,
            (Self::AlphaNumeric(_), Self::Numeric(_)) => Ordering::Greater,
            (Self::AlphaNumeric(a), Self::AlphaNumeric(b)) => a.cmp(b),
        }
    }
}

impl PartialOrd for PrereleaseIdent {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SemVer {
    major: u64,
    minor: u64,
    patch: u64,
    prerelease: Option<Vec<PrereleaseIdent>>,
}

impl Ord for SemVer {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| match (&self.prerelease, &other.prerelease) {
                (None, None) => Ordering::Equal,
                (None, Some(_)) => Ordering::Greater,
                (Some(_), None) => Ordering::Less,
                (Some(a), Some(b)) => a.cmp(b),
            })
    }
}

impl PartialOrd for SemVer {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

fn parse_semver(raw: &str) -> Option<SemVer> {
    let trimmed = raw.trim();
    let without_v = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed);

    // Strip optional build metadata (`+...`) after validating SemVer 2.0.0 §10 non-empty segments.
    let without_build = match without_v.split_once('+') {
        Some((before, build)) => {
            if build.is_empty()
                || build.split('.').any(|seg| {
                    seg.is_empty()
                        || !seg
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
                })
            {
                return None;
            }
            before
        }
        None => without_v,
    };

    let (core, pre_str) = match without_build.split_once('-') {
        Some((c, p)) => (c, Some(p)),
        None => (without_build, None),
    };

    let mut nums = core.split('.');
    let major = parse_uint(nums.next()?)?;
    let minor = parse_uint(nums.next()?)?;
    let patch = parse_uint(nums.next()?)?;
    if nums.next().is_some() {
        return None;
    }

    let prerelease = match pre_str {
        None => None,
        Some(pre) => {
            if pre.is_empty() {
                return None;
            }
            let mut idents = Vec::new();
            for part in pre.split('.') {
                if part.is_empty()
                    || !part
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-')
                {
                    return None;
                }
                if part.bytes().all(|b| b.is_ascii_digit()) {
                    // SemVer 2.0.0 §9: numeric prerelease identifiers MUST NOT include leading zeros.
                    idents.push(PrereleaseIdent::Numeric(parse_uint(part)?));
                } else {
                    idents.push(PrereleaseIdent::AlphaNumeric(part.to_string()));
                }
            }
            Some(idents)
        }
    };

    Some(SemVer {
        major,
        minor,
        patch,
        prerelease,
    })
}

fn parse_uint(s: &str) -> Option<u64> {
    if s.is_empty()
        || (s.len() > 1 && s.starts_with('0'))
        || !s.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    s.parse::<u64>().ok()
}

pub fn is_newer_version(current: &str, latest: &str) -> bool {
    match (parse_semver(current), parse_semver(latest)) {
        (Some(cur), Some(lat)) => lat > cur,
        _ => false,
    }
}

#[cfg(test)]
pub(crate) mod prop_bridge {
    use super::*;

    pub(crate) const RELEASES_URL: &str = super::RELEASES_URL;
    pub(crate) const RELEASE_ASSET_NAME: &str = super::RELEASE_ASSET_NAME;
    pub(crate) const SHA256SUMS_FILENAME: &str = super::SHA256SUMS_FILENAME;

    pub(crate) fn parse_semver_valid(raw: &str) -> bool {
        super::parse_semver(raw).is_some()
    }
    pub(crate) fn compare_semver(a: &str, b: &str) -> Option<Ordering> {
        Some(super::parse_semver(a)?.cmp(&super::parse_semver(b)?))
    }
    pub(crate) fn parse_download_url_parts(raw: &str) -> Option<(&str, &str)> {
        super::parse_download_url_parts(raw)
    }
    pub(crate) fn build_candidate(
        current_version: &str,
        tag_name: String,
        html_url: Option<String>,
        assets: Vec<(String, Option<u64>, String)>,
    ) -> (UpdateCheckResult, Option<String>, Option<String>) {
        let release = GitHubRelease {
            tag_name,
            published_at: None,
            body: None,
            html_url,
            assets: assets
                .into_iter()
                .map(|(name, size, browser_download_url)| GitHubAsset {
                    name,
                    size,
                    browser_download_url,
                })
                .collect(),
        };
        let cand = super::build_candidate_from_release(current_version, release);
        (cand.result, cand.asset_url, cand.sha256_url)
    }
    pub(crate) fn test_install_guard(flag: &Arc<AtomicBool>, disarm: bool) -> bool {
        let Some(mut guard) = InstallFlagGuard::try_acquire(flag) else {
            return false;
        };
        if disarm {
            guard.disarm();
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_comparison_handles_major_minor_patch_v_prefix_prerelease_and_invalid() {
        // Basic major/minor/patch ordering
        assert!(is_newer_version("0.1.0", "0.1.1"));
        assert!(is_newer_version("0.1.0", "0.2.0"));
        assert!(is_newer_version("0.9.9", "1.0.0"));
        assert!(is_newer_version("1.2.3", "1.10.0"));
        assert!(!is_newer_version("0.1.0", "0.1.0"));
        assert!(!is_newer_version("0.2.0", "0.1.9"));
        assert!(!is_newer_version("2.0.0", "1.9.9"));

        // Leading v / V prefixes
        assert!(is_newer_version("0.1.0", "v0.2.0"));
        assert!(is_newer_version("v0.1.0", "V0.1.1"));
        assert!(!is_newer_version("v1.0.0", "1.0.0"));

        // Release vs prerelease precedence
        assert!(is_newer_version("0.2.0-rc.1", "0.2.0"));
        assert!(!is_newer_version("0.2.0", "0.2.0-rc.1"));
        assert!(is_newer_version("0.2.0-alpha.1", "0.2.0-alpha.2"));
        assert!(is_newer_version("0.2.0-alpha.2", "0.2.0-alpha.10"));
        assert!(is_newer_version("0.2.0-alpha", "0.2.0-alpha.1"));
        assert!(is_newer_version("0.2.0-alpha.1", "0.2.0-beta.1"));
        assert!(is_newer_version("0.1.0", "0.2.0-beta.1"));

        // Build metadata ignored per SemVer 2.0
        assert!(!is_newer_version("0.2.0+build1", "0.2.0+build2"));
        assert!(is_newer_version("0.1.0+abc", "0.2.0+def"));

        // Invalid versions fail closed
        assert!(!is_newer_version("0.1.0", ""));
        assert!(!is_newer_version("0.1.0", "0.2"));
        assert!(!is_newer_version("0.1.0", "0.2.0.1"));
        assert!(!is_newer_version("0.1.0", "v0.2.0-"));
        assert!(!is_newer_version("0.1.0", "v0.2.0+"));
        assert!(!is_newer_version("0.1.0", "latest"));
        assert!(!is_newer_version("bad", "1.0.0"));
        assert!(!is_newer_version("0.1.0", "+0.2.0"));
        // BE-10: strict SemVer 2.0.0 rejects leading zeros and empty build metadata dot segments.
        assert!(!is_newer_version("0.1.0", "01.0.0"));
        assert!(!is_newer_version("0.1.0", "1.01.0"));
        assert!(!is_newer_version("0.1.0", "1.0.01"));
        assert!(!is_newer_version("0.1.0", "1.0.0-01"));
        assert!(!is_newer_version("0.1.0", "1.0.0+..."));
        assert!(!is_newer_version("0.1.0", "1.0.0+a..b"));
        assert!(is_newer_version("0.1.0", "1.0.0-01a"));
        assert!(is_newer_version("0.1.0", "1.0.0-0"));
    }

    #[test]
    fn sha256_sums_parsing_and_constant_time_verify() {
        let valid_hex = "a".repeat(64);
        let other_hex = "b".repeat(64);
        let upper_hex = "ABCDEF0123456789".repeat(4);

        let sums = format!(
            "\u{feff}# release checksums\n\
             {other_hex}  Other.exe\r\n\
             {valid_hex} *MeloDesk.exe\n\
             {upper_hex}  ./MeloDesk_extra.exe\n"
        );

        let parsed_exe = parse_sha256_sums(&sums, RELEASE_ASSET_NAME).unwrap();
        let expected_exe: [u8; 32] = hex::decode(&valid_hex).unwrap().try_into().unwrap();
        assert!(constant_time_eq_32(&parsed_exe, &expected_exe));

        let parsed_other = parse_sha256_sums(&sums, "Other.exe").unwrap();
        let expected_other: [u8; 32] = hex::decode(&other_hex).unwrap().try_into().unwrap();
        assert!(constant_time_eq_32(&parsed_other, &expected_other));
        assert!(!constant_time_eq_32(&parsed_exe, &parsed_other));

        let parsed_extra = parse_sha256_sums(&sums, "MeloDesk_extra.exe").unwrap();
        let expected_extra: [u8; 32] = hex::decode(&upper_hex).unwrap().try_into().unwrap();
        assert!(constant_time_eq_32(&parsed_extra, &expected_extra));

        // Flip one bit -> must fail constant-time equality
        let mut tampered = expected_exe;
        tampered[31] ^= 0x01;
        assert!(!constant_time_eq_32(&parsed_exe, &tampered));

        // Missing file, malformed hash, wrong length, conflicting duplicates -> None
        assert_eq!(parse_sha256_sums(&sums, "Missing.exe"), None);
        assert_eq!(
            parse_sha256_sums("notahash  MeloDesk.exe\n", RELEASE_ASSET_NAME),
            None
        );
        assert_eq!(
            parse_sha256_sums(
                &format!("{}  MeloDesk.exe\n", "a".repeat(63)),
                RELEASE_ASSET_NAME
            ),
            None
        );
        let conflict = format!("{valid_hex}  MeloDesk.exe\n{other_hex}  MeloDesk.exe\n");
        assert_eq!(parse_sha256_sums(&conflict, RELEASE_ASSET_NAME), None);

        // Path traversal target name rejected
        assert_eq!(parse_sha256_sums(&sums, "../MeloDesk.exe"), None);
    }

    #[test]
    fn url_and_filename_allowlist_rejects_untrusted_sources_and_traversal() {
        assert!(is_valid_asset_filename(RELEASE_ASSET_NAME));
        assert!(is_valid_asset_filename("SHA256SUMS.txt"));

        assert!(!is_valid_asset_filename(""));
        assert!(!is_valid_asset_filename("../evil.exe"));
        assert!(!is_valid_asset_filename("sub/evil.exe"));
        assert!(!is_valid_asset_filename("sub\\evil.exe"));
        assert!(!is_valid_asset_filename("a..b.exe"));
        assert!(!is_valid_asset_filename(".hidden.exe"));
        assert!(!is_valid_asset_filename("-flag.exe"));
        assert!(!is_valid_asset_filename("bad name.exe"));
        assert!(!is_valid_asset_filename("bad\0name.exe"));

        assert!(is_valid_download_url(
            "https://github.com/maynut02/MeloDesk/releases/download/v0.2.0/MeloDesk.exe"
        ));
        assert!(is_valid_download_url(
            "https://github.com/maynut02/MeloDesk/releases/download/v0.2.0/SHA256SUMS.txt"
        ));

        // Reject HTTP, wrong repo, traversal, encoded traversal, extra path depth, ports, userinfo
        assert!(!is_valid_download_url(
            "http://github.com/maynut02/MeloDesk/releases/download/v0.2.0/MeloDesk.exe"
        ));
        assert!(!is_valid_download_url(
            "https://github.com/other/MeloDesk/releases/download/v0.2.0/MeloDesk.exe"
        ));
        assert!(!is_valid_download_url(
            "https://evil-github.com/maynut02/MeloDesk/releases/download/v0.2.0/MeloDesk.exe"
        ));
        assert!(!is_valid_download_url(
            "https://github.com/maynut02/MeloDesk/releases/download/../../other/repo/evil.exe"
        ));
        assert!(!is_valid_download_url(
            "https://github.com/maynut02/MeloDesk/releases/download/v0.2.0/%2e%2e/evil.exe"
        ));
        assert!(!is_valid_download_url(
            "https://github.com/maynut02/MeloDesk/releases/download/v0.2.0/nested/file.exe"
        ));
        assert!(!is_valid_download_url(
            "https://github.com:4430/maynut02/MeloDesk/releases/download/v0.2.0/MeloDesk.exe"
        ));
        assert!(!is_valid_download_url(
            "https://user@github.com/maynut02/MeloDesk/releases/download/v0.2.0/MeloDesk.exe"
        ));
        // BE-10: reject raw backslash traversal and percent-encoded tags (e.g. %00).
        assert!(!is_valid_download_url(
            "https://github.com/maynut02/MeloDesk/releases/download/v0.1.0\\..\\evil/MeloDesk.exe"
        ));
        assert!(!is_valid_download_url(
            "https://github.com/maynut02/MeloDesk/releases/download/v0.1.0%00/MeloDesk.exe"
        ));
    }

    #[test]
    fn release_candidate_selection_enforces_checksum_asset_and_truncates_notes() {
        let long_notes = "가".repeat(4500);
        let release = GitHubRelease {
            tag_name: "v0.2.0".to_string(),
            published_at: Some("2026-06-01T12:00:00Z".to_string()),
            body: Some(long_notes),
            html_url: Some("https://github.com/maynut02/MeloDesk/releases/tag/v0.2.0".to_string()),
            assets: vec![
                GitHubAsset {
                    name: "OtherFile.exe".to_string(),
                    size: Some(9_999_999),
                    browser_download_url: "https://github.com/maynut02/MeloDesk/releases/download/v0.2.0/OtherFile.exe".to_string(),
                },
                GitHubAsset {
                    name: RELEASE_ASSET_NAME.to_string(),
                    size: Some(13_500_000),
                    browser_download_url: "https://github.com/maynut02/MeloDesk/releases/download/v0.2.0/MeloDesk.exe".to_string(),
                },
                GitHubAsset {
                    name: "SHA256SUMS.txt".to_string(),
                    size: Some(128),
                    browser_download_url: "https://github.com/maynut02/MeloDesk/releases/download/v0.2.0/SHA256SUMS.txt".to_string(),
                },
            ],
        };

        let candidate = build_candidate_from_release("0.1.0", release);
        assert!(candidate.result.has_update);
        assert!(candidate.result.can_install);
        assert_eq!(candidate.result.latest_version, "0.2.0");
        assert_eq!(
            candidate.result.asset_name.as_deref(),
            Some(RELEASE_ASSET_NAME)
        );
        assert_eq!(candidate.result.asset_size, Some(13_500_000));
        assert_eq!(
            candidate.result.release_notes.chars().count(),
            MAX_RELEASE_NOTES_CHARS
        );

        // Missing SHA256SUMS.txt disables can_install
        let no_sums_release = GitHubRelease {
            tag_name: "v0.2.0".to_string(),
            published_at: None,
            body: None,
            html_url: Some("https://evil.example/release".to_string()),
            assets: vec![GitHubAsset {
                name: RELEASE_ASSET_NAME.to_string(),
                size: Some(13_500_000),
                browser_download_url: "https://github.com/maynut02/MeloDesk/releases/download/v0.2.0/MeloDesk.exe".to_string(),
            }],
        };
        let no_sums = build_candidate_from_release("0.1.0", no_sums_release);
        assert!(no_sums.result.has_update);
        assert!(!no_sums.result.can_install);
        // Untrusted html_url falls back to RELEASES_URL
        assert_eq!(no_sums.result.release_url, RELEASES_URL);

        // Unrecognized asset name is ignored and disables can_install
        let wrong_asset_release = GitHubRelease {
            tag_name: "v0.2.0".to_string(),
            published_at: None,
            body: None,
            html_url: None,
            assets: vec![
                GitHubAsset {
                    name: "OtherApp.exe".to_string(),
                    size: Some(10_000_000),
                    browser_download_url: "https://github.com/maynut02/MeloDesk/releases/download/v0.2.0/OtherApp.exe".to_string(),
                },
                GitHubAsset {
                    name: "SHA256SUMS.txt".to_string(),
                    size: Some(128),
                    browser_download_url: "https://github.com/maynut02/MeloDesk/releases/download/v0.2.0/SHA256SUMS.txt".to_string(),
                },
            ],
        };
        let wrong_asset = build_candidate_from_release("0.1.0", wrong_asset_release);
        assert!(wrong_asset.result.has_update);
        assert!(!wrong_asset.result.can_install);
        assert_eq!(wrong_asset.result.asset_name, None);

        // BE-10: URL tag or filename mismatched against release.tag_name / asset.name is rejected.
        let mismatched_tag = GitHubRelease {
            tag_name: "v9.9.9".to_string(),
            published_at: None,
            body: None,
            html_url: None,
            assets: vec![
                GitHubAsset {
                    name: RELEASE_ASSET_NAME.to_string(),
                    size: Some(10_000_000),
                    browser_download_url: "https://github.com/maynut02/MeloDesk/releases/download/v0.1.0/MeloDesk.exe".to_string(),
                },
                GitHubAsset {
                    name: "SHA256SUMS.txt".to_string(),
                    size: Some(128),
                    browser_download_url: "https://github.com/maynut02/MeloDesk/releases/download/v9.9.9/SHA256SUMS.txt".to_string(),
                },
            ],
        };
        let bad_tag = build_candidate_from_release("0.1.0", mismatched_tag);
        assert!(!bad_tag.result.can_install);
        assert_eq!(bad_tag.result.asset_name, None);
    }

    #[test]
    fn cleanup_helpers_remove_old_exe_and_stale_update_files() {
        let unique = format!(
            "melodesk_cleanup_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let dir = std::env::temp_dir().join(unique);
        fs::create_dir_all(&dir).unwrap();

        let fake_exe = dir.join("MeloDesk.exe");
        let old_exe = old_exe_path(&fake_exe);
        assert_eq!(old_exe, dir.join("MeloDesk.exe.old"));
        fs::write(&old_exe, b"old").unwrap();
        cleanup_old_exe_for(&fake_exe);
        assert!(!old_exe.exists());

        let part = dir.join("MeloDesk.exe.part");
        let stale_exe = dir.join("MeloDesk.exe");
        let keep_txt = dir.join("keep.txt");
        fs::write(&part, b"partial").unwrap();
        fs::write(&stale_exe, b"exe").unwrap();
        fs::write(&keep_txt, b"keep").unwrap();

        cleanup_updates_dir_in(&dir);
        assert!(!part.exists());
        assert!(!stale_exe.exists());
        assert!(keep_txt.exists());

        let _ = fs::remove_file(&keep_txt);
        let _ = fs::remove_dir(&dir);
    }

    #[test]
    fn update_progress_and_info_serialize_exact_camel_case_wire_contract() {
        let info = AppInfo {
            version: "0.1.0".to_string(),
            repository_url: REPO_URL.to_string(),
            releases_url: RELEASES_URL.to_string(),
        };
        let info_json = serde_json::to_value(&info).unwrap();
        assert_eq!(info_json["version"], "0.1.0");
        assert!(info_json.get("installKind").is_none());
        assert_eq!(info_json["repositoryUrl"], REPO_URL);
        assert_eq!(info_json["releasesUrl"], RELEASES_URL);

        let progress_ok = UpdateProgress {
            stage: UpdateStage::Downloading,
            downloaded_bytes: 500,
            total_bytes: Some(1000),
            percent: Some(50),
            message: None,
        };
        let p_json = serde_json::to_value(&progress_ok).unwrap();
        assert_eq!(p_json["stage"], "downloading");
        assert_eq!(p_json["downloadedBytes"], 500);
        assert_eq!(p_json["totalBytes"], 1000);
        assert_eq!(p_json["percent"], 50);
        assert!(p_json.get("message").is_none());

        let progress_err = UpdateProgress {
            stage: UpdateStage::Error,
            downloaded_bytes: 500,
            total_bytes: Some(1000),
            percent: None,
            message: Some("실패".to_string()),
        };
        let e_json = serde_json::to_value(&progress_err).unwrap();
        assert_eq!(e_json["stage"], "error");
        assert_eq!(e_json["message"], "실패");
    }

    #[test]
    fn install_flag_guard_enforces_single_flight_and_disarm() {
        let flag = Arc::new(AtomicBool::new(false));
        {
            let guard = InstallFlagGuard::try_acquire(&flag);
            assert!(guard.is_some());
            assert!(InstallFlagGuard::try_acquire(&flag).is_none());
        }
        // Dropped while armed -> flag released
        {
            let mut guard = InstallFlagGuard::try_acquire(&flag).unwrap();
            guard.disarm();
        }
        // Disarmed before drop -> stays locked during shutdown window
        assert!(InstallFlagGuard::try_acquire(&flag).is_none());
    }
}

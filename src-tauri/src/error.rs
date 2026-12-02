use std::fmt;

pub const UNEXPECTED: &str = "일시적인 오류가 발생했습니다. 잠시 후 다시 시도해 주세요.";
pub const LRCLIB_DOWN: &str = "LRCLIB에 연결할 수 없습니다. 잠시 후 다시 시도해 주세요.";
pub const LYRICS_SEARCH_DOWN: &str = "가사를 검색할 수 없습니다. 잠시 후 다시 시도해 주세요.";
pub const MUSIC_LYRICS_DOWN: &str = "YouTube Music에서 가사를 받을 수 없습니다. 잠시 후 다시 시도해 주세요.";
pub const BAD_REQUEST: &str = "잘못된 요청입니다.";
pub const NEED_ACCOUNT: &str = "YouTube Music 계정을 연결해 주세요.";

#[derive(Debug)]
pub enum AppError {
    User(String),
    Internal(String),
}

impl AppError {
    pub fn user(msg: impl Into<String>) -> Self {
        Self::User(msg.into())
    }

    pub fn internal(msg: impl Into<String>) -> Self {
        Self::Internal(msg.into())
    }

    pub fn user_message(&self) -> &str {
        match self {
            Self::User(msg) => msg,
            Self::Internal(_) => UNEXPECTED,
        }
    }
}

impl fmt::Display for AppError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::User(msg) => write!(f, "{msg}"),
            Self::Internal(msg) => write!(f, "{msg}"),
        }
    }
}

impl std::error::Error for AppError {}

impl From<rusqlite::Error> for AppError {
    fn from(err: rusqlite::Error) -> Self {
        Self::Internal(format!("SQLite error: {err}"))
    }
}

impl From<reqwest::Error> for AppError {
    fn from(err: reqwest::Error) -> Self {
        Self::Internal(format!("HTTP error: {err}"))
    }
}

impl From<serde_json::Error> for AppError {
    fn from(err: serde_json::Error) -> Self {
        Self::Internal(format!("JSON error: {err}"))
    }
}

impl From<std::io::Error> for AppError {
    fn from(err: std::io::Error) -> Self {
        Self::Internal(format!("IO error: {err}"))
    }
}

pub type AppResult<T> = Result<T, AppError>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SmtcButton {
    Play,
    Pause,
    Stop,
    Next,
    Previous,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SmtcStatus {
    Closed,
    Changing,
    Stopped,
    Playing,
    Paused,
}

/// Validates that a thumbnail URL is `https://` on YouTube's image CDNs before passing it to
/// WinRT `Uri::CreateUri` / `RandomAccessStreamReference::CreateFromUri` (blocks `file://`,
/// UNC SMB NTLMv2 leaks, `http://`, and arbitrary hosts/IPs).
pub(crate) fn is_allowed_thumbnail_url(raw: &str) -> bool {
    let Ok(parsed) = url::Url::parse(raw) else {
        return false;
    };
    let Some(host) = crate::audio::normalize_https_domain_host(&parsed) else {
        return false;
    };
    host == "music.youtube.com"
        || crate::audio::is_strict_subdomain(&host, "ytimg.com")
        || crate::audio::is_strict_subdomain(&host, "googleusercontent.com")
        || crate::audio::is_strict_subdomain(&host, "ggpht.com")
}

/// Converts milliseconds to non-negative WinRT `TimeSpan` 100ns ticks, saturating at `i64::MAX`
/// so huge `u64` values (`> i64::MAX`) can never wrap to a negative `TimeSpan`.
#[inline]
pub(crate) fn ms_to_timespan_ticks(ms: u64) -> i64 {
    i64::try_from(ms).unwrap_or(i64::MAX).saturating_mul(10_000)
}

#[cfg(windows)]
mod imp {
    use super::{SmtcButton, SmtcStatus};
    use crate::audio::lock_unpoison;
    use std::sync::atomic::{AtomicU8, Ordering};
    use std::sync::{Arc, Mutex};
    use windows::Foundation::{TimeSpan, TypedEventHandler, Uri};
    use windows::Media::{
        MediaPlaybackStatus, MediaPlaybackType, SystemMediaTransportControls,
        SystemMediaTransportControlsButton, SystemMediaTransportControlsButtonPressedEventArgs,
        SystemMediaTransportControlsTimelineProperties,
    };
    use windows::Storage::Streams::RandomAccessStreamReference;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::WinRT::{
        ISystemMediaTransportControlsInterop, RoInitialize, RO_INIT_MULTITHREADED,
    };
    use windows_core::{factory, Ref, HSTRING};

    const STATUS_UNSET: u8 = u8::MAX;

    #[inline]
    fn status_to_u8(status: SmtcStatus) -> u8 {
        match status {
            SmtcStatus::Closed => 0,
            SmtcStatus::Changing => 1,
            SmtcStatus::Stopped => 2,
            SmtcStatus::Playing => 3,
            SmtcStatus::Paused => 4,
        }
    }

    struct CachedMetadata {
        title: String,
        artist: String,
        thumbnail_url: Option<String>,
    }

    struct TimelineCache {
        props: Option<SystemMediaTransportControlsTimelineProperties>,
        last_position_ms: u64,
        last_end_ms: u64,
        initialized: bool,
    }

    pub struct SmtcController {
        controls: SystemMediaTransportControls,
        button_token: Option<i64>,
        last_status: AtomicU8,
        last_metadata: Mutex<Option<CachedMetadata>>,
        timeline: Mutex<TimelineCache>,
    }

    impl SmtcController {
        pub fn attach(
            hwnd: isize,
            on_button: Arc<dyn Fn(SmtcButton) + Send + Sync>,
        ) -> Result<Self, String> {
            if hwnd == 0 {
                return Err("SMTC attach called with null HWND".to_string());
            }

            // Ensure WinRT is initialized on this thread (RPC_E_CHANGED_MODE if STA is fine).
            unsafe {
                let _ = RoInitialize(RO_INIT_MULTITHREADED);
            }

            let interop: ISystemMediaTransportControlsInterop =
                factory::<SystemMediaTransportControls, ISystemMediaTransportControlsInterop>()
                    .map_err(|e| format!("SMTC interop factory failed: {e}"))?;

            let controls: SystemMediaTransportControls = unsafe {
                interop
                    .GetForWindow::<SystemMediaTransportControls>(HWND(
                        hwnd as *mut core::ffi::c_void,
                    ))
                    .map_err(|e| format!("SMTC GetForWindow failed: {e}"))?
            };

            controls
                .SetIsEnabled(true)
                .map_err(|e| format!("SMTC SetIsEnabled failed: {e}"))?;
            let _ = controls.SetIsPlayEnabled(true);
            let _ = controls.SetIsPauseEnabled(true);
            let _ = controls.SetIsNextEnabled(true);
            let _ = controls.SetIsPreviousEnabled(true);
            let _ = controls.SetIsStopEnabled(true);
            let initial_status = if controls
                .SetPlaybackStatus(MediaPlaybackStatus::Stopped)
                .is_ok()
            {
                status_to_u8(SmtcStatus::Stopped)
            } else {
                STATUS_UNSET
            };

            let handler = TypedEventHandler::<
                SystemMediaTransportControls,
                SystemMediaTransportControlsButtonPressedEventArgs,
            >::new(
                move |_sender: Ref<SystemMediaTransportControls>,
                      args: Ref<SystemMediaTransportControlsButtonPressedEventArgs>| {
                    if let Some(args) = args.as_ref() {
                        if let Ok(button) = args.Button() {
                            match button {
                                SystemMediaTransportControlsButton::Play => {
                                    on_button(SmtcButton::Play)
                                }
                                SystemMediaTransportControlsButton::Pause => {
                                    on_button(SmtcButton::Pause)
                                }
                                SystemMediaTransportControlsButton::Stop => {
                                    on_button(SmtcButton::Stop)
                                }
                                SystemMediaTransportControlsButton::Next => {
                                    on_button(SmtcButton::Next)
                                }
                                SystemMediaTransportControlsButton::Previous => {
                                    on_button(SmtcButton::Previous)
                                }
                                _ => {}
                            }
                        }
                    }
                    Ok(())
                },
            );

            let token = controls
                .ButtonPressed(&handler)
                .map_err(|e| format!("SMTC ButtonPressed subscribe failed: {e}"))?;

            Ok(Self {
                controls,
                button_token: Some(token),
                last_status: AtomicU8::new(initial_status),
                last_metadata: Mutex::new(None),
                timeline: Mutex::new(TimelineCache {
                    props: None,
                    last_position_ms: 0,
                    last_end_ms: 0,
                    initialized: false,
                }),
            })
        }

        pub fn set_status(&self, status: SmtcStatus) {
            let code = status_to_u8(status);
            if self.last_status.load(Ordering::Relaxed) == code {
                return;
            }
            let mapped = match status {
                SmtcStatus::Closed => MediaPlaybackStatus::Closed,
                SmtcStatus::Changing => MediaPlaybackStatus::Changing,
                SmtcStatus::Stopped => MediaPlaybackStatus::Stopped,
                SmtcStatus::Playing => MediaPlaybackStatus::Playing,
                SmtcStatus::Paused => MediaPlaybackStatus::Paused,
            };
            if self.controls.SetPlaybackStatus(mapped).is_ok() {
                self.last_status.store(code, Ordering::Relaxed);
            }
        }

        pub fn set_metadata(&self, title: &str, artist: &str, thumbnail_url: Option<&str>) {
            let norm_thumb = thumbnail_url.filter(|u| super::is_allowed_thumbnail_url(u));
            {
                let guard = lock_unpoison(&self.last_metadata);
                if let Some(prev) = guard.as_ref() {
                    if prev.title == title
                        && prev.artist == artist
                        && prev.thumbnail_url.as_deref() == norm_thumb
                    {
                        return;
                    }
                }
            }

            let Ok(updater) = self.controls.DisplayUpdater() else {
                return;
            };
            let _ = updater.SetType(MediaPlaybackType::Music);
            if let Ok(music) = updater.MusicProperties() {
                let _ = music.SetTitle(&HSTRING::from(title));
                let _ = music.SetArtist(&HSTRING::from(artist));
            }
            if let Some(url) = norm_thumb {
                if let Ok(uri) = Uri::CreateUri(&HSTRING::from(url)) {
                    if let Ok(stream_ref) = RandomAccessStreamReference::CreateFromUri(&uri) {
                        let _ = updater.SetThumbnail(&stream_ref);
                    }
                }
            }
            if updater.Update().is_ok() {
                *lock_unpoison(&self.last_metadata) = Some(CachedMetadata {
                    title: title.to_string(),
                    artist: artist.to_string(),
                    thumbnail_url: norm_thumb.map(ToString::to_string),
                });
            }
        }

        pub fn set_timeline(&self, position_ms: u64, duration_ms: u64) {
            let end_ms = duration_ms.max(position_ms);
            let mut guard = lock_unpoison(&self.timeline);
            if guard.initialized
                && guard.last_position_ms == position_ms
                && guard.last_end_ms == end_ms
            {
                return;
            }
            let to_timespan = |ms: u64| TimeSpan {
                Duration: super::ms_to_timespan_ticks(ms),
            };
            let is_new = guard.props.is_none();
            if is_new {
                let Ok(props) = SystemMediaTransportControlsTimelineProperties::new() else {
                    return;
                };
                let _ = props.SetStartTime(to_timespan(0));
                let _ = props.SetMinSeekTime(to_timespan(0));
                guard.props = Some(props);
            }
            let Some(props) = guard.props.as_ref() else {
                return;
            };
            if is_new || !guard.initialized || guard.last_end_ms != end_ms {
                let end_ts = to_timespan(end_ms);
                let _ = props.SetEndTime(end_ts);
                let _ = props.SetMaxSeekTime(end_ts);
            }
            let _ = props.SetPosition(to_timespan(position_ms));
            if self.controls.UpdateTimelineProperties(props).is_ok() {
                guard.last_position_ms = position_ms;
                guard.last_end_ms = end_ms;
                guard.initialized = true;
            }
        }
    }

    impl Drop for SmtcController {
        fn drop(&mut self) {
            if let Some(token) = self.button_token.take() {
                let _ = self.controls.RemoveButtonPressed(token);
            }
            let _ = self.controls.SetPlaybackStatus(MediaPlaybackStatus::Closed);
            let _ = self.controls.SetIsEnabled(false);
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use super::{SmtcButton, SmtcStatus};
    use std::sync::Arc;

    pub struct SmtcController;

    impl SmtcController {
        pub fn attach(
            _hwnd: isize,
            _on_button: Arc<dyn Fn(SmtcButton) + Send + Sync>,
        ) -> Result<Self, String> {
            Ok(Self)
        }

        pub fn set_status(&self, _status: SmtcStatus) {}
        pub fn set_metadata(&self, _title: &str, _artist: &str, _thumbnail_url: Option<&str>) {}
        pub fn set_timeline(&self, _position_ms: u64, _duration_ms: u64) {}
    }
}

pub use imp::SmtcController;

#[cfg(test)]
mod tests {
    use super::{is_allowed_thumbnail_url, ms_to_timespan_ticks};

    #[test]
    fn ad10_ms_to_timespan_ticks_never_wraps_negative() {
        assert_eq!(ms_to_timespan_ticks(0), 0);
        assert_eq!(ms_to_timespan_ticks(12_345), 123_450_000);
        assert_eq!(ms_to_timespan_ticks(10_000_000_000_000_000_000), i64::MAX);
        assert_eq!(ms_to_timespan_ticks(u64::MAX), i64::MAX);
    }

    #[test]
    fn smtc_thumbnail_allowlist_blocks_file_unc_http_and_untrusted_hosts() {
        for good in [
            "https://i.ytimg.com/vi/dQw4w9WgXcQ/hqdefault.jpg",
            "https://lh3.googleusercontent.com/abc123=w544-h544-l90-rj",
            "https://yt3.ggpht.com/avatar.jpg",
            "https://music.youtube.com/img/favicon.png",
        ] {
            assert!(is_allowed_thumbnail_url(good), "should allow {good}");
        }

        for bad in [
            "file:///C:/Windows/win.ini",
            "file://attacker.example/share/leak.jpg",
            r"\\attacker.example\share\leak.jpg",
            "http://i.ytimg.com/vi/dQw4w9WgXcQ/hqdefault.jpg",
            "https://ytimg.com/bare-apex.jpg",
            "https://evil-ytimg.com/x.jpg",
            "https://i.ytimg.com.evil.com/x.jpg",
            "https://user@i.ytimg.com/x.jpg",
            "https://127.0.0.1/img.jpg",
            "https://i.ytimg.com:8443/x.jpg",
            "",
        ] {
            assert!(!is_allowed_thumbnail_url(bad), "must reject {bad}");
        }
    }
}

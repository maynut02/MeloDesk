//! Playback-only projection of NowPlaying and lib/queue.ts while the main view is absent.
//! Queue edits and outstanding playlist continuations belong to the main view.

use crate::models::{is_continuation_token, is_video_id, Track};
use serde::{Deserialize, Deserializer, Serialize};

const RESTART_AFTER_MS: u64 = 3_000;
const UP_NEXT_TRACKS: usize = 20;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Plan {
    #[serde(deserialize_with = "Queue::read_live")]
    queue: Queue,
    repeat: Repeat,
    up_next: bool,
}

// In particular, never silently discard a stored queue's `pending` jobs.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Queue {
    tracks: Vec<Track>,
    index: usize,
    suggested: Option<Suggested>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Suggested {
    seed: String,
    tracks: Vec<Track>,
    extended_from: Option<String>,
    dropped: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Repeat {
    Off,
    One,
    All,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Command<'a> {
    Previous(u64),
    Next,
    Ended,
    Crossfaded(&'a str),
    Jump {
        video_id: &'a str,
        index: Option<u64>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Action {
    Stay,
    Rewind,
    Replay,
    Play,
    Load,
    Promoted,
}

struct Request<'a> {
    from: &'a str,
    extend: bool,
    remaining: usize,
}

fn valid_track(track: &Track) -> bool {
    is_video_id(&track.video_id)
        && track
            .set_video_id
            .as_deref()
            .is_none_or(is_continuation_token)
}

fn available(track: &Track, queued: &[Track], dropped: &[String]) -> bool {
    !dropped.contains(&track.video_id) && !queued.iter().any(|t| t.video_id == track.video_id)
}

impl Suggested {
    // Keep excluded entries intact until promotion, as the UI may edit the queue again.
    fn upcoming<'a>(&'a self, queued: &'a [Track]) -> impl Iterator<Item = &'a Track> {
        self.tracks
            .iter()
            .filter(move |track| available(track, queued, &self.dropped))
    }
}

impl Queue {
    // A Plan always has a current track, even before checking the engine's video ID.
    fn read_live<'de, D: Deserializer<'de>>(input: D) -> Result<Self, D::Error> {
        let queue = Self::deserialize(input)?;
        if queue.index >= queue.tracks.len() {
            return Err(serde::de::Error::custom("invalid live queue index"));
        }
        Ok(queue)
    }

    /// Move the visible prefix through the requested song, or just the first song on skip.
    fn take_upcoming(&mut self, target: Option<&str>) -> bool {
        let Some(s) = &mut self.suggested else {
            return false;
        };
        let Some(at) = s
            .upcoming(&self.tracks)
            .position(|track| target.is_none_or(|id| track.video_id == id))
        else {
            return false;
        };
        s.tracks
            .retain(|track| available(track, &self.tracks, &s.dropped));
        let old_len = self.tracks.len();
        self.tracks.extend(s.tracks.drain(..=at));
        self.index = self.tracks.len() - 1;
        let id = &self.tracks[self.index].video_id;
        if !s.tracks.is_empty() {
            s.seed.clone_from(id);
        } else if s.dropped.is_empty() {
            self.suggested = None;
        } else {
            // Preserve exclusions, but leave a non-matching seed so askFor refills the tail.
            if s.seed == *id {
                s.seed.clone_from(&self.tracks[old_len - 1].video_id);
            }
            s.extended_from = None;
        }
        true
    }
}

impl Plan {
    pub(crate) fn is_valid_for(&self, video_id: &str) -> bool {
        self.current().video_id == video_id
            && self.queue.tracks.iter().all(valid_track)
            && self.queue.suggested.as_ref().is_none_or(|s| {
                is_video_id(&s.seed)
                    && s.extended_from.as_deref().is_none_or(is_video_id)
                    && s.dropped.iter().all(|id| is_video_id(id))
                    && s.tracks.iter().all(valid_track)
            })
    }

    pub(crate) fn queue(&self) -> &Queue {
        &self.queue
    }

    pub(crate) fn index(&self) -> usize {
        self.queue.index
    }

    pub(crate) fn current(&self) -> &Track {
        &self.queue.tracks[self.index()]
    }

    fn suggesting(&self) -> bool {
        self.up_next && self.repeat == Repeat::Off
    }

    fn next_queued(&self) -> Option<usize> {
        let next = self.index() + 1;
        if next < self.queue.tracks.len() {
            Some(next)
        } else {
            (self.repeat == Repeat::All && next > 1).then_some(0)
        }
    }

    pub(crate) fn next_id(&self) -> Option<&str> {
        if self.repeat == Repeat::One {
            return None;
        }
        let candidate = if let Some(index) = self.next_queued() {
            &self.queue.tracks[index]
        } else if self.suggesting() {
            self.queue
                .suggested
                .as_ref()?
                .upcoming(&self.queue.tracks)
                .next()?
        } else {
            return None;
        };
        (candidate.video_id != self.current().video_id).then_some(candidate.video_id.as_str())
    }

    pub(crate) fn apply(&mut self, command: Command<'_>) -> Action {
        let action = match command {
            Command::Previous(ms) if self.index() == 0 || ms > RESTART_AFTER_MS => Action::Rewind,
            Command::Previous(_) => self.select(self.index() - 1),
            Command::Ended
                if self.repeat == Repeat::One
                    || (self.repeat == Repeat::All && self.queue.tracks.len() == 1) =>
            {
                return Action::Replay;
            }
            Command::Ended | Command::Next => {
                if let Some(index) = self.next_queued() {
                    self.select(index)
                } else if self.suggesting() && self.queue.take_upcoming(None) {
                    Action::Load
                } else {
                    Action::Stay
                }
            }
            Command::Jump { video_id, index } => self.jump(video_id, index),
            Command::Crossfaded(id) => self.promote(id),
        };
        // Like want(): a rewind or resuming the same occurrence keeps single-track repeat.
        if self.repeat == Repeat::One
            && matches!(action, Action::Load | Action::Replay | Action::Promoted)
        {
            self.repeat = Repeat::Off;
        }
        action
    }

    fn select(&mut self, index: usize) -> Action {
        let from = self.current();
        let to = &self.queue.tracks[index];
        let action = if from.video_id != to.video_id {
            Action::Load
        } else if self.index() == index
            || (from.set_video_id.is_some() && from.set_video_id == to.set_video_id)
        {
            Action::Play
        } else {
            // Distinct local rows have distinct occurrence IDs even without a setVideoId.
            Action::Replay
        };
        self.queue.index = index;
        action
    }

    fn jump(&mut self, video_id: &str, index: Option<u64>) -> Action {
        if let Some(index) = index {
            let Ok(at) = usize::try_from(index) else {
                return Action::Stay;
            };
            if self
                .queue
                .tracks
                .get(at)
                .is_none_or(|t| t.video_id != video_id)
            {
                return Action::Stay;
            }
            return self.select(at);
        }
        if let Some(at) = self
            .queue
            .tracks
            .iter()
            .position(|t| t.video_id == video_id)
        {
            self.select(at)
        } else if self.queue.take_upcoming(Some(video_id)) {
            Action::Load
        } else {
            Action::Stay
        }
    }

    fn promote(&mut self, id: &str) -> Action {
        if !is_video_id(id) {
            return Action::Stay;
        }
        let next = self.index() + 1;
        if self
            .queue
            .tracks
            .get(next)
            .is_some_and(|t| t.video_id == id)
        {
            self.queue.index = next;
        } else if self.jump(id, None) == Action::Stay {
            // Deck B won a race with a queue edit. Adopt it without losing the rest of the queue.
            self.queue.tracks.insert(next, unknown_track(id));
            self.queue.index = next;
        }
        Action::Promoted
    }

    fn ask_for(&self) -> Option<Request<'_>> {
        if !self.suggesting() {
            return None;
        }
        let last = &self.queue.tracks.last()?.video_id;
        let Some(s) = self.queue.suggested.as_ref().filter(|s| s.seed == *last) else {
            return Some(Request {
                from: last,
                extend: false,
                remaining: UP_NEXT_TRACKS,
            });
        };
        let (index, tail) = s
            .upcoming(&self.queue.tracks)
            .take(UP_NEXT_TRACKS)
            .enumerate()
            .last()?;
        let remaining = UP_NEXT_TRACKS - index - 1;
        if remaining == 0 || s.extended_from.as_ref() == Some(&tail.video_id) {
            return None;
        }
        Some(Request {
            from: &tail.video_id,
            extend: true,
            remaining,
        })
    }

    pub(crate) fn request(&self) -> Option<&str> {
        self.ask_for().map(|request| request.from)
    }

    pub(crate) fn suggest(&mut self, from: &str, tracks: Vec<Track>) -> bool {
        let Some(request) = self.ask_for().filter(|request| request.from == from) else {
            return false;
        };
        let mut remaining = request.remaining;
        let extend = request.extend;
        let s = self.queue.suggested.get_or_insert_default();
        if extend {
            // Even an empty response exhausts this particular tail.
            s.extended_from = Some(from.to_owned());
        } else {
            from.clone_into(&mut s.seed);
            s.tracks.clear();
            s.extended_from = None;
        }
        for track in tracks {
            if valid_track(&track)
                && available(&track, &self.queue.tracks, &s.dropped)
                && !s.tracks.iter().any(|t| t.video_id == track.video_id)
            {
                s.tracks.push(track);
                remaining -= 1;
                if remaining == 0 {
                    break;
                }
            }
        }
        true
    }
}

fn unknown_track(id: &str) -> Track {
    Track {
        video_id: id.into(),
        title: id.into(),
        artist: String::new(),
        set_video_id: None,
        duration_sec: None,
        art_track: None,
        rank: None,
        rank_trend: None,
        plays: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const A: &str = "aaaaaaaaaaa";
    const B: &str = "bbbbbbbbbbb";
    const C: &str = "ccccccccccc";
    const D: &str = "ddddddddddd";
    const E: &str = "eeeeeeeeeee";

    fn tracks(ids: &[&str]) -> Vec<Track> {
        ids.iter().map(|id| unknown_track(id)).collect()
    }

    fn plan(ids: &[&str], index: usize, repeat: Repeat) -> Plan {
        Plan {
            queue: Queue {
                tracks: tracks(ids),
                index,
                suggested: None,
            },
            repeat,
            up_next: true,
        }
    }

    #[test]
    fn handoff_requires_a_live_matching_row_valid_ids_and_no_continuations() {
        let wire = json!({
            "queue": {
                "tracks": [{"videoId": A, "title": "song", "artist": "artist", "durationSec": 128, "setVideoId": "row-1"}],
                "index": 0,
                "suggested": {"seed": A, "tracks": tracks(&[B]), "extendedFrom": B, "dropped": [C]}
            },
            "repeat": "off", "upNext": true
        });
        let live: Plan = serde_json::from_value(wire.clone()).unwrap();
        assert!(live.is_valid_for(A));
        assert!(!live.is_valid_for(B));
        assert_eq!(serde_json::to_value(&live).unwrap(), wire);
        let mut bad = wire.clone();
        bad["queue"]["index"] = json!(1);
        assert!(serde_json::from_value::<Plan>(bad).is_err());
        let mut bad = wire.clone();
        bad["queue"]["pending"] = json!([{"kind": "album", "id": "album"}]);
        assert!(serde_json::from_value::<Plan>(bad).is_err());
        let mut bad = wire;
        bad["queue"]["suggested"]["tracks"][0]["videoId"] = json!("invalid");
        assert!(!serde_json::from_value::<Plan>(bad).unwrap().is_valid_for(A));
    }

    #[test]
    fn previous_boundary_and_manual_skip_differ_from_looping() {
        let mut p = plan(&[A, B, C], 1, Repeat::One);
        assert_eq!(p.next_id(), None);
        assert_eq!(p.apply(Command::Ended), Action::Replay);
        assert_eq!(p.apply(Command::Previous(3_001)), Action::Rewind);
        assert_eq!(p.repeat, Repeat::One);
        assert_eq!(p.apply(Command::Previous(3_000)), Action::Load);
        assert_eq!(p.index(), 0);
        assert_eq!(p.repeat, Repeat::Off);
        assert_eq!(p.apply(Command::Previous(0)), Action::Rewind);
        assert_eq!(p.next_id(), Some(B));
        p.repeat = Repeat::All;
        assert_eq!(
            p.apply(Command::Jump {
                video_id: C,
                index: None
            }),
            Action::Load
        );
        assert_eq!(p.next_id(), Some(A));
        assert_eq!(p.apply(Command::Ended), Action::Load);
        assert_eq!(p.index(), 0);
        let mut single = plan(&[A], 0, Repeat::All);
        assert_eq!(single.apply(Command::Next), Action::Stay);
        assert_eq!(single.apply(Command::Ended), Action::Replay);
        assert_eq!(single.request(), None);
    }

    #[test]
    fn duplicate_jumps_reject_stale_indices_and_restart_only_distinct_occurrences() {
        let mut p = plan(&[A, A, B, A], 0, Repeat::One);
        for index in [0, u64::MAX] {
            assert_eq!(
                p.apply(Command::Jump {
                    video_id: B,
                    index: Some(index)
                }),
                Action::Stay
            );
        }
        assert_eq!(
            p.apply(Command::Jump {
                video_id: A,
                index: Some(0)
            }),
            Action::Play
        );
        assert_eq!(p.repeat, Repeat::One);
        assert_eq!(p.apply(Command::Next), Action::Replay);
        assert_eq!(p.index(), 1);
        assert_eq!(p.repeat, Repeat::Off);
        assert_eq!(
            p.apply(Command::Jump {
                video_id: A,
                index: None
            }),
            Action::Replay
        );
        assert_eq!(p.index(), 0);
        assert_eq!(p.next_id(), None);
        p.queue.tracks[0].set_video_id = Some("original".into());
        p.queue.tracks[1].set_video_id = Some("original".into());
        p.queue.tracks[3].set_video_id = Some("another".into());
        assert_eq!(p.apply(Command::Next), Action::Play);
        assert_eq!(
            p.apply(Command::Jump {
                video_id: A,
                index: Some(3)
            }),
            Action::Replay
        );
        assert_eq!(p.index(), 3);
    }

    #[test]
    fn deck_b_prefers_immediate_duplicate_then_adopts_unexpected_tracks_in_place() {
        let mut p = plan(&[B, A, B, C], 1, Repeat::Off);
        assert_eq!(p.apply(Command::Crossfaded(B)), Action::Promoted);
        assert_eq!(p.index(), 2);
        assert_eq!(p.apply(Command::Crossfaded("bad")), Action::Stay);
        assert_eq!(
            p.apply(Command::Jump {
                video_id: D,
                index: None
            }),
            Action::Stay
        );
        p.repeat = Repeat::One;
        assert_eq!(p.apply(Command::Crossfaded(D)), Action::Promoted);
        assert_eq!(p.queue().tracks, tracks(&[B, A, B, D, C]));
        assert_eq!(p.index(), 3);
        assert_eq!(p.next_id(), Some(C));
        assert_eq!(p.apply(Command::Crossfaded(B)), Action::Promoted);
        assert_eq!(p.index(), 0);
    }

    #[test]
    fn filtered_prefix_and_dropped_ids_survive_exhaustion_and_refill() {
        let mut p = plan(&[A, B], 1, Repeat::Off);
        p.queue.suggested = Some(Suggested {
            seed: E.into(),
            tracks: tracks(&[A, C, D, B, E]),
            dropped: vec![D.into()],
            extended_from: Some(E.into()),
        });
        assert_eq!(p.request(), Some(B));
        assert_eq!(p.next_id(), Some(C));
        p.up_next = false;
        assert_eq!(p.next_id(), None);
        assert_eq!(p.apply(Command::Ended), Action::Stay);
        assert_eq!(
            p.apply(Command::Jump {
                video_id: D,
                index: None
            }),
            Action::Stay
        );
        assert_eq!(
            p.apply(Command::Jump {
                video_id: E,
                index: None
            }),
            Action::Load
        );
        assert_eq!(p.queue().tracks, tracks(&[A, B, C, E]));
        assert_eq!(p.request(), None);
        p.up_next = true;
        assert_eq!(p.request(), Some(E));
        assert!(!p.suggest(B, tracks(&[D])));
        assert!(p.suggest(E, tracks(&[A, D, C, "bad", E])));
        assert_eq!(p.request(), None);
        assert_eq!(p.next_id(), None);
        assert_eq!(p.queue.suggested.unwrap().dropped, [D]);
    }

    #[test]
    fn refill_follows_the_visible_tail_and_stops_on_exhausted_responses() {
        let mut p = plan(&[A], 0, Repeat::Off);
        let mut batch = tracks(&[A, B, B, C]);
        batch.extend((1..=20).map(|i| unknown_track(&format!("{i:011}"))));
        assert!(p.suggest(A, batch));
        assert_eq!(p.request(), None);
        assert_eq!(p.apply(Command::Ended), Action::Load);
        assert_eq!(p.current().video_id, B);
        assert_eq!(p.request(), Some("00000000018"));
        assert!(!p.suggest(A, tracks(&[D])));
        assert!(p.suggest("00000000018", tracks(&[B, C, D, D, E])));
        assert_eq!(p.request(), None);
        assert_eq!(p.apply(Command::Crossfaded(C)), Action::Promoted);
        assert_eq!(p.request(), Some(D));
        assert!(p.suggest(D, tracks(&[A, C, D])));
        assert_eq!(p.request(), None);
        assert_eq!(p.apply(Command::Crossfaded(D)), Action::Promoted);
        assert_eq!(p.index(), 21);
        assert!(p.queue().suggested.is_none());
        assert_eq!(p.request(), Some(D));
    }
}

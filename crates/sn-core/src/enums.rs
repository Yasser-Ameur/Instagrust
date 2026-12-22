//! Shared enums. Each serialises as a snake_case string and is stored as a SMALLINT holding its
//! discriminant.

use serde::{Deserialize, Serialize};

/// What a post is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(i16)]
pub enum PostKind {
    Photo = 1,
    Video = 2,
    Reel = 3,
    Story = 4,
}

/// How a feed is ordered.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(i16)]
pub enum FeedMode {
    Chronological = 1,
    Popular = 2,
    Ranked = 3,
}

/// Where in the app a post was shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(i16)]
pub enum Surface {
    Home = 1,
    Reels = 2,
    Profile = 3,
    Stories = 4,
}

/// A user's role.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(i16)]
pub enum Role {
    User = 0,
    Moderator = 1,
    Admin = 2,
}

/// An engagement logged for ranking.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(i16)]
pub enum EngagementKind {
    Like = 1,
    Unlike = 2,
    Comment = 3,
    Follow = 4,
    NotInterested = 5,
    Report = 6,
    ProfileOpen = 7,
    Share = 8,
    /// Reserved: no save feature exists in the first public version, so nothing emits it yet.
    Save = 9,
}

impl PostKind {
    pub fn from_i16(v: i16) -> Option<PostKind> {
        match v {
            1 => Some(PostKind::Photo),
            2 => Some(PostKind::Video),
            3 => Some(PostKind::Reel),
            4 => Some(PostKind::Story),
            _ => None,
        }
    }
}

impl FeedMode {
    pub fn from_i16(v: i16) -> Option<FeedMode> {
        match v {
            1 => Some(FeedMode::Chronological),
            2 => Some(FeedMode::Popular),
            3 => Some(FeedMode::Ranked),
            _ => None,
        }
    }

    /// True only for the ranked mode, the one mode that uses the viewer's history.
    pub fn is_profiled(self) -> bool {
        self == FeedMode::Ranked
    }
}

impl Surface {
    pub fn from_i16(v: i16) -> Option<Surface> {
        match v {
            1 => Some(Surface::Home),
            2 => Some(Surface::Reels),
            3 => Some(Surface::Profile),
            4 => Some(Surface::Stories),
            _ => None,
        }
    }
}

impl Role {
    pub fn from_i16(v: i16) -> Option<Role> {
        match v {
            0 => Some(Role::User),
            1 => Some(Role::Moderator),
            2 => Some(Role::Admin),
            _ => None,
        }
    }
}

impl EngagementKind {
    pub fn from_i16(v: i16) -> Option<EngagementKind> {
        match v {
            1 => Some(EngagementKind::Like),
            2 => Some(EngagementKind::Unlike),
            3 => Some(EngagementKind::Comment),
            4 => Some(EngagementKind::Follow),
            5 => Some(EngagementKind::NotInterested),
            6 => Some(EngagementKind::Report),
            7 => Some(EngagementKind::ProfileOpen),
            8 => Some(EngagementKind::Share),
            9 => Some(EngagementKind::Save),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discriminants_round_trip() {
        for kind in [
            PostKind::Photo,
            PostKind::Video,
            PostKind::Reel,
            PostKind::Story,
        ] {
            assert_eq!(PostKind::from_i16(kind as i16), Some(kind));
        }
        for mode in [FeedMode::Chronological, FeedMode::Popular, FeedMode::Ranked] {
            assert_eq!(FeedMode::from_i16(mode as i16), Some(mode));
            assert_eq!(mode.is_profiled(), mode == FeedMode::Ranked);
        }
        for surface in [
            Surface::Home,
            Surface::Reels,
            Surface::Profile,
            Surface::Stories,
        ] {
            assert_eq!(Surface::from_i16(surface as i16), Some(surface));
        }
        for role in [Role::User, Role::Moderator, Role::Admin] {
            assert_eq!(Role::from_i16(role as i16), Some(role));
        }
        for v in 1..=9 {
            assert_eq!(EngagementKind::from_i16(v).map(|k| k as i16), Some(v));
        }
        assert_eq!(PostKind::from_i16(0), None);
        assert_eq!(EngagementKind::from_i16(10), None);
        assert_eq!(
            serde_json::to_string(&EngagementKind::NotInterested).unwrap(),
            "\"not_interested\""
        );
    }
}

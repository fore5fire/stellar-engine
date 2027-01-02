//! Deterministic, in-memory access-control policy for server sessions.
//!
//! This module is a pure-Rust skeleton: it does not authenticate players,
//! persist ban records, or perform network I/O. Callers must supply a stable,
//! server-resolved [`PlayerId`] and the authoritative server step. A connection
//! id or display name must not be used as a substitute for that identity.
//!
//! Policy checks are evaluated in this order:
//!
//! 1. an active ban denies every action;
//! 2. the deny list denies every action and overrides the allow list;
//! 3. a non-empty allow list admits only its members;
//! 4. the action must have an explicit permission grant.
//!
//! Permissions therefore default to deny. An empty allow list imposes no
//! additional restriction. Ban expiry uses server steps rather than wall time:
//! a temporary ban is active while `server_step < expires_at_step` and becomes
//! inactive exactly at its expiry step. Expiry does not delete the record.

use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::fmt;

/// Stable server-resolved identity used by access-control records.
///
/// This is deliberately independent of connection ids so bans and permissions
/// can survive reconnects. Authentication and identity resolution are outside
/// this skeleton.
pub type PlayerId = u64;

/// A session operation that can be authorized independently.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum SessionAction {
    Connect,
    SendInput,
    Dock,
    Undock,
    Fire,
    Disconnect,
}

/// One ban record.
///
/// `expires_at_step: None` is a permanent ban. A temporary ban is active only
/// strictly before its expiry step; an expiry step of zero is already expired.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ban {
    pub reason: String,
    pub expires_at_step: Option<u64>,
}

impl Ban {
    pub fn permanent(reason: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
            expires_at_step: None,
        }
    }

    pub fn until_step(reason: impl Into<String>, expires_at_step: u64) -> Self {
        Self {
            reason: reason.into(),
            expires_at_step: Some(expires_at_step),
        }
    }

    /// Whether this ban is active at the supplied authoritative server step.
    pub fn is_active_at(&self, server_step: u64) -> bool {
        self.expires_at_step
            .is_none_or(|expires_at_step| server_step < expires_at_step)
    }
}

/// Why an action was denied.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AccessDenied {
    Banned {
        player: PlayerId,
        action: SessionAction,
        reason: String,
        expires_at_step: Option<u64>,
    },
    Denied {
        player: PlayerId,
        action: SessionAction,
    },
    NotAllowed {
        player: PlayerId,
        action: SessionAction,
    },
    MissingPermission {
        player: PlayerId,
        action: SessionAction,
    },
}

impl fmt::Display for AccessDenied {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Banned {
                player,
                action,
                reason,
                ..
            } => write!(f, "player {player} is banned from {action:?}: {reason}"),
            Self::Denied { player, action } => {
                write!(f, "player {player} is denied {action:?}")
            }
            Self::NotAllowed { player, action } => {
                write!(f, "player {player} is not on the allow list for {action:?}")
            }
            Self::MissingPermission { player, action } => {
                write!(f, "player {player} lacks permission for {action:?}")
            }
        }
    }
}

impl Error for AccessDenied {}

/// In-memory allow/deny lists, bans, and per-action permission grants.
///
/// All collections use ordered standard-library containers, making iteration
/// deterministic without requiring any external dependency. The type derives
/// `Clone`, so a caller can snapshot policy state for save or replay testing.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AccessControl {
    allow_list: BTreeSet<PlayerId>,
    deny_list: BTreeSet<PlayerId>,
    ban_list: BTreeMap<PlayerId, Ban>,
    permissions: BTreeMap<SessionAction, BTreeSet<PlayerId>>,
}

impl AccessControl {
    pub fn new() -> Self {
        Self::default()
    }

    /// Add a player to the allow list.
    ///
    /// An empty allow list means no allow-list restriction. Once non-empty, it
    /// restricts access to its members. The deny list and active bans still win.
    pub fn allow(&mut self, player: PlayerId) -> bool {
        self.allow_list.insert(player)
    }

    /// Remove a player from the allow list.
    pub fn remove_allow(&mut self, player: PlayerId) -> bool {
        self.allow_list.remove(&player)
    }

    /// Add a player to the deny list. Deny always overrides allow and grants.
    pub fn deny(&mut self, player: PlayerId) -> bool {
        self.deny_list.insert(player)
    }

    /// Remove a player from the deny list without changing other policy state.
    pub fn remove_deny(&mut self, player: PlayerId) -> bool {
        self.deny_list.remove(&player)
    }

    /// Grant one session action to a player.
    ///
    /// Returns `true` if this created a new grant. Other actions remain denied.
    pub fn grant(&mut self, action: SessionAction, player: PlayerId) -> bool {
        self.permissions.entry(action).or_default().insert(player)
    }

    /// Revoke one session action from a player.
    pub fn revoke(&mut self, action: SessionAction, player: PlayerId) -> bool {
        self.permissions
            .get_mut(&action)
            .is_some_and(|players| players.remove(&player))
    }

    /// Insert or replace a player's ban, returning the previous record.
    ///
    /// Replacing a record does not implicitly remove it from either list.
    pub fn ban(&mut self, player: PlayerId, ban: Ban) -> Option<Ban> {
        self.ban_list.insert(player, ban)
    }

    /// Explicitly remove a ban record, returning it if one existed.
    ///
    /// Expiry alone does not remove records; call this when administrative
    /// removal is desired.
    pub fn unban(&mut self, player: PlayerId) -> Option<Ban> {
        self.ban_list.remove(&player)
    }

    /// Return a ban record even if it has expired.
    pub fn ban_record(&self, player: PlayerId) -> Option<&Ban> {
        self.ban_list.get(&player)
    }

    /// Whether a player has an active ban at the supplied server step.
    pub fn is_banned(&self, player: PlayerId, server_step: u64) -> bool {
        self.ban_list
            .get(&player)
            .is_some_and(|ban| ban.is_active_at(server_step))
    }

    /// Check all access-control layers for one session action.
    pub fn check(
        &self,
        player: PlayerId,
        action: SessionAction,
        server_step: u64,
    ) -> Result<(), AccessDenied> {
        if let Some(ban) = self.ban_list.get(&player) {
            if ban.is_active_at(server_step) {
                return Err(AccessDenied::Banned {
                    player,
                    action,
                    reason: ban.reason.clone(),
                    expires_at_step: ban.expires_at_step,
                });
            }
        }

        if self.deny_list.contains(&player) {
            return Err(AccessDenied::Denied { player, action });
        }

        if !self.allow_list.is_empty() && !self.allow_list.contains(&player) {
            return Err(AccessDenied::NotAllowed { player, action });
        }

        if !self
            .permissions
            .get(&action)
            .is_some_and(|players| players.contains(&player))
        {
            return Err(AccessDenied::MissingPermission { player, action });
        }

        Ok(())
    }

    /// Convenience boolean form of [`AccessControl::check`].
    pub fn can_perform(&self, player: PlayerId, action: SessionAction, server_step: u64) -> bool {
        self.check(player, action, server_step).is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALICE: PlayerId = 1;
    const BOB: PlayerId = 2;

    fn control_with_connect(player: PlayerId) -> AccessControl {
        let mut control = AccessControl::new();
        assert!(control.grant(SessionAction::Connect, player));
        control
    }

    #[test]
    fn permissions_default_to_deny_and_are_action_specific() {
        let mut control = AccessControl::new();
        assert_eq!(
            control.check(ALICE, SessionAction::Connect, 0),
            Err(AccessDenied::MissingPermission {
                player: ALICE,
                action: SessionAction::Connect,
            })
        );

        assert!(control.grant(SessionAction::Connect, ALICE));
        assert!(control.can_perform(ALICE, SessionAction::Connect, 0));
        assert!(!control.can_perform(ALICE, SessionAction::SendInput, 0));
        assert!(!control.can_perform(BOB, SessionAction::Connect, 0));

        assert!(control.revoke(SessionAction::Connect, ALICE));
        assert!(!control.can_perform(ALICE, SessionAction::Connect, 0));
        assert!(!control.revoke(SessionAction::Connect, ALICE));
    }

    #[test]
    fn deny_overrides_allow_and_permission_grants() {
        let mut control = control_with_connect(ALICE);
        assert!(control.allow(ALICE));
        assert!(control.deny(ALICE));

        assert_eq!(
            control.check(ALICE, SessionAction::Connect, 0),
            Err(AccessDenied::Denied {
                player: ALICE,
                action: SessionAction::Connect,
            })
        );

        assert!(control.remove_deny(ALICE));
        assert!(control.can_perform(ALICE, SessionAction::Connect, 0));
        assert!(!control.remove_deny(ALICE));
    }

    #[test]
    fn nonempty_allow_list_restricts_other_players() {
        let mut control = AccessControl::new();
        control.grant(SessionAction::Connect, ALICE);
        control.grant(SessionAction::Connect, BOB);

        // Empty means no allow-list restriction.
        assert!(control.can_perform(BOB, SessionAction::Connect, 0));

        assert!(control.allow(ALICE));
        assert!(control.can_perform(ALICE, SessionAction::Connect, 0));
        assert_eq!(
            control.check(BOB, SessionAction::Connect, 0),
            Err(AccessDenied::NotAllowed {
                player: BOB,
                action: SessionAction::Connect,
            })
        );

        // Removing the final allow-list entry reopens admission, but not the
        // separate per-action grants.
        assert!(control.remove_allow(ALICE));
        assert!(control.can_perform(BOB, SessionAction::Connect, 0));
    }

    #[test]
    fn temporary_ban_expires_at_the_exact_step_without_deleting_record() {
        let mut control = control_with_connect(ALICE);
        let previous = control.ban(ALICE, Ban::until_step("temporary", 10));
        assert_eq!(previous, None);

        assert!(control.is_banned(ALICE, 0));
        assert!(control.is_banned(ALICE, 9));
        assert_eq!(
            control.check(ALICE, SessionAction::Connect, 9),
            Err(AccessDenied::Banned {
                player: ALICE,
                action: SessionAction::Connect,
                reason: "temporary".to_string(),
                expires_at_step: Some(10),
            })
        );

        assert!(!control.is_banned(ALICE, 10));
        assert!(control.can_perform(ALICE, SessionAction::Connect, 10));
        assert!(control.can_perform(ALICE, SessionAction::Connect, 11));
        assert_eq!(
            control.ban_record(ALICE),
            Some(&Ban::until_step("temporary", 10)),
            "expiry must not silently delete the record"
        );

        assert_eq!(control.unban(ALICE), Some(Ban::until_step("temporary", 10)));
        assert_eq!(control.ban_record(ALICE), None);
    }

    #[test]
    fn permanent_ban_overrides_all_other_policy_until_unbanned() {
        let mut control = control_with_connect(ALICE);
        control.allow(ALICE);
        control.ban(ALICE, Ban::permanent("abuse"));

        assert!(control.is_banned(ALICE, 0));
        assert!(control.is_banned(ALICE, u64::MAX));
        assert!(matches!(
            control.check(ALICE, SessionAction::Fire, u64::MAX),
            Err(AccessDenied::Banned { .. })
        ));

        control.deny(ALICE);
        assert!(
            matches!(
                control.check(ALICE, SessionAction::Connect, 0),
                Err(AccessDenied::Banned { .. })
            ),
            "an active ban is evaluated before list decisions"
        );

        control.unban(ALICE);
        assert_eq!(
            control.check(ALICE, SessionAction::Connect, 0),
            Err(AccessDenied::Denied {
                player: ALICE,
                action: SessionAction::Connect,
            })
        );
    }

    #[test]
    fn replacing_a_ban_returns_the_previous_record() {
        let mut control = AccessControl::new();
        control.ban(ALICE, Ban::permanent("first"));
        let previous = control.ban(ALICE, Ban::until_step("second", 5));
        assert_eq!(previous, Some(Ban::permanent("first")));
        assert_eq!(
            control.ban_record(ALICE),
            Some(&Ban::until_step("second", 5))
        );
        assert!(!control.is_banned(ALICE, 5));
    }
}

//! Uplink selection policy: prefer Wi-Fi when it is up, fall back to cellular.

/// The physical link carrying the uplink session.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum LinkKind {
    /// Wi-Fi station link; not metered.
    Wifi,
    /// SIM7080G cellular link; counts against the data budget.
    Cellular,
}

/// Tracks the active link and decides when to switch. Performs no I/O.
#[derive(Debug)]
pub struct LinkPolicy {
    active: Option<LinkKind>,
}

impl LinkPolicy {
    /// Creates a policy with no active link.
    pub const fn new() -> Self {
        Self { active: None }
    }

    /// Which link to bring up on a connect attempt: Wi-Fi when it is up, else cellular.
    pub const fn choose(wifi_up: bool) -> LinkKind {
        if wifi_up {
            LinkKind::Wifi
        } else {
            LinkKind::Cellular
        }
    }

    /// Records that the session is now connected over `kind`.
    pub fn on_connected(&mut self, kind: LinkKind) {
        self.active = Some(kind);
    }

    /// Records that the session is down and no link is active.
    pub fn on_down(&mut self) {
        self.active = None;
    }

    /// The link carrying the current session, if any.
    pub const fn active(&self) -> Option<LinkKind> {
        self.active
    }

    /// True while on cellular and Wi-Fi is up again: the caller should drop the session and
    /// reconnect over Wi-Fi.
    pub fn should_switch(&self, wifi_up: bool) -> bool {
        wifi_up && self.active == Some(LinkKind::Cellular)
    }

    /// False while the active link is Wi-Fi and Wi-Fi is down: the caller treats this as a
    /// link error.
    pub fn active_link_ok(&self, wifi_up: bool) -> bool {
        wifi_up || self.active != Some(LinkKind::Wifi)
    }

    /// Cellular traffic is metered; Wi-Fi is not. No active link is treated as metered.
    pub fn metered(&self) -> bool {
        self.active != Some(LinkKind::Wifi)
    }
}

impl Default for LinkPolicy {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chooses_wifi_when_up_else_cellular() {
        assert_eq!(LinkPolicy::choose(true), LinkKind::Wifi);
        assert_eq!(LinkPolicy::choose(false), LinkKind::Cellular);
    }

    #[test]
    fn switches_back_from_cellular_when_wifi_returns() {
        let mut p = LinkPolicy::new();
        p.on_connected(LinkKind::Cellular);
        assert!(!p.should_switch(false));
        assert!(p.should_switch(true));
    }

    #[test]
    fn no_switch_while_on_wifi_or_idle() {
        let mut p = LinkPolicy::new();
        assert!(!p.should_switch(true));
        p.on_connected(LinkKind::Wifi);
        assert!(!p.should_switch(true));
        assert!(!p.should_switch(false));
    }

    #[test]
    fn wifi_drop_is_a_link_error_only_on_wifi() {
        let mut p = LinkPolicy::new();
        p.on_connected(LinkKind::Wifi);
        assert!(p.active_link_ok(true));
        assert!(!p.active_link_ok(false));
        p.on_connected(LinkKind::Cellular);
        assert!(p.active_link_ok(true));
        assert!(p.active_link_ok(false));
    }

    #[test]
    fn metered_per_link() {
        let mut p = LinkPolicy::new();
        assert!(p.metered());
        p.on_connected(LinkKind::Wifi);
        assert!(!p.metered());
        p.on_connected(LinkKind::Cellular);
        assert!(p.metered());
    }

    #[test]
    fn on_down_clears_active() {
        let mut p = LinkPolicy::default();
        p.on_connected(LinkKind::Wifi);
        assert_eq!(p.active(), Some(LinkKind::Wifi));
        p.on_down();
        assert_eq!(p.active(), None);
        assert!(p.metered());
    }
}

//! Whether a router that was typed into the network settings is really there.
//!
//! Someone who gives their network port a fixed address usually enters a router too, and
//! Windows keeps reporting that router when the cable is moved to another computer. In wired
//! mode such a cable was then refused. So a router entered by hand counts only while something
//! answers at its address. A router announced by the network itself always counts.

use crate::network::interface::RawAdapter;
use std::collections::HashMap;
use std::net::Ipv4Addr;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// How long an answer is relied on before asking again in the background.
const ASK_AGAIN: Duration = Duration::from_secs(10);
/// Unanswered checks in a row before the router counts as absent. A port can need a moment
/// after plugging in.
const SILENT_CHECKS: u32 = 2;
/// The same for a router that did answer on this cable: about a minute, so that one that
/// restarts is not mistaken for another computer.
const SILENT_CHECKS_AFTER_ANSWER: u32 = 6;

/// Adapter index, own address, router address.
type Key = (u32, Ipv4Addr, Ipv4Addr);

#[derive(Default)]
struct Entry {
    /// It has answered since the cable was plugged in.
    answered: bool,
    /// Unanswered checks since the last answer.
    silent: u32,
    checked: Option<Instant>,
    asking: bool,
}

impl Entry {
    fn is_absent(&self) -> bool {
        self.silent >= if self.answered { SILENT_CHECKS_AFTER_ANSWER } else { SILENT_CHECKS }
    }

    fn is_due(&self, now: Instant) -> bool {
        // Settle a newly plugged in cable without a pause.
        let undecided = !self.answered && self.silent > 0 && !self.is_absent();
        !self.asking && self.checked.is_none_or(|t| undecided || now.duration_since(t) >= ASK_AGAIN)
    }
}

#[derive(Default)]
pub struct Routers {
    known: HashMap<Key, Entry>,
}

impl Routers {
    /// Clear `has_gateway` where nobody answers. Returns the checks that are due.
    fn apply(&mut self, adapters: &mut [RawAdapter], now: Instant) -> Vec<Key> {
        let keys = |ad: &RawAdapter| -> Vec<Key> {
            // The address on the router's own network is the one that can reach it.
            ad.manual_gateways
                .iter()
                .filter_map(|&gw| {
                    let own = ad.v4.iter().find(|(ip, mask)| {
                        !mask.is_unspecified() && u32::from(*ip) & u32::from(*mask) == u32::from(gw) & u32::from(*mask)
                    })?;
                    Some((ad.index, own.0, gw))
                })
                .collect()
        };
        // Unplugging takes the adapter off the list, so another cable is always checked afresh.
        let present: Vec<Key> = adapters.iter().flat_map(&keys).collect();
        self.known.retain(|k, _| present.contains(k));

        let mut due = Vec::new();
        for ad in adapters {
            let keys = keys(ad);
            // Until every check is in, the router counts as present.
            let mut all_silent = !keys.is_empty() && keys.len() == ad.manual_gateways.len();
            for key in keys {
                let e = self.known.entry(key).or_default();
                all_silent &= e.is_absent();
                if e.is_due(now) {
                    e.asking = true;
                    due.push(key);
                }
            }
            if all_silent {
                ad.has_gateway = false;
            }
        }
        due
    }

    /// `None`: the check itself failed, so what was known stays.
    fn record(&mut self, key: Key, answers: Option<bool>, now: Instant) {
        // Gone if the cable was unplugged meanwhile.
        if let Some(e) = self.known.get_mut(&key) {
            match answers {
                Some(true) => (e.answered, e.silent) = (true, 0),
                Some(false) => e.silent = e.silent.saturating_add(1),
                None => {}
            }
            e.checked = Some(now);
            e.asking = false;
        }
    }
}

static ROUTERS: Mutex<Option<Routers>> = Mutex::new(None);

/// Start over: while the other mode was on, cables were not watched.
pub fn forget() {
    *ROUTERS.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

/// Never waits for the network: a check takes seconds when nobody answers, so it runs on its own
/// thread and the next scan uses the result.
pub fn drop_silent_routers(adapters: &mut [RawAdapter]) {
    let due = ROUTERS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_with(Routers::default)
        .apply(adapters, Instant::now());
    for key in due {
        let done = move |answers| {
            if let Some(r) = ROUTERS.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
                r.record(key, answers, Instant::now());
            }
        };
        let started = std::thread::Builder::new()
            .name("router-check".into())
            .spawn(move || done(crate::network::win_addrs::answers_arp(key.1, key.2)));
        if started.is_err() {
            done(None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OWN: Ipv4Addr = Ipv4Addr::new(192, 168, 1, 125);
    const ROUTER: Ipv4Addr = Ipv4Addr::new(192, 168, 1, 1);

    fn adapter(manual: &[Ipv4Addr]) -> RawAdapter {
        RawAdapter {
            name: "Ethernet".into(),
            description: "Realtek PCIe GbE Family Controller".into(),
            index: 9,
            v4: vec![(OWN, Ipv4Addr::new(255, 255, 255, 0))],
            v6_link_local: vec![],
            has_gateway: true,
            manual_gateways: manual.to_vec(),
            mtu: Some(1500),
            if_type: 6,
            is_tunnel: false,
            is_hardware: Some(true),
            ip_enabled: true,
            ipv4_automatic: manual.is_empty(),
            made_up_address: None,
            speed_mbps: Some(100),
        }
    }

    /// One scan: whether the cable is taken to lead to a router, and what is to be checked.
    fn scan(r: &mut Routers, manual: &[Ipv4Addr], now: Instant) -> (bool, Vec<Key>) {
        let mut a = [adapter(manual)];
        let due = r.apply(&mut a, now);
        (a[0].has_gateway, due)
    }

    #[test]
    fn a_router_entered_by_hand_counts_only_while_it_answers() {
        let (mut r, t) = (Routers::default(), Instant::now());
        let key = (9, OWN, ROUTER);
        assert_eq!(scan(&mut r, &[ROUTER], t), (true, vec![key]), "a router until checked");
        assert_eq!(scan(&mut r, &[ROUTER], t), (true, vec![]), "one check at a time");
        r.record(key, Some(false), t);
        assert_eq!(scan(&mut r, &[ROUTER], t), (true, vec![key]), "one miss is not enough, asks again at once");
        r.record(key, Some(false), t);
        assert_eq!(scan(&mut r, &[ROUTER], t), (false, vec![]));
        assert_eq!(scan(&mut r, &[ROUTER], t + ASK_AGAIN), (false, vec![key]), "stays usable while asking again");
        r.record(key, None, t + ASK_AGAIN);
        assert!(!scan(&mut r, &[ROUTER], t + ASK_AGAIN).0, "a failed check changes nothing");
        r.record(key, Some(true), t + ASK_AGAIN);
        assert!(scan(&mut r, &[ROUTER], t + ASK_AGAIN).0, "plugged into the router after all");
    }

    #[test]
    fn a_router_that_restarts_still_counts() {
        let (mut r, mut t) = (Routers::default(), Instant::now());
        let key = (9, OWN, ROUTER);
        scan(&mut r, &[ROUTER], t);
        r.record(key, Some(true), t);
        for _ in 1..SILENT_CHECKS_AFTER_ANSWER {
            assert_eq!(scan(&mut r, &[ROUTER], t), (true, vec![]), "no hurry");
            t += ASK_AGAIN;
            assert_eq!(scan(&mut r, &[ROUTER], t), (true, vec![key]));
            r.record(key, Some(false), t);
        }
        assert!(scan(&mut r, &[ROUTER], t).0);
        r.record(key, Some(false), t);
        assert!(!scan(&mut r, &[ROUTER], t).0, "gone for good");
    }

    #[test]
    fn a_router_announced_by_the_network_always_counts() {
        assert_eq!(scan(&mut Routers::default(), &[], Instant::now()), (true, vec![]));
    }

    #[test]
    fn replugging_the_cable_starts_over() {
        let (mut r, t) = (Routers::default(), Instant::now());
        let key = (9, OWN, ROUTER);
        scan(&mut r, &[ROUTER], t);
        r.record(key, Some(false), t);
        r.record(key, Some(false), t);
        assert!(!scan(&mut r, &[ROUTER], t).0);
        r.apply(&mut [], t);
        r.record(key, Some(false), t); // a late answer about the old cable
        assert_eq!(scan(&mut r, &[ROUTER], t), (true, vec![key]));
    }

    #[test]
    fn every_router_has_to_be_silent() {
        let (mut r, t) = (Routers::default(), Instant::now());
        let second = Ipv4Addr::new(192, 168, 1, 254);
        for key in scan(&mut r, &[ROUTER, second], t).1 {
            for _ in 0..SILENT_CHECKS {
                r.record(key, Some(key.2 == second), t);
            }
        }
        assert!(scan(&mut r, &[ROUTER, second], t).0);
        // One outside the adapter's own network cannot be checked.
        let far = Ipv4Addr::new(10, 0, 0, 1);
        assert_eq!(scan(&mut Routers::default(), &[far], t), (true, vec![]));
    }

    /// The real adapters of this computer, before and after the check.
    /// Run with `--ignored --nocapture`.
    #[test]
    #[ignore = "looks at this computer's own network"]
    fn print_live_cables() {
        for second in 0..15 {
            println!("{second} s: {:?}", ROUTERS.lock().unwrap().as_ref().map(|r| r.known.values().map(|e| (e.answered, e.silent)).collect::<Vec<_>>()));
            std::thread::sleep(Duration::from_millis(1100));
            for i in crate::network::interface::scan_cable_interfaces() {
                println!("  {} [{}] router={} usable={} {}", i.name, i.description, i.has_default_gateway, i.eligible_for_binding, i.note);
            }
        }
    }
}

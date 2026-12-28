use crate::store::SqliteStore;
use anyhow::Result;
use chrono::Utc;
use std::collections::{HashMap, HashSet};

const DECAY: f64 = 0.5;
const RECENT_ACCESSES: usize = 20;
const BASE_LEVEL_WEIGHT: f64 = 0.25;
const SPREAD_WEIGHT: f64 = 0.35;

/// ACT-R base-level activation: ln(1 + sum(max(1/60, dt_hours)^(-d))) over recent accesses.
pub fn base_level(accesses: &[i64], now: i64) -> f64 {
    if accesses.is_empty() {
        return 0.0;
    }
    let recent = accesses.len().saturating_sub(RECENT_ACCESSES);
    let sum: f64 = accesses[recent..]
        .iter()
        .map(|&t| {
            let dt_hours = ((now - t).max(1) as f64) / 3600.0;
            dt_hours.max(1.0 / 60.0).powf(-DECAY)
        })
        .sum();
    sum.ln_1p()
}

/// Maps item_id -> (base_level, 1-hop spreading_activation), plus combined boost.
#[derive(Debug, Clone, Default)]
pub struct Activation {
    pub base: HashMap<String, f64>,
    pub spread: HashMap<String, f64>,
}

impl Activation {
    pub fn boost(&self, id: &str) -> f64 {
        let b = self.base.get(id).copied().unwrap_or(0.0);
        let s = self.spread.get(id).copied().unwrap_or(0.0);
        BASE_LEVEL_WEIGHT * b + SPREAD_WEIGHT * s
    }
}

/// Compute base-level + 1-hop spreading activation from the access log,
/// Obsidian wikilinks, and shared ATMS assumptions.
pub fn compute_activation(store: &SqliteStore) -> Result<Activation> {
    let now = Utc::now().timestamp();
    let log = store.all_access_log()?;
    let mut by_item: HashMap<String, Vec<i64>> = HashMap::new();
    for (id, ts) in log {
        by_item.entry(id).or_default().push(ts);
    }
    for times in by_item.values_mut() {
        times.sort_unstable();
    }

    let mut base = HashMap::new();
    for (id, times) in &by_item {
        base.insert(id.clone(), base_level(times, now));
    }

    // Neighborhood: wikilinks (bidirectional) + shared canonical assumptions + alias e-classes.
    let canon = store.load_canonicalizer()?;
    let links = store.links_map()?;
    let justifications = store.justifications_map()?;
    let mut neighbors: HashMap<String, HashSet<String>> = HashMap::new();
    for (from, tos) in links {
        for to in tos {
            neighbors.entry(from.clone()).or_default().insert(to.clone());
            neighbors.entry(to).or_default().insert(from.clone());
        }
    }
    // Add bidirectional spreading-activation edges across alias e-classes.
    let active_ids: Vec<String> = base.keys().cloned().collect();
    for id in &active_ids {
        let members = canon.members(id);
        for m in members {
            if &m != id {
                neighbors.entry(id.clone()).or_default().insert(m.clone());
                neighbors.entry(m).or_default().insert(id.clone());
            }
        }
    }
    let mut by_assumption: HashMap<String, Vec<String>> = HashMap::new();
    for (fact, assumption, _) in &justifications {
        by_assumption
            .entry(canon.canonical(assumption))
            .or_default()
            .push(fact.clone());
    }
    for facts in by_assumption.values() {
        if facts.len() <= 1 || facts.len() > 64 {
            continue;
        }
        for a in facts {
            for b in facts {
                if a != b {
                    neighbors.entry(a.clone()).or_default().insert(b.clone());
                }
            }
        }
    }

    // Only activated items propagate; W_ji = B_j / sqrt(degree(j)) so hubs don't dominate.
    let mut spread: HashMap<String, f64> = HashMap::new();
    for (j, b_j) in &base {
        if *b_j <= 0.0 {
            continue;
        }
        if let Some(ns) = neighbors.get(j) {
            let weight = b_j / (ns.len() as f64).sqrt();
            for i in ns {
                if i != j {
                    *spread.entry(i.clone()).or_insert(0.0) += weight;
                }
            }
        }
    }

    Ok(Activation { base, spread })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base_level_rewards_recency_and_frequency() {
        let now = 10_000;
        assert_eq!(base_level(&[], now), 0.0);
        let old = base_level(&[now - 5_000], now);
        let recent = base_level(&[now - 10], now);
        let repeated = base_level(&[now - 20, now - 10, now - 5, now - 1], now);
        assert!(recent > 0.0);
        assert!(recent > old);
        assert!(repeated > recent);
    }

    #[test]
    fn activation_boost_combines_base_and_spread() {
        let mut act = Activation::default();
        act.base.insert("a".into(), 2.0);
        act.spread.insert("a".into(), 1.0);
        let expected = BASE_LEVEL_WEIGHT * 2.0 + SPREAD_WEIGHT * 1.0;
        assert!((act.boost("a") - expected).abs() < 1e-9);
        assert_eq!(act.boost("missing"), 0.0);
    }
}

#![allow(clippy::unused_unit, clippy::clone_on_copy, clippy::let_unit_value, clippy::manual_is_multiple_of)]
use ascent::ascent;

// ATMS + reaching definitions. Stratified: assumption_active -> unsupported ->
// killed -> live_fact -> conflict, so Ascent computes a single deterministic fixpoint.
ascent! {
    pub struct AtmsDatalog;

    // --- EDB loaded from SQLite + Markdown ---
    relation fact(String, String, i64);            // (fact_id, scope, valid_from)
    relation assumption_active(String);            // (assumption_id)
    relation justified_by(String, String, String); // (fact_id, assumption_id, source_turn_id)
    relation supersedes(String, String);            // (new_fact_id, old_fact_id)
    relation nogood(String, String);                // (fact_a, fact_b), canonical a < b

    // --- IDB: staleness propagation + contradictions ---
    relation killed(String);
    relation unsupported(String);
    relation live_fact(String, String);             // (fact_id, scope)
    relation conflict(String, String, String);      // (scope, fact_a, fact_b)
    // Active assumptions supporting either side of a live conflict.
    relation conflict_blame(String, String, String, String); // (scope, fact_a, fact_b, assumption_id)

    // Reaching definitions: a fact is killed when a supported fact supersedes it.
    killed(old) <-- supersedes(new_f, old), !unsupported(new_f);

    // A supported descendant still replaces ancestors through a withdrawn step.
    killed(older) <-- killed(mid), supersedes(mid, older);

    // ATMS: a fact is unsupported if any required assumption is retracted.
    unsupported(f) <-- justified_by(f, a, _), !assumption_active(a);

    // Live facts: neither killed nor unsupported.
    live_fact(f, scope) <--
        fact(f, scope, _),
        !killed(f),
        !unsupported(f);

    // Surface active contradictions for the agent or user to resolve.
    conflict(scope, a, b) <--
        nogood(a, b),
        live_fact(a, scope),
        live_fact(b, scope),
        if a < b;

    // Identify which active assumptions can be retracted to resolve a conflict.
    conflict_blame(scope, a, b, assum) <--
        conflict(scope, a, b),
        justified_by(a, assum, _),
        assumption_active(assum);
    conflict_blame(scope, a, b, assum) <--
        conflict(scope, a, b),
        justified_by(b, assum, _),
        assumption_active(assum);
}

pub struct AtmsInput {
    pub facts: Vec<(String, String, i64)>,
    pub active_assumptions: Vec<String>,
    pub justifications: Vec<(String, String, String)>,
    pub supersedes: Vec<(String, String)>,
    pub nogoods: Vec<(String, String)>,
}

#[derive(Debug, Clone, Default)]
pub struct AtmsViews {
    pub live_facts: Vec<(String, String)>,
    pub killed_facts: Vec<String>,
    pub unsupported_facts: Vec<String>,
    pub conflicts: Vec<(String, String, String)>,
    pub conflict_blame: Vec<(String, String, String, String)>,
}

pub fn evaluate_atms(input: &AtmsInput) -> AtmsViews {
    let mut prog = AtmsDatalog::default();
    for (f, scope, valid_from) in &input.facts {
        prog.fact.push((f.clone(), scope.clone(), *valid_from));
    }
    for a in &input.active_assumptions {
        prog.assumption_active.push((a.clone(),));
    }
    for (f, a, turn) in &input.justifications {
        prog.justified_by.push((f.clone(), a.clone(), turn.clone()));
    }
    for (new_f, old) in &input.supersedes {
        prog.supersedes.push((new_f.clone(), old.clone()));
    }
    for (x, y) in &input.nogoods {
        if x == y {
            continue;
        }
        let (a, b) = if x < y { (x, y) } else { (y, x) };
        prog.nogood.push((a.clone(), b.clone()));
    }

    prog.run();

    let mut out = AtmsViews {
        live_facts: prog.live_fact.into_iter().collect(),
        killed_facts: prog.killed.into_iter().map(|(x,)| x).collect(),
        unsupported_facts: prog.unsupported.into_iter().map(|(x,)| x).collect(),
        conflicts: prog.conflict.into_iter().collect(),
        conflict_blame: prog.conflict_blame.into_iter().collect(),
    };
    out.live_facts.sort();
    out.killed_facts.sort();
    out.killed_facts.dedup();
    out.unsupported_facts.sort();
    out.unsupported_facts.dedup();
    out.conflicts.sort();
    out.conflicts.dedup();
    out.conflict_blame.sort();
    out.conflict_blame.dedup();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unconditional_facts_are_live() {
        let input = AtmsInput {
            facts: vec![("a".into(), "global".into(), 100)],
            active_assumptions: vec![],
            justifications: vec![],
            supersedes: vec![],
            nogoods: vec![],
        };
        let views = evaluate_atms(&input);
        assert_eq!(views.live_facts, vec![("a".into(), "global".into())]);
        assert!(views.unsupported_facts.is_empty());
        assert!(views.killed_facts.is_empty());
    }

    #[test]
    fn retraction_cascades_and_kill_edges_propagate() {
        let input = AtmsInput {
            facts: vec![
                ("old".into(), "global".into(), 100),
                ("new".into(), "global".into(), 200),
                ("unrelated".into(), "global".into(), 150),
            ],
            active_assumptions: vec!["A".into()],
            justifications: vec![("new".into(), "A".into(), "turn-1".into())],
            supersedes: vec![("new".into(), "old".into())],
            nogoods: vec![],
        };
        let views = evaluate_atms(&input);
        assert!(views.live_facts.contains(&("new".into(), "global".into())));
        assert!(views.live_facts.contains(&("unrelated".into(), "global".into())));
        assert_eq!(views.killed_facts, vec!["old"]);

        let retracted = AtmsInput {
            active_assumptions: vec![],
            ..input
        };
        let views = evaluate_atms(&retracted);
        assert_eq!(views.unsupported_facts, vec!["new"]);
        assert!(views.killed_facts.is_empty());
        assert_eq!(
            views.live_facts,
            vec![
                ("old".into(), "global".into()),
                ("unrelated".into(), "global".into()),
            ]
        );
    }

    #[test]
    fn conflicts_require_both_live_facts_in_same_scope() {
        let input = AtmsInput {
            facts: vec![
                ("a".into(), "project:x".into(), 100),
                ("b".into(), "project:x".into(), 110),
            ],
            active_assumptions: vec![],
            justifications: vec![],
            supersedes: vec![],
            nogoods: vec![("a".into(), "b".into())],
        };
        let views = evaluate_atms(&input);
        assert_eq!(
            views.conflicts,
            vec![("project:x".into(), "a".into(), "b".into())]
        );
    }

    #[test]
    fn nogoods_canonicalize_ignore_self_and_report_blame() {
        let input = AtmsInput {
            facts: vec![
                ("a".into(), "scope1".into(), 100),
                ("b".into(), "scope1".into(), 110),
                ("c".into(), "scope2".into(), 120),
            ],
            active_assumptions: vec!["assum_a".into(), "assum_b".into()],
            justifications: vec![
                ("a".into(), "assum_a".into(), "turn-1".into()),
                ("b".into(), "assum_b".into(), "turn-2".into()),
            ],
            supersedes: vec![],
            nogoods: vec![
                ("b".into(), "a".into()), // reversed order
                ("a".into(), "a".into()), // self-nogood ignored
                ("a".into(), "c".into()), // cross-scope: not a same-scope conflict
            ],
        };
        let views = evaluate_atms(&input);
        assert_eq!(
            views.conflicts,
            vec![("scope1".into(), "a".into(), "b".into())]
        );
        assert_eq!(
            views.conflict_blame,
            vec![
                ("scope1".into(), "a".into(), "b".into(), "assum_a".into()),
                ("scope1".into(), "a".into(), "b".into(), "assum_b".into()),
            ]
        );

        // Retracting one supporting assumption clears the conflict.
        let resolved = evaluate_atms(&AtmsInput {
            active_assumptions: vec!["assum_a".into()],
            ..input
        });
        assert!(resolved.conflicts.is_empty());
        assert!(resolved.conflict_blame.is_empty());
    }
}

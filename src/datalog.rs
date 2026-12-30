#![allow(clippy::unused_unit, clippy::clone_on_copy, clippy::let_unit_value, clippy::manual_is_multiple_of)]
use crate::model::{NoteTier, ParsedNote, PendingCompaction};
use ascent::ascent;

ascent! {
    pub struct MemoryDatalog;

    // --- EDB: Semantic graph facts from Markdown ---
    relation lesson(String);
    relation session(String);
    relation project_rel(String, String);      // (note_id, project)
    relation links(String, String);            // (from_id, to_id)
    relation derived_from(String, String);     // (lesson_id, session_id)
    relation supersedes(String, String);       // (new_id, old_id)
    relation contradicts(String, String);      // (id_a, id_b)

    // --- IDB: Semantic materialized views ---
    relation superseded(String);
    superseded(old) <-- supersedes(_, old);
    superseded(older) <-- supersedes(mid, older), superseded(mid);

    relation active_lesson(String);
    active_lesson(l) <-- lesson(l), !superseded(l);

    relation in_project_context(String, String);
    in_project_context(l, p) <-- active_lesson(l), project_rel(l, p);
    in_project_context(l, p) <-- active_lesson(l), links(l, other), in_project_context(other, p);
    in_project_context(other, p) <-- active_lesson(other), links(l, other), in_project_context(l, p);

    relation has_provenance(String);
    has_provenance(l) <-- derived_from(l, s), session(s);

    relation ungrounded_lesson(String);
    ungrounded_lesson(l) <-- active_lesson(l), !has_provenance(l);

    relation conflict_pair(String, String);
    conflict_pair(a, b) <-- active_lesson(a), active_lesson(b), contradicts(a, b), if a < b;
    conflict_pair(b, a) <-- active_lesson(a), active_lesson(b), contradicts(a, b), if b < a;
}

ascent! {
    pub struct TreeDatalog;

    // --- EDB: Temporal tree state ---
    relation session_slot(String, u32, String); // (scope, seq, session_id)
    relation existing_node(String, u32, u32);   // (scope, level, start_seq)

    // --- IDB: Pending leaf summaries and aligned binary merges ---
    relation pending_leaf(String, u32, String);
    pending_leaf(scope, seq, sid) <--
        session_slot(scope, seq, sid),
        !existing_node(scope, 0, seq);

    relation pending_merge(String, u32, u32);
    pending_merge(scope, l + 1, start) <--
        existing_node(scope, l, start),
        existing_node(scope, l, right),
        if *l < 16 && *start % (1u32 << (*l + 1)) == 0 && *right == *start + (1u32 << *l),
        !existing_node(scope, l + 1, start);
}

pub struct MaterializedViews {
    pub active_lessons: Vec<String>,
    pub superseded_lessons: Vec<String>,
    pub project_context: Vec<(String, String)>,
    pub ungrounded_lessons: Vec<String>,
    pub conflict_pairs: Vec<(String, String)>,
}

pub fn evaluate_views(notes: &[ParsedNote]) -> MaterializedViews {
    let mut prog = MemoryDatalog::default();

    for note in notes {
        match note.tier {
            NoteTier::Lesson => prog.lesson.push((note.id.clone(),)),
            NoteTier::Session => prog.session.push((note.id.clone(),)),
            NoteTier::Other => {}
        }
        if let Some(ref p) = note.project {
            prog.project_rel.push((note.id.clone(), p.clone()));
        }
        for target in &note.wikilinks {
            prog.links.push((note.id.clone(), target.clone()));
        }
        for src in &note.sources {
            prog.derived_from.push((note.id.clone(), src.clone()));
        }
        for old in &note.supersedes {
            prog.supersedes.push((note.id.clone(), old.clone()));
        }
        for other in &note.contradicts {
            prog.contradicts.push((note.id.clone(), other.clone()));
        }
    }

    materialize(prog)
}

pub(crate) fn materialize(mut prog: MemoryDatalog) -> MaterializedViews {
    prog.run();

    let mut active_lessons: Vec<String> = prog.active_lesson.into_iter().map(|(x,)| x).collect();
    let mut superseded_lessons: Vec<String> = prog.superseded.into_iter().map(|(x,)| x).collect();
    let mut project_context: Vec<(String, String)> = prog.in_project_context.into_iter().collect();
    let mut ungrounded_lessons: Vec<String> = prog.ungrounded_lesson.into_iter().map(|(x,)| x).collect();
    let mut conflict_pairs: Vec<(String, String)> = prog.conflict_pair.into_iter().collect();

    active_lessons.sort();
    superseded_lessons.sort();
    project_context.sort();
    ungrounded_lessons.sort();
    conflict_pairs.sort();

    MaterializedViews {
        active_lessons,
        superseded_lessons,
        project_context,
        ungrounded_lessons,
        conflict_pairs,
    }
}

pub fn evaluate_pending_compactions(
    slots: &[(String, u32, String)],
    existing_nodes: &[(String, u32, u32)],
) -> Vec<PendingCompaction> {
    let mut prog = TreeDatalog::default();
    for (sc, seq, sid) in slots {
        prog.session_slot.push((sc.clone(), *seq, sid.clone()));
    }
    for (sc, lvl, start) in existing_nodes {
        prog.existing_node.push((sc.clone(), *lvl, *start));
    }
    prog.run();

    let mut out = Vec::new();
    for (scope, seq, sid) in prog.pending_leaf {
        out.push(PendingCompaction {
            scope,
            kind: "leaf".to_string(),
            level: 0,
            start_seq: seq,
            span: 1,
            session_id: Some(sid),
        });
    }
    for (scope, level, start_seq) in prog.pending_merge {
        out.push(PendingCompaction {
            scope,
            kind: "merge".to_string(),
            level,
            start_seq,
            span: 1u32 << level,
            session_id: None,
        });
    }
    out.sort_by(|a, b| {
        a.scope
            .cmp(&b.scope)
            .then(a.level.cmp(&b.level))
            .then(a.start_seq.cmp(&b.start_seq))
    });
    out
}

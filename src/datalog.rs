use crate::model::{NoteTier, ParsedNote};
use ascent::ascent;

ascent! {
    pub struct MemoryDatalog;

    // --- EDB (Extensional Database: base facts from Markdown) ---
    relation lesson(String);
    relation session(String);
    relation project_rel(String, String);      // (note_id, project)
    relation links(String, String);            // (from_id, to_id)
    relation derived_from(String, String);     // (lesson_id, session_id)
    relation supersedes(String, String);       // (new_id, old_id)
    relation contradicts(String, String);      // (id_a, id_b)

    // --- IDB (Intensional Database: materialized views) ---

    // Transitive superseding: if A supersedes B, and B supersedes C, both B and C are superseded.
    relation superseded(String);
    superseded(old) <-- supersedes(_, old);
    superseded(older) <-- supersedes(mid, older), superseded(mid);

    // Active lessons: lessons that have not been superseded.
    relation active_lesson(String);
    active_lesson(l) <-- lesson(l), !superseded(l);

    // Project context: active lessons directly in a project, or reachable via wikilinks.
    relation in_project_context(String, String);
    in_project_context(l, p) <-- active_lesson(l), project_rel(l, p);
    in_project_context(l, p) <-- active_lesson(l), links(l, other), in_project_context(other, p);
    in_project_context(other, p) <-- active_lesson(other), links(l, other), in_project_context(l, p);

    // Ungrounded lessons: active lessons with no provenance link to a raw session.
    relation has_provenance(String);
    has_provenance(l) <-- derived_from(l, s), session(s);

    relation ungrounded_lesson(String);
    ungrounded_lesson(l) <-- active_lesson(l), !has_provenance(l);

    // Active contradictions: symmetric conflict pairs between two active lessons.
    relation conflict_pair(String, String);
    conflict_pair(a, b) <-- active_lesson(a), active_lesson(b), contradicts(a, b), if a < b;
    conflict_pair(b, a) <-- active_lesson(a), active_lesson(b), contradicts(a, b), if b < a;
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

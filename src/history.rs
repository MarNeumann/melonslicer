//! Global undo/redo: snapshots of the document and production settings. Every committed change
//! gets a label and the place it belongs to (page, colour/pieces, card), so undo/redo can jump
//! there and highlight it.

use crate::doc::{Document, PieceEdit, Settings};

/// Where a change happened.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Focus {
    pub layer: Option<u64>,
    pub pieces: Vec<(u64, usize)>,
    /// Title of the card to highlight.
    pub card: Option<&'static str>,
}

/// Which workflow page a change belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Where {
    Size,
    Slice,
    Films,
    Screens,
}

#[derive(Clone)]
pub struct Entry {
    pub label: String,
    pub place: Where,
    pub focus: Focus,
    pub doc: Document,
    pub settings: Settings,
}

#[derive(Default)]
pub struct History {
    pub undo: Vec<Entry>,
    pub redo: Vec<Entry>,
    /// Last committed state (what the next change is compared with).
    committed: Option<(u64, Document, Settings)>,
    /// Signature seen last frame and when it last changed (debounce for drags and typing).
    last_sig: u64,
    changed_at: f64,
}

const LIMIT: usize = 60;

/// Cheap fingerprint of everything the user can edit.
pub fn signature(doc: &Document, s: &Settings) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for l in &doc.layers {
        (l.id, &l.name, l.ink, l.printed, l.overprint).hash(&mut h);
        l.spread_mm.to_bits().hash(&mut h);
        crate::geom::point_count(&l.raw).hash(&mut h);
        format!("{:?}{:?}", l.edits, l.hidden).hash(&mut h);
    }
    (
        doc.knockout,
        doc.substrate,
        format!("{:?}", doc.size_mode),
        doc.print_width_mm.to_bits(),
    )
        .hash(&mut h);
    // The UI theme is not part of the undo history.
    let mut s = s.clone();
    s.theme.clear();
    format!("{s:?}").hash(&mut h);
    h.finish()
}

impl History {
    pub fn reset(&mut self) {
        *self = History::default();
    }

    /// Call once per frame. Commits a step when the state changed and has been stable for a
    /// moment with no button held (so one slider drag or typed word is one step).
    pub fn track(&mut self, doc: &Document, s: &Settings, now: f64, pointer_down: bool) {
        let sig = signature(doc, s);
        if sig != self.last_sig {
            self.last_sig = sig;
            self.changed_at = now;
        }
        let Some((committed_sig, _, _)) = &self.committed else {
            self.committed = Some((sig, doc.clone(), s.clone()));
            return;
        };
        if sig == *committed_sig || pointer_down || now - self.changed_at < 0.45 {
            return;
        }
        let (_, old_doc, old_s) = self.committed.take().unwrap();
        let (label, place, focus) = describe(&old_doc, &old_s, doc, s);
        self.undo.push(Entry {
            label,
            place,
            focus,
            doc: old_doc,
            settings: old_s,
        });
        if self.undo.len() > LIMIT {
            self.undo.remove(0);
        }
        self.redo.clear();
        self.committed = Some((sig, doc.clone(), s.clone()));
    }

    /// Undo: returns the state to restore and the entry describing what was undone.
    pub fn undo(&mut self, doc: &Document, s: &Settings) -> Option<Entry> {
        let e = self.undo.pop()?;
        self.redo.push(Entry {
            label: e.label.clone(),
            place: e.place,
            focus: e.focus.clone(),
            doc: doc.clone(),
            settings: s.clone(),
        });
        self.committed = Some((
            signature(&e.doc, &e.settings),
            e.doc.clone(),
            e.settings.clone(),
        ));
        self.last_sig = signature(&e.doc, &e.settings);
        Some(e)
    }

    pub fn redo(&mut self, doc: &Document, s: &Settings) -> Option<Entry> {
        let e = self.redo.pop()?;
        self.undo.push(Entry {
            label: e.label.clone(),
            place: e.place,
            focus: e.focus.clone(),
            doc: doc.clone(),
            settings: s.clone(),
        });
        self.committed = Some((
            signature(&e.doc, &e.settings),
            e.doc.clone(),
            e.settings.clone(),
        ));
        self.last_sig = signature(&e.doc, &e.settings);
        Some(e)
    }
}

/// Names a change and finds where it happened.
fn describe(a: &Document, sa: &Settings, b: &Document, sb: &Settings) -> (String, Where, Focus) {
    let layer_focus = |id: u64| Focus {
        layer: Some(id),
        ..Default::default()
    };
    let card = |c: &'static str| Focus {
        card: Some(c),
        ..Default::default()
    };
    let ids_a: Vec<u64> = a.layers.iter().map(|l| l.id).collect();
    let ids_b: Vec<u64> = b.layers.iter().map(|l| l.id).collect();
    if ids_a.len() != ids_b.len() {
        let gone: Vec<&str> = a
            .layers
            .iter()
            .filter(|l| !ids_b.contains(&l.id))
            .map(|l| l.name.as_str())
            .collect();
        let into = b
            .layers
            .iter()
            .find(|l| ids_a.contains(&l.id) && geom_changed(a, l.id, b));
        return match into {
            Some(l) => (
                format!("Merge colours into {}", l.name),
                Where::Slice,
                layer_focus(l.id),
            ),
            None => (
                format!("Delete {}", gone.join(", ")),
                Where::Slice,
                Focus::default(),
            ),
        };
    }
    if ids_a != ids_b {
        let moved = b
            .layers
            .iter()
            .enumerate()
            .find(|(i, l)| ids_a.get(*i) != Some(&l.id))
            .map(|(_, l)| l);
        return (
            "Print order".into(),
            Where::Slice,
            moved.map(|l| layer_focus(l.id)).unwrap_or_default(),
        );
    }
    for (la, lb) in a.layers.iter().zip(&b.layers) {
        let name = &lb.name;
        if la.edits != lb.edits {
            let label = if lb.edits.len() > la.edits.len() {
                match lb.edits.last() {
                    Some(PieceEdit::Cut(_, Some(_))) => format!("Razor cut in {name}"),
                    Some(PieceEdit::Cut(_, None)) => format!("Cut {name}"),
                    Some(PieceEdit::Combine(_)) => format!("Combine pieces of {name}"),
                    None => format!("Slice {name}"),
                }
            } else if lb.edits.is_empty() {
                format!("Reset pieces of {name}")
            } else {
                format!("Split pieces of {name}")
            };
            return (label, Where::Slice, layer_focus(lb.id));
        }
        if la.hidden != lb.hidden {
            // Which piece changed visibility?
            let piece = lb
                .pieces
                .iter()
                .find(|p| {
                    la.pieces
                        .iter()
                        .find(|q| q.key == p.key)
                        .map(|q| q.hidden != p.hidden)
                        .unwrap_or(false)
                })
                .map(|p| (lb.id, p.number));
            let label = match (lb.hidden.len() > la.hidden.len(), piece) {
                (true, Some((_, n))) => format!("Hide piece {n} of {name}"),
                (false, Some((_, n))) => format!("Show piece {n} of {name}"),
                (true, None) => format!("Hide piece of {name}"),
                (false, None) => format!("Show piece of {name}"),
            };
            return (
                label,
                Where::Slice,
                Focus {
                    layer: Some(lb.id),
                    pieces: piece.into_iter().collect(),
                    card: None,
                },
            );
        }
        let what = if la.printed != lb.printed {
            Some(if lb.printed {
                format!("Print {name}")
            } else {
                format!("Hide {name}")
            })
        } else if la.ink != lb.ink {
            Some(format!("Ink colour of {name}"))
        } else if la.name != lb.name {
            Some(format!("Rename {} to {name}", la.name))
        } else if la.spread_mm != lb.spread_mm {
            Some(format!("Spread of {name}"))
        } else if la.overprint != lb.overprint {
            Some(if lb.overprint {
                format!("Overprint {name}")
            } else {
                format!("Knock out under {name}")
            })
        } else {
            None
        };
        if let Some(label) = what {
            return (label, Where::Slice, layer_focus(lb.id));
        }
    }
    if a.knockout != b.knockout || a.substrate != b.substrate {
        let label = if a.knockout != b.knockout {
            "Knock out lower colours"
        } else {
            "Garment colour"
        };
        return (label.into(), Where::Slice, card("Separation"));
    }
    if a.size_mode != b.size_mode || a.print_width_mm != b.print_width_mm {
        return ("Print size".into(), Where::Size, card("Print size"));
    }
    if sa.screens != sb.screens || sa.screen != sb.screen {
        return ("Screen".into(), Where::Size, card("Screen"));
    }
    if sa.films != sb.films || sa.film != sb.film {
        return ("Film".into(), Where::Size, card("Film"));
    }
    if sa.marks != sb.marks {
        return (
            "Registration marks".into(),
            Where::Size,
            card("Registration marks"),
        );
    }
    if sa.allow_rotation != sb.allow_rotation
        || sa.mirror_films != sb.mirror_films
        || sa.gap != sb.gap
        || sa.piece_ticks != sb.piece_ticks
        || sa.tick_gap != sb.tick_gap
        || sa.tick_len != sb.tick_len
    {
        return (
            "Film arrangement".into(),
            Where::Films,
            card("Film arrangement"),
        );
    }
    if sa.rotate_on_screen != sb.rotate_on_screen
        || sa.multi_per_screen != sb.multi_per_screen
        || sa.marks_on_screen != sb.marks_on_screen
        || sa.screen_free != sb.screen_free
    {
        return (
            "Screen arrangement".into(),
            Where::Screens,
            card("Screen arrangement"),
        );
    }
    ("Settings".into(), Where::Size, Focus::default())
}

fn geom_changed(a: &Document, id: u64, b: &Document) -> bool {
    let pa = a.layer(id).map(|l| crate::geom::point_count(&l.raw));
    let pb = b.layer(id).map(|l| crate::geom::point_count(&l.raw));
    pa != pb
}

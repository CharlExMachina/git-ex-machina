//! One conflicted file: the text between its conflicts and the conflicts themselves, each with
//! its resolution once it has one. [`File::render`] is the file as it's to be saved, and
//! [`File::on_disk`] as it was last read or saved; when someone else changes it,
//! [`File::reconcile`] finds its conflicts again and keeps what the person made of each. What
//! they changed around the conflicts is the person's to accept or put back ([`File::beside`]).

use std::ops::Range;

use super::began::Marked;
use super::markers::{self, Hunk, Segment};
use super::scope;
use super::{By, Conflict, Resolution, align};
use crate::diff;

/// Lines of context each pane shows around a conflict.
pub const CONTEXT: usize = 3;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct File {
    /// From the worktree's root: `src/sidebar.rs`.
    pub path: String,
    /// `texts[i]` comes before `conflicts[i]`; the last one ends the file. Always one more
    /// than the conflicts.
    pub texts: Vec<String>,
    /// `texts` as the person last had them: as git left them, or with the edits they accepted.
    /// When the conflicts aren't the same ones any more, one text: the whole file as it was.
    known: Vec<String>,
    /// The person puts back `known`; until that's saved, `texts` is still what's on disk.
    back: bool,
    pub conflicts: Vec<Conflict>,
    /// The person's own results that no longer have a place in the file, for them to copy from
    /// and let go.
    pub kept: Vec<Kept>,
    pub gone: Gone,
}

/// A result of the person's whose conflict isn't in the file any more.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Kept {
    /// What its conflict sat in: `fn refresh`.
    pub scope: Option<String>,
    pub text: String,
}

/// Whether the file was deleted from the worktree, and what the person makes of it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Gone {
    /// It's there.
    #[default]
    No,
    /// Someone else deleted it, and the person hasn't said what to do.
    Asked,
    /// The merge deletes it.
    Yes,
    /// It's to be written again, as it was resolved.
    Back,
}

/// Every conflict's name when the whole file is one: nothing smaller could be lined up.
const WHOLE: &str = "the whole file";

impl File {
    /// `text`, as git left it with its conflicts.
    pub fn parse(path: &str, text: &str) -> File {
        let mut texts = vec![String::new()];
        let mut conflicts = Vec::new();
        for s in markers::parse(text) {
            match s {
                Segment::Text(t) => texts.last_mut().map(|l| l.push_str(&t)).unwrap_or_default(),
                Segment::Conflict(hunk) => {
                    let disk = hunk.raw.clone();
                    let (scope, why, resolution) = (None, None, None);
                    conflicts.push(Conflict { hunk, scope, why, resolution, disk, draft: None, yours: None });
                    texts.push(String::new());
                }
            }
        }
        let known = texts.clone();
        let path = path.to_owned();
        let mut f = File { path, texts, known, back: false, conflicts, kept: Vec::new(), gone: Gone::No };
        for i in 0..f.conflicts.len() {
            let before = f.before(i);
            let lines: Vec<&str> = before.lines().collect();
            let hunk = &f.conflicts[i].hunk;
            let inside: Vec<&str> = hunk.ours.lines().chain(hunk.theirs.lines()).collect();
            let found = scope::enclosing(lines.iter().copied(), &inside);
            f.conflicts[i].scope = found;
        }
        f
    }

    /// A conflicted file as git left it. A side that ends without a newline does so here too:
    /// git had to add one to write its markers.
    pub fn of(marked: &Marked) -> File {
        let mut f = File::parse(&marked.path, &marked.text);
        let ends = f.texts.last().is_some_and(String::is_empty);
        if let Some(c) = f.conflicts.last_mut().filter(|_| ends) {
            for (side, bare) in [(&mut c.hunk.ours, marked.bare.0), (&mut c.hunk.theirs, marked.bare.1)] {
                if bare {
                    let kept = side.strip_suffix('\n').map(|s| s.strip_suffix('\r').unwrap_or(s).len());
                    side.truncate(kept.unwrap_or(side.len()));
                }
            }
        }
        f
    }

    /// `texts`, with what `fill` gives for each conflict between them.
    fn joined<'a>(&'a self, texts: &[String], fill: impl Fn(&'a Conflict) -> &'a str) -> String {
        let mut out = texts[0].clone();
        for (c, after) in self.conflicts.iter().zip(&texts[1..]) {
            out.push_str(fill(c));
            out.push_str(after);
        }
        out
    }

    /// The texts around the conflicts, as they're to be saved.
    fn around(&self) -> &[String] {
        if self.back { &self.known } else { &self.texts }
    }

    /// The file as it is to be saved: each conflict resolved, or still marked.
    pub fn render(&self) -> String {
        self.joined(self.around(), Conflict::text)
    }

    /// The file as it was last read or saved.
    pub fn on_disk(&self) -> String {
        self.joined(&self.texts, |c| &c.disk)
    }

    /// What someone else changed around the conflicts, where the panes don't show it, and
    /// whether it can be put back; None when there's nothing the person hasn't accepted.
    pub fn beside(&self) -> Option<(Vec<diff::Hunk>, bool)> {
        if self.accepted() {
            return None;
        }
        Some((align::hunks(&self.as_known(), &self.render(), CONTEXT), self.lines_up()))
    }

    /// The person has accepted what's around the conflicts, or there's none of it to commit.
    pub fn accepted(&self) -> bool {
        self.back || self.texts == self.known || matches!(self.gone, Gone::Asked | Gone::Yes)
    }

    /// `known` is around the conflicts there are now.
    fn lines_up(&self) -> bool {
        self.known.len() == self.texts.len()
    }

    /// The file with nothing changed around its conflicts.
    fn as_known(&self) -> String {
        if self.lines_up() { self.joined(&self.known, Conflict::text) } else { self.known.concat() }
    }

    /// The person accepts what changed around the conflicts.
    pub fn accept(&mut self) {
        self.known.clone_from(&self.texts);
    }

    /// The person wants what's around the conflicts as it was: the next save writes it.
    pub fn put_back(&mut self) {
        self.back = self.lines_up();
    }

    /// It holds something someone else wrote, and the person hasn't looked at.
    pub fn unseen(&self) -> bool {
        !self.accepted() || self.conflicts.iter().any(|c| c.resolution.as_ref().is_some_and(|r| !r.seen))
    }

    /// `saved`, this file as it was a moment ago, is on disk now.
    pub fn landed(&mut self, saved: &File) {
        self.texts = saved.around().to_vec();
        self.back = self.back && self.texts != self.known;
        for (c, s) in self.conflicts.iter_mut().zip(&saved.conflicts) {
            c.disk = s.text().to_owned();
        }
        if self.gone == Gone::Back {
            self.gone = Gone::No;
        }
    }

    /// Everything on disk is as it's to be: a deleted file has nothing to save.
    pub fn saved(&self) -> bool {
        match self.gone {
            Gone::No => !self.back && self.conflicts.iter().all(|c| c.disk == c.text()),
            Gone::Back => false,
            Gone::Asked | Gone::Yes => true,
        }
    }

    /// Everything before conflict `i`, as rendered.
    fn before(&self, i: usize) -> String {
        let texts = self.around();
        let mut out = texts[0].clone();
        for (c, after) in self.conflicts[..i].iter().zip(&texts[1..]) {
            out.push_str(c.text());
            out.push_str(after);
        }
        out
    }

    /// Everything after conflict `i`, as rendered.
    fn after(&self, i: usize) -> String {
        let texts = self.around();
        let mut out = texts[i + 1].clone();
        for (c, after) in self.conflicts[i + 1..].iter().zip(&texts[i + 2..]) {
            out.push_str(c.text());
            out.push_str(after);
        }
        out
    }

    /// The line conflict `i` starts on, 1-based, in the file as rendered.
    pub fn line_of(&self, i: usize) -> usize {
        markers::line_count(&self.before(i)) + 1
    }

    /// The lines just before conflict `i` and just after it, for the panes: up to
    /// [`CONTEXT`] each, as rendered.
    pub fn context(&self, i: usize) -> (Vec<String>, Vec<String>) {
        let before = self.before(i);
        let lines: Vec<&str> = before.lines().collect();
        let above = lines[lines.len().saturating_sub(CONTEXT)..].iter().map(|l| (*l).to_owned()).collect();
        let below = self.after(i).lines().take(CONTEXT).map(str::to_owned).collect();
        (above, below)
    }

    /// Conflicts not resolved yet.
    pub fn open(&self) -> usize {
        if self.gone == Gone::Yes {
            return 0;
        }
        self.conflicts.iter().filter(|c| c.resolution.is_none()).count()
    }

    /// Conflict `i` needs nothing more from the person: a file the merge deletes has none.
    pub fn conflict_settled(&self, i: usize) -> bool {
        self.gone == Gone::Yes || self.conflicts[i].settled()
    }

    /// The person has said what to do about the file itself: whether it's deleted, and what
    /// lost its place in it.
    pub fn answered(&self) -> bool {
        self.gone != Gone::Asked && self.kept.is_empty()
    }

    /// `text` as this file's lines end, and ending in a newline unless the conflict ends a file
    /// that has none: what's typed in the result pane becomes lines of the file.
    pub fn as_lines(&self, i: usize, text: &str) -> String {
        let c = &self.conflicts[i];
        if [&c.hunk.ours, &c.hunk.theirs].into_iter().any(|side| *side == text) {
            return text.to_owned();
        }
        let last = i + 1 == self.conflicts.len() && self.around()[i + 1].is_empty();
        let bare = last && [&c.hunk.ours, &c.hunk.theirs].into_iter().all(|side| !side.ends_with('\n'));
        let text = if bare { text.to_owned() } else { super::ended(text) };
        // Git writes its markers with the file's own line endings.
        if c.hunk.raw.contains("\r\n") { text.replace("\r\n", "\n").replace('\n', "\r\n") } else { text }
    }

    /// The file as `disk` now holds it, after someone else changed it. A conflict whose lines
    /// are untouched keeps what the person made of it; one that changed is resolved by them with
    /// what stands in its place, or is open again while it's marked. What the person had for it
    /// is never dropped: it stays beside it (`yours`), or beside the file when the conflict
    /// can't be found any more (`kept`).
    pub fn reconcile(&self, disk: &str, by: By) -> File {
        let old = self.on_disk();
        if disk == old && matches!(self.gone, Gone::No | Gone::Back) {
            return self.clone();
        }
        let mut f = self.line_up(&old, disk, by).unwrap_or_else(|| self.start_over(disk, by));
        // What was to be put back isn't what's there now: the person is asked again.
        (f.gone, f.back) = (Gone::No, false);
        f
    }

    /// Finds each conflict in `disk` by the lines around it.
    fn line_up(&self, old: &str, disk: &str, by: By) -> Option<File> {
        let was: Vec<&str> = old.split_inclusive('\n').collect();
        let now: Vec<&str> = disk.split_inclusive('\n').collect();
        let mut at = markers::line_count(&self.texts[0]);
        let mut old_spans: Vec<Range<usize>> = Vec::new();
        for (c, after) in self.conflicts.iter().zip(&self.texts[1..]) {
            let end = at + markers::line_count(&c.disk);
            old_spans.push(at..end);
            at = end + markers::line_count(after);
        }
        let spans = align::spans(&was, &now, &old_spans)?;
        let mut f = self.clone();
        let mut from = 0;
        for (i, span) in spans.iter().enumerate() {
            f.texts[i] = now[from..span.start].concat();
            from = span.end;
        }
        f.texts[spans.len()] = now[from..].concat();
        for (i, span) in spans.into_iter().enumerate() {
            let (before, after) = f.conflicts[i].changed(&now[span].concat(), by)?;
            f.texts[i].push_str(&before);
            f.texts[i + 1].insert_str(0, &after);
        }
        // A conflict where there was none.
        (!f.texts.iter().any(|t| markers::has_markers(t))).then_some(f)
    }

    /// The file as `disk` holds it, when its conflicts can't be found in it: those it still
    /// marks, or else the whole of it as one, for the person to look over. What they had made of
    /// the old ones is kept beside it, unless it's there word for word.
    fn start_over(&self, disk: &str, by: By) -> File {
        let mut f = File::parse(&self.path, disk);
        f.kept.clone_from(&self.kept);
        f.known = vec![self.as_known()];
        for c in &self.conflicts {
            if let Some(text) = c.persons().filter(|t| !t.trim().is_empty() && !disk.contains(*t)) {
                f.kept.push(Kept { scope: c.scope.clone(), text: text.to_owned() });
            }
            if let Some(same) = f.conflicts.iter_mut().find(|n| n.hunk.theirs == c.hunk.theirs) {
                same.why.clone_from(&c.why);
            }
        }
        if f.conflicts.is_empty() {
            let side = |pick: fn(&Conflict) -> &str| self.joined(&self.texts, pick);
            let hunk = Hunk {
                ours: side(|c| &c.hunk.ours),
                base: None,
                theirs: side(|c| &c.hunk.theirs),
                raw: side(|c| &c.hunk.raw),
            };
            // A marker left on its own is a conflict no one finished.
            let resolution =
                (!markers::has_markers(disk)).then(|| Resolution { text: disk.to_owned(), by, seen: false });
            let hunk = if resolution.is_none() { Hunk { raw: disk.to_owned(), ..hunk } } else { hunk };
            // All of it is in the pane.
            f.texts = vec![String::new(), String::new()];
            f.accept();
            f.conflicts = vec![Conflict {
                hunk,
                scope: Some(WHOLE.to_owned()),
                why: None,
                resolution,
                disk: disk.to_owned(),
                draft: None,
                yours: None,
            }];
        }
        f
    }
}

impl Conflict {
    /// What the person made of it: typed and not marked resolved yet, or resolved with.
    fn persons(&self) -> Option<&str> {
        let resolved = self.resolution.as_ref().filter(|r| r.by.person()).map(|r| r.text.as_str());
        self.draft.as_deref().or(self.yours.as_deref()).or(resolved)
    }

    /// Someone else left `span` where it stood. Returns what of it comes before the conflict and
    /// after it; None when it holds several.
    fn changed(&mut self, span: &str, by: By) -> Option<(String, String)> {
        if span == self.disk {
            return Some((String::new(), String::new()));
        }
        let segments = markers::parse(span);
        let (mut before, mut after) = (String::new(), String::new());
        let mut marked = None;
        for s in segments {
            match (s, &marked) {
                (Segment::Text(t), None) => before = t,
                (Segment::Text(t), Some(_)) => after = t,
                (Segment::Conflict(h), None) => marked = Some(h),
                (Segment::Conflict(_), Some(_)) => return None,
            }
        }
        let persons = self.persons().map(str::to_owned);
        let resolution = match marked {
            Some(h) => {
                self.disk.clone_from(&h.raw);
                self.hunk = h;
                None
            }
            None => {
                self.disk = std::mem::take(&mut before);
                if markers::has_markers(&self.disk) {
                    // A marker left on its own: no one finished it.
                    self.hunk.raw.clone_from(&self.disk);
                    None
                } else {
                    Some(Resolution { text: self.disk.clone(), by, seen: false })
                }
            }
        };
        let stands = resolution.as_ref().map(|r| r.text.as_str());
        if persons.is_some() && persons.as_deref() == stands {
            // They came to the same thing.
            self.resolution = resolution.map(|r| Resolution { seen: true, ..r });
            (self.draft, self.yours) = (None, None);
        } else {
            self.resolution = resolution;
            (self.draft, self.yours) = (None, persons);
        }
        Some((before, after))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TWO: &str = "fn a() {\n    one();\n<<<<<<< HEAD\n    ours();\n=======\n    theirs();\n>>>>>>> main\n}\n\nfn b() {\n<<<<<<< HEAD\n    mine();\n=======\n    yours();\n>>>>>>> main\n}\n";

    fn resolve(f: &mut File, i: usize, text: &str) {
        f.conflicts[i].resolve(text.to_owned(), By::Hand);
    }

    /// The file once `f` is saved.
    fn saved(mut f: File) -> File {
        for c in &mut f.conflicts {
            c.disk = c.text().to_owned();
        }
        f
    }

    #[test]
    fn a_file_renders_as_it_was_until_a_conflict_is_resolved() {
        let mut f = File::parse("src/a.rs", TWO);
        assert_eq!(f.conflicts.len(), 2);
        assert_eq!(f.render(), TWO);
        assert_eq!((f.line_of(0), f.line_of(1)), (3, 11));
        assert_eq!(f.conflicts[0].scope.as_deref(), Some("fn a"));
        assert_eq!(f.conflicts[1].scope.as_deref(), Some("fn b"));
        let (above, below) = f.context(1);
        assert_eq!(above, ["}", "", "fn b() {"]);
        assert_eq!(below, ["}"]);
        resolve(&mut f, 0, "    ours();\n    theirs();\n");
        assert_eq!(f.open(), 1);
        assert!(f.render().starts_with("fn a() {\n    one();\n    ours();\n    theirs();\n}\n"));
        assert_eq!(f.on_disk(), TWO, "not saved yet");
        assert_eq!(f.line_of(1), 8, "the next conflict moves up as the first one shrinks");
    }

    #[test]
    fn an_agents_edits_line_up_with_the_conflicts_they_resolved() {
        let f = File::parse("src/a.rs", TWO);
        // The agent resolved the second conflict only.
        let disk = TWO.replace("<<<<<<< HEAD\n    mine();\n=======\n    yours();\n>>>>>>> main\n", "    both();\n");
        let g = f.reconcile(&disk, By::Agent);
        assert_eq!(g.open(), 1);
        let both = Resolution { text: "    both();\n".to_owned(), by: By::Agent, seen: false };
        assert_eq!(g.conflicts[1].resolution, Some(both));
        assert_eq!((g.render(), g.on_disk()), (disk.clone(), disk.clone()));
        // Then the first, with an extra line of its own.
        let disk2 = disk.replace(
            "<<<<<<< HEAD\n    ours();\n=======\n    theirs();\n>>>>>>> main\n",
            "    ours();\n    // and theirs\n",
        );
        let h = g.reconcile(&disk2, By::Agent);
        assert_eq!(h.open(), 0);
        assert_eq!(h.conflicts[0].text(), "    ours();\n    // and theirs\n");
        assert_eq!(h.render(), disk2);
        assert_eq!(f.reconcile(TWO, By::Agent), f, "nothing changed");
    }

    #[test]
    fn a_correction_outlives_a_change_around_it() {
        let mut f = File::parse("src/a.rs", TWO);
        resolve(&mut f, 0, "    mine_by_hand();\n");
        // Something renames a function above it, before the correction is even saved.
        let disk = TWO.replace("one();", "one_renamed();").replace("}\n\nfn b", "}\n\n/// B.\nfn b");
        let g = f.reconcile(&disk, By::Outside);
        assert_eq!(g.conflicts[0].text(), "    mine_by_hand();\n");
        assert!(g.conflicts[0].settled(), "it's still the person's own");
        assert_eq!(g.on_disk(), disk);
        assert_eq!(
            g.render(),
            f.render().replace("one();", "one_renamed();").replace("}\n\nfn b", "}\n\n/// B.\nfn b")
        );
    }

    #[test]
    fn a_correction_someone_else_changes_is_kept_beside_what_they_wrote() {
        let mut f = File::parse("src/a.rs", TWO);
        resolve(&mut f, 0, "    mine_by_hand();\n");
        let f = saved(f);
        let g = f.reconcile(&f.render().replace("mine_by_hand", "theirs_instead"), By::Agent);
        assert_eq!(g.conflicts[0].text(), "    theirs_instead();\n");
        assert_eq!(g.conflicts[0].yours.as_deref(), Some("    mine_by_hand();\n"));
        assert!(!g.conflicts[0].settled());
        // What's typed and not marked resolved is the person's too.
        let mut f = File::parse("src/a.rs", TWO);
        f.conflicts[1].draft = Some("half a thought".to_owned());
        let g = f.reconcile(&TWO.replace("    mine();\n=======\n    yours();\n", "=======\n"), By::Outside);
        assert_eq!(g.conflicts[1].yours.as_deref(), Some("half a thought"));
        assert_eq!(g.conflicts[1].resolution, None, "still marked");
    }

    #[test]
    fn rewritten_around_its_conflicts_the_file_is_looked_over_whole() {
        let mut f = File::parse("src/a.rs", TWO);
        resolve(&mut f, 0, "    mine_by_hand();\n");
        let f = saved(f);
        let rewritten = "fn a() { ours(); theirs(); }\nfn b() { mine(); }\n";
        let mut g = f.reconcile(rewritten, By::Agent);
        assert_eq!((g.conflicts.len(), g.open(), g.render().as_str()), (1, 0, rewritten));
        assert!(!g.conflicts[0].settled(), "no one has seen it");
        assert_eq!(g.kept, [Kept { scope: Some("fn a".to_owned()), text: "    mine_by_hand();\n".to_owned() }]);
        // The person's correction of it is what's written.
        resolve(&mut g, 0, "REVIEWED CORRECTION\n");
        assert_eq!(g.render(), "REVIEWED CORRECTION\n");
        // Marked still, somewhere else: those are its conflicts now.
        let h = f.reconcile(
            "x\n<<<<<<< HEAD\n1\n=======\n2\n>>>>>>> main\ny\n<<<<<<< HEAD\n3\n=======\n4\n>>>>>>> main\n",
            By::Agent,
        );
        assert_eq!((h.conflicts.len(), h.open(), h.kept.len()), (2, 2, 1));
        // Half a conflict left behind isn't a resolution.
        let half = f.reconcile("fn a() {}\n<<<<<<< HEAD\nfn b() {}\n", By::Agent);
        assert_eq!(half.open(), 1);
    }

    #[test]
    fn whats_typed_becomes_lines_of_the_file() {
        let f = File::parse("a", TWO);
        assert_eq!(f.as_lines(0, "one"), "one\n");
        let crlf = File::parse("a", &TWO.replace('\n', "\r\n"));
        assert_eq!(crlf.as_lines(0, "one\ntwo"), "one\r\ntwo\r\n");
        let bare = Marked {
            path: "a".to_owned(),
            text: "<<<<<<< HEAD\r\n1\r\n=======\r\n2\r\n>>>>>>> m\r\n".to_owned(),
            bare: (true, true),
        };
        let bare = File::of(&bare);
        assert_eq!((bare.conflicts[0].hunk.ours.as_str(), bare.as_lines(0, "3")), ("1", "3".to_owned()));
    }

    #[test]
    fn whats_changed_around_the_conflicts_is_accepted_or_put_back() {
        let f = File::parse("src/a.rs", TWO);
        assert_eq!(f.beside(), None);
        let changed = TWO.replace("one();", "one_renamed();");
        let mut g = f.reconcile(&changed, By::Outside);
        let (hunks, back) = g.beside().unwrap();
        assert_eq!((hunks.len(), back), (1, true));
        // A save that began before the person chose doesn't undo the choice as it lands.
        let before = g.clone();
        g.put_back();
        assert_eq!((g.render().as_str(), g.on_disk(), g.saved(), g.beside()), (TWO, changed.clone(), false, None));
        g.landed(&before);
        assert_eq!((g.render().as_str(), g.saved()), (TWO, false));
        let now = g.clone();
        g.landed(&now);
        assert_eq!((g.on_disk().as_str(), g.saved()), (TWO, true));
        // It changes again before it's put back: they're asked about what's there now.
        let mut again = f.reconcile(&changed, By::Outside);
        again.put_back();
        let again = again.reconcile(&changed.replace("one_renamed", "one_more"), By::Outside);
        assert!(again.beside().is_some() && again.render().contains("one_more"));
        // Accepted, it's as the person has it, and only what comes after is asked about.
        let mut kept = f.reconcile(&changed, By::Outside);
        kept.accept();
        assert_eq!((kept.beside(), kept.render()), (None, changed));
        // With other conflicts there's no place to put it back.
        let other = "x\n<<<<<<< HEAD\n1\n=======\n2\n>>>>>>> main\ny\n<<<<<<< HEAD\n3\n=======\n4\n>>>>>>> main\n";
        let mut other = f.reconcile(other, By::Agent);
        assert_eq!(other.beside().map(|(_, back)| back), Some(false));
        other.put_back();
        assert!(other.render().starts_with("x\n"), "nothing to put back");
    }
}

//! Which lines of a file are still there after someone changed it, and where: how a conflict is
//! found again when the lines around it moved, and what else changed is shown.

use std::collections::HashMap;
use std::ops::Range;

use crate::diff::{Hunk, HunkLine, LineKind};

/// For each line of `old`, the line of `new` it became, when it's still there. Lines keep their
/// order. Lines both have once are matched first, then what's equal beside a match (patience
/// diff): a brace on its own never lines up two unrelated places.
pub fn lines(old: &[&str], new: &[&str]) -> Vec<Option<usize>> {
    let mut to = vec![None; old.len()];
    let mut todo = vec![(0..old.len(), 0..new.len())];
    while let Some((mut a, mut b)) = todo.pop() {
        while !a.is_empty() && !b.is_empty() && old[a.start] == new[b.start] {
            to[a.start] = Some(b.start);
            a.start += 1;
            b.start += 1;
        }
        while !a.is_empty() && !b.is_empty() && old[a.end - 1] == new[b.end - 1] {
            to[a.end - 1] = Some(b.end - 1);
            a.end -= 1;
            b.end -= 1;
        }
        let shared = in_order(&once_each(old, a.clone(), new, b.clone()));
        if shared.is_empty() {
            continue;
        }
        let (mut from_a, mut from_b) = (a.start, b.start);
        for (i, j) in shared {
            // The next stretch starts on this match, which its first loop then takes.
            todo.push((from_a..i, from_b..j));
            (from_a, from_b) = (i, j);
        }
        todo.push((from_a..a.end, from_b..b.end));
    }
    to
}

/// The lines each stretch has exactly once, as (old, new), in `old`'s order.
fn once_each(old: &[&str], a: Range<usize>, new: &[&str], b: Range<usize>) -> Vec<(usize, usize)> {
    let mut seen: HashMap<&str, (usize, usize, usize)> = HashMap::new();
    for i in a.clone() {
        seen.entry(old[i]).or_default().0 += 1;
    }
    for j in b {
        let e = seen.entry(new[j]).or_default();
        e.1 += 1;
        e.2 = j;
    }
    a.filter_map(|i| match seen.get(old[i]) {
        Some((1, 1, j)) => Some((i, *j)),
        _ => None,
    })
    .collect()
}

/// The longest run of pairs whose new lines are in order too.
fn in_order(pairs: &[(usize, usize)]) -> Vec<(usize, usize)> {
    // `ends[k]` is the pair ending the best run of `k + 1` so far; `before` links each back.
    let mut ends: Vec<usize> = Vec::new();
    let mut before: Vec<Option<usize>> = vec![None; pairs.len()];
    for (n, p) in pairs.iter().enumerate() {
        let k = ends.partition_point(|e| pairs[*e].1 < p.1);
        before[n] = k.checked_sub(1).map(|k| ends[k]);
        if k == ends.len() {
            ends.push(n);
        } else {
            ends[k] = n;
        }
    }
    let mut run = Vec::new();
    let mut at = ends.last().copied();
    while let Some(n) = at {
        run.push(pairs[n]);
        at = before[n];
    }
    run.reverse();
    run
}

/// Where each of `spans` (ranges of `old`'s lines, in order) stands in `new`: exactly, when its
/// own lines are untouched, else everything between the nearest lines around it that are. None
/// when two can't be told apart, because nothing between them is left.
pub fn spans(old: &[&str], new: &[&str], spans: &[Range<usize>]) -> Option<Vec<Range<usize>>> {
    let to = lines(old, new);
    let whole = |r: &Range<usize>| -> Option<Range<usize>> {
        let first = to.get(r.start).copied().flatten().filter(|_| !r.is_empty())?;
        r.clone().enumerate().all(|(n, i)| to[i] == Some(first + n)).then(|| first..first + r.len())
    };
    let mut found: Vec<Range<usize>> = Vec::new();
    for (n, r) in spans.iter().enumerate() {
        if let Some(exact) = whole(r) {
            found.push(exact);
            continue;
        }
        let prev = n.checked_sub(1).map(|p| spans[p].end);
        let low = found.last().map_or(0, |f| f.end);
        let start = (prev.unwrap_or(0)..r.start).rev().find_map(|i| to[i]).map_or(low, |j| j + 1);
        let next = spans.get(n + 1);
        let end = (r.end..next.map_or(old.len(), |s| s.start))
            .find_map(|i| to[i])
            .or_else(|| next.map_or(Some(new.len()), |s| whole(s).map(|w| w.start)))?;
        if start > end {
            return None;
        }
        found.push(start..end);
    }
    Some(found)
}

/// What changed from `old` to `new`, as git's diff has it: each change with up to `context`
/// lines on either side.
pub fn hunks(old: &str, new: &str, context: usize) -> Vec<Hunk> {
    let (was, now): (Vec<&str>, Vec<&str>) = (old.split_inclusive('\n').collect(), new.split_inclusive('\n').collect());
    let line = |kind, old: Option<usize>, new: Option<usize>| {
        let text = new.map(|n| now[n]).or(old.map(|o| was[o])).unwrap_or_default();
        let number = |n: usize| n as u32 + 1;
        HunkLine {
            kind,
            old: old.map(number),
            new: new.map(number),
            text: text.trim_end_matches(['\r', '\n']).to_owned(),
        }
    };
    let mut all: Vec<HunkLine> = Vec::new();
    let mut next = 0;
    for (o, to) in lines(&was, &now).into_iter().enumerate() {
        let Some(n) = to else {
            all.push(line(LineKind::Removed, Some(o), None));
            continue;
        };
        all.extend((next..n).map(|n| line(LineKind::Added, None, Some(n))));
        all.push(line(LineKind::Context, Some(o), Some(n)));
        next = n + 1;
    }
    all.extend((next..now.len()).map(|n| line(LineKind::Added, None, Some(n))));

    let mut shown: Vec<Range<usize>> = Vec::new();
    for (i, _) in all.iter().enumerate().filter(|(_, l)| l.kind != LineKind::Context) {
        let (from, to) = (i.saturating_sub(context), (i + context + 1).min(all.len()));
        match shown.last_mut() {
            Some(last) if from <= last.end => last.end = to,
            _ => shown.push(from..to),
        }
    }
    let side = |of: &[HunkLine], number: fn(&HunkLine) -> Option<u32>| {
        let (first, count) = (of.iter().find_map(number).unwrap_or(0), of.iter().filter_map(number).count());
        format!("{first},{count}")
    };
    let hunk = |r: Range<usize>| {
        let lines = all[r].to_vec();
        Hunk { header: format!("@@ -{} +{} @@", side(&lines, |l| l.old), side(&lines, |l| l.new)), lines }
    };
    shown.into_iter().map(hunk).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn split(text: &str) -> Vec<&str> {
        text.split_inclusive('\n').collect()
    }

    fn found(old: &str, new: &str, at: impl IntoIterator<Item = Range<usize>>) -> Option<Vec<String>> {
        let (old, new) = (split(old), split(new));
        spans(&old, &new, &at.into_iter().collect::<Vec<_>>())
            .map(|all| all.into_iter().map(|r| new[r].concat()).collect())
    }

    #[test]
    fn a_line_is_followed_to_where_it_went() {
        let (old, new) = (split("a\nb\n}\nc\n}\n"), split("z\na\nB\n}\nc\n}\n"));
        assert_eq!(lines(&old, &new), [Some(1), None, Some(3), Some(4), Some(5)]);
        assert_eq!(lines(&split("a\nb\n"), &split("b\na\n")).iter().flatten().count(), 1, "in order: one of the two");
        assert_eq!(lines(&[], &new), []);
    }

    #[test]
    fn a_span_is_found_again_when_whats_around_it_changed() {
        let old = "head\none\nTWO\nthree\nfour\nFIVE\nsix\n";
        let at = [2..3, 5..6];
        // Untouched, among changed neighbours: exactly itself.
        assert_eq!(
            found(old, "new head\nuno\nTWO\nthree\nquattro\nFIVE\nsix\nmore\n", at.clone()),
            Some(vec!["TWO\n".to_owned(), "FIVE\n".to_owned()])
        );
        // Changed itself: what's between the lines still there.
        assert_eq!(
            found(old, "head\none\ndos\ny dos\nthree\nfour\nsix\n", at.clone()),
            Some(vec!["dos\ny dos\n".to_owned(), String::new()])
        );
        // At either end of the file.
        assert_eq!(found("X\na\n", "y\nz\na\n", Some(0..1)), Some(vec!["y\nz\n".to_owned()]));
        assert_eq!(found("a\nX", "a\ny\nz", Some(1..2)), Some(vec!["y\nz".to_owned()]));
        // Nothing left between the two: they can't be told apart.
        assert_eq!(found(old, "head\none\nall of it, differently\nsix\n", at), None);
    }

    #[test]
    fn what_changed_is_shown_as_git_shows_it() {
        let old = "1\n2\n3\n4\n5\n6\n7\n8\n9\n";
        let new = "1\nTWO\n3\n4\n5\n6\n7\n8\n9\nten";
        let git = "@@ -1,3 +1,3 @@\n 1\n-2\n+TWO\n 3\n@@ -9,1 +9,2 @@\n 9\n+ten\n";
        assert_eq!(hunks(old, new, 1), crate::diff::hunks(git));
        assert_eq!(hunks(old, new, 4).len(), 1, "close enough to be one");
        assert_eq!((hunks(old, old, 3), hunks("", "a\n", 3)[0].header.as_str()), (Vec::new(), "@@ -0,0 +1,1 @@"));
    }
}

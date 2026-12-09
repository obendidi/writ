//! Unified diff between two texts, so `writ seal` can show what changed since the last seal
//! without git. Contracts are short; the algorithm is a plain LCS after trimming the common
//! prefix and suffix.

const CONTEXT: usize = 3;
/// Above this many LCS cells the middle section is reported as fully replaced instead of
/// aligned. Still a correct diff, just a coarser one.
const MAX_CELLS: usize = 16_000_000;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tag {
    Equal,
    Delete,
    Insert,
}

/// Unified diff of `old` to `new` with 3 lines of context. Empty when the texts are equal.
pub fn unified_diff(old_label: &str, new_label: &str, old: &str, new: &str) -> String {
    if old == new {
        return String::new();
    }
    let a: Vec<&str> = old.split_inclusive('\n').collect();
    let b: Vec<&str> = new.split_inclusive('\n').collect();
    let edits = edit_script(&a, &b);

    let mut pos_a = Vec::with_capacity(edits.len() + 1);
    let mut pos_b = Vec::with_capacity(edits.len() + 1);
    let (mut ia, mut ib) = (0usize, 0usize);
    for tag in &edits {
        pos_a.push(ia);
        pos_b.push(ib);
        match tag {
            Tag::Equal => {
                ia += 1;
                ib += 1;
            }
            Tag::Delete => ia += 1,
            Tag::Insert => ib += 1,
        }
    }

    let mut out = format!("--- {old_label}\n+++ {new_label}\n");
    let n = edits.len();
    let mut i = 0;
    while i < n {
        if edits[i] == Tag::Equal {
            i += 1;
            continue;
        }
        let start = i.saturating_sub(CONTEXT);
        let mut last_change = i;
        let mut k = i;
        while k < n {
            if edits[k] != Tag::Equal {
                last_change = k;
                k += 1;
                continue;
            }
            let mut run_end = k;
            while run_end < n && edits[run_end] == Tag::Equal {
                run_end += 1;
            }
            if run_end == n || run_end - k > 2 * CONTEXT {
                break;
            }
            k = run_end;
        }
        let end = (last_change + 1 + CONTEXT).min(n);

        let a_count = edits[start..end]
            .iter()
            .filter(|t| **t != Tag::Insert)
            .count();
        let b_count = edits[start..end]
            .iter()
            .filter(|t| **t != Tag::Delete)
            .count();
        let a_start = if a_count == 0 {
            pos_a[start]
        } else {
            pos_a[start] + 1
        };
        let b_start = if b_count == 0 {
            pos_b[start]
        } else {
            pos_b[start] + 1
        };
        out.push_str(&format!(
            "@@ -{a_start},{a_count} +{b_start},{b_count} @@\n"
        ));
        for idx in start..end {
            let (prefix, line) = match edits[idx] {
                Tag::Equal => (' ', a[pos_a[idx]]),
                Tag::Delete => ('-', a[pos_a[idx]]),
                Tag::Insert => ('+', b[pos_b[idx]]),
            };
            out.push(prefix);
            out.push_str(line);
            if !line.ends_with('\n') {
                out.push_str("\n\\ No newline at end of file\n");
            }
        }
        i = end;
    }
    out
}

fn edit_script(a: &[&str], b: &[&str]) -> Vec<Tag> {
    let mut prefix = 0;
    while prefix < a.len() && prefix < b.len() && a[prefix] == b[prefix] {
        prefix += 1;
    }
    let mut suffix = 0;
    while suffix < a.len() - prefix
        && suffix < b.len() - prefix
        && a[a.len() - 1 - suffix] == b[b.len() - 1 - suffix]
    {
        suffix += 1;
    }
    let mid_a = &a[prefix..a.len() - suffix];
    let mid_b = &b[prefix..b.len() - suffix];

    let mut edits = vec![Tag::Equal; prefix];
    edits.extend(align(mid_a, mid_b));
    edits.extend(std::iter::repeat_n(Tag::Equal, suffix));
    edits
}

fn align(a: &[&str], b: &[&str]) -> Vec<Tag> {
    let (n, m) = (a.len(), b.len());
    if n == 0 || m == 0 || (n + 1).saturating_mul(m + 1) > MAX_CELLS {
        let mut out = vec![Tag::Delete; n];
        out.extend(std::iter::repeat_n(Tag::Insert, m));
        return out;
    }
    let width = m + 1;
    // lcs[i * width + j] = length of the LCS of a[i..] and b[j..].
    let mut lcs = vec![0u32; (n + 1) * width];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            lcs[i * width + j] = if a[i] == b[j] {
                lcs[(i + 1) * width + j + 1] + 1
            } else {
                lcs[(i + 1) * width + j].max(lcs[i * width + j + 1])
            };
        }
    }
    let mut out = Vec::with_capacity(n + m);
    let (mut i, mut j) = (0, 0);
    while i < n && j < m {
        if a[i] == b[j] {
            out.push(Tag::Equal);
            i += 1;
            j += 1;
        } else if lcs[(i + 1) * width + j] >= lcs[i * width + j + 1] {
            out.push(Tag::Delete);
            i += 1;
        } else {
            out.push(Tag::Insert);
            j += 1;
        }
    }
    out.extend(std::iter::repeat_n(Tag::Delete, n - i));
    out.extend(std::iter::repeat_n(Tag::Insert, m - j));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn equal_texts_have_no_diff() {
        assert_eq!(unified_diff("a", "b", "x\ny\n", "x\ny\n"), "");
    }

    #[test]
    fn single_line_change_with_context() {
        let old = "1\n2\n3\n4\n5\n6\n7\n8\n9\n10\n";
        let new = "1\n2\n3\n4\n5\nsix\n7\n8\n9\n10\n";
        assert_eq!(
            unified_diff("a/f", "b/f", old, new),
            "--- a/f\n+++ b/f\n@@ -3,7 +3,7 @@\n 3\n 4\n 5\n-6\n+six\n 7\n 8\n 9\n"
        );
    }

    #[test]
    fn new_file_diffs_against_empty() {
        assert_eq!(
            unified_diff("/dev/null", "b/f", "", "one\ntwo\n"),
            "--- /dev/null\n+++ b/f\n@@ -0,0 +1,2 @@\n+one\n+two\n"
        );
    }

    #[test]
    fn deleted_file_diffs_to_empty() {
        assert_eq!(
            unified_diff("a/f", "/dev/null", "one\n", ""),
            "--- a/f\n+++ /dev/null\n@@ -1,1 +0,0 @@\n-one\n"
        );
    }

    #[test]
    fn distant_changes_make_separate_hunks() {
        let old: String = (1..=30).map(|i| format!("{i}\n")).collect();
        let new = old
            .replace("\n2\n", "\ntwo\n")
            .replace("\n29\n", "\ntwenty-nine\n");
        let diff = unified_diff("a", "b", &old, &new);
        assert_eq!(diff.matches("\n@@ ").count(), 2, "{diff}");
        assert!(diff.contains("-2\n+two\n"));
        assert!(diff.contains("-29\n+twenty-nine\n"));
    }

    #[test]
    fn insertion_in_the_middle_is_aligned() {
        let diff = unified_diff("a", "b", "a\nb\nc\n", "a\nb\nnew\nc\n");
        assert_eq!(diff, "--- a\n+++ b\n@@ -1,3 +1,4 @@\n a\n b\n+new\n c\n");
    }

    #[test]
    fn missing_trailing_newline_is_marked() {
        let diff = unified_diff("a", "b", "x\n", "x");
        assert!(diff.contains("\\ No newline at end of file"), "{diff}");
    }
}

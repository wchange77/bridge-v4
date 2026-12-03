use super::*;
use crate::range_rng::Random;

#[test]
fn batonbox_projection_seeded_5000() {
    const SEED: u64 = 0x726576696577;
    let mut rng = Random(SEED);
    let parts = ["", "首行 🚢", "e\u{301}", "维护笔记", "source"];
    let mut conflicts = 0;
    let mut accepted = 0;
    for trial in 0..5_000 {
        let label = format!("seed={SEED:x} trial={trial}");
        let mut source = (0..1 + rng.below(15)).map(|_| parts[rng.below(parts.len())]).collect::<Vec<_>>().join("\n");
        if rng.below(2) == 0 { source.push_str("\n\n"); }
        let lines: Vec<_> = source.lines().collect();
        let mut annotations = Vec::new();
        for n in 0..4 + rng.below(12) {
            let op = [ReviewOp::Strike, ReviewOp::Insert, ReviewOp::Comment][rng.below(3)];
            let decision = [Decision::Accepted, Decision::Pending, Decision::Rejected][rng.below(3)];
            let (line_start, line_end) = if op == ReviewOp::Strike && !lines.is_empty() {
                let start = 1 + rng.below(lines.len());
                (start, start + rng.below(lines.len() - start + 1))
            } else {
                let at = rng.below(lines.len() + 1);
                (at, at)
            };
            if op == ReviewOp::Strike && lines.is_empty() { continue; }
            annotations.push(HandoverAnnotation { id:format!("ann-{n:04x}"), op, line_start, line_end,
                text:(op != ReviewOp::Strike).then(|| format!("新增📝 {n}")), author:"fixture".into(),
                created_at:rng.below(5) as i64, decision });
        }
        let result = finalize_markdown(&source, &annotations);
        let mut expected = Vec::new();
        let mut overlap = false;
        for line in 0..=lines.len() {
            let erased = annotations.iter().filter(|a| a.op == ReviewOp::Strike && a.decision == Decision::Accepted
                && a.line_start <= line && line <= a.line_end).count();
            overlap |= erased > 1;
            if line > 0 && erased == 0 { expected.push(lines[line - 1]); }
            let mut inserts: Vec<_> = annotations.iter().filter(|a| a.op == ReviewOp::Insert
                && a.decision == Decision::Accepted && a.line_start == line).collect();
            inserts.sort_by_key(|a| (a.created_at, a.id.as_str()));
            expected.extend(inserts.into_iter().map(|a| a.text.as_deref().unwrap()));
        }
        if overlap {
            assert_eq!(result, Err(Error::Conflict), "{label}");
            conflicts += 1;
        } else {
            let terminal_newline = source.ends_with('\n') && !expected.is_empty();
            let mut expected = expected.join("\n");
            if terminal_newline { expected.push('\n'); }
            let rendered = result.unwrap_or_else(|err| panic!("{label}: {err:?}"));
            assert_eq!(rendered, (expected.clone(), digest(&expected)), "{label}");
            assert_eq!(finalize_markdown(&rendered.0, &[]).unwrap(), rendered, "{label}");
            annotations.reverse();
            assert_eq!(finalize_markdown(&source, &annotations).unwrap(), rendered, "{label}");
            accepted += 1;
        }
    }
    assert!(conflicts > 0 && accepted > 0);
    eprintln!("Batonbox seed={SEED:x} rounds=5000 valid={accepted} overlapping={conflicts}");
}

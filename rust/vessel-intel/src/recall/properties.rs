use super::*;
use crate::range_rng::Random;

#[test]
fn recall_writes_and_utf8_offsets_seeded_5000() {
    const SEED: u64 = 0x726563616c6c;
    let app = super::tests::test_app();
    let pinned = spill_or_inline(&app, "alpha", RecallKind::Kb, Some("retained-work"), "Keep this prefix.", 0)
        .unwrap().recall_id.unwrap();
    let symbols = ["ord", "章节", "🚢", "á", "e\u{301}", "\n"];
    std::thread::scope(|threads| {
        for worker in 0..4 {
            let app = &app;
            threads.spawn(move || {
                let mut rng = Random(SEED + worker);
                for round in 0..1_250 {
                    let mut body = format!("fixture {worker}-{round}: ");
                    for _ in 0..1 + rng.below(48) { body.push_str(symbols[rng.below(symbols.len())]); }
                    let stored = spill_or_inline(app, "alpha", RecallKind::Kb, None, &body, 0).unwrap();
                    assert_eq!(stored.total_bytes, body.len());
                    if round % 31 == 0 {
                        let retry = spill_or_inline(app, "alpha", RecallKind::Kb, None, &body, 0).unwrap();
                        assert_eq!(retry, stored);
                    }
                    let offset = if round % 29 == 0 { usize::MAX } else { rng.below(body.len() + 3) };
                    let limit = 1 + rng.below(40);
                    let boundaries: Vec<_> = body.char_indices().map(|(i, _)| i).chain([body.len()]).collect();
                    let begin = boundaries.partition_point(|&n| n < offset).min(boundaries.len() - 1);
                    let furthest = boundaries.partition_point(|&n| n <= boundaries[begin] + limit) - 1;
                    let end = furthest.max(begin + 1).min(boundaries.len() - 1);
                    let want = (boundaries[begin], &body[boundaries[begin]..boundaries[end]],
                        (end < boundaries.len() - 1).then_some(boundaries[end]));
                    assert_eq!(slice_utf8(&body, offset, limit), want, "seed={SEED:x} worker={worker} round={round}");
                }
            });
        }
    });
    let page = app.read_recall("alpha", &pinned, 0, usize::MAX).unwrap();
    assert_eq!(page.content, "Keep this prefix.");
    assert_eq!(page.next_offset, None);
    assert_eq!(app.read_recall("beta", &pinned, 0, 2), Err(Error::NotFound));
    let db = app.0.database.lock().unwrap();
    let (rows, bytes, actual): (i64, i64, i64) = db.query_row(
        "SELECT count(*),sum(byte_len),sum(length(CAST(body AS BLOB))) FROM recall_blobs",
        [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    ).unwrap();
    assert_eq!(rows, RECALL_MAX_ROWS);
    assert!(bytes == actual && bytes <= RECALL_MAX_BYTES);
    db.execute("UPDATE recall_blobs SET byte_len=-1 WHERE id=?1", [&pinned]).unwrap();
    drop(db);
    assert_eq!(app.read_recall("alpha", &pinned, 0, 16), Err(Error::Storage));
    assert_eq!(spill_or_inline(&app, "alpha", RecallKind::Kb, None, "Further fixture.", 0), Err(Error::Storage));
    eprintln!("recall seed={SEED:x} rounds=5000 writers=4 retained_rows={rows} retained_bytes={bytes}");
}

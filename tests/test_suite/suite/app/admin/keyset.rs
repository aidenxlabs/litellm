//! `visible_keyset`: keyset pages of a list whose visibility is judged per row after a bounded
//! query (design §8.11 列表键集分页, ruling 144 C1).

use std::cell::RefCell;

use litellm_app::admin::visible_keyset;

/// Rows `(id, tenant)` in id order, tenants interleaved so a page of one tenant needs more than
/// one batch.
fn rows() -> Vec<(u32, char)> {
    (1..=20)
        .map(|id| (id, if id % 3 == 0 { 'a' } else { 'b' }))
        .collect()
}

/// One page for tenant `a` after `after`, recording the limit of every query it ran.
async fn page(after: Option<u32>, want: u32, limits: &RefCell<Vec<u32>>) -> Vec<(u32, char)> {
    let all = rows();
    let result: Result<Vec<(u32, char)>, ()> = visible_keyset(
        after,
        want,
        |row: &(u32, char)| row.0,
        |after: Option<u32>, limit: u32| {
            limits.borrow_mut().push(limit);
            let batch: Vec<(u32, char)> = all
                .iter()
                .copied()
                .filter(|row| after.is_none_or(|after| row.0 > after))
                .take(usize::try_from(limit).unwrap())
                .collect();
            std::future::ready(Ok(batch))
        },
        |batch: Vec<(u32, char)>| {
            std::future::ready(Ok(batch.into_iter().filter(|row| row.1 == 'a').collect()))
        },
    )
    .await;
    result.unwrap()
}

#[tokio::test]
async fn pages_return_every_visible_row_once_and_no_row_of_another_tenant() {
    let limits = RefCell::new(Vec::new());
    let mut seen = Vec::new();
    let mut after = None;
    loop {
        // One row beyond the page says whether a next page exists, as the handlers ask.
        let mut rows = page(after, 3, &limits).await;
        let more = rows.len() > 2;
        rows.truncate(2);
        assert!(rows.iter().all(|row| row.1 == 'a'), "{rows:?}");
        seen.extend(rows.iter().map(|row| row.0));
        match (more, rows.last()) {
            (true, Some(last)) => after = Some(last.0),
            _ => break,
        }
    }
    assert_eq!(seen, vec![3, 6, 9, 12, 15, 18]);
    assert!(
        limits.borrow().iter().all(|limit| *limit == 3),
        "every query is bounded by the asked count: {:?}",
        limits.borrow()
    );
}

#[tokio::test]
async fn a_short_batch_ends_the_page_and_an_empty_list_reads_once() {
    let limits = RefCell::new(Vec::new());
    assert_eq!(page(Some(18), 5, &limits).await, Vec::new());
    assert_eq!(limits.borrow().len(), 1, "a short batch stops the reads");
    limits.borrow_mut().clear();
    assert_eq!(
        page(None, 2, &limits).await,
        vec![(3, 'a'), (6, 'a')],
        "a page stops reading as soon as it is full"
    );
    assert_eq!(*limits.borrow(), vec![2, 2, 2]);
}

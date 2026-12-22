use std::future::{Future, poll_fn};
use std::pin::Pin;
use std::task::Poll;

use crate::error::AppResult;

/// Ejecuta `task_fn` sobre `items` con concurrencia acotada en la misma tarea (sin `tokio::spawn`).
///
/// Preserva el orden original de salida y aborta ante el primer error.
#[tracing::instrument(skip_all)]
pub async fn try_run_concurrent<I, T, F, Fut>(
    items: Vec<I>,
    max_in_flight: usize,
    mut task_fn: F,
) -> AppResult<Vec<T>>
where
    F: FnMut(I) -> Fut,
    Fut: Future<Output = AppResult<T>>,
{
    let total = items.len();
    if total == 0 {
        return Ok(Vec::new());
    }

    let limit = max_in_flight.max(1).min(total);
    let mut pending = items.into_iter().enumerate();
    let mut results: Vec<Option<T>> = Vec::with_capacity(total);
    results.resize_with(total, || None);

    let mut active: Vec<(usize, Pin<Box<Fut>>)> = Vec::with_capacity(limit);
    for _ in 0..limit {
        if let Some((idx, item)) = pending.next() {
            active.push((idx, Box::pin(task_fn(item))));
        }
    }

    poll_fn(|cx| {
        let mut cursor: usize = 0;
        while cursor < active.len() {
            let poll_res = match active.get_mut(cursor) {
                Some((_, fut)) => fut.as_mut().poll(cx),
                None => break,
            };

            match poll_res {
                Poll::Ready(Ok(value)) => {
                    let (finished_idx, _) = active.swap_remove(cursor);
                    if let Some(slot) = results.get_mut(finished_idx) {
                        *slot = Some(value);
                    }
                    if let Some((next_idx, next_item)) = pending.next() {
                        active.push((next_idx, Box::pin(task_fn(next_item))));
                    }
                }
                Poll::Ready(Err(err)) => return Poll::Ready(Err(err)),
                Poll::Pending => {
                    cursor = cursor.saturating_add(1);
                }
            }
        }

        if active.is_empty() { Poll::Ready(Ok(())) } else { Poll::Pending }
    })
    .await?;

    Ok(results.into_iter().flatten().collect())
}

/// Variante infalible de [`try_run_concurrent`] para lotes con resultados parciales por ítem.
#[tracing::instrument(skip_all)]
pub async fn run_concurrent<I, T, F, Fut>(
    items: Vec<I>,
    max_in_flight: usize,
    mut task_fn: F,
) -> Vec<T>
where
    F: FnMut(I) -> Fut,
    Fut: Future<Output = T>,
{
    let total = items.len();
    if total == 0 {
        return Vec::new();
    }

    let limit = max_in_flight.max(1).min(total);
    let mut pending = items.into_iter().enumerate();
    let mut results: Vec<Option<T>> = Vec::with_capacity(total);
    results.resize_with(total, || None);

    let mut active: Vec<(usize, Pin<Box<Fut>>)> = Vec::with_capacity(limit);
    for _ in 0..limit {
        if let Some((idx, item)) = pending.next() {
            active.push((idx, Box::pin(task_fn(item))));
        }
    }

    poll_fn(|cx| {
        let mut cursor: usize = 0;
        while cursor < active.len() {
            let poll_res = match active.get_mut(cursor) {
                Some((_, fut)) => fut.as_mut().poll(cx),
                None => break,
            };

            match poll_res {
                Poll::Ready(value) => {
                    let (finished_idx, _) = active.swap_remove(cursor);
                    if let Some(slot) = results.get_mut(finished_idx) {
                        *slot = Some(value);
                    }
                    if let Some((next_idx, next_item)) = pending.next() {
                        active.push((next_idx, Box::pin(task_fn(next_item))));
                    }
                }
                Poll::Pending => {
                    cursor = cursor.saturating_add(1);
                }
            }
        }

        if active.is_empty() { Poll::Ready(()) } else { Poll::Pending }
    })
    .await;

    results.into_iter().flatten().collect()
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use super::*;
    use crate::error::AppError;

    #[tokio::test]
    async fn handles_empty_inputs() {
        let ok = try_run_concurrent(Vec::<usize>::new(), 4, |x| async move { Ok(x) })
            .await
            .expect("empty try");
        assert!(ok.is_empty());

        let all = run_concurrent(Vec::<usize>::new(), 4, |x| async move { x }).await;
        assert!(all.is_empty());
    }

    #[tokio::test]
    async fn bounds_concurrency_and_preserves_order() {
        let in_flight = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let items = vec![50_u64, 10, 40, 5, 30, 1];

        let out = try_run_concurrent(items, 2, |delay_ms| {
            let in_flight = Arc::clone(&in_flight);
            let peak = Arc::clone(&peak);
            async move {
                let current = in_flight.fetch_add(1, Ordering::SeqCst).saturating_add(1);
                peak.fetch_max(current, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                in_flight.fetch_sub(1, Ordering::SeqCst);
                Ok(delay_ms)
            }
        })
        .await
        .expect("bounded try");

        assert_eq!(out, vec![50, 10, 40, 5, 30, 1]);
        assert!(peak.load(Ordering::SeqCst) <= 2);
    }

    #[tokio::test]
    async fn short_circuits_on_error_and_collects_partial_outcomes() {
        let err = try_run_concurrent(vec![1_u32, 2, 3], 2, |n| async move {
            if n == 2 { Err(AppError::bad_request("boom")) } else { Ok(n) }
        })
        .await
        .expect_err("must fail");
        assert_eq!(err.code(), "INVALID_INPUT");

        let partial: Vec<Result<u32, &'static str>> =
            run_concurrent(vec![1_u32, 2, 3], 2, |n| async move {
                if n == 2 { Err("bad") } else { Ok(n.saturating_mul(10)) }
            })
            .await;
        assert_eq!(partial, vec![Ok(10), Err("bad"), Ok(30)]);
    }
}

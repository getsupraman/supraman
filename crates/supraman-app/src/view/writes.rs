//! The view's writes that must land in the order they were made.

use futures::FutureExt as _;

/// Writes each started only after the one before it has finished, so they land in the order made.
#[derive(Default)]
pub(crate) struct Serial(Option<futures::future::Shared<futures::future::LocalBoxFuture<'static, ()>>>);

impl Serial {
    pub(crate) fn previous(&self) -> Option<futures::future::Shared<futures::future::LocalBoxFuture<'static, ()>>> {
        self.0.clone()
    }

    pub(crate) fn push(&mut self, next: impl std::future::Future<Output = ()> + 'static) {
        self.0 = Some(next.boxed_local().shared());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_send_starts_only_after_the_one_queued_before_it_has_finished() {
        use futures::task::LocalSpawnExt as _;
        let mut pool = futures::executor::LocalPool::new();
        let spawner = pool.spawner();
        let order = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let mut sends = Serial::default();
        for (n, yields) in [(1, 50), (2, 0)] {
            let (previous, order) = (sends.previous(), order.clone());
            let handle = spawner
                .spawn_local_with_handle(async move {
                    if let Some(previous) = previous {
                        previous.await;
                    }
                    for _ in 0..yields {
                        let mut yielded = false;
                        futures::future::poll_fn(|cx| {
                            if std::mem::replace(&mut yielded, true) {
                                return std::task::Poll::Ready(());
                            }
                            cx.waker().wake_by_ref();
                            std::task::Poll::Pending
                        })
                        .await;
                    }
                    order.borrow_mut().push(n);
                })
                .unwrap();
            sends.push(handle);
        }
        pool.run_until(sends.previous().unwrap());
        assert_eq!(*order.borrow(), [1, 2]);
    }
}

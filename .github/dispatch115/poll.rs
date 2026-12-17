
use std::sync::Arc;
use std::task::{Context, Wake, Waker};

struct Forward(usize, usize, Waker);

impl Wake for Forward {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        mark("wake", self.0, [self.1, 0, 0, 0, 0, 0]);
        self.2.wake_by_ref();
        mark("woke", self.0, [self.1, 0, 0, 0, 0, 0]);
    }
}

static PROXY: LazyLock<bool> = LazyLock::new(|| std::env::var("T115_PROXY").unwrap() == "1");

pub async fn observe<F: std::future::Future>(id: usize, work: F) -> F::Output {
    let mut work = std::pin::pin!(work);
    let mut n = 0;
    std::future::poll_fn(|cx| {
        let data = [n, *PROXY as usize, 0, 0, 0, 0];
        mark("poll", id, data);
        let result = if *PROXY {
            let proxy = Waker::from(Arc::new(Forward(id, n, cx.waker().clone())));
            work.as_mut().poll(&mut Context::from_waker(&proxy))
        } else {
            work.as_mut().poll(cx)
        };
        mark(if result.is_ready() { "ready" } else { "pending" }, id, data);
        n += 1;
        result
    }).await
}

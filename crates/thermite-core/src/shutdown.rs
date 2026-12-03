use std::future::pending;

use tokio::sync::watch;

// fires once the server starts shutting down; a connection outside a server never sees it
#[derive(Debug, Clone, Default)]
pub(crate) struct Shutdown(Option<watch::Receiver<bool>>);

impl Shutdown {
    pub(crate) fn new(stopping: watch::Receiver<bool>) -> Self {
        Self(Some(stopping))
    }

    pub(crate) async fn requested(&mut self) {
        if let Some(stopping) = &mut self.0
            && stopping.wait_for(|stopping| *stopping).await.is_ok()
        {
            return;
        }
        pending::<()>().await;
    }
}

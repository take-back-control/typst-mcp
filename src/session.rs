//! A bounded wrapper around rmcp's in-memory session manager.

use std::collections::HashMap;
use std::sync::Arc;

use futures::Stream;
use rmcp::model::{ClientJsonRpcMessage, ServerJsonRpcMessage};
use rmcp::transport::WorkerTransport;
use rmcp::transport::streamable_http_server::session::local::{
    LocalSessionManager, LocalSessionManagerError, LocalSessionWorker,
};
use rmcp::transport::streamable_http_server::session::{
    EventStore, RestoreOutcome, ServerSseMessage, SessionId, SessionManager,
};
use thiserror::Error;

pub const MAX_SESSIONS_PER_USER: usize = 32;

tokio::task_local! {
    /// The authenticated user, because rmcp does not pass the request to `create_session`.
    pub static SESSION_OWNER: String;
}

#[derive(Debug, Error)]
pub enum CappedSessionError {
    #[error("MCP session capacity reached ({limit})")]
    Capacity { limit: usize },
    #[error("this user already has {MAX_SESSIONS_PER_USER} open MCP sessions")]
    UserCapacity,
    #[error(transparent)]
    Local(#[from] LocalSessionManagerError),
}

#[derive(Debug)]
pub struct CappedSessionManager {
    inner: LocalSessionManager,
    max_sessions: usize,
    /// Also serializes session creation, so the limits cannot be raced past.
    owners: tokio::sync::Mutex<HashMap<SessionId, String>>,
}

impl CappedSessionManager {
    pub fn new(max_sessions: usize) -> Self {
        let mut inner = LocalSessionManager::default();
        // The default keeps every finished answer in memory for a minute.
        inner.session_config.completed_cache_ttl = std::time::Duration::ZERO;
        Self {
            inner,
            max_sessions,
            owners: tokio::sync::Mutex::default(),
        }
    }

    async fn ensure_capacity(&self) -> Result<(), CappedSessionError> {
        if self.inner.sessions.read().await.len() >= self.max_sessions {
            Err(CappedSessionError::Capacity {
                limit: self.max_sessions,
            })
        } else {
            Ok(())
        }
    }

    /// False when the current request comes from someone other than the user who opened `id`.
    /// rmcp's own cleanup runs outside a request and may touch every session.
    async fn caller_may_use(&self, id: &SessionId) -> bool {
        match SESSION_OWNER.try_with(String::clone) {
            Ok(caller) => self.owners.lock().await.get(id) == Some(&caller),
            Err(_) => true,
        }
    }
}

impl SessionManager for CappedSessionManager {
    type Error = CappedSessionError;
    type Transport = WorkerTransport<LocalSessionWorker>;

    async fn create_session(&self) -> Result<(SessionId, Self::Transport), Self::Error> {
        let owner = SESSION_OWNER.try_with(String::clone).unwrap_or_default();
        let mut owners = self.owners.lock().await;
        self.ensure_capacity().await?;
        let live = self.inner.sessions.read().await;
        owners.retain(|id, _| live.contains_key(id));
        drop(live);
        if owners.values().filter(|o| **o == owner).count() >= MAX_SESSIONS_PER_USER {
            return Err(CappedSessionError::UserCapacity);
        }
        let session = self.inner.create_session().await?;
        owners.insert(session.0.clone(), owner);
        Ok(session)
    }

    async fn initialize_session(
        &self,
        id: &SessionId,
        message: ClientJsonRpcMessage,
    ) -> Result<ServerJsonRpcMessage, Self::Error> {
        Ok(self.inner.initialize_session(id, message).await?)
    }

    async fn has_session(&self, id: &SessionId) -> Result<bool, Self::Error> {
        Ok(self.caller_may_use(id).await && self.inner.has_session(id).await?)
    }

    async fn close_session(&self, id: &SessionId) -> Result<(), Self::Error> {
        // rmcp's DELETE does not ask `has_session` first.
        if !self.caller_may_use(id).await {
            return Ok(());
        }
        Ok(self.inner.close_session(id).await?)
    }

    async fn create_stream(
        &self,
        id: &SessionId,
        message: ClientJsonRpcMessage,
    ) -> Result<impl Stream<Item = ServerSseMessage> + Send + Sync + 'static, Self::Error> {
        Ok(self.inner.create_stream(id, message).await?)
    }

    async fn accept_message(
        &self,
        id: &SessionId,
        message: ClientJsonRpcMessage,
    ) -> Result<(), Self::Error> {
        Ok(self.inner.accept_message(id, message).await?)
    }

    async fn create_standalone_stream(
        &self,
        id: &SessionId,
    ) -> Result<impl Stream<Item = ServerSseMessage> + Send + Sync + 'static, Self::Error> {
        Ok(self.inner.create_standalone_stream(id).await?)
    }

    async fn resume(
        &self,
        id: &SessionId,
        last_event_id: String,
    ) -> Result<impl Stream<Item = ServerSseMessage> + Send + Sync + 'static, Self::Error> {
        Ok(self.inner.resume(id, last_event_id).await?)
    }

    async fn restore_session(
        &self,
        id: SessionId,
    ) -> Result<RestoreOutcome<Self::Transport>, Self::Error> {
        let _creation = self.owners.lock().await;
        if self.inner.has_session(&id).await? {
            return Ok(RestoreOutcome::AlreadyPresent);
        }
        self.ensure_capacity().await?;
        Ok(self.inner.restore_session(id).await?)
    }

    fn event_store(&self) -> Option<Arc<dyn EventStore>> {
        self.inner.event_store()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn rejects_new_sessions_at_capacity_and_recovers_after_close() {
        let manager = CappedSessionManager::new(1);
        let (first, _transport) = manager.create_session().await.expect("first session");
        assert!(matches!(
            manager.create_session().await,
            Err(CappedSessionError::Capacity { limit: 1 })
        ));
        manager.close_session(&first).await.expect("close");
        manager.create_session().await.expect("replacement session");
    }
}

//! Authenticated PDS XRPC client implementing [`AtprotoRpc`] for both DPoP-bound OAuth 2.1
//! sessions (with automatic `use_dpop_nonce` retry and refresh rotation) and legacy Bearer JWTs.

use crate::IntegrationError;
use crate::atproto::types::{
    AtprotoAccountSession, AtprotoRpc, BlobRef, RecordListPage, RecordWriteReceipt,
};
use serde_json::Value;

/// Authenticated XRPC client bound to one [`AtprotoAccountSession`].
pub struct AtprotoClient<'a> {
    http: &'a reqwest::Client,
    session: &'a mut AtprotoAccountSession,
}

impl<'a> AtprotoClient<'a> {
    /// Creates an authenticated XRPC client mutably borrowing `session` so rotated tokens and
    /// DPoP nonces persist across requests.
    pub fn new(http: &'a reqwest::Client, session: &'a mut AtprotoAccountSession) -> Self {
        Self { http, session }
    }

    /// Returns a shared reference to the underlying HTTP client.
    #[must_use]
    pub fn http(&self) -> &reqwest::Client {
        self.http
    }

    /// Returns a shared reference to the active session.
    #[must_use]
    pub fn session(&self) -> &AtprotoAccountSession {
        self.session
    }
}

impl AtprotoRpc for AtprotoClient<'_> {
    fn did(&self) -> &str {
        &self.session.did
    }

    async fn list_records(
        &mut self,
        _collection: &str,
        _limit: u32,
        _cursor: Option<&str>,
    ) -> Result<RecordListPage, IntegrationError> {
        todo!("AtprotoClient::list_records")
    }

    async fn get_blob(&mut self, _cid: &str) -> Result<Vec<u8>, IntegrationError> {
        todo!("AtprotoClient::get_blob")
    }

    async fn upload_blob(
        &mut self,
        _bytes: Vec<u8>,
        _mime_type: &str,
    ) -> Result<BlobRef, IntegrationError> {
        todo!("AtprotoClient::upload_blob")
    }

    async fn create_record(
        &mut self,
        _collection: &str,
        _rkey: Option<&str>,
        _record: Value,
    ) -> Result<RecordWriteReceipt, IntegrationError> {
        todo!("AtprotoClient::create_record")
    }

    async fn put_record(
        &mut self,
        _collection: &str,
        _rkey: &str,
        _record: Value,
    ) -> Result<RecordWriteReceipt, IntegrationError> {
        todo!("AtprotoClient::put_record")
    }
}

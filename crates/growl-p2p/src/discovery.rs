//! Content-addressed publication through user-selected IPFS (Kubo) RPC endpoints.
//!
//! Neither publishing nor resolving trusts an IPFS server or an indexer: every
//! returned byte string is hashed against its CID, and every manifest is then
//! checked against its own chunk hashes and Merkle root.

use std::str::FromStr;
use std::time::Duration;

use async_trait::async_trait;
use cid::Cid;
use futures::{stream::FuturesUnordered, StreamExt};
use multihash::Multihash;
use reqwest::{multipart, Url};
use serde::{de::DeserializeOwned, Deserialize, Serialize};

use growl_core::Manifest;

pub const PRODUCT_METADATA_SCHEMA: &str = "growl.product.v1";
pub const MAX_METADATA_BYTES: usize = 1024 * 1024;
pub const MAX_MANIFEST_BYTES: usize = 16 * 1024 * 1024;
const MAX_RPC_RESPONSE_BYTES: usize = 64 * 1024;
const SHA2_256_CODE: u64 = 0x12;

#[derive(Debug, thiserror::Error)]
pub enum DiscoveryError {
    #[error("invalid content identifier: {0}")]
    InvalidCid(String),
    #[error("content identifier does not match fetched bytes")]
    CidMismatch,
    #[error("invalid product metadata: {0}")]
    InvalidMetadata(String),
    #[error("IPFS request failed: {0}")]
    Ipfs(String),
    #[error("content exceeds the {0}-byte limit")]
    SizeLimit(usize),
    #[error(transparent)]
    Core(#[from] growl_core::CoreError),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
}

/// Public metadata published as a separate content-addressed IPFS document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProductMetadata {
    pub schema: String,
    pub product: String,
    pub content_version: u64,
    pub title: String,
    pub description: String,
    #[serde(default)]
    pub tags: Vec<String>,
    pub root_hash: String,
    pub manifest_cid: String,
    pub author_peer: String,
    pub published_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub publisher_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_id: Option<String>,
}

impl ProductMetadata {
    pub fn validate(&self) -> Result<(), DiscoveryError> {
        if self.schema != PRODUCT_METADATA_SCHEMA {
            return Err(DiscoveryError::InvalidMetadata(format!(
                "unsupported schema {:?}",
                self.schema
            )));
        }
        validate_text("product", &self.product, 128)?;
        validate_text("title", &self.title, 256)?;
        if self.description.len() > 16 * 1024 {
            return Err(DiscoveryError::InvalidMetadata(
                "description is too long".into(),
            ));
        }
        if self.content_version == 0 {
            return Err(DiscoveryError::InvalidMetadata(
                "content version must be positive".into(),
            ));
        }
        if self.tags.len() > 32 || self.tags.iter().any(|tag| {
            tag.trim().is_empty() || tag.len() > 64 || tag != tag.trim()
        }) {
            return Err(DiscoveryError::InvalidMetadata("invalid tags".into()));
        }
        growl_core::hash_from_hex(&self.root_hash)
            .map_err(|_| DiscoveryError::InvalidMetadata("invalid root hash".into()))?;
        parse_content_cid(&self.manifest_cid)?;
        self.author_peer.parse::<libp2p::PeerId>().map_err(|_| {
            DiscoveryError::InvalidMetadata("invalid author peer id".into())
        })?;
        if self.publisher_id.is_some() != self.release_id.is_some() {
            return Err(DiscoveryError::InvalidMetadata(
                "publisher ID and release ID must be set together".into(),
            ));
        }
        if let Some(release_id) = &self.release_id {
            growl_core::hash_from_hex(release_id)
                .map_err(|_| DiscoveryError::InvalidMetadata("invalid release ID".into()))?;
        }
        Ok(())
    }
}

fn validate_text(field: &str, value: &str, max_len: usize) -> Result<(), DiscoveryError> {
    if value.trim().is_empty() || value.len() > max_len || value != value.trim() {
        return Err(DiscoveryError::InvalidMetadata(format!(
            "invalid {field}"
        )));
    }
    Ok(())
}

/// The two CIDs needed to locate and independently verify a product release.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublishedProduct {
    pub metadata_cid: String,
    pub metadata: ProductMetadata,
}

impl PublishedProduct {
    pub fn validate_shape(&self) -> Result<(), DiscoveryError> {
        parse_content_cid(&self.metadata_cid)?;
        self.metadata.validate()
    }
}

/// Input that is not already committed to the file manifest.
#[derive(Debug, Clone, Default)]
pub struct MetadataDraft {
    pub title: Option<String>,
    pub description: String,
    pub tags: Vec<String>,
}

/// Publish manifest first, then metadata pointing to that exact manifest CID.
pub async fn publish_product<C: ContentAddressedStore + ?Sized>(
    content: &C,
    manifest: &Manifest,
    author_peer: &libp2p::PeerId,
    draft: MetadataDraft,
) -> Result<PublishedProduct, DiscoveryError> {
    manifest.validate()?;
    let product = manifest.product.clone().ok_or_else(|| {
        DiscoveryError::InvalidMetadata("manifest has no product name".into())
    })?;
    let content_version = manifest.content_version.ok_or_else(|| {
        DiscoveryError::InvalidMetadata("manifest has no content version".into())
    })?;

    let manifest_bytes = serde_json::to_vec_pretty(manifest)?;
    let manifest_cid = content
        .put(
            &format!("{}.growl.json", manifest.root_hash),
            manifest_bytes,
        )
        .await?;
    let publisher = manifest.verify_publisher()?;
    let metadata = ProductMetadata {
        schema: PRODUCT_METADATA_SCHEMA.into(),
        title: draft.title.unwrap_or_else(|| manifest.name.clone()),
        description: draft.description,
        tags: draft.tags,
        product,
        content_version,
        root_hash: manifest.root_hash.clone(),
        manifest_cid,
        author_peer: author_peer.to_string(),
        published_at_ms: growl_econ::now_ms(),
        publisher_id: publisher.as_ref().map(|publisher| publisher.publisher_id.clone()),
        release_id: publisher.as_ref().map(|publisher| publisher.release_id.clone()),
    };
    metadata.validate()?;
    let metadata_cid = content
        .put(
            &format!("{}.product.json", manifest.root_hash),
            serde_json::to_vec_pretty(&metadata)?,
        )
        .await?;
    let publication = PublishedProduct {
        metadata_cid,
        metadata,
    };
    publication.validate_shape()?;
    Ok(publication)
}

/// A publication after both IPFS documents and all cross-references verify.
#[derive(Debug, Clone)]
pub struct VerifiedProduct {
    pub publication: PublishedProduct,
    pub manifest: Manifest,
}

/// Resolve untrusted publication data and verify it from content addresses.
pub async fn verify_publication<C: ContentAddressedStore + ?Sized>(
    content: &C,
    publication: &PublishedProduct,
) -> Result<VerifiedProduct, DiscoveryError> {
    publication.validate_shape()?;
    let metadata_bytes = content
        .get(&publication.metadata_cid, MAX_METADATA_BYTES)
        .await?;
    let metadata: ProductMetadata = serde_json::from_slice(&metadata_bytes)?;
    metadata.validate()?;
    if &metadata != &publication.metadata {
        return Err(DiscoveryError::InvalidMetadata(
            "announcement differs from content-addressed metadata".into(),
        ));
    }

    let manifest_bytes = content
        .get(&metadata.manifest_cid, MAX_MANIFEST_BYTES)
        .await?;
    let manifest: Manifest = serde_json::from_slice(&manifest_bytes)?;
    manifest.validate()?;
    if manifest.root_hash != metadata.root_hash {
        return Err(DiscoveryError::InvalidMetadata(
            "manifest root hash differs from metadata".into(),
        ));
    }
    if manifest.product.as_deref() != Some(metadata.product.as_str())
        || manifest.content_version != Some(metadata.content_version)
    {
        return Err(DiscoveryError::InvalidMetadata(
            "manifest product version differs from metadata".into(),
        ));
    }
    let publisher = manifest.verify_publisher()?;
    if metadata.publisher_id != publisher.as_ref().map(|value| value.publisher_id.clone())
        || metadata.release_id != publisher.as_ref().map(|value| value.release_id.clone())
    {
        return Err(DiscoveryError::InvalidMetadata(
            "manifest publisher identity differs from metadata".into(),
        ));
    }

    Ok(VerifiedProduct {
        publication: PublishedProduct {
            metadata_cid: publication.metadata_cid.clone(),
            metadata,
        },
        manifest,
    })
}

/// Re-pin the exact original documents without changing their CIDs or timestamp.
///
/// This repairs lost/expired pins on replacement infrastructure. The final read
/// verification ensures that both documents still resolve and cross-reference
/// one another after replication.
pub async fn repair_publication<C: ContentAddressedStore + ?Sized>(
    content: &C,
    publication: &PublishedProduct,
    manifest: &Manifest,
) -> Result<VerifiedProduct, DiscoveryError> {
    publication.validate_shape()?;
    manifest.validate()?;
    if manifest.root_hash != publication.metadata.root_hash
        || manifest.product.as_deref() != Some(publication.metadata.product.as_str())
        || manifest.content_version != Some(publication.metadata.content_version)
    {
        return Err(DiscoveryError::InvalidMetadata(
            "local manifest does not match the publication".into(),
        ));
    }

    let manifest_bytes = serde_json::to_vec_pretty(manifest)?;
    verify_content_cid(&publication.metadata.manifest_cid, &manifest_bytes)?;
    let manifest_cid = content
        .put(
            &format!("{}.growl.json", manifest.root_hash),
            manifest_bytes,
        )
        .await?;
    if manifest_cid != publication.metadata.manifest_cid {
        return Err(DiscoveryError::InvalidMetadata(
            "replicated manifest CID changed".into(),
        ));
    }

    let metadata_bytes = serde_json::to_vec_pretty(&publication.metadata)?;
    verify_content_cid(&publication.metadata_cid, &metadata_bytes)?;
    let metadata_cid = content
        .put(
            &format!("{}.product.json", manifest.root_hash),
            metadata_bytes,
        )
        .await?;
    if metadata_cid != publication.metadata_cid {
        return Err(DiscoveryError::InvalidMetadata(
            "replicated metadata CID changed".into(),
        ));
    }
    verify_publication(content, publication).await
}

/// Parse a CID and restrict publication identities to SHA2-256 multihashes.
pub fn parse_content_cid(value: &str) -> Result<Cid, DiscoveryError> {
    let cid = Cid::from_str(value).map_err(|error| DiscoveryError::InvalidCid(error.to_string()))?;
    if cid.hash().code() != SHA2_256_CODE || cid.hash().digest().len() != 32 {
        return Err(DiscoveryError::InvalidCid(
            "only SHA2-256 content identifiers are supported".into(),
        ));
    }
    Ok(cid)
}

/// Verify the bytes themselves, not merely the CID syntax or an HTTP status.
pub fn verify_content_cid(value: &str, bytes: &[u8]) -> Result<Cid, DiscoveryError> {
    let cid = parse_content_cid(value)?;
    let actual = Multihash::<64>::wrap(SHA2_256_CODE, &growl_core::sha256(bytes))
        .map_err(|error| DiscoveryError::InvalidCid(error.to_string()))?;
    if cid.hash() != &actual {
        return Err(DiscoveryError::CidMismatch);
    }
    Ok(cid)
}

#[async_trait]
pub trait ContentAddressedStore {
    /// Store bytes and return a CID whose digest has been checked locally.
    async fn put(&self, file_name: &str, bytes: Vec<u8>) -> Result<String, DiscoveryError>;
    /// Fetch at most `max_bytes` and verify the returned bytes against `cid`.
    async fn get(&self, cid: &str, max_bytes: usize) -> Result<Vec<u8>, DiscoveryError>;
}

/// Kubo RPC client with concurrent reads and quorum-based persistent writes.
///
/// Every `add` uses Kubo's `pin=true`. With the default policy a publication is
/// accepted only after two distinct endpoints confirm it (or one when only one
/// endpoint was configured). Callers should choose endpoints run by independent
/// operators; multiple URLs on one machine do not provide independent storage.
#[derive(Clone)]
pub struct IpfsClient {
    endpoints: Vec<Url>,
    write_quorum: usize,
    http: reqwest::Client,
}

impl IpfsClient {
    pub fn new(endpoints: Vec<String>) -> Result<Self, DiscoveryError> {
        Self::build(endpoints, None)
    }

    pub fn with_write_quorum(
        endpoints: Vec<String>,
        write_quorum: usize,
    ) -> Result<Self, DiscoveryError> {
        Self::build(endpoints, Some(write_quorum))
    }

    fn build(
        endpoints: Vec<String>,
        requested_quorum: Option<usize>,
    ) -> Result<Self, DiscoveryError> {
        if endpoints.is_empty() {
            return Err(DiscoveryError::Ipfs(
                "at least one IPFS RPC endpoint is required".into(),
            ));
        }
        let mut unique = std::collections::HashSet::new();
        let endpoints = endpoints
            .into_iter()
            .map(|endpoint| {
                let url = Url::parse(&endpoint)
                    .map_err(|error| DiscoveryError::Ipfs(format!("{endpoint:?}: {error}")))?;
                if !matches!(url.scheme(), "http" | "https") {
                    return Err(DiscoveryError::Ipfs(format!(
                        "unsupported endpoint scheme in {endpoint:?}"
                    )));
                }
                Ok(url)
            })
            .filter(|result| match result {
                Ok(url) => unique.insert(url.to_string()),
                Err(_) => true,
            })
            .collect::<Result<Vec<_>, DiscoveryError>>()?;
        let write_quorum = requested_quorum.unwrap_or_else(|| endpoints.len().min(2).max(1));
        if write_quorum == 0 || write_quorum > endpoints.len() {
            return Err(DiscoveryError::Ipfs(format!(
                "IPFS write quorum must be between 1 and {}",
                endpoints.len()
            )));
        }
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(45))
            .build()
            .map_err(|error| DiscoveryError::Ipfs(error.to_string()))?;
        Ok(Self {
            endpoints,
            write_quorum,
            http,
        })
    }

    pub fn endpoint_count(&self) -> usize {
        self.endpoints.len()
    }

    pub fn write_quorum(&self) -> usize {
        self.write_quorum
    }

    fn rpc_url(base: &Url, operation: &str, arg: Option<&str>) -> Url {
        let mut url = base.clone();
        let prefix = base.path().trim_end_matches('/');
        url.set_path(&format!("{prefix}/api/v0/{operation}"));
        url.set_fragment(None);
        {
            let mut query = url.query_pairs_mut();
            query.clear();
            if let Some(arg) = arg {
                query.append_pair("arg", arg);
            }
            if operation == "add" {
                query
                    .append_pair("cid-version", "1")
                    .append_pair("raw-leaves", "true")
                    .append_pair("pin", "true");
            }
        }
        url
    }

    /// Write and pin to every endpoint concurrently, succeeding only when the
    /// configured number of endpoints returned the expected content identity.
    pub async fn add(&self, file_name: &str, bytes: Vec<u8>) -> Result<String, DiscoveryError> {
        let expected = Cid::new_v1(
            0x55,
            Multihash::<64>::wrap(SHA2_256_CODE, &growl_core::sha256(&bytes))
                .map_err(|error| DiscoveryError::InvalidCid(error.to_string()))?,
        )
        .to_string();
        let mut writes: FuturesUnordered<_> = self
            .endpoints
            .iter()
            .map(|endpoint| {
                let bytes = bytes.clone();
                async move {
                    (endpoint, self.add_at(endpoint, file_name, bytes).await)
                }
            })
            .collect();
        let mut confirmed = 0usize;
        let mut errors = Vec::new();
        while let Some((endpoint, result)) = writes.next().await {
            match result {
                Ok(cid) if cid == expected => confirmed += 1,
                Ok(cid) => errors.push(format!(
                    "{endpoint}: endpoint returned {cid}, expected {expected}"
                )),
                Err(error) => errors.push(format!("{endpoint}: {error}")),
            }
        }
        if confirmed >= self.write_quorum {
            return Ok(expected);
        }
        errors.insert(
            0,
            format!(
                "only {confirmed}/{} IPFS pins confirmed; required {}",
                self.endpoints.len(),
                self.write_quorum
            ),
        );
        Err(DiscoveryError::Ipfs(errors.join("; ")))
    }

    async fn add_at(
        &self,
        endpoint: &Url,
        file_name: &str,
        bytes: Vec<u8>,
    ) -> Result<String, DiscoveryError> {
        let part = multipart::Part::bytes(bytes.clone()).file_name(file_name.to_string());
        let form = multipart::Form::new().part("file", part);
        let response = self
            .http
            .post(Self::rpc_url(endpoint, "add", None))
            .multipart(form)
            .send()
            .await
            .map_err(|error| DiscoveryError::Ipfs(error.to_string()))?;
        let response = checked_status(response).await?;
        let body = read_limited(response, MAX_RPC_RESPONSE_BYTES).await?;
        let text = std::str::from_utf8(&body)
            .map_err(|error| DiscoveryError::Ipfs(error.to_string()))?;
        let line = text
            .lines()
            .rev()
            .find(|line| !line.trim().is_empty())
            .ok_or_else(|| DiscoveryError::Ipfs("empty add response".into()))?;
        #[derive(Deserialize)]
        struct AddResponse {
            #[serde(rename = "Hash")]
            hash: String,
        }
        let added: AddResponse = serde_json::from_str(line)?;
        verify_content_cid(&added.hash, &bytes)?;
        Ok(added.hash)
    }

    /// Race independent reads and accept the first byte string whose hash
    /// matches the requested CID. Slow or unavailable endpoints do not serialize
    /// failover behind their full request timeout.
    pub async fn fetch(&self, cid: &str, max_bytes: usize) -> Result<Vec<u8>, DiscoveryError> {
        parse_content_cid(cid)?;
        let mut reads: FuturesUnordered<_> = self
            .endpoints
            .iter()
            .map(|endpoint| async move {
                (endpoint, self.fetch_at(endpoint, cid, max_bytes).await)
            })
            .collect();
        let mut errors = Vec::new();
        while let Some((endpoint, result)) = reads.next().await {
            match result {
                Ok(bytes) => return Ok(bytes),
                Err(error) => errors.push(format!("{endpoint}: {error}")),
            }
        }
        Err(DiscoveryError::Ipfs(errors.join("; ")))
    }

    async fn fetch_at(
        &self,
        endpoint: &Url,
        cid: &str,
        max_bytes: usize,
    ) -> Result<Vec<u8>, DiscoveryError> {
        let response = self
            .http
            .post(Self::rpc_url(endpoint, "cat", Some(cid)))
            .send()
            .await
            .map_err(|error| DiscoveryError::Ipfs(error.to_string()))?;
        let response = checked_status(response).await?;
        let bytes = read_limited(response, max_bytes).await?;
        verify_content_cid(cid, &bytes)?;
        Ok(bytes)
    }

    pub async fn fetch_json<T: DeserializeOwned>(
        &self,
        cid: &str,
        max_bytes: usize,
    ) -> Result<T, DiscoveryError> {
        Ok(serde_json::from_slice(&self.fetch(cid, max_bytes).await?)?)
    }
}

#[async_trait]
impl ContentAddressedStore for IpfsClient {
    async fn put(&self, file_name: &str, bytes: Vec<u8>) -> Result<String, DiscoveryError> {
        self.add(file_name, bytes).await
    }

    async fn get(&self, cid: &str, max_bytes: usize) -> Result<Vec<u8>, DiscoveryError> {
        self.fetch(cid, max_bytes).await
    }
}

async fn checked_status(response: reqwest::Response) -> Result<reqwest::Response, DiscoveryError> {
    if response.status().is_success() {
        return Ok(response);
    }
    let status = response.status();
    let body = read_limited(response, 4096).await.unwrap_or_default();
    Err(DiscoveryError::Ipfs(format!(
        "HTTP {status}: {}",
        String::from_utf8_lossy(&body)
    )))
}

async fn read_limited(
    response: reqwest::Response,
    max_bytes: usize,
) -> Result<Vec<u8>, DiscoveryError> {
    if response
        .content_length()
        .is_some_and(|length| length > max_bytes as u64)
    {
        return Err(DiscoveryError::SizeLimit(max_bytes));
    }
    let mut bytes = Vec::new();
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|error| DiscoveryError::Ipfs(error.to_string()))?;
        if bytes.len().saturating_add(chunk.len()) > max_bytes {
            return Err(DiscoveryError::SizeLimit(max_bytes));
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Mutex;

    use super::*;

    #[derive(Default)]
    struct MemoryContent {
        values: Mutex<HashMap<String, Vec<u8>>>,
    }

    impl MemoryContent {
        fn cid(bytes: &[u8]) -> String {
            Cid::new_v1(0x55, Multihash::<64>::wrap(SHA2_256_CODE, &growl_core::sha256(bytes)).unwrap()).to_string()
        }
    }

    #[async_trait]
    impl ContentAddressedStore for MemoryContent {
        async fn put(&self, _file_name: &str, bytes: Vec<u8>) -> Result<String, DiscoveryError> {
            let cid = Self::cid(&bytes);
            self.values.lock().unwrap().insert(cid.clone(), bytes);
            Ok(cid)
        }

        async fn get(&self, cid: &str, max_bytes: usize) -> Result<Vec<u8>, DiscoveryError> {
            let bytes = self
                .values
                .lock()
                .unwrap()
                .get(cid)
                .cloned()
                .ok_or_else(|| DiscoveryError::Ipfs("not found".into()))?;
            if bytes.len() > max_bytes {
                return Err(DiscoveryError::SizeLimit(max_bytes));
            }
            verify_content_cid(cid, &bytes)?;
            Ok(bytes)
        }
    }

    fn test_manifest(path: &std::path::Path) -> Manifest {
        std::fs::write(path, b"decentralized discovery").unwrap();
        Manifest::from_file_cdc(
            path,
            growl_core::CdcParams::default(),
            Some("growl".into()),
            Some(6),
        )
        .unwrap()
    }

    #[test]
    fn cid_verification_detects_changed_bytes() {
        let bytes = b"content addressed";
        let cid = Cid::new_v1(0x55, Multihash::<64>::wrap(SHA2_256_CODE, &growl_core::sha256(bytes)).unwrap()).to_string();
        verify_content_cid(&cid, bytes).unwrap();
        assert!(matches!(
            verify_content_cid(&cid, b"tampered"),
            Err(DiscoveryError::CidMismatch)
        ));
    }

    #[tokio::test]
    async fn publication_roundtrip_verifies_manifest_and_metadata() {
        let content = MemoryContent::default();
        let path = std::env::temp_dir().join(format!(
            "growl-discovery-{}-{}",
            std::process::id(),
            growl_econ::now_ms()
        ));
        let manifest = test_manifest(&path);
        let publication = publish_product(
            &content,
            &manifest,
            &libp2p::PeerId::random(),
            MetadataDraft {
                description: "Independent indexers".into(),
                tags: vec!["p2p".into()],
                ..MetadataDraft::default()
            },
        )
        .await
        .unwrap();
        let verified = verify_publication(&content, &publication).await.unwrap();
        assert_eq!(verified.manifest.root_hash, manifest.root_hash);
        assert_eq!(verified.publication.metadata.content_version, 6);
        std::fs::remove_file(path).unwrap();
    }

    #[tokio::test]
    async fn signed_publication_binds_metadata_to_publisher_and_release() {
        let content = MemoryContent::default();
        let path = std::env::temp_dir().join(format!(
            "growl-discovery-signed-{}-{}",
            std::process::id(),
            growl_econ::now_ms()
        ));
        let manifest = test_manifest(&path);
        let key = growl_core::PublisherKeypair::generate();
        let profile = key
            .sign_profile(growl_core::ProfileDraft {
                display_name: "Studio".into(),
                description: String::new(),
                external_links: vec![],
                created_at_ms: 1,
            })
            .unwrap();
        let signed = manifest.sign_release(&key, profile, 2, None).unwrap();
        let publication = publish_product(
            &content,
            &signed,
            &libp2p::PeerId::random(),
            MetadataDraft::default(),
        )
        .await
        .unwrap();
        let verified = verify_publication(&content, &publication).await.unwrap();
        assert_eq!(verified.publication.metadata.publisher_id, Some(key.publisher_id()));
        assert_eq!(
            verified.publication.metadata.release_id,
            Some(signed.publisher.unwrap().release_id),
        );
        std::fs::remove_file(path).unwrap();
    }

    #[tokio::test]
    async fn metadata_cannot_substitute_another_manifest() {
        let content = MemoryContent::default();
        let path = std::env::temp_dir().join(format!(
            "growl-discovery-invalid-{}-{}",
            std::process::id(),
            growl_econ::now_ms()
        ));
        let manifest = test_manifest(&path);
        let mut publication = publish_product(
            &content,
            &manifest,
            &libp2p::PeerId::random(),
            MetadataDraft::default(),
        )
        .await
        .unwrap();
        publication.metadata.root_hash = "00".repeat(32);
        let error = verify_publication(&content, &publication).await.unwrap_err();
        assert!(matches!(error, DiscoveryError::InvalidMetadata(_)));
        std::fs::remove_file(path).unwrap();
    }

    fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
        haystack.windows(needle.len()).position(|window| window == needle)
    }

    async fn spawn_kubo_rpc(
        content: std::sync::Arc<MemoryContent>,
    ) -> (String, tokio::task::JoinHandle<()>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            loop {
                let (mut socket, _) = listener.accept().await.unwrap();
                let content = content.clone();
                tokio::spawn(async move {
                    let mut request = Vec::new();
                    let mut buffer = [0u8; 8192];
                    let header_end = loop {
                        let count = socket.read(&mut buffer).await.unwrap();
                        if count == 0 {
                            return;
                        }
                        request.extend_from_slice(&buffer[..count]);
                        if let Some(end) = find_bytes(&request, b"\r\n\r\n") {
                            break end + 4;
                        }
                    };
                    let headers = String::from_utf8_lossy(&request[..header_end]).into_owned();
                    let content_length = headers
                        .lines()
                        .find_map(|line| {
                            let (name, value) = line.split_once(':')?;
                            name.eq_ignore_ascii_case("content-length")
                                .then(|| value.trim().parse::<usize>().unwrap())
                        })
                        .unwrap_or(0);
                    while request.len() < header_end + content_length {
                        let count = socket.read(&mut buffer).await.unwrap();
                        if count == 0 {
                            return;
                        }
                        request.extend_from_slice(&buffer[..count]);
                    }
                    let body = &request[header_end..header_end + content_length];
                    let target = headers
                        .lines()
                        .next()
                        .and_then(|line| line.split_whitespace().nth(1))
                        .unwrap();

                    let response_body = if target.starts_with("/api/v0/add?") {
                        let boundary = headers
                            .split("boundary=")
                            .nth(1)
                            .and_then(|value| value.split("\r\n").next())
                            .unwrap();
                        let part_start = find_bytes(body, b"\r\n\r\n").unwrap() + 4;
                        let boundary_marker = format!("\r\n--{boundary}");
                        let part_end = part_start
                            + find_bytes(&body[part_start..], boundary_marker.as_bytes()).unwrap();
                        let bytes = body[part_start..part_end].to_vec();
                        let cid = MemoryContent::cid(&bytes);
                        content.values.lock().unwrap().insert(cid.clone(), bytes);
                        format!("{{\"Hash\":\"{cid}\"}}\n").into_bytes()
                    } else if target.starts_with("/api/v0/cat?") {
                        let cid = target
                            .split("arg=")
                            .nth(1)
                            .and_then(|value| value.split('&').next())
                            .unwrap();
                        content.values.lock().unwrap().get(cid).cloned().unwrap()
                    } else {
                        Vec::new()
                    };
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        response_body.len()
                    );
                    socket.write_all(response.as_bytes()).await.unwrap();
                    socket.write_all(&response_body).await.unwrap();
                });
            }
        });
        (format!("http://{address}"), task)
    }

    fn unavailable_endpoint() -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        drop(listener);
        format!("http://{address}")
    }

    #[tokio::test]
    async fn kubo_http_explicit_single_quorum_allows_degraded_operation() {
        let content = std::sync::Arc::new(MemoryContent::default());
        let (endpoint, server) = spawn_kubo_rpc(content.clone()).await;
        let client = IpfsClient::with_write_quorum(
            vec![unavailable_endpoint(), endpoint],
            1,
        )
        .unwrap();
        let payload = b"manifest over Kubo RPC".to_vec();
        let cid = client.add("manifest.json", payload.clone()).await.unwrap();
        verify_content_cid(&cid, &payload).unwrap();
        let fetched = client.fetch(&cid, 1024).await.unwrap();
        assert_eq!(fetched, payload);
        server.abort();
    }

    #[tokio::test]
    async fn default_replication_survives_one_of_three_ipfs_endpoints_failing() {
        let content_a = std::sync::Arc::new(MemoryContent::default());
        let content_b = std::sync::Arc::new(MemoryContent::default());
        let (endpoint_a, server_a) = spawn_kubo_rpc(content_a.clone()).await;
        let (endpoint_b, server_b) = spawn_kubo_rpc(content_b.clone()).await;
        let client = IpfsClient::new(vec![
            unavailable_endpoint(),
            endpoint_a,
            endpoint_b,
        ])
        .unwrap();
        assert_eq!(client.write_quorum(), 2);

        let payload = b"replicated and pinned manifest".to_vec();
        let cid = client.add("manifest.json", payload.clone()).await.unwrap();
        assert_eq!(content_a.values.lock().unwrap().get(&cid), Some(&payload));
        assert_eq!(content_b.values.lock().unwrap().get(&cid), Some(&payload));

        server_a.abort();
        assert_eq!(client.fetch(&cid, 1024).await.unwrap(), payload);
        server_b.abort();
    }

    #[tokio::test]
    async fn publication_fails_when_pin_quorum_cannot_be_reached() {
        let content = std::sync::Arc::new(MemoryContent::default());
        let (endpoint, server) = spawn_kubo_rpc(content).await;
        let client = IpfsClient::new(vec![unavailable_endpoint(), endpoint]).unwrap();
        let error = client
            .add("manifest.json", b"must have two pins".to_vec())
            .await
            .unwrap_err();
        assert!(error.to_string().contains("required 2"));
        server.abort();
    }

    #[tokio::test]
    async fn repair_restores_identical_documents_on_empty_replica() {
        let source = MemoryContent::default();
        let replica = MemoryContent::default();
        let path = std::env::temp_dir().join(format!(
            "growl-repair-{}-{}",
            std::process::id(),
            growl_econ::now_ms()
        ));
        let manifest = test_manifest(&path);
        let publication = publish_product(
            &source,
            &manifest,
            &libp2p::PeerId::random(),
            MetadataDraft::default(),
        )
        .await
        .unwrap();
        let original_time = publication.metadata.published_at_ms;
        let verified = repair_publication(&replica, &publication, &manifest)
            .await
            .unwrap();
        assert_eq!(verified.publication, publication);
        assert_eq!(verified.publication.metadata.published_at_ms, original_time);
        assert!(replica
            .values
            .lock()
            .unwrap()
            .contains_key(&publication.metadata_cid));
        std::fs::remove_file(path).unwrap();
    }
}

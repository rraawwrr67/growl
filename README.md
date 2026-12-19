# Growl

A decentralized P2P marketplace for digital content.
Stages 1–6 are implemented: file transfer, economics, updates, reputation,
Web3 payments, and decentralized discovery with IPFS metadata.

[Russian version](docs/README.ru.md)

## Structure

```
crates/
  growl-core/    # chunking, SHA-256, Merkle tree, manifest (no networking)
  growl-verification/ # structural/static scanners, malware engines, signed reports
  growl-store/   # SQLite: seeding and download state, resume
  growl-p2p/     # DHT, relay/DCUtR, IPFS, and independent indexers
  growl-cli/     # growl, growl-bootstrap, growl-relay, growl-indexer
app/             # frontend (React + TypeScript + Vite), later Tauri
```

## Content Addressing

A file is split into 256 KiB chunks. Each chunk is hashed with SHA-256.
The Merkle tree root over the chunk hashes is the `root_hash`, the content identifier.

## Build and Tests

```sh
cargo build --workspace
cargo test --workspace
```

## CLI

```sh
# Publish a file (creates a manifest and starts seeding)
growl publish ./movie.mkv

# List the node's files
growl list

# Details and progress
growl info <root_hash>

# Verify a local file against a manifest
growl verify ./movie.mkv <root_hash>
```

Node state defaults to `./growl-data/` (configurable with `--data-dir`),
so multiple nodes can run on one machine with separate directories.

## Decentralized Discovery and Storage

- Kademlia DHT stores provider records keyed by the 32-byte `root_hash`; a seeder
  repeats announcements until acknowledged and periodically after reconnecting.
  mDNS remains an additional local discovery mechanism.
- `peer-cache.json` stores up to 512 peers and up to 8 direct addresses per peer from DHT,
  Identify, mDNS, and established connections. After a restart, any cached
  peer can serve as a bootstrap hint without specifying the original server again.
  The file is written atomically; addresses and advertised roles remain unverified
  hints until Noise/Identify negotiation and an actual connection.
- AutoNAT determines the external address, Circuit Relay v2 reserves a fallback
  route, and DCUtR attempts to establish a direct hole-punched connection. If
  hole punching fails, the relayed route is retained.
- `growl-relay --bootstrap` joins an independent Relay to the shared DHT. A regular node
  recognizes the Circuit Relay v2 protocol through Identify, automatically requests a
  reservation, and renews it after disconnection or address expiry. An explicit `--relay`
  remains an optional manual route; up to 8 Relays are used simultaneously.
- `growl-bootstrap` is a separate resource-constrained DHT/Identify/AutoNAT node
  without files, wallets, or a search index. Any number of independent nodes
  can run; no mandatory operator address is hardcoded.
- `growl publish --ipfs-api` writes two JSON documents to IPFS: the manifest and
  `growl.product.v1` metadata, which reference the manifest CID, root hash,
  product, version, and author's peer ID. Reads run in parallel across all
  endpoints, and each write requires a confirmed `pin=true` on at least two
  endpoints by default (or one if only one is configured). The threshold is set by
  `--ipfs-write-quorum`. The CID must contain SHA2-256; the client hashes every
  `add/cat` response itself and trusts neither the HTTP status nor the CID string returned by the server.
- `growl replicate <ROOT_HASH> --ipfs-api ...` restores or adds
  pins for the original documents without changing their CIDs or publication time, then
  downloads and verifies both again. For resilience, endpoints must belong to
  independent operators: multiple URLs for one Kubo process do not provide replication.
- `growl-indexer` is a separate independent search process with a local SQLite database.
  Before indexing, it downloads both documents by CID and verifies their bytes,
  Merkle root, chunk lengths, and cross-document metadata fields. A forged
  announcement is not added to the index.
- `growl search` queries all supplied `--indexer` endpoints, merges results by
  metadata CID, and verifies each result again through IPFS. An indexer is therefore
  a replaceable search frontend, not a source of truth about content.
- Downloads still run directly between peers using the root hash and DHT;
  IPFS is used for manifests and metadata, not as a mandatory file
  gateway. Manifest verification is also performed during P2P downloads.

Any compatible Kubo RPC can be used for IPFS (typically `http://127.0.0.1:5001`).
Long-term availability depends on continued pinning by independent
nodes; a write quorum does not guarantee permanent storage after operators go offline.
Kubo RPC must be accessible only from a trusted network, not exposed to the Internet.
All addresses below are examples, not defaults.

```sh
cargo build --workspace

# Independent bootstrap. Join the listening address and Peer ID with /p2p/<PeerId>.
growl-bootstrap --port 4002 --external-address /ip4/203.0.113.10/tcp/4002

# Independent indexer; bootstrap and IPFS endpoints can be repeated.
growl-indexer --port 4003 \
  --ipfs-api http://127.0.0.1:5001 \
  --bootstrap /ip4/203.0.113.10/tcp/4002/p2p/<BOOTSTRAP_PEER>

# An independent Relay joins the DHT and is discovered automatically.
growl-relay --port 4001 \
  --external-address /ip4/203.0.113.20/tcp/4001 \
  --bootstrap /ip4/203.0.113.10/tcp/4002/p2p/<BOOTSTRAP_PEER>

# Publication with quorum 2: both documents are pinned by two operators.
growl publish ./game.bin --product game --version 6 \
  --title "Game, release 6" --description "Delta update" --tag games \
  --ipfs-api http://127.0.0.1:5001 \
  --ipfs-api http://10.0.0.12:5001

# Restore the same CIDs on new or recovered IPFS nodes.
growl replicate <ROOT_HASH> \
  --ipfs-api http://127.0.0.1:5001 \
  --ipfs-api http://10.0.0.12:5001

# DHT provider record plus announcements to multiple independent indexers.
# --relay is unnecessary: available Relays are discovered through DHT and Identify.
growl seed \
  --bootstrap /ip4/203.0.113.10/tcp/4002/p2p/<BOOTSTRAP_PEER> \
  --indexer /ip4/203.0.113.30/tcp/4003/p2p/<INDEXER_A> \
  --indexer /ip4/203.0.113.31/tcp/4003/p2p/<INDEXER_B>

# Search with independent client-side verification of results.
growl search "game" \
  --indexer /ip4/203.0.113.30/tcp/4003/p2p/<INDEXER_A> \
  --indexer /ip4/203.0.113.31/tcp/4003/p2p/<INDEXER_B> \
  --ipfs-api http://127.0.0.1:5001

# After searching, download the file from network peers by root hash.
growl download <ROOT_HASH> \
  --bootstrap /ip4/203.0.113.10/tcp/4002/p2p/<BOOTSTRAP_PEER>
```

If an indexer is unavailable, DHT seeding continues; if the original bootstrap
is unavailable, other addresses and the local peer cache are used. Failure of one Relay
does not prevent discovery of others. Public Internet deployment and hole-punching
success for specific NAT types still require separate testing: local
integration tests prove reservation and reconnection, but not NAT traversal.

## Stage 5: Web3 Payments

- Base (`chainId 8453`) with native USDC and TON mainnet (`-239`)
  with USDT Jetton are supported. Both networks are available to users in one Purchases section.
- Prices are specified in USD with six decimal places and converted 1:1 into atomic
  USDC/USDT units without an oracle. The default is `4.99`.
- Each purchase receives a random 32-byte `purchaseId`. The `payments.db`
  records the product, amount, buyer, seller, contract, and quote expiry;
  each purchase is a separate financial obligation.
- A purchase of 100 USDC/USDT allocates 90 to the author and 10 to an individual
  distribution budget. `DistributionEscrow` has no shared pool: confirmed
  rewards, payouts, and refunds are accounted separately for each `purchaseId`.
- `ContentRegistry` stores the author, price, metadata, content size, and version.
  `PurchaseManager` checks purchase terms against the registry, `LicenseManager` issues
  one non-transferable license per purchase, and `DisputeManager` freezes
  disputed payouts. Equivalent individual contracts are implemented for TON.
- `TransferAttestation` implements dual signing: the buyer verifies the chunk's SHA-256
  hash and signs a `Receipt`; the seeder uses `co_sign` to sign the `purchaseId`,
  its payout address, and the receipt; then the buyer uses `countersign` to sign
  the full attestation together with the seeder's signature. Ed25519 and secp256k1 are supported.
- When a Web3 purchase is created, it is bound to the local buyer peer. Before saving
  to local SQLite, both signatures, purchase status and product, buyer peer,
  timestamp, payout address, SHA-256, chunk length, and Merkle proof are verified. Each part is unique
  within a purchase regardless of the seeder. These records and proofs remain off-chain.
- After the download completes, one `SettlementReport` is created: Purchase ID, product
  and version, buyer, content size, each seeder's unique bytes, identifiers
  and commitments of all receipts, their Merkle root, payouts, and final status. The report has
  its own immutable `reportRoot` once prepared. `export_settlement_evidence`
  additionally exports all dual signatures and content proofs for independent verification
  through `verify_settlement_evidence`, without a central database or server.
- One `settlePurchase`/`settle_purchase` call contains only the Purchase ID, report root,
  unique data size, and no more than 16 addresses with byte shares. The contract itself calculates
  proportional amounts rounded down; the client does not provide arbitrary amounts.
  Repeated calls do not create payouts. The unspent remainder and rounding dust can
  neither exceed nor change the budget. In TON, one operation produces internal payouts;
  the limit of 16 is below the action-list limit, and gas covers the entire group. A bounced
  transfer marks the payout as failed and permits `retry_payout` without a new settlement.
- The trust model is explicit: the `transferVerifier` assigned at deployment checks
  off-chain evidence and suspicious relationships, then signs authorization for settlement.
  The contract does not prove physical transfer and does not verify 899 signatures in the TVM. The Merkle root
  proves only the immutability of the record set. A payout address shared by different peer IDs,
  the buyer's address, and reciprocal transfers between nodes are detected as fraud findings;
  a suspicious report requires explicit independent review. Before settlement, the buyer,
  author, or an affected seeder can open a dispute and freeze the budget; the arbitrator can
  cancel the disputed settlement and return undistributed funds. After final settlement,
  history and payouts are immutable and clawback is not guaranteed.
- An incomplete download can be settled only 7 days after purchase.
  Seeders share `budget × confirmedUniqueBytes / productSize`, and the remainder is returned
  to the buyer. The full budget is not distributed automatically. For a purchase with no confirmed
  parts, cancellation returning the entire distribution budget is available after the same period.
- Live P2P exchange performs the `SubmitTransferReceipt → seeder co_sign →
  buyer countersign → Merkle proof → local off-chain evidence` chain. In the desktop app,
  the "Download product and attest transfers" button is available for an active Web3 license;
  after downloading, it returns the `web3ReportRoot`. The Tauri commands
  `prepare_partial_settlement` and `export_settlement_evidence` expose the other two paths.
  Neither receipts nor chunk hashes are sent on-chain or produce a 0.03 TON message.
- A seeder signs only its own payout address from the active profile's verified wallet;
  addresses are cleared on logout. An old node without the new protocol variant
  or a seeder without a verified payout account cannot issue a payment attestation,
  but an already verified file remains downloaded. An incomplete countersign exchange
  is not yet persisted for automatic retry: the durable queue starts after
  the second signature succeeds.
- Before settlement, a dispute against a seeder or purchase freezes the entire settlement:
  there are no separate on-chain accruals that could be safely changed for one seeder.
  A dispute confirmed by the arbitrator cancels distribution and returns the undistributed
  budget. A purchase dispute also revokes the license. The author's 90% and completed
  payouts are not clawed back. Decisions are made by the assigned `arbitrator`.
- The EVM wallet issues `approve` only for the exact amount and calls `pay` through
  Viem. Rust verifies the receipt, sender, `PurchasePaid` event, all purchase
  fields, and waits for 5 confirmations by default. The `pay` and event
  signatures are preserved for compatibility with the existing client.
- TON Connect sends a Jetton transfer. Rust links the external-message
  hash, buyer wallet, Jetton wallets, and payment contract, then verifies the
  `transfer_notification`, amount, and payload. Inclusion in a successful transaction
  is sufficient for TON; there is no additional masterchain window yet.
  The 90/10 split and on-chain license issuance are performed by subsequent
  asynchronous TON messages, not one atomic transaction.
- The local license is created atomically with purchase confirmation and only
  once. Transaction reuse is prohibited by SQLite constraints.
  The Stage 2 test currency remains a separate system.
- The web version provides a local demo without transactions. The actual payment
  flow runs in Tauri with configured RPC endpoints, contracts, and wallets.

Settings are listed in `app/.env.example`. For Tauri, `GROWL_*`
variables must be passed to the process; `VITE_*` variables are used by the frontend.
The public TON Center endpoint without an API key is limited to approximately one
request per second; an API key is recommended for real usage.

```sh
# Solidity: tests and deployment (Foundry required)
cd contracts/evm
forge test
DEPLOYER_PRIVATE_KEY=<key> \
USDC_ADDRESS=0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913 \
TRANSFER_VERIFIER_ADDRESS=<verifier> ARBITRATOR_ADDRESS=<arbitrator> \
  forge script script/Deploy.s.sol:Deploy --rpc-url "$GROWL_EVM_RPC_URL" --broadcast

# The author registers the product root hash and terms before the first purchase.
cast send "$CONTENT_REGISTRY" \
  "registerProduct(bytes32,bytes32,uint256,uint64,uint64)" \
  "$PRODUCT_ID" "$METADATA_HASH" "$PRICE_ATOMIC" "$PRODUCT_SIZE_BYTES" "$CONTENT_VERSION" \
  --rpc-url "$GROWL_EVM_RPC_URL" --private-key "$AUTHOR_PRIVATE_KEY"

# FunC: legacy payments.fc and five new contracts in build/*.boc, build/*.fift
cd ../ton
npm install
npm run build
```

For TON, all five contracts must be deployed and linked, their Jetton
wallets configured, and the `PurchaseManager` address passed in `GROWL_TON_PAYMENT_CONTRACT`.
The previous Testnet contracts use the per-receipt scheme and are incompatible with
`settlementVersion=2`; the five new contracts must be deployed from scratch. Mainnet payments
have not been performed, and the contracts have not been audited.

```sh
# 899 receipts, one settlement, three payouts, replay/partial/dispute/bounce tests.
cd contracts/ton
npm run build && npm run build:testnet && npm run test:sandbox

# The live scenario uses evidence from three real P2P nodes.
cd ../..
GROWL_TESTNET_REPORT="$PWD/target/testnet-batch-evidence.json" \
GROWL_TESTNET_BUYER=<buyer-testnet-address> \
  cargo test -p growl-p2p three_p2p_seeders_create_899_offchain_receipts_and_one_report
cd contracts/ton
npm run deploy:testnet -- --broadcast
PRODUCT_ID=<root> PRODUCT_PRICE_ATOMIC=10000000000 PRODUCT_SIZE_BYTES=3596 \
  CONTENT_VERSION=1 npm run register:testnet -- --broadcast
REPORT_FILE=../../target/testnet-batch-evidence.json npm run purchase:testnet -- --broadcast
REPORT_FILE=../../target/testnet-batch-evidence.json npm run settle:testnet -- --broadcast --replay
```

## Test Game Publication on Desktop

The "Add game" button opens a minimal publication form: title, price in USD,
a PNG/JPEG/WebP cover up to 512 KiB, and one or more game files. Rust packages the files
into a ZIP with a `game/` directory inside, calculates standard Growl chunk hashes and the Merkle
root, registers the package in `Store`, and announces it to the DHT. This is real seeding through
the current P2P node, not a separate demo record.

The title, price, and cover data URL are stored in the same P2P manifest. Store, home, and
library cards therefore use the cover, checkout opens for the selected
root hash, and the payment quote locks in the individual price. Older manifests without these
fields remain compatible and use the previous price from `GROWL_PRODUCT_PRICE_USD`.
The downloaded package receives a `.zip` extension.

New desktop publications are signed by a separate Ed25519 publisher identity.
The first publication dialog creates the publisher name and key password; after
a restart, the key must be unlocked. `publisher_id` is derived from the public key without
server registration. The private key is stored in `publisher.json` in the app-data directory,
encrypted with Argon2id + XChaCha20-Poly1305, and is never sent to P2P/IPFS. The signed
manifest binds the publisher to all card fields, chunk hashes, Merkle root, and
`release_id`. New clients reject an invalid signature before download and installation,
and mark older unsigned manifests as legacy unsigned. This is proof of origin,
not an antivirus guarantee or verification of an official website. Formats, stage boundaries, and
migration are described in `docs/publisher-identity-v1.md`.

## Game Verification

After publication and after a verified P2P download, Growl performs limited
structural ZIP checks, static analysis, and configured malware scans before installation.
Path traversal, symlinks, corrupt archives, extraction-limit violations, nested
archives, and platform mismatches produce separate findings. Unknown code is not executed.
Without an external isolated provider, the sandbox has an honest `NOT_SCANNED` status.

Local ClamAV is detected automatically through `clamscan` in `PATH`; the path can be changed
with `GROWL_CLAMSCAN_PATH`. A missing or failing engine produces `SCAN_FAILED`, not a false
`VERIFIED`, and does not stop P2P. Other engines implement `MalwareEngine` in
`growl-verification`. Tool and antivirus database versions, checked SHA-256 hashes, verifier
identity, and results are stored in the local node's signed reports. A report applies only
to the same manifest hash and release ID. Details, quarantine, and rescanning are available
in the game card's Security section. Automatic verification does not guarantee safety;
the architecture and installation policy are described in `docs/game-verification-v1.md`.

## Decentralized Verification Network

The `/growl/verification/1` protocol distributes signed `growl.game-verification-report.v2`
reports between nodes. It is separate from game chunk transfer and supports report push, pull by
release ID + manifest hash, caching across restarts, and retrieval of verification candidates.
Verifier Identity is a separate encrypted Ed25519 key with a stable pseudonymous ID,
epoch, dual-signed rotation, and signed revocation. V1 reports from the previous node remain local.

Network verification participation is enabled in the game card's Network and Trust section.
There you can create/unlock a verifier, select manual or automatic mode, set resource
limits, choose trusted or excluded verifiers, and view history. Automatic
jobs run only when participation is enabled, automatic mode is selected, and the key is unlocked.
The local `OWN_ONLY`, `ALL`, `TRUSTED`, and `GROUPS` policies filter the summary but do not delete
source reports. Conflicting and expired results are shown separately; the number of keys
does not constitute a vote or create a global rating. Details and limitations are in
`docs/decentralized-verification-v1.md`.

## Anti-Spam v1

The local publication policy limits new, established, and restricted publishers by
publication frequency, active products, updates, and republication of rejected
content. Parameters are in `config/anti-spam-v1.json` and can be changed locally.
A tier increases only with independent attestations and a clean history, not based on age
or publication count. Confirmed incidents reduce limits; remediation and normal
activity restore them.

Before publication, Growl compares content hashes, package files, metadata, title,
description, and cover. Exact duplicates and package/metadata matches receive Limited Visibility
but are not removed from P2P. Forks, similar titles, and publisher-confirmed relationships are not
blocked automatically. Updates to the same product are linked through
`previous_release_id`.

The local catalog has Pending, Published, Limited Visibility, Quarantined,
Rejected, and Removed states. A decision is visible only on the current node and is not a global ban.
Signed `growl.antispam-event.v1` events are distributed through `/growl/verification/1` with
deduplication and limits. A NEW complaint does not punish a publisher: incidents are counted only after
a local reproducible proof or two independent evidence groups. Identical evidence
hashes and explicit trust groups do not count as independent sources. Details are in
`docs/anti-spam-v1.md`.

During publication, you can select an entire game folder or individual files and must specify
the launch file. Relative paths and Unix executable permissions are preserved. After publication
and after a verified P2P download, Growl automatically extracts the package into the managed
`library/<root_hash>` directory: unsafe paths and symlinks are rejected. The library's Play
button launches the selected native binary or script through Rust with the active
user session; the executable's directory becomes the working directory.
This is a standard unified launcher, not DRM: the application cannot prevent manually copied
files from being launched outside Growl. Windows `.exe`, macOS/Linux binaries, and scripts run
only on an OS that supports them.

## Web3 Authentication

- EVM: direct connection to installed wallets through EIP-6963 (detection and
  selection of a specific extension) and EIP-1193 (`eth_requestAccounts`, `eth_chainId`,
  `personal_sign`). `window.ethereum` is used only as a legacy fallback
  when no provider responds through EIP-6963. WalletConnect, Reown Cloud,
  Project ID, QR relay, and third-party centralized authentication are not used.
- EIP-4361 (SIWE) and EIP-191 login is preserved. Regular EOAs are verified locally;
  for deployed smart accounts, Rust calls `eth_getCode` and the read-only
  ERC-1271 `isValidSignature` through the corresponding network's RPC. ERC-6492 for
  accounts not yet deployed is not supported.
- Tauri uses the system WebView, which does not share the profile and extensions
  of a regular browser. If an EIP-1193 provider is actually detected in the WebView, login
  occurs directly in Growl. Otherwise, Growl opens a one-time page
  at a random loopback address on `127.0.0.1` in the system browser. The page finds
  extensions, obtains a signature, and returns it to the local Rust process. Keys,
  seed phrases, and session tokens are not passed to the browser. SIWE for this login
  is bound to the actual `127.0.0.1:<port>` origin. The server stops after
  login, cancellation, or timeout; Host, Origin, the random 256-bit path, and request
  sizes are validated, and third-party sites receive no CORS access.
- TON: login always opens the standard TON Connect modal inside Growl.
  The user selects a mobile wallet, scans the QR code with a phone, and confirms
  the connection and TON Proof in the wallet. The system browser, desktop extensions,
  WalletConnect/Reown, and Project ID are not used for TON. A concurrent second
  attempt is rejected; all subscriptions are removed after completion or cancellation.
- For QR/deep links, the SDK uses the standard `returnStrategy: back`. Returning
  to the previous application is not proof: the account and TON Proof
  independently arrive through TON Connect transport and pass Rust verification.
  No custom Growl URL callback is used to transfer the signature.
- A public HTTPS Manifest is mandatory and cannot be replaced by a local file. The SDK receives
  the shared official registry at `https://config.ton.org/wallets-v2.json`; if it fails to load,
  the SDK's own fallback registry is used. There is no separate allowlist for
  Tonkeeper or any other vendor. The registry does not replace the Manifest and is not
  proof of address ownership. TON login retains mandatory `ton_proof`:
  the address, wallet code, and public key are independently checked against `walletStateInit`.
  Standard wallet v1–v4 and v5r1 are supported; contracts with key rotation,
  including WalletTg, are currently rejected until verification of the current on-chain getter is integrated.
- The Rust `growl-auth` module verifies signatures, domain, chain ID, and one-time nonce.
  Timestamp remains a mandatory signed part of TON Proof but is not compared with the
  computer clock: a real Tonkeeper may return a Proof with a clock difference of about
  11 hours. Freshness is provided by a random 256-bit payload and a monotonic 10-minute
  deadline in the Growl process. When the database opens after a restart, all incomplete
  challenges are invalidated. Challenge redemption is atomic in SQLite; a proof from another
  challenge, a replay, and linking an already assigned wallet are rejected.
- One profile combines multiple verified EVM/TON addresses.
  Each additional link requires a new signature and an active session.
- When creating a purchase, the user separately selects the network and specific payer
  address. Rust accepts only an address linked to the active profile;
  EVM login does not prevent payment through a previously linked TON Mainnet address.
- Before an EVM payment, the already selected EIP-1193 provider is used; the address and chain
  are requested again. The browser authentication bridge does not yet make payments:
  if the provider is available only in the system browser, the interface explicitly reports
  the limitation instead of switching to WalletConnect or simulating a transaction.
- Before a TON payment, the interface checks the chain and raw address of the connected
  TON Connect account against the fixed buyer. Purchases and licenses from
  both networks appear in a shared profile history.
- The profile displays read-only ETH/USDC balances on Base and TON/USDT balances on TON.
  Errors from individual RPC endpoints or Jetton assets are shown independently and do not hide
  other networks. The browser demo uses explicitly marked local values
  and stores demo history in `localStorage` without simulating on-chain confirmation.
- `auth.db` stores the profile, wallets, settings, and only SHA-256 hashes of session
  tokens. The active token itself exists exclusively in the memory of the current Rust and WebView
  process. macOS Keychain, Windows Credential Manager, Linux Secret Service, and the
  `keyring` crate are not used. A new Proof is required after the application closes completely.
  The old `localStorage` token and the TON Connect bridge session saved by previous versions
  are deleted without restoration. Switching profiles revokes the previous local session.
- TON Connect bridge keys are passed to the SDK through a separate in-memory `IStorage`,
  not its standard `localStorage`. Automatic bridge pausing on
  `visibilitychange` is disabled, so minimizing the window does not interrupt waiting or an
  active connection. After login, a remote wallet disconnection revokes the backend session
  and returns the authentication screen. An unverified connection is dropped on a Proof error.
- Login creates no transaction, requires no fee, and requests no permission
  to transfer funds.

### EVM Wallet Support

| Wallet | Direct connection | Protocol | In Tauri | External infrastructure | Remaining limitations |
| --- | --- | --- | --- | --- | --- |
| MetaMask | Yes | EIP-6963 + EIP-1193, SIWE / `personal_sign`; ERC-1271 for smart accounts | Directly if a provider exists in WebView; otherwise through the local system-browser fallback | Not required for connection and EOAs. ERC-1271 requires an RPC endpoint for the corresponding network | The extension must be installed and unlocked in the browser; the mobile QR flow is not supported |
| Rabby | Yes | EIP-6963 + EIP-1193, SIWE / `personal_sign`; ERC-1271 for smart accounts | Directly if a provider exists in WebView; otherwise through the local system-browser fallback | Not required for connection and EOAs. ERC-1271 requires an RPC endpoint for the corresponding network | Same; with multiple extensions, the user explicitly selects Rabby |

Other installed wallets with valid EIP-6963/EIP-1193 support follow the same path
without a separate allowlist of RDNS values. Extension metadata is considered
self-declared: it is used for selection, not as proof of ownership—
only a verified signature provides that proof. The presence of `window.ethereum` is neither fabricated
nor treated as a compatibility guarantee. An unsupported chain ID is rejected before
signing. Ethereum, Polygon, BSC, Base, Arbitrum, and Optimism are supported.

EVM login requires neither registration nor a Project ID variable.
`VITE_APP_URL=https://rraawwrr67.github.io/growl-ton-assets`, the canonical manifest
URL, and the Base RPC have public defaults; `GROWL_AUTH_DOMAIN=rraawwrr67.github.io`
and `GROWL_AUTH_URI=https://rraawwrr67.github.io/growl-ton-assets` are optional
when using the same origin.

TON login uses the `public/tonconnect-manifest.json` and
`public/icon_180x180_transparent.png` files published through GitHub Pages in
`rraawwrr67/growl-ton-assets` by default. Both files are available to wallets over HTTPS and permit
cross-origin loading. For a different public origin, change
`VITE_APP_URL`, `VITE_TON_MANIFEST_URL`, `GROWL_AUTH_DOMAIN`, and `GROWL_AUTH_URI`
together, then rebuild the application. An unavailable manifest is not replaced by
demo authentication in Tauri.

### TON Wallet Support

Growl uses a single TON Connect QR/deep-link flow and does not select a preferred
wallet. The wallet must support TON Proof and use one of the `walletStateInit` formats
supported by the Rust verifier. Presence in the registry alone does not imply verified
compatibility: that requires a real phone cycle with Proof confirmation and automatic login.

| Wallet | Connection flow | Protocol | In Tauri | External infrastructure | Compatibility status |
| --- | --- | --- | --- | --- | --- |
| Tonkeeper on a phone | QR code or deep link from the shared modal | TON Connect + TON Proof | Modal inside Growl; the system browser is not opened | Public HTTPS Manifest and standard TON Connect bridge | Full manual cycle in the RAM version verified with VPN enabled: Proof accepted by Rust, automatic login |
| Tonhub on a phone | Same | TON Connect + TON Proof | Same | Same | Full manual cycle in the RAM version verified with VPN enabled: automatic login |
| MyTonWallet on a phone | Same | TON Connect + TON Proof | Same | Same | Manual end-to-end login has not been performed |
| Other mobile TON Connect wallets | Shared official registry in the modal | TON Connect; login completes only with a valid TON Proof | Same path, without wallet-specific SDKs | No WalletConnect/Reown or Project ID; Manifest required | Not claimed as verified until a real run; non-standard StateInit may be rejected |

EOAs can log in on all supported EVM networks without RPC. ERC-1271 on Base uses
`GROWL_EVM_RPC_URL` (default: `https://mainnet.base.org`); RPC endpoints for smart accounts
on other supported EVM networks are configured as a JSON object in `GROWL_AUTH_EVM_RPCS`.
These are backend process variables and must not be renamed to `VITE_*` or placed in
the frontend. The previous stages' test currency remains separate from Web3 login.

## Stage 4: Seeder Bonuses and Ratings

- A confirmed transfer earns 1 bonus per 1 MiB and 1 reputation point
  per 16 MiB; partial thresholds accumulate within a UTC day.
- Anti-abuse limits: up to 100 bonuses and 25 reputation points
  per day, and up to 1 GiB per day from one downloader to one seeder.
- Rewards are granted only for Ed25519 receipts after verifying the
  signature, peer ID, freshness, SHA-256, and exact chunk length. A duplicate
  receipt does not generate another reward.
- SQLite stores total and daily counters, balance, reputation, and the reward
  ledger atomically with receipts. The rating is local: a node considers both
  received and self-issued attestations.
- With equal availability, seeders with higher reputation are selected first;
  new participants remain in the candidate list.
- The React app displays the profile, bonus balance, reputation,
  leaderboard position, and daily statistics.

```sh
growl rating                 # your profile and local rating
growl rating --limit 50     # top 50 seeders
```

## Stage 3: Versions and Updates

- FastCDC (content-defined chunking): chunk boundaries are determined by
  content, so a small edit changes only a few chunks.
- Manifest v2: `algo`, `product`, `content_version`, and chunk lengths.
- Local chunk index (`chunk_locations`): during download, chunks
  already present in any complete local files are reused
  without networking (with mandatory SHA-256 verification).
- Release publication: `growl publish game.bin --product game --version 2`
- Stage 2 receipts show the update's actual network traffic.

Measured in a test: a 20 MB file with a 1 MB patch in the middle →
1.21 MB downloaded (17 of 281 chunks); the rest was assembled from local data.

## Stage 2: Transfer Accounting and Test Economics

- Each node has a persistent Ed25519 identity (`identity.key`).
- The downloader verifies the chunk (SHA-256) and signs a **receipt**:
  seeder, downloader, chunk hash, bytes, timestamp + Ed25519 signature.
- Receipts are protected against forgery (signature), reassignment (peer ID
  inside the signature), and garbage data (chunk hash checked against the manifest).
- Purchase: 90% immediately to the author, 10% to the distribution pool.
- `settle`: the pool is divided among seeders in proportion to confirmed
  bytes; the rounding remainder stays in the pool—the budget is never exceeded.

```sh
growl faucet --amount 1000 --account tester
growl buy <root_hash> --price 100 --buyer tester --author author
growl ledger <root_hash>     # receipts
growl settle <root_hash>     # distribute the pool
growl balance
```

## Stage 1 Status

- [x] File splitting + SHA-256 of each part
- [x] Manifest (JSON) with parts and Merkle root
- [x] Merkle inclusion proofs (chunk verification without the full file)
- [x] SQLite: download state, resume after restart
- [x] CLI: publish / list / info / verify / seed / download
- [x] libp2p: TCP + Noise + Yamux + mDNS, peer discovery
- [x] Exchange protocol: manifest and chunk requests (request-response, JSON)
- [x] Parallel downloads from multiple seeders (16 requests in flight)
- [x] Tauri shell over `app/` (GUI: publication, download, progress, peers)
- [x] Kademlia DHT: provider records, bootstrap nodes, operation without mDNS
- [x] identify: address exchange for DHT
- [x] NAT traversal: AutoNAT + DCUtR + Circuit Relay v2 (public relay node required)
- [ ] QUIC transport
- [ ] Binary chunk format instead of hex-in-JSON (remove 2× overhead)

## DHT and Bootstrap

Seeders publish provider records to DHT by root hash; downloaders
resolve them through `get_providers`. mDNS can be disabled (`--no-mdns`)
for pure DHT operation; specify a bootstrap node for Internet access:

```sh
growl seed --bootstrap "/ip4/<ip>/tcp/4001/p2p/<PeerId>"
```

## NAT Traversal and a Dedicated Relay

Run Circuit Relay v2 on a public server with an open TCP port. The Relay
has its own identity and does not expose user file storage:

```sh
cargo build --release --bin growl-relay
./target/release/growl-relay \
  --port 4001 \
  --external-address "/ip4/<public-ip>/tcp/4001" \
  --bootstrap "/ip4/<bootstrap-ip>/tcp/4002/p2p/<BootstrapPeerId>"
```

`--bootstrap` is optional and repeatable. After joining the DHT, clients
find the Relay themselves through Identify. For a manual scenario or isolated test,
you can pass the full address to both nodes with `--relay`; the same address serves as bootstrap:

```sh
RELAY="/ip4/<public-ip>/tcp/4001/p2p/<RelayPeerId>"

growl --data-dir ./node-a seed \
  --relay "$RELAY" --bootstrap "$RELAY"

growl --data-dir ./node-b download <root_hash> \
  --relay "$RELAY" --bootstrap "$RELAY" --output ./copy.bin
```

Each node requests a reservation and publishes an address with `/p2p-circuit`.
AutoNAT determines public reachability, and DCUtR attempts to switch to a direct
connection. If hole punching fails, the relayed connection remains as a
fallback route. A successful reservation on localhost should be tested separately;
testing hole punching itself requires two nodes behind different NATs and a public relay.

By default, the Relay is limited to 64 reservations, 16 simultaneous circuits,
2 circuits per Peer ID, 5 minutes, and 16 MiB per circuit. Limits can be changed with
the flags listed by `growl-relay --help`. libp2p also enables per-peer/per-IP rate limits.
Regular nodes limit connection and stream counts, message sizes, request
queues, timeouts, and the rate of incoming requests from one Peer ID.

Run the process on a server as a separate unprivileged user,
open the firewall only for the selected TCP port, and do not place user
files or wallet keys nearby.

## Desktop Application

```sh
cd app
npm install
npm run tauri dev
```

The application starts a P2P node at launch: all published content is seeded
automatically. Downloads use the root hash from the input field. Node state
is stored in the system app-data directory (`com.growl.app`).

## Single-Machine P2P Test

```sh
# Node A
growl --data-dir ./node-a publish ./big.bin
growl --data-dir ./node-a seed

# Node B (another terminal)
growl --data-dir ./node-b download <root_hash> --output ./copy.bin
```

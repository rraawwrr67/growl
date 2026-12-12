// SPDX-License-Identifier: MIT
pragma solidity ^0.8.28;

import {ContentRegistry} from "./ContentRegistry.sol";
import {DistributionEscrow, SeederShare} from "./DistributionEscrow.sol";
import {IERC20} from "./IERC20.sol";
import {LicenseManager} from "./LicenseManager.sol";

/// @notice Creates purchases and authorizes one reviewed aggregate settlement per purchase.
contract PurchaseManager {
    enum State { None, Paid, Settled, Cancelled }

    struct Purchase {
        address buyer;
        address seller;
        uint256 amount;
        uint256 authorShare;
        uint256 distributionBudget;
        uint64 contentSize;
        uint64 contentVersion;
        uint64 expiresAt;
        uint64 paidAt;
        State state;
    }

    uint16 public constant AUTHOR_BPS = 9_000;
    uint16 public constant BPS = 10_000;
    uint64 public constant DOWNLOAD_WINDOW = 7 days;

    IERC20 public immutable usdc;
    ContentRegistry public immutable registry;
    LicenseManager public immutable licenseManager;
    DistributionEscrow public immutable distributionEscrow;
    address public immutable transferVerifier;

    mapping(bytes32 => Purchase) private purchases;
    uint256 private locked;

    event PurchasePaid(
        bytes32 indexed purchaseId,
        bytes32 indexed productId,
        address indexed buyer,
        address seller,
        uint256 amount,
        uint64 expiresAt
    );
    event PurchaseSplit(bytes32 indexed purchaseId, uint256 authorShare, uint256 distributionBudget);
    event SettlementSubmitted(
        bytes32 indexed purchaseId,
        bytes32 indexed reportRoot,
        uint64 confirmedBytes,
        uint256 recipients
    );
    event PurchaseCancelled(bytes32 indexed purchaseId, uint256 refunded);

    error ZeroAddress();
    error ZeroAmount();
    error QuoteExpired();
    error PurchaseAlreadyExists();
    error PurchaseNotPaid();
    error ProductNotActive();
    error SellerMismatch();
    error PriceMismatch();
    error NotTransferVerifier();
    error ReentrantCall();
    error TransferFailed();
    error DownloadStillActive();
    error Unauthorized();

    constructor(
        address usdcAddress,
        address registryAddress,
        address licenseManagerAddress,
        address distributionEscrowAddress,
        address transferVerifierAddress
    ) {
        if (
            usdcAddress == address(0) || registryAddress == address(0)
                || licenseManagerAddress == address(0) || distributionEscrowAddress == address(0)
                || transferVerifierAddress == address(0)
        ) revert ZeroAddress();
        usdc = IERC20(usdcAddress);
        registry = ContentRegistry(registryAddress);
        licenseManager = LicenseManager(licenseManagerAddress);
        distributionEscrow = DistributionEscrow(distributionEscrowAddress);
        transferVerifier = transferVerifierAddress;
    }

    modifier nonReentrant() {
        if (locked != 0) revert ReentrantCall();
        locked = 1;
        _;
        locked = 0;
    }

    function pay(
        bytes32 purchaseId,
        bytes32 productId,
        address seller,
        uint256 amount,
        uint64 expiresAt
    ) external nonReentrant {
        if (seller == address(0)) revert ZeroAddress();
        if (amount == 0) revert ZeroAmount();
        if (block.timestamp > expiresAt) revert QuoteExpired();
        if (purchases[purchaseId].state != State.None) revert PurchaseAlreadyExists();
        ContentRegistry.Product memory product = registry.getProduct(productId);
        if (product.author == address(0) || !product.active) revert ProductNotActive();
        if (product.author != seller) revert SellerMismatch();
        if (product.price != amount) revert PriceMismatch();

        uint256 authorShare = amount * AUTHOR_BPS / BPS;
        uint256 distributionBudget = amount - authorShare;
        purchases[purchaseId] = Purchase({
            buyer: msg.sender,
            seller: seller,
            amount: amount,
            authorShare: authorShare,
            distributionBudget: distributionBudget,
            contentSize: product.contentSize,
            contentVersion: product.contentVersion,
            expiresAt: expiresAt,
            paidAt: uint64(block.timestamp),
            state: State.Paid
        });
        licenseManager.issue(purchaseId, productId, msg.sender);
        if (authorShare != 0) _transferFrom(msg.sender, seller, authorShare);
        _transferFrom(msg.sender, address(distributionEscrow), distributionBudget);
        distributionEscrow.fund(purchaseId, distributionBudget, msg.sender, product.contentSize);
        emit PurchasePaid(purchaseId, productId, msg.sender, seller, amount, expiresAt);
        emit PurchaseSplit(purchaseId, authorShare, distributionBudget);
    }

    /// @dev The verifier reviewed all off-chain signatures, proofs and fraud signals.
    /// The escrow recomputes amounts from byte shares; client-supplied amounts are absent.
    function settlePurchase(
        bytes32 purchaseId,
        bytes32 reportRoot,
        uint64 contentVersion,
        uint64 confirmedBytes,
        bool completed,
        SeederShare[] calldata shares
    ) external nonReentrant {
        if (msg.sender != transferVerifier) revert NotTransferVerifier();
        Purchase storage purchase = purchases[purchaseId];
        if (purchase.state != State.Paid) revert PurchaseNotPaid();
        if (reportRoot == bytes32(0) || confirmedBytes == 0 || confirmedBytes > purchase.contentSize) {
            revert ZeroAmount();
        }
        if (contentVersion != purchase.contentVersion) revert PriceMismatch();
        if (completed) {
            if (confirmedBytes != purchase.contentSize) revert PriceMismatch();
        } else if (block.timestamp <= purchase.paidAt + DOWNLOAD_WINDOW) {
            revert DownloadStillActive();
        }
        purchase.state = State.Settled;
        uint256 refund = distributionEscrow.settle(
            purchaseId, reportRoot, confirmedBytes, completed, purchase.buyer, purchase.contentSize, shares
        );
        emit SettlementSubmitted(purchaseId, reportRoot, confirmedBytes, shares.length);
        if (refund != 0) emit PurchaseCancelled(purchaseId, refund);
    }

    function cancelPurchase(bytes32 purchaseId) external nonReentrant {
        Purchase storage purchase = purchases[purchaseId];
        if (purchase.state != State.Paid) revert PurchaseNotPaid();
        if (msg.sender != purchase.buyer && msg.sender != purchase.seller) revert Unauthorized();
        if (block.timestamp <= purchase.paidAt + DOWNLOAD_WINDOW) revert DownloadStillActive();
        purchase.state = State.Cancelled;
        uint256 refund = distributionEscrow.cancel(purchaseId, purchase.buyer);
        emit PurchaseCancelled(purchaseId, refund);
    }

    function markDisputeResolved(bytes32 purchaseId, bool upheld) external nonReentrant {
        if (msg.sender != address(distributionEscrow.disputeManager())) revert Unauthorized();
        Purchase storage purchase = purchases[purchaseId];
        if (purchase.state != State.Paid) revert PurchaseNotPaid();
        if (upheld) purchase.state = State.Cancelled;
    }

    function getPurchase(bytes32 purchaseId) external view returns (Purchase memory) {
        return purchases[purchaseId];
    }

    function _transferFrom(address from, address to, uint256 amount) private {
        (bool ok, bytes memory data) = address(usdc).call(
            abi.encodeWithSelector(IERC20.transferFrom.selector, from, to, amount)
        );
        if (!ok || (data.length != 0 && !abi.decode(data, (bool)))) revert TransferFailed();
    }
}

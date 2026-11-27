// SPDX-License-Identifier: MIT
pragma solidity ^0.8.28;

import {ContentRegistry} from "./ContentRegistry.sol";
import {DistributionEscrow} from "./DistributionEscrow.sol";
import {IERC20} from "./IERC20.sol";
import {LicenseManager} from "./LicenseManager.sol";

/// @notice Creates purchases, enforces the 90/10 split and accepts verified P2P receipts.
contract PurchaseManager {
    enum State { None, Paid }

    struct Purchase {
        address buyer;
        address seller;
        uint256 amount;
        uint256 authorShare;
        uint256 distributionBudget;
        uint256 rewardPerChunk;
        uint64 expiresAt;
        uint64 paidAt;
        State state;
    }

    struct TransferItem {
        bytes32 purchaseId;
        address seeder;
        bytes32[] chunkHashes;
    }

    uint16 public constant AUTHOR_BPS = 9_000;
    uint16 public constant BPS = 10_000;

    IERC20 public immutable usdc;
    ContentRegistry public immutable registry;
    LicenseManager public immutable licenseManager;
    DistributionEscrow public immutable distributionEscrow;
    address public immutable transferVerifier;

    mapping(bytes32 => Purchase) private purchases;
    uint256 private locked;

    /// @dev Kept byte-for-byte compatible with the existing Rust receipt verifier.
    event PurchasePaid(
        bytes32 indexed purchaseId,
        bytes32 indexed productId,
        address indexed buyer,
        address seller,
        uint256 amount,
        uint64 expiresAt
    );
    event PurchaseSplit(
        bytes32 indexed purchaseId,
        uint256 authorShare,
        uint256 distributionBudget
    );
    event TransferSubmitted(bytes32 indexed purchaseId, address indexed seeder, uint256 chunkCount);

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
            rewardPerChunk: product.rewardPerChunk,
            expiresAt: expiresAt,
            paidAt: uint64(block.timestamp),
            state: State.Paid
        });

        licenseManager.issue(purchaseId, productId, msg.sender);
        if (authorShare != 0) _transferFrom(msg.sender, seller, authorShare);
        _transferFrom(msg.sender, address(distributionEscrow), distributionBudget);
        distributionEscrow.fund(purchaseId, distributionBudget, product.rewardPerChunk);

        emit PurchasePaid(purchaseId, productId, msg.sender, seller, amount, expiresAt);
        emit PurchaseSplit(purchaseId, authorShare, distributionBudget);
    }

    /// @notice The verifier attests that signed P2P receipts and chunk hashes are valid.
    function confirmTransfer(
        bytes32 purchaseId,
        address seeder,
        bytes32[] calldata chunkHashes
    ) external {
        if (msg.sender != transferVerifier) revert NotTransferVerifier();
        _confirmTransfer(purchaseId, seeder, chunkHashes);
    }

    /// @notice Submit a periodic batch spanning multiple purchases and seeders.
    function confirmTransfersBatch(TransferItem[] calldata transfers) external {
        if (msg.sender != transferVerifier) revert NotTransferVerifier();
        for (uint256 i; i < transfers.length; ++i) {
            _confirmTransfer(transfers[i].purchaseId, transfers[i].seeder, transfers[i].chunkHashes);
        }
    }

    function _confirmTransfer(
        bytes32 purchaseId,
        address seeder,
        bytes32[] calldata chunkHashes
    ) private {
        if (seeder == address(0)) revert ZeroAddress();
        if (purchases[purchaseId].state != State.Paid) revert PurchaseNotPaid();
        distributionEscrow.recordTransfer(purchaseId, seeder, chunkHashes);
        emit TransferSubmitted(purchaseId, seeder, chunkHashes.length);
    }

    function getPurchase(bytes32 purchaseId) external view returns (Purchase memory) {
        return purchases[purchaseId];
    }

    function _transferFrom(address from, address to, uint256 amount) private {
        (bool ok, bytes memory data) = address(usdc).call(
            abi.encodeWithSelector(IERC20.transferFrom.selector, from, to, amount)
        );
        if (!ok || (data.length != 0 && abi.decode(data, (bool)) != true)) revert TransferFailed();
    }
}
